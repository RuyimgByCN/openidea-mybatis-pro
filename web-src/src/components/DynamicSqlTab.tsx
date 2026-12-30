import { useEffect, useState } from "react";
import { bridge } from "../bridge";
import type { ProjectSnapshot, QueryResultDto } from "../types";
import { QueryResultTable } from "./QueryResultTable";

export function DynamicSqlTab({
  snapshot,
  pendingPayload,
  isZh,
  onToast,
}: {
  snapshot: ProjectSnapshot;
  pendingPayload?: Record<string, unknown> | null;
  isZh: boolean;
  onToast: (msg: string) => void;
}) {
  const firstXml = snapshot.xmlMappers[0];
  const [namespace, setNamespace] = useState(firstXml?.namespace ?? "");
  const [statementId, setStatementId] = useState(firstXml?.statements[0]?.id ?? "");
  const [xmlSnippet, setXmlSnippet] = useState("");
  const [paramsJson, setParamsJson] = useState('{\n  "status": "ACTIVE",\n  "ids": [1, 2, 3]\n}');
  const [result, setResult] = useState<{
    parameterizedSql: string;
    executableSql: string;
    lintWarnings: string[];
    activeBranches: string[];
  } | null>(null);
  const [sourceId, setSourceId] = useState(snapshot.connectedSources?.[0]?.sourceId ?? "");
  const [maxRows, setMaxRows] = useState(100);
  const [running, setRunning] = useState(false);
  const [queryResult, setQueryResult] = useState<QueryResultDto | null>(null);
  const [queryError, setQueryError] = useState<string | null>(null);

  useEffect(() => {
    if (!sourceId && snapshot.connectedSources?.length) {
      setSourceId(snapshot.connectedSources[0].sourceId);
    }
  }, [snapshot.connectedSources, sourceId]);

  useEffect(() => {
    if (!pendingPayload) return;
    if (typeof pendingPayload.namespace === "string" && pendingPayload.namespace) {
      setNamespace(pendingPayload.namespace);
    }
    if (typeof pendingPayload.statementId === "string" && pendingPayload.statementId) {
      setStatementId(pendingPayload.statementId);
    }
  }, [pendingPayload]);

  const curXml = snapshot.xmlMappers.find((x) => x.namespace === namespace);

  const runEval = async () => {
    try {
      const params = JSON.parse(paramsJson);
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

  const runOnDatabase = async (explain = false) => {
    if (!result?.executableSql.trim()) return;
    setRunning(true);
    setQueryError(null);
    try {
      const res = await bridge.rpc<QueryResultDto & { executedSql?: string }>("executeSql", {
        sourceId: sourceId || undefined,
        sql: result.executableSql,
        maxRows,
        explain,
      });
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
        sql: sqlText,
      });
      onToast(isZh ? "已在 Query Console 打开" : "Opened in Query Console");
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  return (
    <div className="mb-card">
      <div className="mb-row">
        <select
          className="mb-select"
          value={namespace}
          onChange={(e) => {
            setNamespace(e.target.value);
            // Reset the statement picker: keeping the previous mapper's statement id would
            // send a stale (namespace, statementId) pair and fail evaluation with "not found".
            const nextXml = snapshot.xmlMappers.find((x) => x.namespace === e.target.value);
            setStatementId(nextXml?.statements[0]?.id ?? "");
          }}
        >
          {snapshot.xmlMappers.map((x) => (
            <option key={x.namespace} value={x.namespace}>{x.namespace}</option>
          ))}
        </select>
        <select className="mb-select" value={statementId} onChange={(e) => setStatementId(e.target.value)}>
          {(curXml?.statements ?? []).map((s) => (
            <option key={s.id} value={s.id}>{s.id} ({s.kind})</option>
          ))}
        </select>
        <button className="mb-btn primary" onClick={runEval}>
          {isZh ? "求值动态 SQL" : "Evaluate SQL"}
        </button>
      </div>
      <textarea
        className="mb-textarea"
        placeholder={isZh ? "可选：直接粘贴任意 MyBatis XML 动态 SQL 片段..." : "Optional: paste standalone MyBatis dynamic XML snippet..."}
        value={xmlSnippet}
        onChange={(e) => setXmlSnippet(e.target.value)}
      />
      <textarea className="mb-textarea" value={paramsJson} onChange={(e) => setParamsJson(e.target.value)} />
      {result && (
        <div className="mb-card" style={{ padding: 8 }}>
          <strong>{isZh ? "可执行 SQL" : "Executable SQL"}</strong>
          <pre className="mb-code">{result.executableSql}</pre>
          <div className="mb-db-bar">
            <select className="mb-select" value={sourceId} onChange={(e) => setSourceId(e.target.value)}>
              <option value="">{isZh ? "(默认已连接数据源)" : "(Default connected source)"}</option>
              {(snapshot.connectedSources ?? []).map((s) => (
                <option key={s.sourceId} value={s.sourceId}>
                  {s.name} ({s.driver})
                </option>
              ))}
            </select>
            <select className="mb-select" value={maxRows} onChange={(e) => setMaxRows(Number(e.target.value))}>
              <option value={50}>50 {isZh ? "行" : "rows"}</option>
              <option value={100}>100 {isZh ? "行" : "rows"}</option>
              <option value={500}>500 {isZh ? "行" : "rows"}</option>
            </select>
            <button className="mb-btn primary" onClick={() => runOnDatabase(false)} disabled={running}>
              {running ? (isZh ? "执行中..." : "Running...") : (isZh ? "执行 SQL" : "Run on DB")}
            </button>
            <button className="mb-btn" onClick={() => runOnDatabase(true)} disabled={running}>
              EXPLAIN
            </button>
            <button className="mb-btn" onClick={() => openInConsole(result.executableSql)}>
              {isZh ? "在查询控制台打开" : "Open in Console"}
            </button>
            <button className="mb-btn" onClick={() => sendToOutput(result.executableSql)}>
              {isZh ? "发送到 Output" : "Send to Output"}
            </button>
          </div>
          {queryError && <div className="mb-error-box">{queryError}</div>}
          {queryResult && <QueryResultTable result={queryResult} isZh={isZh} onToast={onToast} />}
          <strong>{isZh ? "预编译 SQL (?)" : "Parameterized SQL (?)"}</strong>
          <pre className="mb-code">{result.parameterizedSql}</pre>
          {result.activeBranches.length > 0 && (
            <div>
              <strong>{isZh ? "分支求值轨迹" : "OGNL Branches"}</strong>
              <pre className="mb-code">{result.activeBranches.join("\n")}</pre>
            </div>
          )}
          {result.lintWarnings.length > 0 && (
            <div className="mb-sev-warning">{result.lintWarnings.join("; ")}</div>
          )}
        </div>
      )}
    </div>
  );
}
