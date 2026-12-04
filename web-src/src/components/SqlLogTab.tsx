import { useState } from "react";
import { bridge } from "../bridge";
import type { ParsedSqlLogDto, ProjectSnapshot } from "../types";

export function SqlLogTab({
  snapshot,
  isZh,
  onToast,
}: {
  snapshot: ProjectSnapshot;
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
        <button className="mb-btn" onClick={() => bridge.rpc("syncDatasource")}>
          {isZh ? "同步数据源" : "Sync Datasource"}
        </button>
        {entries.length > 0 && (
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
            <button
              className="mb-btn"
              onClick={() => bridge.rpc("copyText", { text: e.formattedSql }).then(() => onToast("Copied SQL"))}
            >
              {isZh ? "复制 SQL" : "Copy SQL"}
            </button>
          </div>
          <pre className="mb-code">{e.formattedSql}</pre>
        </div>
      ))}
    </div>
  );
}
