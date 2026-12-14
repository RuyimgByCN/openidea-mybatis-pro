import { useEffect, useState } from "react";
import { bridge } from "../bridge";
import type { ConnectedDataSourceDto, DdlTableDto, GeneratedArtifactDto, ProjectSnapshot } from "../types";

type SubMode = "crud" | "method" | "java2ddl" | "sql2mybatis" | "join" | "testcase" | "mock";

export function resolveTableDataTarget(
  tbl: DdlTableDto,
  fallbackSourceId: string,
  fallbackSchema: string,
): { sourceId?: string; catalog?: string; schema?: string; table: string } {
  const tableSourceId =
    tbl.sourceId?.trim() ||
    (tbl.source.startsWith("live-db:") ? tbl.source.slice("live-db:".length).trim() : "");
  const trimmedFallbackSourceId = fallbackSourceId.trim();
  const sourceId = tableSourceId || trimmedFallbackSourceId || undefined;
  const catalog = tbl.catalog?.trim() || undefined;
  const canUseFallbackSchema =
    !tableSourceId || !trimmedFallbackSourceId || tableSourceId === trimmedFallbackSourceId;
  const schema =
    tbl.schema?.trim() || (canUseFallbackSchema ? fallbackSchema.trim() || undefined : undefined);
  return {
    sourceId,
    catalog,
    schema,
    table: tbl.name,
  };
}

