import { useEffect, useState } from "react";
import { bridge } from "../bridge";
import type { ParsedSqlLogDto, ProjectSnapshot, QueryResultDto } from "../types";
import { QueryResultTable } from "./QueryResultTable";

export function SqlLogTab({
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
  const [rawLog, setRawLog] = useState(
    "==>  Preparing: SELECT id, user_name, status FROM sys_user WHERE status = ? AND id > ?\n==> Parameters: ACTIVE(String), 10(Long)\n<==      Total: 3",
  );
  const [entries, setEntries] = useState<ParsedSqlLogDto[]>([]);
  const [summaryText, setSummaryText] = useState("");
  const [ignoredTables, setIgnoredTables] = useState("");
  const [dialect, setDialect] = useState(snapshot.defaultDialect || "mysql");
  const [sourceId, setSourceId] = useState(snapshot.connectedSources?.[0]?.sourceId ?? "");
  const [rowResults, setRowResults] = useState<Record<number, QueryResultDto>>({});
  const [rowErrors, setRowErrors] = useState<Record<number, string>>({});
  const [runningIdx, setRunningIdx] = useState<number | null>(null);

  useEffect(() => {
    if (!sourceId && snapshot.connectedSources?.length) {
      setSourceId(snapshot.connectedSources[0].sourceId);
    }
  }, [snapshot.connectedSources, sourceId]);

  useEffect(() => {
    if (!pendingPayload) return;
    const rawFromPayload =
      typeof pendingPayload.rawLog === "string"
        ? pendingPayload.rawLog
        : typeof pendingPayload.raw === "string"
          ? pendingPayload.raw
          : "";
    if (rawFromPayload) {
      setRawLog(rawFromPayload);
    }
    if (Array.isArray(pendingPayload.entries) && pendingPayload.entries.length > 0) {
      setEntries(pendingPayload.entries as ParsedSqlLogDto[]);
      setSummaryText(isZh ? `控制台链接还原 ${pendingPayload.entries.length}` : `Restored ${pendingPayload.entries.length}`);
    }
  }, [pendingPayload, isZh]);

  const runLogSql = async (idx: number, sql: string, explain = false) => {
    setRunningIdx(idx);
    setRowErrors((prev) => {
      const next = { ...prev };
      delete next[idx];
      return next;
    });
    try {
      const res = await bridge.rpc<QueryResultDto>("executeSql", {
        sourceId: sourceId || undefined,
        sql,
        maxRows: 100,
        explain,
      });
      setRowResults((prev) => ({ ...prev, [idx]: res }));
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setRowErrors((prev) => ({ ...prev, [idx]: msg }));
    } finally {
      setRunningIdx((cur) => (cur === idx ? null : cur));
    }
  };

  const sendAllToOutput = async () => {
    if (entries.length === 0) return;
    try {
      await bridge.rpc("sendToOutput", {
        channel: "MyBatis SQL Log",
        text: entries.map((e, idx) => `-- #${idx + 1}\n${e.formattedSql};`).join("\n\n"),
        clear: true,
      });
      onToast(isZh ? "已输出到 MyBatis SQL Log 面板" : "Sent to Output Tab");
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const formatSummary = (s?: { total: number; selectCount: number; insertCount: number; updateCount: number; deleteCount: number }) => {
    if (!s || s.total === 0) return "";
    return `Total ${s.total} (SEL ${s.selectCount} / INS ${s.insertCount} / UPD ${s.updateCount} / DEL ${s.deleteCount})`;
  };

  const convert = async (text = rawLog) => {
    try {
      const res = await bridge.rpc<{
        entries: ParsedSqlLogDto[];
        summary?: { total: number; selectCount: number; insertCount: number; updateCount: number; deleteCount: number };
      }>("convertSqlLog", {
        log: text,
        dialect,
        ignoredTables,
      });
      setEntries(res.entries);
      setSummaryText(formatSummary(res.summary));
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const readClipboard = async () => {
    try {
      const res = await bridge.rpc<{
        raw: string;
        entries: ParsedSqlLogDto[];
        summary?: { total: number; selectCount: number; insertCount: number; updateCount: number; deleteCount: number };
      }>("readClipboardLog", {
        dialect,
        ignoredTables,
      });
      setRawLog(res.raw);
      setEntries(res.entries);
      setSummaryText(formatSummary(res.summary));
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const pollAgent = async () => {
    try {
      const res = await bridge.rpc<{ entries: Array<{ preparing: string; parameters: string; executableSql: string; totalRows?: number }> }>(
        "pollAgentLogs",
      );
      if (res.entries.length === 0) {
        onToast(isZh ? "未发现运行中的 MyBatis 探针或暂无 SQL 日志" : "No live SQL logs captured from local agent");
        return;
      }
      setEntries(
        res.entries.map((e) => ({
          preparing: e.preparing,
          rawParameters: e.parameters,
          parsedParams: [],
          executableSql: e.executableSql,
          formattedSql: e.executableSql,
          totalRows: e.totalRows ?? null,
        })),
      );
      setSummaryText(`Live ${res.entries.length}`);
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const pullLiveConsole = async () => {
    try {
      const res = await bridge.rpc<{ entries: ParsedSqlLogDto[]; runCount?: number }>(
        "getLiveConsoleLogs",
        { dialect, ignoredTables },
      );
      if (res.entries.length === 0) {
        onToast(
          isZh
            ? "运行控制台暂无已捕获的 MyBatis SQL 日志"
            : "No MyBatis SQL logs captured from Run/Debug console yet",
        );
        return;
      }
      setEntries(res.entries);
      setRawLog(
        res.entries
          .map((e) => `==>  Preparing: ${e.preparing}\n==> Parameters: ${e.rawParameters}`)
          .join("\n\n"),
      );
      setSummaryText(isZh ? `控制台实时 ${res.entries.length}` : `Console ${res.entries.length}`);
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const openInConsole = async (sql: string) => {
    try {
      await bridge.rpc("openInDbConsole", {
        sourceId: sourceId || undefined,
        sql,
      });
      onToast(isZh ? "已在 Query Console 打开" : "Opened in Query Console");
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  return (
    <div className="mb-card">
      <div className="mb-row">
        <select className="mb-select" value={dialect} onChange={(e) => setDialect(e.target.value)}>
          <option value="mysql">MySQL</option>
          <option value="postgresql">PostgreSQL</option>
          <option value="oracle">Oracle</option>
          <option value="sqlserver">SQL Server</option>
        </select>
        <input
          className="mb-input"
          style={{ flex: 1 }}
          value={ignoredTables}
          onChange={(e) => setIgnoredTables(e.target.value)}
          placeholder={isZh ? "忽略表名(逗号分隔, 如 sys_log)" : "Ignore tables (comma-separated)"}
        />
        <button className="mb-btn primary" onClick={() => convert()}>
          {isZh ? "还原可执行 SQL" : "Restore SQL"}
        </button>
        <button className="mb-btn" onClick={readClipboard}>
          {isZh ? "从剪贴板导入" : "From Clipboard"}
        </button>
        <button className="mb-btn" onClick={pollAgent}>
          {isZh ? "读取实时探针 SQL" : "Live Agent Capture"}
        </button>
        <button className="mb-btn" onClick={pullLiveConsole}>
          {isZh ? "控制台实时日志" : "Live Console SQL"}
        </button>
        <button className="mb-btn" onClick={() => bridge.rpc("syncDatasource")}>
          {isZh ? "同步数据源" : "Sync Datasource"}
        </button>
        {(snapshot.connectedSources?.length ?? 0) > 0 && (
          <select className="mb-select" value={sourceId} onChange={(e) => setSourceId(e.target.value)}>
            <option value="">{isZh ? "(默认数据源)" : "(Default source)"}</option>
            {snapshot.connectedSources.map((s) => (
              <option key={s.sourceId} value={s.sourceId}>{s.name} ({s.driver})</option>
            ))}
          </select>
        )}
        {entries.length > 0 && (
          <>
            <button
              className="mb-btn"
              onClick={() =>
                bridge
                  .rpc("copyText", { text: entries.map((e) => `${e.formattedSql};`).join("\n\n") })
                  .then(() => onToast(isZh ? "已复制全部 SQL" : "Copied All SQL"))
              }
            >
              {isZh ? "复制全部" : "Copy All"}
            </button>
            <button className="mb-btn" onClick={sendAllToOutput}>
              {isZh ? "输出到 Output 面板" : "Output Tab"}
            </button>
          </>
        )}
      </div>
      {summaryText && <div className="mb-pill">{summaryText}</div>}
      <textarea className="mb-textarea" value={rawLog} onChange={(e) => setRawLog(e.target.value)} />
      {entries.map((e, i) => (
        <div key={i} className="mb-card" style={{ padding: 8 }}>
          <div className="mb-row" style={{ justifyContent: "space-between" }}>
            <span className="mb-pill">
              #{i + 1} {e.totalRows !== null && e.totalRows !== undefined ? `Total: ${e.totalRows}` : ""}
            </span>
            <div className="mb-row">
              <button
                className="mb-btn primary"
                disabled={runningIdx === i}
                onClick={() => runLogSql(i, e.executableSql, false)}
              >
                {runningIdx === i ? (isZh ? "执行中..." : "Running...") : (isZh ? "执行 SQL" : "Run on DB")}
              </button>
              <button
                className="mb-btn"
                disabled={runningIdx === i}
                onClick={() => runLogSql(i, e.executableSql, true)}
              >
                EXPLAIN
              </button>
              <button
                className="mb-btn"
                onClick={() => openInConsole(e.formattedSql)}
              >
                {isZh ? "在查询控制台打开" : "Open in Console"}
              </button>
              <button
                className="mb-btn"
                onClick={() => bridge.rpc("copyText", { text: e.formattedSql }).then(() => onToast("Copied SQL"))}
              >
                {isZh ? "复制 SQL" : "Copy SQL"}
              </button>
            </div>
          </div>
          <pre className="mb-code">{e.formattedSql}</pre>
          {rowErrors[i] && <div className="mb-error-box">{rowErrors[i]}</div>}
          {rowResults[i] && <QueryResultTable result={rowResults[i]} isZh={isZh} onToast={onToast} />}
        </div>
      ))}
    </div>
  );
}
