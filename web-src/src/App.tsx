import { useCallback, useEffect, useRef, useState } from "react";
import { applyHostTheme, bridge } from "./bridge";
import { AiMcpTab } from "./components/AiMcpTab";
import { CodeGenTab } from "./components/CodeGenTab";
import { DynamicSqlTab } from "./components/DynamicSqlTab";
import { MappersTab } from "./components/MappersTab";
import { SqlLogTab } from "./components/SqlLogTab";
import { TemplatesTab } from "./components/TemplatesTab";
import { getStrings, isZhLocale } from "./i18n";
import { DEMO_SNAPSHOT, type InitPayload, type ProjectSnapshot, type TabId } from "./types";

function parseTabId(raw: unknown): TabId | null {
  if (
    raw === "mappers" ||
    raw === "codegen" ||
    raw === "sqllog" ||
    raw === "dynamicsql" ||
    raw === "aimcp" ||
    raw === "templates"
  ) {
    return raw;
  }
  return null;
}

const EMPTY_SNAPSHOT: ProjectSnapshot = {
  root: "",
  detectedFrameworks: [],
  connectedSources: [],
  mappers: [],
  xmlMappers: [],
  entities: [],
  tables: [],
  issues: [],
  templates: [],
  aiPrompts: [],
  mcpStdioCommand: null,
  defaultFramework: "auto",
  defaultDialect: "mysql",
};

