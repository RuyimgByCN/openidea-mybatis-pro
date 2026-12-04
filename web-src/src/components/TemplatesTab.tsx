import { useState } from "react";
import { bridge } from "../bridge";
import type { ProjectSnapshot, TemplateDto } from "../types";

export function TemplatesTab({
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
  const all: TemplateDto[] = [...snapshot.templates, ...snapshot.aiPrompts];
  const [selectedId, setSelectedId] = useState(all[0]?.id ?? "custom-1");
  const [name, setName] = useState(all[0]?.name ?? "Custom Template");
  const [kind, setKind] = useState(all[0]?.kind ?? "codegen");
  const [body, setBody] = useState(all[0]?.body ?? "");

  const pickTemplate = (t: TemplateDto) => {
    setSelectedId(t.id);
    setName(t.name);
    setKind(t.kind);
    setBody(t.body);
  };

  const save = async () => {
    try {
      await bridge.rpc("saveTemplate", { id: selectedId, name, kind, body });
      onToast(isZh ? "模板已保存" : "Template saved");
      onRefresh();
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  return (
    <div className="mb-card">
      <div className="mb-row">
        {all.map((t) => (
          <button key={t.id} className={`mb-btn ${selectedId === t.id ? "primary" : ""}`} onClick={() => pickTemplate(t)}>
            {t.name} ({t.kind})
          </button>
        ))}
      </div>
      <div className="mb-row">
        <input className="mb-input" value={selectedId} onChange={(e) => setSelectedId(e.target.value)} placeholder="id" />
        <input className="mb-input" value={name} onChange={(e) => setName(e.target.value)} placeholder="name" />
        <select className="mb-select" value={kind} onChange={(e) => setKind(e.target.value)}>
          <option value="codegen">codegen</option>
          <option value="prompt">prompt</option>
        </select>
        <button className="mb-btn primary" onClick={save}>{isZh ? "保存模板" : "Save"}</button>
      </div>
      <textarea className="mb-textarea" style={{ minHeight: 160 }} value={body} onChange={(e) => setBody(e.target.value)} />
    </div>
  );
}