export function CodeGenTab({
  snapshot,
  pendingPayload,
  isZh,
  onToast,
  onRefresh,
  onSnapshotChange,
}: {
  snapshot: ProjectSnapshot;
  pendingPayload?: Record<string, unknown> | null;
  isZh: boolean;
  onToast: (msg: string) => void;
  onRefresh: () => void;
  onSnapshotChange: (snap: ProjectSnapshot) => void;
}) {
  const [mode, setMode] = useState<SubMode>("crud");
  const [ddlInput, setDdlInput] = useState(
    "CREATE TABLE sys_order (\n  id BIGINT PRIMARY KEY AUTO_INCREMENT COMMENT 'Order ID',\n  order_no VARCHAR(64) NOT NULL COMMENT 'Order Number',\n  user_id BIGINT NOT NULL,\n  amount DECIMAL(12, 2),\n  status VARCHAR(16),\n  created_at DATETIME\n) COMMENT='Orders';",
  );
  const [selectedTable, setSelectedTable] = useState(snapshot.tables[0]?.name ?? "");
  const [selectedDbTables, setSelectedDbTables] = useState<string[]>([]);
  const [sources, setSources] = useState<ConnectedDataSourceDto[]>(snapshot.connectedSources ?? []);
  const [selectedSourceId, setSelectedSourceId] = useState(snapshot.connectedSources?.[0]?.sourceId ?? "");
  const [schemas, setSchemas] = useState<string[]>([]);
  const [selectedSchema, setSelectedSchema] = useState("");
  const [syncingDb, setSyncingDb] = useState(false);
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
  const [dragActive, setDragActive] = useState(false);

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
  const [entitySyncDiff, setEntitySyncDiff] = useState<{
    entityPath: string;
    entityName: string;
    tableName: string;
    tableSource: string;
    missingInEntity: string[];
    missingInDb: string[];
    mergedEntity: string;
    alterDdl: string;
  } | null>(null);

  useEffect(() => {
    setSources(snapshot.connectedSources ?? []);
    if (!selectedSourceId && snapshot.connectedSources?.length) {
      setSelectedSourceId(snapshot.connectedSources[0].sourceId);
    }
    if (!selectedTable && snapshot.tables.length > 0) {
      setSelectedTable(snapshot.tables[0].name);
    }
  }, [snapshot.connectedSources, snapshot.tables, selectedSourceId, selectedTable]);

  useEffect(() => {
    const api = typeof window !== "undefined" ? window.openidea : undefined;
    if (!api?.onFileDrop) return;
    const offDrag = api.onFileDragState?.((s) => setDragActive(Boolean(s?.active)));
    const offDrop = api.onFileDrop(async (files) => {
      setDragActive(false);
      const sqlFiles = files.filter((f) => {
        if (!(/\.(sql|ddl|txt)$/i.test(f.name) || f.name.indexOf(".") === -1)) return false;
        if (f.data.byteLength > 2 * 1024 * 1024) return false;
        const sample = f.data.subarray(0, Math.min(f.data.byteLength, 4096));
        return !sample.includes(0);
      });
      if (sqlFiles.length === 0) {
        onToast(isZh ? "仅支持拖入 2 MiB 以内的文本/SQL DDL 文件" : "Drop text/.sql DDL files under 2 MiB");
        return;
      }
      const decoder = new TextDecoder("utf-8");
      const combined = sqlFiles
        .map((f) => `-- Source: ${f.name}\n${decoder.decode(f.data)}`)
        .join("\n\n");
      if (!combined.trim()) return;
      setMode("crud");
      setSelectedTable("");
      setDdlInput(combined);
      try {
        const res = await bridge.rpc<{ tables?: DdlTableDto[] }>("parseDdl", { ddl: combined });
        const count = res.tables?.length ?? 0;
        onToast(
          isZh
            ? `已拖入 ${sqlFiles.length} 个 SQL 文件，解析 ${count} 张表`
            : `Loaded ${sqlFiles.length} dropped SQL file(s) (${count} table(s))`,
        );
        onRefresh();
      } catch (e) {
        onToast(e instanceof Error ? e.message : String(e));
      }
    });
    return () => {
      offDrag?.();
      offDrop();
    };
  }, [isZh, onRefresh, onToast]);

  useEffect(() => {
    if (!pendingPayload) return;
    if (typeof pendingPayload.subTab === "string") {
      const sub = pendingPayload.subTab as SubMode;
      if (["crud", "method", "java2ddl", "sql2mybatis", "join", "testcase", "mock"].includes(sub)) {
        setMode(sub);
      }
    }
    if (typeof pendingPayload.selectedTable === "string" && pendingPayload.selectedTable) {
      setSelectedTable(pendingPayload.selectedTable);
    }
    if (Array.isArray(pendingPayload.selectedTables)) {
      const nextTables = pendingPayload.selectedTables.filter(
        (t): t is string => typeof t === "string" && t.length > 0,
      );
      setSelectedDbTables(nextTables);
      if (!pendingPayload.selectedTable && nextTables.length > 0) {
        setSelectedTable(nextTables[0]);
      }
    }
    if (typeof pendingPayload.dialect === "string" && pendingPayload.dialect) {
      setDialect(pendingPayload.dialect);
    }
  }, [pendingPayload]);

  const loadSchemas = async (sid: string) => {
    if (!sid) {
      setSchemas([]);
      setSelectedSchema("");
      return;
    }
    try {
      const res = await bridge.rpc<{ schemas: string[] }>("listDatabaseSchemas", { sourceId: sid });
      setSchemas(res.schemas);
      setSelectedSchema("");
    } catch {
      setSchemas([]);
      setSelectedSchema("");
    }
  };

  const refreshSources = async () => {
    try {
      const res = await bridge.rpc<{ sources: ConnectedDataSourceDto[]; denied?: boolean; message?: string }>(
        "listConnectedSources",
      );
      if (res.denied) {
        onToast(
          isZh
            ? "缺少 database.schema 权限，请在插件权限中允许或先信任当前项目"
            : res.message || "Missing database.schema permission or project not trusted",
        );
        return;
      }
      setSources(res.sources);
      const nextSid = res.sources[0]?.sourceId ?? "";
      setSelectedSourceId(nextSid);
      if (nextSid) {
        await loadSchemas(nextSid);
      } else {
        onToast(isZh ? "未检测到已连接的 Database 数据源" : "No connected data source in Database tool window");
      }
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const syncLiveSchemas = async () => {
    setSyncingDb(true);
    try {
      const res = await bridge.rpc<{
        syncedCount: number;
        sourcesScanned: number;
        truncated: boolean;
        snapshot: ProjectSnapshot;
      }>("syncLiveSchemas", {
        sourceId: selectedSourceId || undefined,
        schema: selectedSchema || undefined,
      });
      onSnapshotChange(res.snapshot);
      if (res.snapshot.tables.length > 0) {
        const liveFirst = res.snapshot.tables.find((t) => t.source.startsWith("live-db:")) ?? res.snapshot.tables[0];
        setSelectedTable(liveFirst.name);
        if (liveFirst.dialect) setDialect(liveFirst.dialect);
      }
      onToast(
        isZh
          ? `已同步 ${res.syncedCount} 张实时表结构${res.truncated ? "（已达上限）" : ""}`
          : `Synced ${res.syncedCount} live table(s)${res.truncated ? " (truncated)" : ""}`,
      );
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    } finally {
      setSyncingDb(false);
    }
  };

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

  const runBatchCrud = async (tableNames?: string[]) => {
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
        ...(tableNames && tableNames.length > 0 ? { tableNames } : {}),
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

  const selectedTableObj = snapshot.tables.find((t) => t.name === selectedTable);

  const openTableData = async (tbl: DdlTableDto | undefined) => {
    if (!tbl) return;
    try {
      await bridge.rpc(
        "openDbTableData",
        resolveTableDataTarget(tbl, selectedSourceId, selectedSchema),
      );
      onToast(isZh ? `已打开表 ${tbl.name} 数据视图` : `Opened table data for ${tbl.name}`);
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
          <div className="mb-db-bar">
            <select
              className="mb-select"
              value={selectedSourceId}
              onChange={(e) => {
                const sid = e.target.value;
                setSelectedSourceId(sid);
                void loadSchemas(sid);
              }}
            >
              <option value="">{isZh ? "(全部已连接数据源)" : "(All connected sources)"}</option>
              {sources.map((s) => (
                <option key={s.sourceId} value={s.sourceId}>
                  {s.name} ({s.driver}{s.database ? ` / ${s.database}` : ""})
                </option>
              ))}
            </select>
            {schemas.length > 0 && (
              <select className="mb-select" value={selectedSchema} onChange={(e) => setSelectedSchema(e.target.value)}>
                <option value="">{isZh ? "(全部非系统 Schema)" : "(All user schemas)"}</option>
                {schemas.map((sc) => (
                  <option key={sc} value={sc}>{sc}</option>
                ))}
              </select>
            )}
            <button className="mb-btn" onClick={refreshSources}>
              {isZh ? "刷新数据源" : "Refresh Sources"}
            </button>
            <button className="mb-btn primary" onClick={syncLiveSchemas} disabled={syncingDb}>
              {syncingDb
                ? (isZh ? "同步中..." : "Syncing...")
                : (isZh ? "同步实时表结构" : "Sync Live DB Tables")}
            </button>
          </div>
          <div className="mb-row">
            <select className="mb-select" value={selectedTable} onChange={(e) => setSelectedTable(e.target.value)}>
              <option value="">{isZh ? "(使用下方 DDL)" : "(Use DDL below)"}</option>
              {snapshot.tables.map((t) => (
                <option key={t.name} value={t.name}>{t.name} [{t.source}]</option>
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
          <textarea
            className={`mb-textarea ${dragActive ? "drag-active" : ""}`}
            value={ddlInput}
            onChange={(e) => setDdlInput(e.target.value)}
            placeholder={isZh ? "粘贴或拖入 .sql DDL 文件..." : "Paste or drop .sql DDL files here..."}
          />
          {dragActive && (
            <div className="mb-pill">
              {isZh ? "释放鼠标以导入 .sql DDL 文件" : "Drop .sql file to import DDL"}
            </div>
          )}
          <div className="mb-row">
            <button className="mb-btn" onClick={importDdl}>{isZh ? "导入 DDL 到表列表" : "Import DDL"}</button>
            <button className="mb-btn primary" onClick={runCrud}>{isZh ? "生成单表 CRUD" : "Generate CRUD"}</button>
            {selectedDbTables.length > 1 && (
              <button className="mb-btn" onClick={() => runBatchCrud(selectedDbTables)}>
                {isZh
                  ? `生成已选 (${selectedDbTables.length} 张表)`
                  : `Generate Selected (${selectedDbTables.length})`}
              </button>
            )}
            {(selectedTableObj?.sourceId || selectedTableObj?.source.startsWith("live-db:")) && (
              <button className="mb-btn" onClick={() => openTableData(selectedTableObj)}>
                {isZh ? "查看表数据" : "Open Table Data"}
              </button>
            )}
            <button className="mb-btn" onClick={() => runBatchCrud()}>{isZh ? "批量生成全部表 CRUD" : "Batch All Tables"}</button>
            <button className="mb-btn" onClick={() => exportDocs("markdown")}>Markdown</button>
            <button className="mb-btn" onClick={() => exportDocs("mbg")}>generatorConfig.xml</button>
            {artifacts.length > 0 && (
              <button className="mb-btn" onClick={writeAll}>{isZh ? "写入项目文件" : "Write Files to Project"}</button>
            )}
          </div>
          {selectedDbTables.length > 1 && (
            <div className="mb-pill">
              {isZh ? `已选表 (${selectedDbTables.length}): ` : `Selected DB tables (${selectedDbTables.length}): `}
              {selectedDbTables.join(", ")}
            </div>
          )}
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
          <div className="mb-field-label">
            {isZh ? "实体类 ↔ 数据库表 双向对比同步" : "Live DB ↔ Entity Bidirectional Sync"}
          </div>
          <div className="mb-row">
            <button
              className="mb-btn"
              onClick={async () => {
                const targetEntity = entityName || snapshot.entities[0]?.fqn || "";
                if (!targetEntity) {
                  onToast(isZh ? "未找到可对比的实体类" : "No entity class found");
                  return;
                }
                try {
                  const res = await bridge.rpc<NonNullable<typeof entitySyncDiff>>("syncEntityWithDb", {
                    entityName: targetEntity,
                    tableName: selectedTable || undefined,
                    dialect,
                  });
                  setEntitySyncDiff(res);
                } catch (e) {
                  onToast(e instanceof Error ? e.message : String(e));
                }
              }}
            >
              {isZh ? "对比 Entity ↔ DB 表" : "Compare Entity ↔ DB"}
            </button>
            {entitySyncDiff?.entityPath && entitySyncDiff.mergedEntity && (
              <button
                className="mb-btn"
                onClick={async () => {
                  try {
                    await bridge.rpc("syncEntityWithDb", {
                      entityName: entityName || entitySyncDiff.entityName,
                      tableName: entitySyncDiff.tableName,
                      dialect,
                      openDiff: true,
                    });
                  } catch (e) {
                    onToast(e instanceof Error ? e.message : String(e));
                  }
                }}
              >
                {isZh ? "预览 Entity Diff" : "Preview Entity Diff"}
              </button>
            )}
            {entitySyncDiff?.mergedEntity && (
              <button
                className="mb-btn"
                onClick={() => copyOut(entitySyncDiff.mergedEntity)}
              >
                {isZh ? "复制合并后 Entity" : "Copy Merged Entity"}
              </button>
            )}
          </div>
          {entitySyncDiff && (
            <div className="mb-card" style={{ padding: 8, marginTop: 6 }}>
              <div className="mb-pill">
                {entitySyncDiff.entityName} ↔ {entitySyncDiff.tableName} ({entitySyncDiff.tableSource})
              </div>
              <div className="mb-row" style={{ marginTop: 6 }}>
                <span>
                  {isZh ? "DB 有但 Entity 缺失: " : "Missing in Entity: "}
                  <strong>{entitySyncDiff.missingInEntity.length > 0 ? entitySyncDiff.missingInEntity.join(", ") : (isZh ? "无" : "None")}</strong>
                </span>
                <span>
                  {isZh ? "Entity 有但 DB 缺失: " : "Missing in DB: "}
                  <strong>{entitySyncDiff.missingInDb.length > 0 ? entitySyncDiff.missingInDb.join(", ") : (isZh ? "无" : "None")}</strong>
                </span>
              </div>
              {entitySyncDiff.alterDdl && (
                <pre className="mb-code">{entitySyncDiff.alterDdl}</pre>
              )}
            </div>
          )}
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
