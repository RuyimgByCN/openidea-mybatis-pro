import { useEffect, useState, type KeyboardEvent } from "react";
import { bridge } from "../bridge";
import type { ConnectedDataSourceDto, ParsedSqlLogDto, ProjectSnapshot, QueryResultDto } from "../types";
import { formatDataSourceLabel } from "./DynamicSqlTab";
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
  const [sources, setSources] = useState<ConnectedDataSourceDto[]>(snapshot.connectedSources ?? []);
  const [sourceId, setSourceId] = useState(snapshot.connectedSources?.[0]?.sourceId ?? "");
  const [rowResults, setRowResults] = useState<Record<number, QueryResultDto>>({});
  const [rowSourceLabels, setRowSourceLabels] = useState<Record<number, string>>({});
  const [rowErrors, setRowErrors] = useState<Record<number, string>>({});
  const [runningIdx, setRunningIdx] = useState<number | null>(null);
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

  // Load the database (schema) list for the selected source, so a source without a default
  // database can still run restored SQL by picking the target database explicitly.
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
      setRowResults({});
      setRowErrors({});
      setRunningIdx(null);
      setSummaryText(isZh ? `控制台链接还原 ${pendingPayload.entries.length}` : `Restored ${pendingPayload.entries.length}`);
    }
  }, [pendingPayload, isZh]);

  const clearRowState = () => {
    setRowResults({});
    setRowSourceLabels({});
    setRowErrors({});
    setRunningIdx(null);
  };

  const selectedSource = sources.find((s) => s.sourceId === sourceId);
  const selectedSourceMissingDb = Boolean(selectedSource && !selectedSource.database?.trim());
  const noSources = sources.length === 0;

  const runLogSql = async (idx: number, sql: string, explain = false) => {
    setRunningIdx(idx);
    setRowErrors((prev) => {
      const next = { ...prev };
      delete next[idx];
      return next;
    });
    try {
      const res = await bridge.rpc<
        QueryResultDto & { sourceId?: string; openedInConsole?: boolean; schema?: string }
      >("executeSql", {
        sourceId: sourceId || undefined,
        schema: selectedSchema || undefined,
        sql,
        maxRows: 100,
        explain,
      });
      if (res.openedInConsole) {
        onToast(
          isZh
            ? `该数据库尚无活动连接，已在查询控制台打开（数据库 ${res.schema ?? ""} 已选），请在控制台点击执行`
            : "No live connection for that database yet — opened in the Query Console with the database preselected, run it there",
        );
        setRunningIdx((cur) => (cur === idx ? null : cur));
        return;
      }
      const usedSource = sources.find((s) => s.sourceId === (res.sourceId || sourceId));
      const label = usedSource ? formatDataSourceLabel(usedSource, isZh) : (res.sourceId ?? "");
      setRowResults((prev) => ({ ...prev, [idx]: res }));
      if (label) {
        setRowSourceLabels((prev) => ({ ...prev, [idx]: label }));
      }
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
      clearRowState();
      setSummaryText(formatSummary(res.summary));
      if (res.entries.length === 0) {
        onToast(
          isZh
            ? '未解析到 SQL：日志需包含 "==> Preparing:" 行（与 "==> Parameters:" 成对出现）'
            : 'Nothing parsed — the log must contain "==> Preparing:" lines (paired with "==> Parameters:")',
        );
      }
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
      clearRowState();
      setSummaryText(formatSummary(res.summary));
      if (res.entries.length === 0) {
        onToast(
          isZh
            ? '未解析到 SQL：剪贴板内容需包含 "==> Preparing:" 行（与 "==> Parameters:" 成对出现）'
            : 'Nothing parsed — clipboard text must contain "==> Preparing:" lines (paired with "==> Parameters:")',
        );
      }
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
      clearRowState();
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

  const onShortcutConvert = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
      e.preventDefault();
      void convert();
    }
  };

  const copyError = (err: string) => {
    bridge
      .rpc("copyText", { text: err })
      .then(() => onToast(isZh ? "已复制错误信息" : "Copied error"))
      .catch((e) => onToast(e instanceof Error ? e.message : String(e)));
  };

  const openInConsole = async (sql: string) => {
    try {
      await bridge.rpc("openInDbConsole", {
        sourceId: sourceId || undefined,
        schema: selectedSchema || undefined,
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
        <button className="mb-btn primary" onClick={() => convert()} title="Cmd/Ctrl + Enter">
          {isZh ? "还原可执行 SQL" : "Restore SQL"}
        </button>
        <button className="mb-btn" onClick={readClipboard}>
          {isZh ? "从剪贴板导入" : "From Clipboard"}
        </button>
        <button className="mb-btn" onClick={pullLiveConsole}>
          {isZh ? "控制台实时日志" : "Live Console SQL"}
        </button>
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
      <div className="mb-row">
        <input
          className="mb-input"
          style={{ flex: "1 1 160px", minWidth: 0 }}
          value={ignoredTables}
          onChange={(e) => setIgnoredTables(e.target.value)}
          placeholder={isZh ? "忽略表名(逗号分隔, 如 sys_log)" : "Ignore tables (comma-separated)"}
        />
        <select
          className="mb-select mb-select-flex"
          style={{ minWidth: 160 }}
          value={sourceId}
          disabled={noSources}
          onChange={(e) => setSourceId(e.target.value)}
        >
          {noSources ? (
            <option value="">{isZh ? "(暂无已连接数据源)" : "(No connected data source)"}</option>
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
          style={{ minWidth: 110 }}
          value={selectedSchema}
          disabled={noSources || dbSchemas.length === 0}
          onChange={(e) => setSelectedSchema(e.target.value)}
          title={
            selectedSource && !selectedSource.database?.trim()
              ? (isZh ? "该数据源未配置默认库，请选择目标数据库后执行" : "No default database configured — pick the target database")
              : (isZh ? "选择执行所在的数据库" : "Database to run against")
          }
        >
          <option value="">{isZh ? "(数据源默认库)" : "(Source default DB)"}</option>
          {dbSchemas.map((db) => (
            <option key={db} value={db}>{db}</option>
          ))}
        </select>
        <button className="mb-btn sm" onClick={() => void refreshSources(false)}>
          {isZh ? "刷新数据源" : "Refresh Sources"}
        </button>
        <button
          className="mb-btn"
          onClick={() =>
            bridge
              .rpc("syncDatasource")
              .then(() => refreshSources(false))
              .catch((e) => onToast(e instanceof Error ? e.message : String(e)))
          }
        >
          {isZh ? "同步数据源" : "Sync Datasource"}
        </button>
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
      {summaryText && <div className="mb-pill" style={{ alignSelf: "flex-start" }}>{summaryText}</div>}
      <textarea
        className="mb-textarea"
        value={rawLog}
        onChange={(e) => setRawLog(e.target.value)}
        onKeyDown={onShortcutConvert}
        placeholder={isZh ? "粘贴 MyBatis Preparing / Parameters 日志 (Cmd/Ctrl+Enter 还原)" : "Paste MyBatis Preparing / Parameters log (Cmd/Ctrl+Enter to restore)"}
      />
      {entries.map((e, i) => (
        <div key={i} className="mb-card" style={{ padding: 8 }}>
          <div className="mb-row" style={{ justifyContent: "space-between" }}>
            <span className="mb-pill">
              #{i + 1} {e.totalRows !== null && e.totalRows !== undefined ? `Total: ${e.totalRows}` : ""}
            </span>
            <div className="mb-row">
              <button
                className="mb-btn primary"
                disabled={runningIdx === i || noSources}
                onClick={() => runLogSql(i, e.executableSql, false)}
              >
                {runningIdx === i ? (isZh ? "执行中..." : "Running...") : (isZh ? "执行 SQL" : "Run on DB")}
              </button>
              <button
                className="mb-btn"
                disabled={runningIdx === i || noSources}
                onClick={() => runLogSql(i, e.executableSql, true)}
              >
                EXPLAIN
              </button>
              <button
                className="mb-btn"
                disabled={noSources}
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
          {rowErrors[i] && (
            <div className="mb-error-box">
              <div className="mb-error-header">
                <span>{isZh ? "执行失败" : "Execution Error"}</span>
                <button className="mb-btn sm" onClick={() => copyError(rowErrors[i])}>
                  {isZh ? "复制错误" : "Copy Error"}
                </button>
              </div>
              <div>{rowErrors[i]}</div>
            </div>
          )}
          {rowResults[i] && (
            <QueryResultTable
              result={rowResults[i]}
              isZh={isZh}
              onToast={onToast}
              sourceLabel={rowSourceLabels[i]}
            />
          )}
        </div>
      ))}
    </div>
  );
}
