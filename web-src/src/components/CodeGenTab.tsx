import { useState } from "react";
import { bridge } from "../bridge";
import type { GeneratedArtifactDto, ProjectSnapshot } from "../types";

type SubMode = "crud" | "method" | "java2ddl" | "sql2mybatis" | "join" | "testcase" | "mock";

export function CodeGenTab({
  snapshot,
  isZh,
  onToast,
  onRefresh,
}: {
  snapshot: ProjectSnapshot;
  isZh: boolean;
  onToast: (msg: string) => void;
  onRefresh: () => void;
}) {
  const [mode, setMode] = useState<SubMode>("crud");
  const [ddlInput, setDdlInput] = useState(
    "CREATE TABLE sys_order (\n  id BIGINT PRIMARY KEY AUTO_INCREMENT COMMENT 'Order ID',\n  order_no VARCHAR(64) NOT NULL COMMENT 'Order Number',\n  user_id BIGINT NOT NULL,\n  amount DECIMAL(12, 2),\n  status VARCHAR(16),\n  created_at DATETIME\n) COMMENT='Orders';",
  );
  const [selectedTable, setSelectedTable] = useState(snapshot.tables[0]?.name ?? "");
  const [framework, setFramework] = useState(snapshot.defaultFramework === "auto" ? "mybatis-plus" : snapshot.defaultFramework);
  const [dialect, setDialect] = useState(snapshot.defaultDialect || "mysql");
  const [pkg, setPkg] = useState("com.example");
  const [kotlin, setKotlin] = useState(false);
  const [incMerge, setIncMerge] = useState(true);
  const [genCtrl, setGenCtrl] = useState(false);
  const [swaggerMode, setSwaggerMode] = useState("");
  const [customMatcher, setCustomMatcher] = useState("");
  const [customAnn, setCustomAnn] = useState("");
  const [artifacts, setArtifacts] = useState<GeneratedArtifactDto[]>([]);
  const [singleOutput, setSingleOutput] = useState("");

  // Method-name SQL state
  const [methodName, setMethodName] = useState("findByStatusAndUserIdOrderByCreatedAtDesc");
  const [withIfTest, setWithIfTest] = useState(true);
  const [entityName, setEntityName] = useState(snapshot.entities[0]?.simpleName ?? "");

  // SQL -> MyBatis
  const [rawSql, setRawSql] = useState("SELECT id, user_name, status FROM sys_user WHERE status = 'ACTIVE'");
  const [resultVo, setResultVo] = useState("UserSummaryVO");

  // JOIN Builder
  const [mainTable, setMainTable] = useState(snapshot.tables[0]?.name ?? "sys_user");
  const [joinTable, setJoinTable] = useState("sys_role");
  const [joinType, setJoinType] = useState("LEFT JOIN");
  const [relation, setRelation] = useState("association");

  // TestCase & Mock
  const [mapperFqn, setMapperFqn] = useState(snapshot.mappers[0]?.fqn ?? "");
  const [pureMybatis, setPureMybatis] = useState(true);
  const [mockRows, setMockRows] = useState(5);

  // DDL Schema Diff
  const [oldSchemaDdl, setOldSchemaDdl] = useState("CREATE TABLE sys_user (id BIGINT PRIMARY KEY, user_name VARCHAR(64));");
  const [newSchemaDdl, setNewSchemaDdl] = useState("CREATE TABLE sys_user (id BIGINT PRIMARY KEY, user_name VARCHAR(128) NOT NULL, email VARCHAR(128));");

  const importDdl = async () => {
    try {
      await bridge.rpc("parseDdl", { ddl: ddlInput });
      onToast(isZh ? "DDL 已导入到项目表索引" : "DDL imported into schema index");
      onRefresh();
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const runCrud = async () => {
    try {
      const customAnnotations =
        customMatcher.trim() && customAnn.trim()
          ? [{ matcher: customMatcher.trim(), annotation: customAnn.trim() }]
          : [];
      const res = await bridge.rpc<{ artifacts: GeneratedArtifactDto[] }>("generateCrud", {
        tableName: selectedTable,
        ddl: selectedTable ? "" : ddlInput,
        framework,
        dialect,
        packageName: pkg,
        kotlin,
        incrementalMerge: incMerge,
        generateController: genCtrl,
        swaggerMode,
        generateJsonColumnList: true,
        customAnnotations,
      });
      setArtifacts(res.artifacts);
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const runBatchCrud = async () => {
    try {
      const customAnnotations =
        customMatcher.trim() && customAnn.trim()
          ? [{ matcher: customMatcher.trim(), annotation: customAnn.trim() }]
          : [];
      const res = await bridge.rpc<{ artifacts: GeneratedArtifactDto[] }>("generateBatchCrud", {
        framework,
        dialect,
        packageName: pkg,
        kotlin,
        incrementalMerge: incMerge,
        generateController: genCtrl,
        swaggerMode,
        customAnnotations,
      });
      setArtifacts(res.artifacts);
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const exportDocs = async (docMode: "markdown" | "ddl" | "mbg") => {
    try {
      const res = await bridge.rpc<{ content: string; tableCount: number }>("exportSchemaDocs", {
        mode: docMode,
        dialect,
        packageName: pkg,
      });
      setSingleOutput(res.content);
      onToast(`Exported ${docMode.toUpperCase()} (${res.tableCount} tables)`);
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const writeAll = async () => {
    try {
      const res = await bridge.rpc<{ written: string[] }>("writeArtifacts", { artifacts });
      onToast(`${isZh ? "已写入" : "Written"} ${res.written.length} files`);
      onRefresh();
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const copyOut = async (text: string) => {
    try {
      await bridge.rpc("copyText", { text });
      onToast(isZh ? "已复制到剪贴板" : "Copied to clipboard");
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  return (
    <>
      <div className="mb-row">
        {(
          [
            ["crud", "CRUD"],
            ["method", isZh ? "方法名→SQL" : "Method→SQL"],
            ["java2ddl", "Java→DDL"],
            ["sql2mybatis", "SQL→Code"],
            ["join", "JOIN"],
            ["testcase", "TestCase"],
            ["mock", "Mock Data"],
          ] as Array<[SubMode, string]>
        ).map(([id, lbl]) => (
          <button
            key={id}
            className={`mb-btn ${mode === id ? "primary" : ""}`}
            onClick={() => setMode(id)}
          >
            {lbl}
          </button>
        ))}
      </div>

      {mode === "crud" && (
        <div className="mb-card">
          <div className="mb-row">
            <select className="mb-select" value={selectedTable} onChange={(e) => setSelectedTable(e.target.value)}>
              <option value="">{isZh ? "(使用下方 DDL)" : "(Use DDL below)"}</option>
              {snapshot.tables.map((t) => (
                <option key={t.name} value={t.name}>{t.name}</option>
              ))}
            </select>
            <select className="mb-select" value={framework} onChange={(e) => setFramework(e.target.value)}>
              <option value="mybatis-plus">MyBatis-Plus</option>
              <option value="mybatis">MyBatis</option>
              <option value="mybatis-flex">MyBatis-Flex</option>
              <option value="tk-mapper">TkMapper</option>
            </select>
            <select className="mb-select" value={dialect} onChange={(e) => setDialect(e.target.value)}>
              <option value="mysql">MySQL</option>
              <option value="postgresql">PostgreSQL</option>
              <option value="oracle">Oracle</option>
              <option value="sqlserver">SQL Server</option>
              <option value="sqlite">SQLite</option>
            </select>
            <input className="mb-input" value={pkg} onChange={(e) => setPkg(e.target.value)} placeholder="com.example" />
          </div>
          <div className="mb-row">
            <label><input type="checkbox" checked={kotlin} onChange={(e) => setKotlin(e.target.checked)} /> Kotlin</label>
            <label><input type="checkbox" checked={incMerge} onChange={(e) => setIncMerge(e.target.checked)} /> {isZh ? "增量合并 (不覆盖自定义方法)" : "Incremental Merge"}</label>
            <label><input type="checkbox" checked={genCtrl} onChange={(e) => setGenCtrl(e.target.checked)} /> Controller</label>
            <select className="mb-select" value={swaggerMode} onChange={(e) => setSwaggerMode(e.target.value)}>
              <option value="">No Swagger</option>
              <option value="openapi3">OpenAPI 3 (@Schema)</option>
              <option value="swagger2">Swagger 2 (@ApiModel)</option>
            </select>
          </div>
          <div className="mb-row">
            <input
              className="mb-input"
              style={{ flex: 1 }}
              value={customMatcher}
              onChange={(e) => setCustomMatcher(e.target.value)}
              placeholder={isZh ? "自定义注解规则: column:created_at / jdbctype:TIMESTAMP / any" : "Rule: column:created_at / jdbctype:TIMESTAMP / any"}
            />
            <input
              className="mb-input"
              style={{ flex: 1 }}
              value={customAnn}
              onChange={(e) => setCustomAnn(e.target.value)}
              placeholder="@JsonFormat(pattern = &quot;yyyy-MM-dd HH:mm:ss&quot;)"
            />
          </div>
          <textarea className="mb-textarea" value={ddlInput} onChange={(e) => setDdlInput(e.target.value)} />
          <div className="mb-row">
            <button className="mb-btn" onClick={importDdl}>{isZh ? "导入 DDL 到表列表" : "Import DDL"}</button>
            <button className="mb-btn primary" onClick={runCrud}>{isZh ? "生成单表 CRUD" : "Generate CRUD"}</button>
            <button className="mb-btn" onClick={runBatchCrud}>{isZh ? "批量生成全部表 CRUD" : "Batch All Tables"}</button>
            <button className="mb-btn" onClick={() => exportDocs("markdown")}>Markdown</button>
            <button className="mb-btn" onClick={() => exportDocs("mbg")}>generatorConfig.xml</button>
            {artifacts.length > 0 && (
              <button className="mb-btn" onClick={writeAll}>{isZh ? "写入项目文件" : "Write Files to Project"}</button>
            )}
          </div>
          {singleOutput && <pre className="mb-code">{singleOutput}</pre>}
          {artifacts.map((a) => (
            <div key={a.path} className="mb-card" style={{ padding: 8 }}>
              <div className="mb-row" style={{ justifyContent: "space-between" }}>
                <strong>{a.path}</strong>
                <div className="mb-row">
                  <button className="mb-btn" onClick={() => bridge.rpc("previewDiff", { path: a.path, content: a.content })}>
                    Diff
                  </button>
                  <button className="mb-btn" onClick={() => copyOut(a.content)}>Copy</button>
                </div>
              </div>
              <pre className="mb-code">{a.content}</pre>
            </div>
          ))}
        </div>
      )}

      {mode === "method" && (
        <div className="mb-card">
          <div className="mb-row">
            <input className="mb-input" style={{ flex: 1 }} value={methodName} onChange={(e) => setMethodName(e.target.value)} />
            <label><input type="checkbox" checked={withIfTest} onChange={(e) => setWithIfTest(e.target.checked)} /> &lt;if test&gt;</label>
            <button
              className="mb-btn primary"
              onClick={async () => {
                try {
                  const res = await bridge.rpc<{
                    javaSignature: string;
                    kotlinSignature: string;
                    xmlStatement: string;
                    mpWrapper?: string;
                    flexWrapper?: string;
                  }>(
                    "generateMethodSql",
                    { methodName, entityName, tableName: selectedTable, withIfTest },
                  );
                  const blocks = [
                    `// Java\n${res.javaSignature}`,
                    `// Kotlin\n${res.kotlinSignature}`,
                    res.xmlStatement,
                  ];
                  if (res.mpWrapper) {
                    blocks.push(`// MyBatis-Plus Wrapper\n${res.mpWrapper}`);
                  }
                  if (res.flexWrapper) {
                    blocks.push(`// MyBatis-Flex QueryWrapper\n${res.flexWrapper}`);
                  }
                  setSingleOutput(blocks.join("\n\n"));
                } catch (e) {
                  onToast(e instanceof Error ? e.message : String(e));
                }
              }}
            >
              {isZh ? "生成 SQL" : "Generate"}
            </button>
          </div>
          {singleOutput && <pre className="mb-code">{singleOutput}</pre>}
        </div>
      )}

      {mode === "java2ddl" && (
        <div className="mb-card">
          <div className="mb-row">
            <select className="mb-select" value={entityName} onChange={(e) => setEntityName(e.target.value)}>
              {snapshot.entities.map((en) => (
                <option key={en.fqn} value={en.fqn}>{en.simpleName} ({en.tableName})</option>
              ))}
            </select>
            <button
              className="mb-btn primary"
              onClick={async () => {
                try {
                  const res = await bridge.rpc<{ createDdl: string; alterDdl: string }>("entityToDdl", {
                    entityName,
                    dialect,
                  });
                  setSingleOutput(res.alterDdl ? `${res.createDdl}\n\n-- Incremental ALTER\n${res.alterDdl}` : res.createDdl);
                } catch (e) {
                  onToast(e instanceof Error ? e.message : String(e));
                }
              }}
            >
              {isZh ? "生成建表 DDL" : "Generate DDL"}
            </button>
          </div>
          {singleOutput && <pre className="mb-code">{singleOutput}</pre>}
          <hr className="mb-divider" />
          <div className="mb-field-label">{isZh ? "DDL 结构对比 (Schema Diff)" : "DDL vs DDL Schema Diff"}</div>
          <div className="mb-row" style={{ alignItems: "stretch" }}>
            <textarea
              className="mb-textarea"
              rows={3}
              value={oldSchemaDdl}
              onChange={(e) => setOldSchemaDdl(e.target.value)}
              placeholder={isZh ? "旧版 CREATE TABLE DDL" : "Old CREATE TABLE DDL"}
            />
            <textarea
              className="mb-textarea"
              rows={3}
              value={newSchemaDdl}
              onChange={(e) => setNewSchemaDdl(e.target.value)}
              placeholder={isZh ? "新版 CREATE TABLE DDL" : "New CREATE TABLE DDL"}
            />
          </div>
          <div className="mb-row" style={{ marginTop: 6 }}>
            <button
              className="mb-btn"
              onClick={async () => {
                try {
                  const res = await bridge.rpc<{ diffSql: string }>("schemaDiff", {
                    oldDdl: oldSchemaDdl,
                    newDdl: newSchemaDdl,
                    dialect,
                  });
                  setSingleOutput(res.diffSql);
                } catch (e) {
                  onToast(e instanceof Error ? e.message : String(e));
                }
              }}
            >
              {isZh ? "生成结构变更 ALTER DDL" : "Generate Schema Diff DDL"}
            </button>
          </div>
        </div>
      )}

      {mode === "sql2mybatis" && (
        <div className="mb-card">
          <div className="mb-row">
            <input className="mb-input" value={resultVo} onChange={(e) => setResultVo(e.target.value)} placeholder="QueryResultVO" />
            <button
              className="mb-btn primary"
              onClick={async () => {
                try {
                  const res = await bridge.rpc<{ artifacts: GeneratedArtifactDto[] }>("sqlToMybatis", {
                    sql: rawSql,
                    packageName: pkg,
                    resultName: resultVo,
                  });
                  setArtifacts(res.artifacts);
                } catch (e) {
                  onToast(e instanceof Error ? e.message : String(e));
                }
              }}
            >
              {isZh ? "转换 SQL" : "Convert SQL"}
            </button>
          </div>
          <textarea className="mb-textarea" value={rawSql} onChange={(e) => setRawSql(e.target.value)} />
          {artifacts.map((a) => (
            <div key={a.path} className="mb-card" style={{ padding: 8 }}>
              <strong>{a.path}</strong>
              <pre className="mb-code">{a.content}</pre>
            </div>
          ))}
        </div>
      )}

      {mode === "join" && (
        <div className="mb-card">
          <div className="mb-row">
            <input className="mb-input" value={mainTable} onChange={(e) => setMainTable(e.target.value)} placeholder="main_table" />
            <select className="mb-select" value={joinType} onChange={(e) => setJoinType(e.target.value)}>
              <option value="LEFT JOIN">LEFT JOIN</option>
              <option value="INNER JOIN">INNER JOIN</option>
              <option value="RIGHT JOIN">RIGHT JOIN</option>
            </select>
            <input className="mb-input" value={joinTable} onChange={(e) => setJoinTable(e.target.value)} placeholder="join_table" />
            <select className="mb-select" value={relation} onChange={(e) => setRelation(e.target.value)}>
              <option value="association">&lt;association&gt;</option>
              <option value="collection">&lt;collection&gt;</option>
              <option value="json-collection">JSON Aggregation</option>
            </select>
            <button
              className="mb-btn primary"
              onClick={async () => {
                try {
                  const res = await bridge.rpc<{ xml: string }>("buildJoinQuery", {
                    mainTable,
                    joinTable,
                    joinType,
                    relation,
                    packageName: pkg,
                    dialect,
                  });
                  setSingleOutput(res.xml);
                } catch (e) {
                  onToast(e instanceof Error ? e.message : String(e));
                }
              }}
            >
              {isZh ? "生成 JOIN" : "Build JOIN"}
            </button>
          </div>
          {singleOutput && <pre className="mb-code">{singleOutput}</pre>}
        </div>
      )}

      {mode === "testcase" && (
        <div className="mb-card">
          <div className="mb-row">
            <select className="mb-select" value={mapperFqn} onChange={(e) => setMapperFqn(e.target.value)}>
              {snapshot.mappers.map((m) => (
                <option key={m.fqn} value={m.fqn}>{m.simpleName}</option>
              ))}
            </select>
            <label><input type="checkbox" checked={pureMybatis} onChange={(e) => setPureMybatis(e.target.checked)} /> {isZh ? "共享配置无 Spring 单测" : "Pure MyBatis (Shared Config)"}</label>
            <button
              className="mb-btn primary"
              onClick={async () => {
                try {
                  const res = await bridge.rpc<{ code: string; sharedConfigXml?: string; sharedConfigPath?: string }>("generateTestCase", {
                    mapperFqn,
                    pureMybatis,
                    sharedConfig: true,
                  });
                  setSingleOutput(
                    res.sharedConfigXml
                      ? `${res.code}\n\n<!-- ${res.sharedConfigPath ?? "mybatisTestConfiguration.xml"} -->\n${res.sharedConfigXml}`
                      : res.code,
                  );
                } catch (e) {
                  onToast(e instanceof Error ? e.message : String(e));
                }
              }}
            >
              {isZh ? "生成 TestCase" : "Generate TestCase"}
            </button>
          </div>
          {singleOutput && <pre className="mb-code">{singleOutput}</pre>}
        </div>
      )}

      {mode === "mock" && (
        <div className="mb-card">
          <div className="mb-row">
            <select className="mb-select" value={selectedTable} onChange={(e) => setSelectedTable(e.target.value)}>
              {snapshot.tables.map((t) => (
                <option key={t.name} value={t.name}>{t.name}</option>
              ))}
            </select>
            <input
              type="number"
              className="mb-input"
              style={{ width: 70 }}
              min={1}
              max={100}
              value={mockRows}
              onChange={(e) => setMockRows(Number(e.target.value) || 5)}
            />
            <button
              className="mb-btn primary"
              onClick={async () => {
                try {
                  const res = await bridge.rpc<{ sql: string }>("generateMockData", {
                    tableName: selectedTable,
                    rowCount: mockRows,
                    dialect,
                  });
                  setSingleOutput(res.sql);
                } catch (e) {
                  onToast(e instanceof Error ? e.message : String(e));
                }
              }}
            >
              {isZh ? "生成 Mock INSERT" : "Generate Mock INSERTs"}
            </button>
          </div>
          {singleOutput && <pre className="mb-code">{singleOutput}</pre>}
        </div>
      )}
    </>
  );
}
