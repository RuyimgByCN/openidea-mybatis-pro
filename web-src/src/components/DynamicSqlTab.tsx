import { useState } from "react";
import { bridge } from "../bridge";
import type { ProjectSnapshot } from "../types";

export function DynamicSqlTab({
  snapshot,
  isZh,
  onToast,
}: {
  snapshot: ProjectSnapshot;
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
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  return (
    <div className="mb-card">
      <div className="mb-row">
        <select className="mb-select" value={namespace} onChange={(e) => setNamespace(e.target.value)}>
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
