import { useEffect, useState, type KeyboardEvent } from "react";
import { bridge } from "../bridge";
import type { ConnectedDataSourceDto, ProjectSnapshot, QueryResultDto, XmlMapperDto } from "../types";
import { QueryResultTable } from "./QueryResultTable";

const OGNL_KEYWORDS = new Set([
  "null", "true", "false", "and", "or", "not", "eq", "neq", "lt", "lte", "gt", "gte", "in", "new", "instanceof",
]);

/** Formats a data source option label including its default database (or a missing-DB indicator). */
export function formatDataSourceLabel(s: ConnectedDataSourceDto, isZh: boolean): string {
  const db = s.database?.trim();
  const dbPart = db ? db : isZh ? "未设默认库" : "no default DB";
  return `${s.name} (${s.driver} · ${dbPart})`;
}

/**
 * Infers a starter JSON parameter object from MyBatis XML placeholders, `<foreach collection>`,
 * and `<if test>` / `<when test>` root identifiers, excluding loop-local `item`/`index` variables.
 */
export function inferParamsTemplate(rawBody: string): Record<string, unknown> {
  const template: Record<string, unknown> = {};
  const loopLocals = new Set<string>();
  const foreachTagRe = /<foreach\b([^>]*)>/gi;
  let tagMatch: RegExpExecArray | null;
  while ((tagMatch = foreachTagRe.exec(rawBody)) !== null) {
    const attrs = tagMatch[1];
    const item = attrs.match(/\bitem\s*=\s*["']([^"']+)["']/i)?.[1]?.trim();
    const index = attrs.match(/\bindex\s*=\s*["']([^"']+)["']/i)?.[1]?.trim();
    const coll = attrs.match(/\bcollection\s*=\s*["']([^"']+)["']/i)?.[1]?.trim();
    if (item) loopLocals.add(item);
    if (index) loopLocals.add(index);
    if (coll) {
      const root = coll.split(/[.\[]/)[0]?.trim();
      if (root && /^[A-Za-z_][A-Za-z0-9_]*$/.test(root) && !OGNL_KEYWORDS.has(root)) {
        template[root] = [1, 2];
      }
    }
  }

  const placeholderRe = /[#$]\{([^}]+)\}/g;
  let phMatch: RegExpExecArray | null;
  while ((phMatch = placeholderRe.exec(rawBody)) !== null) {
    const expr = phMatch[1].split(",")[0]?.trim() ?? "";
    const root = expr.split(/[.\[]/)[0]?.trim() ?? "";
    if (!root || !/^[A-Za-z_][A-Za-z0-9_]*$/.test(root) || loopLocals.has(root) || OGNL_KEYWORDS.has(root)) {
      continue;
    }
    if (!(root in template)) {
      template[root] = "";
    }
  }

  const testAttrRe = /\btest\s*=\s*["']([^"']+)["']/gi;
  let testMatch: RegExpExecArray | null;
  while ((testMatch = testAttrRe.exec(rawBody)) !== null) {
    const cleaned = testMatch[1].replace(/'[^']*'|&quot;[^&]*&quot;|"[^"]*"/g, " ");
    const identRe = /(?<![.@A-Za-z0-9_])([A-Za-z_][A-Za-z0-9_]*)(?!\s*\()/g;
    let idMatch: RegExpExecArray | null;
    while ((idMatch = identRe.exec(cleaned)) !== null) {
      const root = idMatch[1];
      if (loopLocals.has(root) || OGNL_KEYWORDS.has(root) || root in template) continue;
      template[root] = "";
    }
  }

  return template;
}

/**
 * Resolves a valid `(namespace, statementId)` pair against the current `xmlMappers` list,
 * resetting `statementId` whenever the namespace changes or the previous selection vanishes.
 */
export function resolveDynamicSelection(
  xmlMappers: XmlMapperDto[],
  currentNamespace: string,
  currentStatementId: string,
  pending?: { namespace?: string; statementId?: string } | null,
): { namespace: string; statementId: string } {
  const requestedNs = pending?.namespace || currentNamespace;
  const matchedXml = xmlMappers.find((x) => x.namespace === requestedNs) ?? xmlMappers[0];
  if (!matchedXml) {
    return { namespace: pending?.namespace ?? "", statementId: pending?.statementId ?? "" };
  }
  const nsChanged = matchedXml.namespace !== currentNamespace;
  const requestedStmt = pending?.statementId || (nsChanged ? "" : currentStatementId);
  const matchedStmt =
    matchedXml.statements.find((s) => s.id === requestedStmt) ?? matchedXml.statements[0];
  return {
    namespace: matchedXml.namespace,
    statementId: matchedStmt?.id ?? "",
  };
}

export function DynamicSqlTab({
  snapshot,
  pendingPayload,
  isZh,
  onToast,
  onRefresh,
}: {
  snapshot: ProjectSnapshot;
  pendingPayload?: Record<string, unknown> | null;
  isZh: boolean;
  onToast: (msg: string) => void;
  onRefresh?: () => void;
}) {
  const firstXml = snapshot.xmlMappers[0];
  const firstStmt = firstXml?.statements[0];
  const [namespace, setNamespace] = useState(firstXml?.namespace ?? "");
  const [statementId, setStatementId] = useState(firstStmt?.id ?? "");
  const [xmlSnippet, setXmlSnippet] = useState("");
  const [paramsJson, setParamsJson] = useState(() =>
    firstStmt?.rawBody ? JSON.stringify(inferParamsTemplate(firstStmt.rawBody), null, 2) : "{}",
  );
  const [paramsEdited, setParamsEdited] = useState(false);
  const [result, setResult] = useState<{
    parameterizedSql: string;
    executableSql: string;
    lintWarnings: string[];
    activeBranches: string[];
  } | null>(null);
  const [sources, setSources] = useState<ConnectedDataSourceDto[]>(snapshot.connectedSources ?? []);
  const [sourceId, setSourceId] = useState(snapshot.connectedSources?.[0]?.sourceId ?? "");
  const [maxRows, setMaxRows] = useState(100);
  const [running, setRunning] = useState(false);
  const [queryResult, setQueryResult] = useState<QueryResultDto | null>(null);
  const [querySourceLabel, setQuerySourceLabel] = useState<string | null>(null);
  const [queryError, setQueryError] = useState<string | null>(null);
  const [dbSchemas, setDbSchemas] = useState<string[]>([]);
  const [selectedSchema, setSelectedSchema] = useState("");

  useEffect(() => {
    const nextSources = snapshot.connectedSources ?? [];
    setSources(nextSources);
    setSourceId((cur) => {
      if (nextSources.length === 0) return "";
      return nextSources.some((s) => s.sourceId === cur) ? cur : nextSources[0].sourceId;
    });
  }, [snapshot.connectedSources]);

  // Load the database (schema) list whenever the selected source changes, so a source without
  // a default database can still be queried by picking the target database explicitly.
  useEffect(() => {
    setSelectedSchema("");
    if (!sourceId) {
      setDbSchemas([]);
      return;
    }
    let cancelled = false;
    (async () => {
      try {
        const res = await bridge.rpc<{ schemas?: string[] }>("listDbSchemas", { sourceId });
        if (!cancelled) setDbSchemas(res.schemas ?? []);
      } catch {
        if (!cancelled) setDbSchemas([]);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [sourceId]);

  const refreshSources = async (silent = false) => {
    try {
      const listSources = async (): Promise<ConnectedDataSourceDto[]> => {
        const res = await bridge.rpc<{
          sources?: ConnectedDataSourceDto[];
          denied?: boolean;
          message?: string;
        }>("listConnectedSources");
        if (res.denied) {
          if (!silent) {
            onToast(
              isZh
                ? "缺少 database.schema 权限，请在插件权限中允许或先信任当前项目"
                : res.message || "Missing database.schema permission or project not trusted",
            );
          }
          return [];
        }
        return res.sources ?? [];
      };
      let next = await listSources();
      if (next.length === 0) {
        // Nothing connected yet: register the project's spring.datasource as a plugin-owned
        // source and connect it automatically, instead of sending the user to the Database
        // tool window to connect by hand.
        try {
          await bridge.rpc("syncDatasource");
          next = await listSources();
        } catch {
          // spring config may be absent — keep the empty list quietly
        }
      }
      setSources(next);
      setSourceId((cur) => {
        if (next.length === 0) return "";
        return next.some((s) => s.sourceId === cur) ? cur : next[0].sourceId;
      });
      if (!silent) {
        onToast(
          isZh
            ? `检测到 ${next.length} 个已连接数据源`
            : `Found ${next.length} connected data source${next.length === 1 ? "" : "s"}`,
        );
      }
    } catch (e) {
      if (!silent) {
        onToast(e instanceof Error ? e.message : String(e));
      }
    }
  };

  useEffect(() => {
    if (bridge.isHosted && (snapshot.connectedSources?.length ?? 0) === 0) {
      void refreshSources(true);
    }
  }, []);

  const syncDatasource = async () => {
    try {
      await bridge.rpc("syncDatasource");
      await refreshSources();
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  useEffect(() => {
    // Keep any pending selection while xmlMappers has not loaded yet.
    if (snapshot.xmlMappers.length === 0) return;
    const next = resolveDynamicSelection(snapshot.xmlMappers, namespace, statementId);
    if (next.namespace !== namespace) {
      setNamespace(next.namespace);
    }
    if (next.statementId !== statementId) {
      setStatementId(next.statementId);
    }
  }, [snapshot.xmlMappers, namespace, statementId]);

  useEffect(() => {
    if (!pendingPayload) return;
    const pendingNs =
      typeof pendingPayload.namespace === "string" && pendingPayload.namespace
        ? pendingPayload.namespace
        : undefined;
    const pendingStmt =
      typeof pendingPayload.statementId === "string" && pendingPayload.statementId
        ? pendingPayload.statementId
        : undefined;
    const pendingSnippet =
      typeof pendingPayload.xmlSnippet === "string" && pendingPayload.xmlSnippet.trim()
        ? pendingPayload.xmlSnippet
        : undefined;
    if (!pendingNs && !pendingStmt && !pendingSnippet) return;
    if (pendingSnippet) {
      // Gutter click / MCP revealUi carries the statement body — paste it into the snippet box
      // so the panel shows the actual SQL being evaluated, not just the dropdown selection.
      setXmlSnippet(pendingSnippet);
    }
    const next = resolveDynamicSelection(snapshot.xmlMappers, namespace, statementId, {
      namespace: pendingNs,
      statementId: pendingStmt,
    });
    if (next.namespace !== namespace || next.statementId !== statementId) {
      setNamespace(next.namespace);
      setStatementId(next.statementId);
      setParamsEdited(false);
    }
    if (pendingSnippet) {
      setResult(null);
      setQueryResult(null);
      setQueryError(null);
    }
  }, [pendingPayload]);

  const curXml = snapshot.xmlMappers.find((x) => x.namespace === namespace);
  const curStmt = curXml?.statements.find((s) => s.id === statementId);
  const selectedSource = sources.find((s) => s.sourceId === sourceId);
  const selectedSourceMissingDb = Boolean(selectedSource && !selectedSource.database?.trim());
  const noSources = sources.length === 0;

  useEffect(() => {
    if (paramsEdited || xmlSnippet.trim() || !curStmt?.rawBody) return;
    setParamsJson(JSON.stringify(inferParamsTemplate(curStmt.rawBody), null, 2));
  }, [curStmt?.rawBody, namespace, statementId, paramsEdited, xmlSnippet]);

  const runEval = async (overrideParamsJson?: string) => {
    try {
      const params = JSON.parse(overrideParamsJson ?? paramsJson);
      const res = await bridge.rpc<NonNullable<typeof result>>("evaluateDynamicSql", {
        namespace,
        statementId,
        xmlSnippet: xmlSnippet.trim() ? xmlSnippet : undefined,
        params,
      });
      setResult(res);
      setQueryResult(null);
      setQueryError(null);
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const inferParams = (reEvaluate = false) => {
    const source = xmlSnippet.trim() || curStmt?.rawBody || "";
    if (!source.trim()) {
      onToast(isZh ? "当前没有可推断的 XML 语句" : "No XML statement available to infer from");
      return;
    }
    const inferred = inferParamsTemplate(source);
    const nextJson = JSON.stringify(inferred, null, 2);
    setParamsJson(nextJson);
    setParamsEdited(false);
    const count = Object.keys(inferred).length;
    onToast(
      isZh
        ? `已推断 ${count} 个参数占位`
        : `Inferred ${count} parameter placeholder${count === 1 ? "" : "s"}`,
    );
    if (reEvaluate) {
      void runEval(nextJson);
    }
  };

  const onShortcutEval = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
      e.preventDefault();
      void runEval();
    }
  };

  const copyText = async (text: string, labelZh: string, labelEn: string) => {
    if (!text.trim()) return;
    try {
      await bridge.rpc("copyText", { text });
      onToast(isZh ? labelZh : labelEn);
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const runOnDatabase = async (explain = false) => {
    if (!result?.executableSql.trim()) return;
    setRunning(true);
    setQueryError(null);
    try {
      const res = await bridge.rpc<
        QueryResultDto & { executedSql?: string; sourceId?: string; openedInConsole?: boolean; schema?: string }
      >(
        "executeSql",
        {
          sourceId: sourceId || undefined,
          schema: selectedSchema || undefined,
          sql: result.executableSql,
          maxRows,
          explain,
        },
      );
      if (res.openedInConsole) {
        onToast(
          isZh
            ? `该数据库尚无活动连接，已在查询控制台打开（数据库 ${res.schema ?? ""} 已选），请在控制台点击执行`
            : "No live connection for that database yet — opened in the Query Console with the database preselected, run it there",
        );
        setQueryError(null);
        return;
      }
      const usedSource = sources.find((s) => s.sourceId === (res.sourceId || sourceId));
      setQuerySourceLabel(usedSource ? formatDataSourceLabel(usedSource, isZh) : (res.sourceId ?? null));
      setQueryResult(res);
    } catch (e) {
      setQueryError(e instanceof Error ? e.message : String(e));
    } finally {
      setRunning(false);
    }
  };

  const sendToOutput = async (sqlText: string) => {
    if (!sqlText.trim()) return;
    try {
      await bridge.rpc("sendToOutput", {
        channel: "MyBatis SQL Log",
        text: sqlText,
      });
      onToast(isZh ? "已输出到 Output 面板" : "Sent to Output panel");
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const openInConsole = async (sqlText: string) => {
    if (!sqlText.trim()) return;
    try {
      await bridge.rpc("openInDbConsole", {
        sourceId: sourceId || undefined,
        schema: selectedSchema || undefined,
        sql: sqlText,
      });
      onToast(isZh ? "已在 Query Console 打开" : "Opened in Query Console");
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const hasEmptyXmls = snapshot.xmlMappers.length === 0;

  return (
    <div className="mb-card">
      {hasEmptyXmls && !xmlSnippet.trim() && (
        <div className="mb-row" style={{ justifyContent: "space-between" }}>
          <span style={{ color: "var(--mb-fg-muted)" }}>
            {isZh ? "未索引到 XML Mapper，可刷新索引或粘贴片段。" : "No XML Mappers indexed yet. Refresh index or paste a snippet."}
          </span>
          {onRefresh && (
            <button className="mb-btn sm" onClick={onRefresh}>
              {isZh ? "刷新索引" : "Refresh"}
            </button>
          )}
        </div>
      )}

      <div className="mb-row">
        <select
          className="mb-select mb-select-flex"
          value={namespace}
          title={namespace}
          onChange={(e) => {
            const next = resolveDynamicSelection(snapshot.xmlMappers, namespace, statementId, {
              namespace: e.target.value,
            });
            setNamespace(next.namespace);
            setStatementId(next.statementId);
            if (!xmlSnippet.trim()) {
              setParamsEdited(false);
              setResult(null);
              setQueryResult(null);
              setQueryError(null);
            }
          }}
        >
          {snapshot.xmlMappers.map((x) => {
            const shortName = x.namespace.split(".").pop() || x.namespace;
            return (
              <option key={x.namespace} value={x.namespace} title={x.namespace}>
                {shortName}
              </option>
            );
          })}
        </select>
        <select
          className="mb-select mb-select-flex"
          value={statementId}
          title={statementId}
          onChange={(e) => {
            setStatementId(e.target.value);
            if (!xmlSnippet.trim()) {
              setParamsEdited(false);
              setResult(null);
              setQueryResult(null);
              setQueryError(null);
            }
          }}
        >
          {(curXml?.statements ?? []).map((s) => (
            <option key={s.id} value={s.id}>{s.id} ({s.kind})</option>
          ))}
        </select>
        <button className="mb-btn primary" onClick={() => void runEval()} title="Cmd/Ctrl + Enter">
          {isZh ? "求值动态 SQL" : "Evaluate SQL"}
        </button>
      </div>

      <details className="mb-details" open={Boolean(xmlSnippet.trim())}>
        <summary>
          {isZh ? "自定义 XML 片段（可选）" : "Custom XML Snippet (optional)"}
        </summary>
        <textarea
          className="mb-textarea"
          placeholder={isZh ? "直接粘贴任意 MyBatis XML 动态 SQL 片段..." : "Paste standalone MyBatis dynamic XML snippet..."}
          value={xmlSnippet}
          onChange={(e) => setXmlSnippet(e.target.value)}
          onKeyDown={onShortcutEval}
        />
      </details>

      <div className="mb-row" style={{ justifyContent: "space-between" }}>
        <span className="mb-field-label">
          {isZh ? "参数 JSON (Cmd/Ctrl+Enter 求值)" : "Parameters JSON (Cmd/Ctrl+Enter to evaluate)"}
        </span>
        <button className="mb-btn sm" onClick={() => inferParams(false)}>
          {isZh ? "从语句推断参数" : "Infer Params"}
        </button>
      </div>
      <textarea
        className="mb-textarea"
        value={paramsJson}
        onChange={(e) => {
          setParamsEdited(true);
          setParamsJson(e.target.value);
        }}
        onKeyDown={onShortcutEval}
      />

      {result && (
        <div className="mb-card" style={{ padding: 8 }}>
          <div className="mb-row" style={{ justifyContent: "space-between" }}>
            <strong>{isZh ? "可执行 SQL" : "Executable SQL"}</strong>
            <button
              className="mb-btn sm"
              onClick={() => copyText(result.executableSql, "已复制 SQL", "Copied SQL")}
            >
              {isZh ? "复制 SQL" : "Copy SQL"}
            </button>
          </div>
          <pre className="mb-code">{result.executableSql}</pre>

          {result.lintWarnings.length > 0 && (
            <div className="mb-warn-box">
              <ul className="mb-warn-list">
                {result.lintWarnings.map((w, idx) => (
                  <li key={idx}>{w}</li>
                ))}
              </ul>
              {result.lintWarnings.some((w) => w.includes("Foreach collection")) && (
                <div className="mb-row" style={{ marginTop: 6 }}>
                  <button className="mb-btn sm" onClick={() => inferParams(true)}>
                    {isZh ? "推断参数并重新求值" : "Infer Params & Re-evaluate"}
                  </button>
                </div>
              )}
            </div>
          )}

          <div className="mb-db-bar">
            <select
              className="mb-select"
              style={{ flex: "1 1 210px", minWidth: 160 }}
              value={sourceId}
              disabled={noSources}
              onChange={(e) => setSourceId(e.target.value)}
            >
              {noSources ? (
                <option value="">
                  {isZh ? "(暂无已连接数据源)" : "(No connected data source)"}
                </option>
              ) : (
                sources.map((s) => (
                  <option key={s.sourceId} value={s.sourceId}>
                    {formatDataSourceLabel(s, isZh)}
                  </option>
                ))
              )}
            </select>
            <select
              className="mb-select"
              style={{ flex: "0 1 150px", minWidth: 110 }}
              value={selectedSchema}
              disabled={noSources || dbSchemas.length === 0}
              onChange={(e) => setSelectedSchema(e.target.value)}
              title={
                selectedSource && !selectedSource.database?.trim()
                  ? (isZh ? "该数据源未配置默认库，请选择目标数据库后执行" : "No default database configured — pick the target database")
                  : (isZh ? "选择执行所在的数据库" : "Database to run against")
              }
            >
              <option value="">
                {isZh ? "(数据源默认库)" : "(Source default DB)"}
              </option>
              {dbSchemas.map((db) => (
                <option key={db} value={db}>{db}</option>
              ))}
            </select>
            <select className="mb-select" value={maxRows} onChange={(e) => setMaxRows(Number(e.target.value))}>
              <option value={50}>50 {isZh ? "行" : "rows"}</option>
              <option value={100}>100 {isZh ? "行" : "rows"}</option>
              <option value={500}>500 {isZh ? "行" : "rows"}</option>
            </select>
            <button
              className="mb-btn primary"
              onClick={() => runOnDatabase(false)}
              disabled={running || noSources}
            >
              {running
                ? (isZh ? "执行中..." : "Running...")
                : result.lintWarnings.length > 0
                  ? (isZh ? "仍要执行" : "Run Anyway")
                  : (isZh ? "执行 SQL" : "Run on DB")}
            </button>
            <button
              className="mb-btn"
              onClick={() => runOnDatabase(true)}
              disabled={running || noSources}
            >
              EXPLAIN
            </button>
            <button
              className="mb-btn"
              onClick={() => openInConsole(result.executableSql)}
              disabled={noSources}
            >
              {isZh ? "在查询控制台打开" : "Open in Console"}
            </button>
            <button className="mb-btn" onClick={() => sendToOutput(result.executableSql)}>
              {isZh ? "发送到 Output" : "Send to Output"}
            </button>
            <button className="mb-btn sm" onClick={() => void refreshSources(false)}>
              {isZh ? "刷新数据源" : "Refresh Sources"}
            </button>
            {noSources && (
              <button className="mb-btn sm" onClick={syncDatasource}>
                {isZh ? "同步数据源" : "Sync Datasource"}
              </button>
            )}
          </div>
          {noSources && (
            <div className="mb-hint-warn">
              {isZh
                ? "当前没有「已连接」的数据源（IDE 重启后数据源连接会断开）。请在 Database 工具窗口展开任意数据源的库列表完成连接（每次会话一次），再点「刷新数据源」；或让 AI 助手调用一次 list_database_schemas，它会自动建立连接。标准 Spring 项目会尝试从 spring.datasource 自动注册并连接。"
                : "No actively connected data source yet (IDE restarts drop the connections). Expand any data source's schema list in the Database tool window to connect it (once per session), then click Refresh Sources — or have your AI assistant call list_database_schemas once, which connects it automatically. Standard Spring projects are auto-registered from spring.datasource."}
            </div>
          )}
          {selectedSourceMissingDb && !selectedSchema && (
            <div className="mb-hint-warn">
              {isZh
                ? "当前数据源未配置默认库，无库名前缀的表名执行时会报错 [3D000]。"
                : "Selected data source has no default database; unqualified tables may fail with [3D000]."}
            </div>
          )}

          {queryError && (
            <div className="mb-error-box">
              <div className="mb-error-header">
                <span>{isZh ? "执行失败" : "Execution Error"}</span>
                <button
                  className="mb-btn sm"
                  onClick={() => copyText(queryError, "已复制错误信息", "Copied error")}
                >
                  {isZh ? "复制错误" : "Copy Error"}
                </button>
              </div>
              <div>{queryError}</div>
            </div>
          )}
          {queryResult && (
            <QueryResultTable
              result={queryResult}
              isZh={isZh}
              onToast={onToast}
              sourceLabel={querySourceLabel}
            />
          )}

          <details className="mb-details">
            <summary>{isZh ? "预编译 SQL (?)" : "Parameterized SQL (?)"}</summary>
            <pre className="mb-code">{result.parameterizedSql}</pre>
          </details>
          {result.activeBranches.length > 0 && (
            <details className="mb-details">
              <summary>
                {isZh ? "分支求值轨迹" : "OGNL Branches"} ({result.activeBranches.length})
              </summary>
              <pre className="mb-code">{result.activeBranches.join("\n")}</pre>
            </details>
          )}
        </div>
      )}
    </div>
  );
}