export default function App() {
  const inTab = Boolean(typeof window !== "undefined" && window.openidea?.tab);
  const [snapshot, setSnapshot] = useState<ProjectSnapshot>(
    bridge.isHosted ? EMPTY_SNAPSHOT : DEMO_SNAPSHOT,
  );
  const [locale, setLocale] = useState("en");
  const [activeTab, setActiveTab] = useState<TabId>("mappers");
  const [pendingPayload, setPendingPayload] = useState<Record<string, unknown> | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const [loading, setLoading] = useState(bridge.isHosted);
  const userSelectedRef = useRef(false);
  const lastTabParamsRef = useRef<string | null>(null);
  const toastTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const showToast = useCallback((msg: string) => {
    if (toastTimerRef.current) {
      clearTimeout(toastTimerRef.current);
    }
    setToast(msg);
    toastTimerRef.current = setTimeout(() => {
      toastTimerRef.current = null;
      setToast((cur) => (cur === msg ? null : cur));
    }, 2800);
  }, []);

  useEffect(() => {
    return () => {
      if (toastTimerRef.current) {
        clearTimeout(toastTimerRef.current);
      }
    };
  }, []);

  const openDynamicSql = useCallback((namespace: string, statementId: string) => {
    userSelectedRef.current = true;
    setPendingPayload({ namespace, statementId });
    setActiveTab("dynamicsql");
    bridge.rememberState({ version: 1, activeTab: "dynamicsql" });
  }, []);

  const applyInit = useCallback((init: InitPayload) => {
    if (init.locale) setLocale(init.locale);
    if (init.snapshot) setSnapshot(init.snapshot);
    const pendingTab = parseTabId(init.pending?.tab);
    if (pendingTab) {
      userSelectedRef.current = true;
      setActiveTab(pendingTab);
    }
    if (init.pending?.payload) setPendingPayload(init.pending.payload);
    setLoading(false);
  }, []);

  const refresh = useCallback(async () => {
    try {
      const snap = await bridge.rpc<ProjectSnapshot>("refreshIndex");
      setSnapshot(snap);
      showToast("Index refreshed");
    } catch (e) {
      showToast(e instanceof Error ? e.message : String(e));
    }
  }, []);

  useEffect(() => {
    applyHostTheme(window.openidea?.theme ?? null);
    window.openidea?.onThemeChange?.((theme) => applyHostTheme(theme));
    const off = bridge.onPush((msg) => {
      if (msg.op === "init") {
        applyInit(msg as unknown as InitPayload);
      } else if (msg.op === "restore") {
        const st = msg.state as Record<string, unknown> | undefined;
        if (st?.version === 1) {
          const restoredTab = parseTabId(st.activeTab);
          if (restoredTab) {
            userSelectedRef.current = true;
            setActiveTab(restoredTab);
          }
        }
      }
    });
    let offTab: (() => void) | undefined;
    const applyTabParams = (rawParams: string | null | undefined, isInitial = false) => {
      if (!rawParams) return;
      if (isInitial && userSelectedRef.current) return;
      if (!isInitial && rawParams === lastTabParamsRef.current) return;
      lastTabParamsRef.current = rawParams;
      try {
        const parsed = JSON.parse(rawParams) as Record<string, unknown>;
        const nextTab = parseTabId(parsed.tab);
        if (nextTab) setActiveTab(nextTab);
      } catch {
        // ignore invalid tab params
      }
    };
    if (window.openidea?.tab?.get) {
      void window.openidea.tab.get().then((info) => applyTabParams(info?.params, true));
      offTab = window.openidea.tab.onChange?.((info) => applyTabParams(info?.params, false));
    }
    if (bridge.isHosted) {
      bridge.requestInit().catch(() => setLoading(false));
    }
    return () => {
      off();
      offTab?.();
    };
  }, [applyInit]);

  const strings = getStrings(locale);
  const zh = isZhLocale(locale);

  return (
    <div className="mb-shell">
      <header className="mb-header">
        <div className="mb-title-group">
          <span className="mb-badge">M</span>
          <span className="mb-title">{strings.title}</span>
          {snapshot.detectedFrameworks.map((fw) => (
            <span key={fw} className="mb-pill">{fw}</span>
          ))}
        </div>
        <div className="mb-row">
          {!inTab && (
            <button
              className="mb-btn"
              onClick={() =>
                bridge.rpc("openInTab", { tab: activeTab }).catch((e) =>
                  showToast(e instanceof Error ? e.message : String(e)),
                )
              }
            >
              {strings.openInTab}
            </button>
          )}
          <button className="mb-btn" onClick={refresh}>{strings.refresh}</button>
        </div>
      </header>

      <nav className="mb-tabs">
        {(Object.keys(strings.tabs) as TabId[]).map((tab) => (
          <button
            key={tab}
            className={`mb-tab ${activeTab === tab ? "active" : ""}`}
            onClick={() => {
              userSelectedRef.current = true;
              setActiveTab(tab);
              bridge.rememberState({ version: 1, activeTab: tab });
            }}
          >
            {strings.tabs[tab]}
          </button>
        ))}
      </nav>

      <main className="mb-body">
        {loading ? (
          <div style={{ color: "var(--mb-fg-muted)" }}>Loading MyBatis index...</div>
        ) : (
          <>
            {activeTab === "mappers" && (
              <MappersTab
                snapshot={snapshot}
                isZh={zh}
                onToast={showToast}
                onRefresh={refresh}
                onEvaluateStatement={openDynamicSql}
              />
            )}
            {activeTab === "codegen" && (
              <CodeGenTab
                snapshot={snapshot}
                pendingPayload={pendingPayload}
                isZh={zh}
                onToast={showToast}
                onRefresh={refresh}
                onSnapshotChange={setSnapshot}
              />
            )}
            {activeTab === "sqllog" && (
              <SqlLogTab
                snapshot={snapshot}
                pendingPayload={pendingPayload}
                isZh={zh}
                onToast={showToast}
              />
            )}
            {activeTab === "dynamicsql" && (
              <DynamicSqlTab
                snapshot={snapshot}
                pendingPayload={pendingPayload}
                isZh={zh}
                onToast={showToast}
                onRefresh={refresh}
              />
            )}
            {activeTab === "aimcp" && <AiMcpTab snapshot={snapshot} isZh={zh} onToast={showToast} />}
            {activeTab === "templates" && <TemplatesTab snapshot={snapshot} isZh={zh} onToast={showToast} onRefresh={refresh} />}
          </>
        )}
      </main>

      {toast && <div className="mb-toast">{toast}</div>}
    </div>
  );
}
