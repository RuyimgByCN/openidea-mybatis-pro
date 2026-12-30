import { useState } from "react";
import { bridge } from "../bridge";
import type { ProjectSnapshot } from "../types";

export function MappersTab({
  snapshot,
  isZh,
  onToast,
  onRefresh,
  onEvaluateStatement,
}: {
  snapshot: ProjectSnapshot;
  isZh: boolean;
  onToast: (msg: string) => void;
  onRefresh?: () => void;
  onEvaluateStatement?: (namespace: string, statementId: string) => void;
}) {
  const [filter, setFilter] = useState("");
  const q = filter.trim().toLowerCase();

  const openAt = async (path: string, line: number, character: number) => {
    try {
      await bridge.rpc("openLocation", { path, line, character });
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  const mappers = snapshot.mappers.filter(
    (m) => !q || m.fqn.toLowerCase().includes(q) || m.methods.some((mm) => mm.name.toLowerCase().includes(q)),
  );

  return (
    <>
      <div className="mb-row">
        <input
          className="mb-input"
          style={{ flex: 1 }}
          placeholder={isZh ? "过滤 Mapper、方法名、XML 语句..." : "Filter mappers, methods, XML statements..."}
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
        />
        <span className="mb-pill">{snapshot.mappers.length} Mappers</span>
        <span className="mb-pill">{snapshot.xmlMappers.length} XML</span>
        <span className="mb-pill">{snapshot.issues.length} {isZh ? "问题" : "Issues"}</span>
      </div>

      <div className="mb-card">
        <strong>{isZh ? "Mapper 接口与 XML 映射" : "Mapper Interfaces & XML Statements"}</strong>
        {mappers.length === 0 && (
          <div className="mb-row" style={{ justifyContent: "space-between" }}>
            <span style={{ color: "var(--mb-fg-muted)" }}>
              {isZh ? "未索引到 MyBatis Mapper。" : "No MyBatis Mappers indexed yet."}
            </span>
            {onRefresh && (
              <button className="mb-btn sm" onClick={onRefresh}>
                {isZh ? "刷新索引" : "Refresh"}
              </button>
            )}
          </div>
        )}
        {mappers.map((m) => {
          const xml = snapshot.xmlMappers.find((x) => x.namespace === m.fqn);
          return (
            <div key={m.fqn} className="mb-card" style={{ padding: 8 }}>
              <div className="mb-row" style={{ justifyContent: "space-between" }}>
                <button className="mb-btn" onClick={() => openAt(m.path, m.nameRange.start.line, m.nameRange.start.character)}>
                  {m.simpleName} ({m.framework})
                </button>
                {xml && (
                  <button className="mb-btn" onClick={() => openAt(xml.path, 0, 0)}>
                    {isZh ? "打开 XML" : "Open XML"}
                  </button>
                )}
              </div>
              {m.methods.map((mm) => {
                const st = xml?.statements.find((s) => s.id === mm.name);
                return (
                  <div key={mm.name} className="mb-list-item">
                    <span>
                      <code>{mm.name}({mm.params.map((p) => p.name).join(", ")})</code> → {mm.returnType}
                    </span>
                    <div className="mb-row">
                      <button className="mb-btn" onClick={() => openAt(m.path, mm.nameRange.start.line, mm.nameRange.start.character)}>
                        Java
                      </button>
                      {st && xml && (
                        <>
                          <button className="mb-btn" onClick={() => openAt(xml.path, st.idRange.start.line, st.idRange.start.character)}>
                            XML &lt;{st.kind}&gt;
                          </button>
                          {onEvaluateStatement && (
                            <button
                              className="mb-btn sm"
                              onClick={() => onEvaluateStatement(xml.namespace, st.id)}
                            >
                              {isZh ? "求值 SQL" : "Eval SQL"}
                            </button>
                          )}
                        </>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          );
        })}
      </div>

      <div className="mb-card">
        <strong>{isZh ? "静态检查问题" : "Static Inspections"} ({snapshot.issues.length})</strong>
        {snapshot.issues.length === 0 && (
          <div style={{ color: "var(--mb-success)" }}>
            {isZh ? "未发现 MyBatis 映射问题。" : "No MyBatis inspection issues detected."}
          </div>
        )}
        {snapshot.issues.map((it, idx) => (
          <div key={`${it.path}:${it.line}:${idx}`} className="mb-list-item">
            <div style={{ minWidth: 0 }}>
              <span className={`mb-sev-${it.severity}`}>[{it.code}]</span> {it.message}
            </div>
            <button className="mb-btn" onClick={() => openAt(it.path, it.range.start.line, it.range.start.character)}>
              L{it.line + 1}
            </button>
          </div>
        ))}
      </div>
    </>
  );
}
