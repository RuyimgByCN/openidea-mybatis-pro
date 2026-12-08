import { describe, expect, it } from "vitest";
import { BridgeClient } from "../bridge";
import { resolveTableDataTarget } from "../components/CodeGenTab";
import { getStrings, isZhLocale } from "../i18n";
import { DEMO_SNAPSHOT, type DdlTableDto } from "../types";

describe("MyBatisCodeHelperPro WebView", () => {
  it("resolves English and Chinese localization strings", () => {
    expect(isZhLocale("zh-CN")).toBe(true);
    expect(isZhLocale("en")).toBe(false);
    expect(getStrings("zh-CN").tabs.codegen).toBe("代码生成");
    expect(getStrings("en").tabs.codegen).toBe("CodeGen");
  });

  it("handles RPC request/response roundtrip through BridgeClient", async () => {
    let listener: ((raw: string) => void) | null = null;
    const sent: string[] = [];
    const client = new BridgeClient({
      postMessage: (text) => {
        sent.push(text);
        const parsed = JSON.parse(text);
        if (parsed.op === "rpc") {
          listener?.(JSON.stringify({ op: "rpc-result", id: parsed.id, ok: true, data: { ok: 1 } }));
        }
      },
      onMessage: (fn) => {
        listener = fn;
      },
    });
    const res = await client.rpc<{ ok: number }>("getSnapshot");
    expect(res.ok).toBe(1);
    expect(sent.length).toBe(1);
    expect(DEMO_SNAPSHOT.mappers.length).toBe(1);
    expect(DEMO_SNAPSHOT.connectedSources.length).toBe(1);
  });

  it("supports live DB sync and executeSql RPC roundtrips", async () => {
    let listener: ((raw: string) => void) | null = null;
    const methods: string[] = [];
    const client = new BridgeClient({
      postMessage: (text) => {
        const parsed = JSON.parse(text);
        if (parsed.op === "rpc") {
          methods.push(parsed.method);
          const data =
            parsed.method === "executeSql"
              ? {
                  columns: [{ name: "id", typeName: "BIGINT" }],
                  rows: [["1"]],
                  affected: null,
                  hasMore: false,
                  elapsedMs: 2,
                }
              : { syncedCount: 1, sourcesScanned: 1, schemasScanned: 1, truncated: false, snapshot: DEMO_SNAPSHOT };
          listener?.(JSON.stringify({ op: "rpc-result", id: parsed.id, ok: true, data }));
        }
      },
      onMessage: (fn) => {
        listener = fn;
      },
    });
    const syncRes = await client.rpc<{ syncedCount: number }>("syncLiveSchemas", { sourceId: "mysql:demo" });
    expect(syncRes.syncedCount).toBe(1);
    const execRes = await client.rpc<{ rows: Array<Array<string | null>> }>("executeSql", {
      sourceId: "mysql:demo",
      sql: "SELECT 1",
    });
    expect(execRes.rows[0][0]).toBe("1");
    expect(methods).toEqual(["syncLiveSchemas", "executeSql"]);
  });

  it("supports live console logs and openInDbConsole RPC roundtrips", async () => {
    let listener: ((raw: string) => void) | null = null;
    const methods: string[] = [];
    const client = new BridgeClient({
      postMessage: (text) => {
        const parsed = JSON.parse(text);
        if (parsed.op === "rpc") {
          methods.push(parsed.method);
          const data =
            parsed.method === "getLiveConsoleLogs"
              ? {
                  entries: [
                    {
                      preparing: "SELECT 1 FROM sys_user WHERE id = ?",
                      rawParameters: "1(Long)",
                      parsedParams: ["1"],
                      executableSql: "SELECT 1 FROM sys_user WHERE id = 1",
                      formattedSql: "SELECT 1 FROM sys_user WHERE id = 1",
                      totalRows: 1,
                    },
                  ],
                  runCount: 1,
                }
              : { opened: true, sourceId: "mysql:demo" };
          listener?.(JSON.stringify({ op: "rpc-result", id: parsed.id, ok: true, data }));
        }
      },
      onMessage: (fn) => {
        listener = fn;
      },
    });
    const logs = await client.rpc<{ entries: Array<{ executableSql: string }> }>(
      "getLiveConsoleLogs",
      { dialect: "mysql" },
    );
    expect(logs.entries[0].executableSql).toContain("id = 1");
    const opened = await client.rpc<{ opened: boolean }>("openInDbConsole", {
      sourceId: "mysql:demo",
      sql: logs.entries[0].executableSql,
    });
    expect(opened.opened).toBe(true);
    expect(methods).toEqual(["getLiveConsoleLogs", "openInDbConsole"]);
  });

  it("uses table sourceId/catalog/schema instead of leaking dropdown sourceId across connections", () => {
    const tableWithSourceId: DdlTableDto = {
      name: "orders",
      schema: "app",
      sourceId: "src-b",
      catalog: "shop_b",
      dialect: "postgresql",
      comment: "",
      source: "live-db:src-b",
      columns: [],
    };
    expect(resolveTableDataTarget(tableWithSourceId, "src-a", "schema_a")).toEqual({
      sourceId: "src-b",
      catalog: "shop_b",
      schema: "app",
      table: "orders",
    });

    const legacyLiveTable: DdlTableDto = {
      name: "orders",
      schema: null,
      dialect: "postgresql",
      comment: "",
      source: "live-db:src-b",
      columns: [],
    };
    expect(resolveTableDataTarget(legacyLiveTable, "src-a", "schema_a")).toEqual({
      sourceId: "src-b",
      catalog: undefined,
      schema: undefined,
      table: "orders",
    });

    const sameSourceTable: DdlTableDto = {
      name: "users",
      schema: null,
      sourceId: "src-a",
      dialect: "mysql",
      comment: "",
      source: "live-db:src-a",
      columns: [],
    };
    expect(resolveTableDataTarget(sameSourceTable, "src-a", "schema_a")).toEqual({
      sourceId: "src-a",
      catalog: undefined,
      schema: "schema_a",
      table: "users",
    });
  });
});
