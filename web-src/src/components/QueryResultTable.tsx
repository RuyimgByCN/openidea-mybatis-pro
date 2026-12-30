import { bridge } from "../bridge";
import type { QueryResultDto } from "../types";

function escapeDelimitedCell(raw: string | null | undefined, delimiter: "," | "\t"): string {
  if (raw === null || raw === undefined) return "";
  if (delimiter === ",") {
    if (/[",\r\n]/.test(raw)) {
      return `"${raw.replace(/"/g, '""')}"`;
    }
    return raw;
  }
  return raw.replace(/\t/g, " ").replace(/\r?\n/g, " ");
}

/** Formats a query result set as CSV or TSV for spreadsheet/chat pasting. */
export function formatQueryResultAsDelimited(
  result: QueryResultDto,
  delimiter: "," | "\t",
): string {
  const header = result.columns.map((c) => escapeDelimitedCell(c.name, delimiter)).join(delimiter);
  const lines = result.rows.map((row) =>
    result.columns.map((_, cIdx) => escapeDelimitedCell(row[cIdx], delimiter)).join(delimiter),
  );
  return [header, ...lines].join("\n");
}

export function QueryResultTable({
  result,
  isZh,
  onToast,
  sourceLabel,
}: {
  result: QueryResultDto;
  isZh: boolean;
  onToast: (msg: string) => void;
  sourceLabel?: string | null;
}) {
  const copyAs = async (text: string, labelZh: string, labelEn: string) => {
    try {
      await bridge.rpc("copyText", { text });
      onToast(isZh ? labelZh : labelEn);
    } catch (e) {
      onToast(e instanceof Error ? e.message : String(e));
    }
  };

  return (
    <div className="mb-card" style={{ padding: 8 }}>
      <div className="mb-row" style={{ justifyContent: "space-between" }}>
        <div className="mb-row">
          {sourceLabel && <span className="mb-pill">{sourceLabel}</span>}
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
        <div className="mb-row">
          {result.columns.length > 0 && (
            <>
              <button
                className="mb-btn sm"
                onClick={() =>
                  copyAs(formatQueryResultAsDelimited(result, ","), "已复制 CSV", "Copied CSV")
                }
              >
                {isZh ? "复制 CSV" : "Copy CSV"}
              </button>
              <button
                className="mb-btn sm"
                onClick={() =>
                  copyAs(formatQueryResultAsDelimited(result, "\t"), "已复制 TSV", "Copied TSV")
                }
              >
                {isZh ? "复制 TSV" : "Copy TSV"}
              </button>
            </>
          )}
          <button
            className="mb-btn sm"
            onClick={() =>
              copyAs(JSON.stringify(result, null, 2), "已复制查询结果 JSON", "Copied result JSON")
            }
          >
            {isZh ? "复制 JSON" : "Copy JSON"}
          </button>
        </div>
      </div>

      {result.columns.length > 0 && (
        <div className="mb-table-wrap">
          <table className="mb-table">
            <thead>
              <tr>
                <th className="mb-row-num">#</th>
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
                  <td className="mb-row-num">{rIdx + 1}</td>
                  {result.columns.map((_, cIdx) => {
                    const cell = row[cIdx];
                    return cell === null || cell === undefined ? (
                      <td key={cIdx}><span className="mb-null">NULL</span></td>
                    ) : (
                      <td key={cIdx} title={cell}>{cell}</td>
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
