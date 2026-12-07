import { bridge } from "../bridge";
import type { QueryResultDto } from "../types";

export function QueryResultTable({
  result,
  isZh,
  onToast,
}: {
  result: QueryResultDto;
  isZh: boolean;
  onToast: (msg: string) => void;
}) {
  const copyJson = async () => {
    try {
      await bridge.rpc("copyText", { text: JSON.stringify(result, null, 2) });
      onToast(isZh ? "已复制查询结果 JSON" : "Copied result JSON");
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  return (
    <div className="mb-card" style={{ padding: 8 }}>
      <div className="mb-row" style={{ justifyContent: "space-between" }}>
        <div className="mb-row">
          <span className="mb-pill">
            {result.columns.length > 0
              ? `${result.rows.length}${result.hasMore ? "+" : ""} ${isZh ? "行" : "rows"}`
              : `${result.affected ?? 0} ${isZh ? "受影响" : "affected"}`}
          </span>
          <span className="mb-pill">{result.elapsedMs} ms</span>
          {result.hasMore && (
            <span className="mb-sev-warning">
              {isZh ? "(已达行数上限，结果已截断)" : "(truncated at maxRows)"}
            </span>
          )}
        </div>
        <button className="mb-btn" onClick={copyJson}>
          {isZh ? "复制 JSON" : "Copy JSON"}
        </button>
      </div>

      {result.columns.length > 0 && (
        <div className="mb-table-wrap">
          <table className="mb-table">
            <thead>
              <tr>
                {result.columns.map((col, idx) => (
                  <th key={`${col.name}-${idx}`} title={col.typeName || undefined}>
                    {col.name}
                    {col.typeName ? <span className="mb-col-type"> ({col.typeName})</span> : null}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {result.rows.map((row, rIdx) => (
                <tr key={rIdx}>
                  {result.columns.map((_, cIdx) => {
                    const cell = row[cIdx];
                    return cell === null || cell === undefined ? (
                      <td key={cIdx}><span className="mb-null">NULL</span></td>
                    ) : (
                      <td key={cIdx}>{cell}</td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}
