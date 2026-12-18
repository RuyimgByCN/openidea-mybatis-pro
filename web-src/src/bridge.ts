import { DEMO_SNAPSHOT, type InitPayload } from "./types";

export interface OpenIdeaTheme {
  dark: boolean;
  vars: Record<string, string>;
}

export interface OpenIdeaDroppedFile {
  name: string;
  data: Uint8Array;
}

export interface OpenIdeaTabInfo {
  tabId: string;
  key: string;
  title: string;
  params: string | null;
  visible: boolean;
}

export interface OpenIdeaTabApi {
  get: () => Promise<OpenIdeaTabInfo | null>;
  onChange: (fn: (tab: OpenIdeaTabInfo) => void) => () => void;
  close: () => Promise<void>;
}

export interface OpenIdeaApi {
  postMessage: (text: string) => void;
  onMessage: (fn: (text: string) => void) => void;
  theme?: OpenIdeaTheme | null;
  onThemeChange?: (fn: (theme: OpenIdeaTheme) => void) => void;
  tab?: OpenIdeaTabApi | null;
  onFileDrop?: (fn: (files: OpenIdeaDroppedFile[]) => void) => () => void;
  onFileDragState?: (fn: (state: { active: boolean }) => void) => () => void;
}

declare global {
  interface Window {
    openidea?: OpenIdeaApi;
  }
}

export type PushListener = (msg: Record<string, unknown>) => void;

export class BridgeClient {
  private nextId = 1;
  private pending = new Map<
    number,
    { resolve: (v: unknown) => void; reject: (e: Error) => void; timer: ReturnType<typeof setTimeout> }
  >();
  private pushListeners = new Set<PushListener>();
  private postFn: (text: string) => void;
  private hasHost: boolean;

  constructor(host?: Pick<OpenIdeaApi, "postMessage" | "onMessage"> | null) {
    if (host) {
      this.hasHost = true;
      this.postFn = (text) => host.postMessage(text);
      host.onMessage((raw) => this.handleIncoming(raw));
    } else {
      this.hasHost = false;
      this.postFn = () => {};
    }
  }

  get isHosted(): boolean {
    return this.hasHost;
  }

  handleIncoming(raw: string): void {
    let msg: Record<string, unknown>;
    try {
      msg = JSON.parse(raw) as Record<string, unknown>;
    } catch {
      return;
    }
    if (!msg || typeof msg !== "object") return;
    if (msg.op === "rpc-result" && typeof msg.id === "number") {
      const entry = this.pending.get(msg.id);
      if (!entry) return;
      this.pending.delete(msg.id);
      clearTimeout(entry.timer);
      if (msg.ok) {
        entry.resolve(msg.data);
      } else {
        entry.reject(new Error(typeof msg.error === "string" ? msg.error : "RPC failed"));
      }
      return;
    }
    for (const fn of this.pushListeners) {
      fn(msg);
    }
  }

  onPush(fn: PushListener): () => void {
    this.pushListeners.add(fn);
    return () => this.pushListeners.delete(fn);
  }

  rememberState(state: Record<string, unknown>): void {
    if (!this.hasHost) return;
    try {
      this.postFn(JSON.stringify({ op: "state", state }));
    } catch {
      // Best-effort only.
    }
  }

  rpc<T = unknown>(method: string, params: Record<string, unknown> = {}, timeoutMs = 15000): Promise<T> {
    if (!this.hasHost) {
      return Promise.reject(new Error(`Host unavailable in standalone preview (${method})`));
    }
    const id = this.nextId++;
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        if (this.pending.delete(id)) {
          reject(new Error(`RPC timeout: ${method}`));
        }
      }, timeoutMs);
      this.pending.set(id, {
        resolve: resolve as (v: unknown) => void,
        reject,
        timer,
      });
      try {
        this.postFn(JSON.stringify({ op: "rpc", id, method, params }));
      } catch (err) {
        const entry = this.pending.get(id);
        if (entry) {
          this.pending.delete(id);
          clearTimeout(entry.timer);
          reject(err instanceof Error ? err : new Error(String(err)));
        }
      }
    });
  }

  requestInit(timeoutMs = 5000): Promise<InitPayload> {
    if (!this.hasHost) {
      return Promise.resolve({
        op: "init",
        locale: "en",
        pending: null,
        snapshot: DEMO_SNAPSHOT,
      });
    }
    return new Promise<InitPayload>((resolve, reject) => {
      const timer = setTimeout(() => {
        off();
        reject(new Error("Timed out waiting for plugin host"));
      }, timeoutMs);
      const off = this.onPush((msg) => {
        if (msg.op === "init") {
          clearTimeout(timer);
          off();
          resolve(msg as unknown as InitPayload);
        }
      });
      try {
        this.postFn(JSON.stringify({ op: "ready" }));
      } catch (err) {
        clearTimeout(timer);
        off();
        reject(err instanceof Error ? err : new Error(String(err)));
      }
    });
  }
}

export function applyHostTheme(theme?: OpenIdeaTheme | null): void {
  if (typeof document === "undefined" || !theme) return;
  document.documentElement.setAttribute("data-theme", theme.dark ? "dark" : "light");
  if (theme.vars) {
    for (const [k, v] of Object.entries(theme.vars)) {
      document.documentElement.style.setProperty(k, v);
    }
  }
}

export const bridge = new BridgeClient(typeof window !== "undefined" ? window.openidea ?? null : null);
