import { describe, expect, it } from "vitest";
import { BridgeClient } from "../bridge";
import { getStrings, isZhLocale } from "../i18n";
import { DEMO_SNAPSHOT } from "../types";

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
  });
});
