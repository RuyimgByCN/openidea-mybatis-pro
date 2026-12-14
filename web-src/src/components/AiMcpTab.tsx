import { useState } from "react";
import { bridge } from "../bridge";
import type { ProjectSnapshot } from "../types";

export function AiMcpTab({
  snapshot,
  isZh,
  onToast,
}: {
  snapshot: ProjectSnapshot;
  isZh: boolean;
  onToast: (msg: string) => void;
}) {
  const [tableName, setTableName] = useState(snapshot.tables[0]?.name ?? "");
  const [promptId, setPromptId] = useState(snapshot.aiPrompts[0]?.id ?? "crud-prompt");
  const [rendered, setRendered] = useState("");
  const [exportedPath, setExportedPath] = useState("");

  const exportSkill = async (client: "codex" | "claude" | "cursor", write: boolean) => {
    try {
      const res = await bridge.rpc<{ path: string; content: string }>("exportAiSkill", {
        client,
        write,
      });
      setExportedPath(res.path);
      setRendered(res.content);
      onToast(write ? `${isZh ? "已写入" : "Exported"} ${res.path}` : res.path);
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const renderPrompt = async () => {
    try {
      const res = await bridge.rpc<{ rendered: string }>("renderAiPrompt", {
        templateId: promptId,
        tableName,
      });
      setRendered(res.rendered);
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  return (
    <>
      <div className="mb-card">
        <strong>{isZh ? "已注册的 OpenIDEA MCP 工具" : "Registered OpenIDEA MCP Tools"}</strong>
        <div style={{ color: "var(--mb-fg-muted)" }}>
          <code>ruyimg_mybatis_pro__get_mybatis_context</code> ·{" "}
          <code>ruyimg_mybatis_pro__validate_mybatis_mapper</code> ·{" "}
          <code>ruyimg_mybatis_pro__run_mybatis_sql</code> ·{" "}
          <code>ruyimg_mybatis_pro__generate_mybatis_code</code> ·{" "}
          <code>ruyimg_mybatis_pro__convert_mybatis_log</code>
        </div>
        {snapshot.mcpStdioCommand && (
          <pre className="mb-code">{JSON.stringify({ mcpServers: { openidea: { command: snapshot.mcpStdioCommand[0], args: snapshot.mcpStdioCommand.slice(1) } } }, null, 2)}</pre>
        )}
      </div>

      <div className="mb-card">
        <strong>{isZh ? "一键导出项目级 AI Skill / Rules" : "One-Click Export AI Skill / Rules"}</strong>
        <div className="mb-row">
          <button className="mb-btn primary" onClick={() => exportSkill("codex", true)}>Codex (.agents/skills)</button>
          <button className="mb-btn" onClick={() => exportSkill("claude", true)}>Claude Code (.claude/skills)</button>
          <button className="mb-btn" onClick={() => exportSkill("cursor", true)}>Cursor (.cursor/rules)</button>
        </div>
        {exportedPath && <div style={{ color: "var(--mb-fg-muted)" }}><code>{exportedPath}</code></div>}
      </div>

      <div className="mb-card">
        <strong>{isZh ? "上下文 AI Prompt 生成器 ({{tableName}} / {{tableColumns}})" : "Context AI Prompt Builder"}</strong>
        <div className="mb-row">
          <select className="mb-select" value={tableName} onChange={(e) => setTableName(e.target.value)}>
            {snapshot.tables.map((t) => (
              <option key={t.name} value={t.name}>{t.name}</option>
            ))}
          </select>
          <select className="mb-select" value={promptId} onChange={(e) => setPromptId(e.target.value)}>
            {snapshot.aiPrompts.map((p) => (
              <option key={p.id} value={p.id}>{p.name}</option>
            ))}
          </select>
          <button className="mb-btn primary" onClick={renderPrompt}>
            {isZh ? "渲染 Prompt" : "Render Prompt"}
          </button>
          {rendered && (
            <>
              <button
                className="mb-btn"
                onClick={() => bridge.rpc("copyText", { text: rendered }).then(() => onToast("Copied Prompt"))}
              >
                {isZh ? "复制 Prompt" : "Copy"}
              </button>
              <button
                className="mb-btn primary"
                onClick={() =>
                  bridge
                    .rpc<{ started?: boolean; copiedFallback?: boolean }>("startAgentTask", { prompt: rendered })
                    .then((res) => {
                      if (res.started) {
                        onToast(isZh ? "已创建 Agent 草稿任务" : "Created Agent task");
                      } else {
                        onToast(isZh ? "Agent 权限未开启，已复制 Prompt 到剪贴板" : "Agent unavailable; prompt copied to clipboard");
                      }
                    })
                    .catch((e) => onToast(e instanceof Error ? e.message : String(e)))
                }
              >
                {isZh ? "发送到 Agent" : "Send to Agent"}
              </button>
            </>
          )}
        </div>
        {rendered && <pre className="mb-code">{rendered}</pre>}
      </div>
    </>
  );
}
