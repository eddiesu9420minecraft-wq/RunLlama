import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, defaultSampling, errText, idleModel, type LaunchFailure, type LaunchParams, type ModelRow, type ModelState, type Sampling, type ServerInfo } from "./api";
import { translate, type Lang, type TKey } from "./i18n";
import { bytes } from "./format";

export type Theme = "system" | "light" | "dark";
export type Page =
  | "home" | "chat" | "explore" | "models" | "image" | "video" | "voice" | "agent" | "mcp" | "api" | "apikeys"
  | "downloads" | "bench" | "monitor" | "settings";

export interface LoadState {
  /** Path of the model currently being loaded, if any. */
  loadingPath: string | null;
  failure: (LaunchFailure & { params: LaunchParams }) | null;
}

interface Store {
  lang: Lang;
  setLang: (l: Lang) => void;
  theme: Theme;
  setTheme: (t: Theme) => void;
  t: (key: TKey, vars?: Record<string, string | number>) => string;
  page: Page;
  setPage: (p: Page) => void;
  models: ModelRow[];
  refreshModels: () => Promise<void>;
  /** Model runtime state, pushed by the Rust ModelManager. Everything below is derived from it. */
  model: ModelState;
  /** The loaded model's server; null unless the model is ready. */
  server: ServerInfo | null;
  load: LoadState;
  /** Requests a load and returns once it is accepted (it does not wait for the model). */
  loadModel: (params: LaunchParams) => Promise<boolean>;
  loadModelByPath: (path: string) => Promise<boolean>;
  /** Unloads the model, or cancels the load in progress. */
  unloadModel: () => Promise<void>;
  clearFailure: () => void;
  /** Shows the dialog of the last failed load again. */
  reopenFailure: () => void;
  sampling: Sampling;
  setSampling: (s: Sampling) => void;
  toast: (msg: string, kind?: "info" | "error") => void;
  toasts: { id: number; msg: string; kind: "info" | "error" }[];
  /** Launch-settings drawer target. */
  launchFor: string | null;
  setLaunchFor: (path: string | null) => void;
  logOpen: boolean;
  setLogOpen: (v: boolean) => void;
  /** Extra models loaded next to the main one. */
  pool: ModelState[];
  /** Loads a model next to the main one; false when refused (a toast says why). */
  loadExtra: (params: LaunchParams) => Promise<boolean>;
  unloadExtra: (path: string) => Promise<void>;
  /** Sidebar shows icons only. */
  navCollapsed: boolean;
  setNavCollapsed: (v: boolean) => void;
  /** Shows pages of features that are not implemented yet. */
  showPlanned: boolean;
  setShowPlanned: (v: boolean) => void;
  /** Speed of the last finished chat reply, for the status bar. */
  lastGen: { tps: number | null; tokens: number | null; ctx: number | null } | null;
  setLastGen: (v: { tps: number | null; tokens: number | null; ctx: number | null } | null) => void;
}

const Ctx = createContext<Store | null>(null);

export function useStore(): Store {
  const s = useContext(Ctx);
  if (!s) throw new Error("store missing");
  return s;
}

function applyTheme(theme: Theme) {
  const dark = theme === "dark" || (theme === "system" && window.matchMedia("(prefers-color-scheme: dark)").matches);
  document.documentElement.dataset.theme = dark ? "dark" : "light";
}

export function StoreProvider({ children }: { children: ReactNode }) {
  const [lang, setLangState] = useState<Lang>("zh-TW");
  const [theme, setThemeState] = useState<Theme>("system");
  const [page, setPage] = useState<Page>("home");
  const [models, setModels] = useState<ModelRow[]>([]);
  const [model, setModel] = useState<ModelState>(idleModel);
  const modelRef = useRef<ModelState>(idleModel);
  // A request rejected before it reached the runtime (invalid settings); the running model is untouched.
  const [rejected, setRejected] = useState<LoadState["failure"]>(null);
  const [dismissedSeq, setDismissedSeq] = useState(-1);
  const [sampling, setSamplingState] = useState<Sampling>(defaultSampling);
  const [toasts, setToasts] = useState<Store["toasts"]>([]);
  const [launchFor, setLaunchFor] = useState<string | null>(null);
  const [logOpen, setLogOpen] = useState(false);
  const [navCollapsed, setNavCollapsedState] = useState(false);
  const [showPlanned, setShowPlannedState] = useState(false);
  const [lastGen, setLastGen] = useState<Store["lastGen"]>(null);
  const setNavCollapsed = useCallback((v: boolean) => { setNavCollapsedState(v); void api.settingsSet("nav_collapsed", v ? "1" : "0"); }, []);
  const setShowPlanned = useCallback((v: boolean) => { setShowPlannedState(v); void api.settingsSet("show_planned", v ? "1" : "0"); }, []);
  const toastId = useRef(0);

  const toast = useCallback((msg: string, kind: "info" | "error" = "info") => {
    const id = ++toastId.current;
    setToasts((ts) => [...ts, { id, msg, kind }]);
    window.setTimeout(() => setToasts((ts) => ts.filter((x) => x.id !== id)), kind === "error" ? 7000 : 3200);
  }, []);

  const refreshModels = useCallback(async () => {
    try {
      setModels(await api.modelsList());
    } catch (e) {
      toast(errText(e), "error");
    }
  }, [toast]);

  const applyModel = useCallback((st: ModelState) => {
    if (st.seq < modelRef.current.seq) return; // stale
    modelRef.current = st;
    setModel(st);
  }, []);

  // The backend owns the model state. It pushes every change; the slow poll
  // only exists to notice a server that crashed while idle.
  useEffect(() => {
    let alive = true;
    const pull = () => api.modelState().then((st) => alive && applyModel(st)).catch(() => {});
    pull();
    const un = listen<ModelState>("model-state", (e) => applyModel(e.payload));
    const id = window.setInterval(pull, 2500);
    return () => {
      alive = false;
      window.clearInterval(id);
      void un.then((f) => f());
    };
  }, [applyModel]);

  const [pool, setPool] = useState<ModelState[]>([]);
  useEffect(() => {
    api.poolList().then(setPool).catch(() => {});
    const un = listen<ModelState[]>("pool-state", (e) => setPool(e.payload));
    return () => { void un.then((f) => f()); };
  }, []);

  // A benchmark or a new model changes the list (measured speed, loaded badge).
  useEffect(() => {
    if (model.phase === "ready") void refreshModels();
  }, [model.phase, model.model_path, refreshModels]);

  // Initial load: settings, then discovery (first run) and the model index.
  useEffect(() => {
    (async () => {
      try {
        const s = await api.settingsAll();
        if (s.lang === "zh-TW" || s.lang === "zh-CN" || s.lang === "en") setLangState(s.lang);
        if (s.theme === "light" || s.theme === "dark" || s.theme === "system") setThemeState(s.theme);
        setNavCollapsedState(s.nav_collapsed === "1");
        setShowPlannedState(s.show_planned === "1");
        if (s.sampling) {
          try {
            setSamplingState({ ...defaultSampling, ...JSON.parse(s.sampling) });
          } catch { /* keep defaults */ }
        }
        // Show the indexed models at once; looking for new files happens afterwards.
        await refreshModels();
        await api.discovery(false);
        await api.modelsScan();
        await refreshModels();
      } catch (e) {
        toast(errText(e), "error");
      }
    })();
  }, [refreshModels, toast]);

  useEffect(() => {
    applyTheme(theme);
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onChange = () => applyTheme(theme);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, [theme]);

  useEffect(() => {
    document.documentElement.lang = lang === "en" ? "en" : lang === "zh-CN" ? "zh-Hans" : "zh-Hant";
  }, [lang]);

  const setLang = useCallback((l: Lang) => {
    setLangState(l);
    void api.settingsSet("lang", l);
  }, []);
  const setTheme = useCallback((t: Theme) => {
    setThemeState(t);
    void api.settingsSet("theme", t);
  }, []);
  const setSampling = useCallback((s: Sampling) => {
    setSamplingState(s);
    void api.settingsSet("sampling", JSON.stringify(s));
  }, []);

  const loadModel = useCallback(async (params: LaunchParams): Promise<boolean> => {
    setRejected(null);
    const before = modelRef.current;
    try {
      const st = await api.serverStart(params);
      applyModel(st);
      // Same model, same settings: the runtime kept the running instance.
      if (st.seq === before.seq && st.phase === "ready") toast(translate(lang, "load_already"));
      return true;
    } catch (e) {
      const f = e as LaunchFailure;
      if (f && typeof f === "object" && "kind" in f) setRejected({ ...f, params });
      else toast(errText(e), "error");
      return false;
    }
  }, [applyModel, toast, lang]);

  const loadModelByPath = useCallback(async (path: string) => {
    try {
      return await loadModel(await api.profileGet(path));
    } catch (e) {
      toast(errText(e), "error");
      return false;
    }
  }, [loadModel, toast]);

  const unloadModel = useCallback(async () => {
    try {
      await api.serverStop();
      applyModel(await api.modelState());
    } catch (e) {
      toast(errText(e), "error");
    }
  }, [applyModel, toast]);

  const clearFailure = useCallback(() => {
    setRejected(null);
    setDismissedSeq(modelRef.current.seq);
  }, []);

  const reopenFailure = useCallback(() => setDismissedSeq(-1), []);

  const server = model.phase === "ready" ? model.info : null;
  const load = useMemo<LoadState>(() => ({
    loadingPath: model.phase === "loading" ? model.model_path : null,
    failure: rejected
      ?? (model.phase === "failed" && model.failure && model.params && model.seq !== dismissedSeq
        ? { ...model.failure, params: model.params }
        : null),
  }), [model, rejected, dismissedSeq]);

  const t = useCallback((key: TKey, vars?: Record<string, string | number>) => translate(lang, key, vars), [lang]);

  const loadExtra = useCallback(async (params: LaunchParams) => {
    try {
      setPool(await api.poolLoad(params));
      return true;
    } catch (e) {
      const msg = errText(e);
      if (msg.startsWith("memory_budget:")) {
        const [, need, avail] = msg.split(":");
        toast(translate(lang, "pool_err_budget", { need: bytes(Number(need), 1), avail: bytes(Number(avail), 1) }), "error");
      } else if (msg === "busy_loading" || msg === "already_main" || msg.startsWith("pool_full")) {
        toast(translate(lang, msg.startsWith("pool_full") ? "pool_err_full" : (`pool_err_${msg}` as TKey)), "error");
      } else {
        toast(msg, "error");
      }
      return false;
    }
  }, [lang, toast]);
  const unloadExtra = useCallback(async (path: string) => {
    setPool(await api.poolStop(path));
  }, []);

  const value = useMemo<Store>(() => ({
    lang, setLang, theme, setTheme, t, page, setPage, models, refreshModels, model, server,
    load, loadModel, loadModelByPath, unloadModel, clearFailure, reopenFailure, sampling, setSampling, toast, toasts,
    launchFor, setLaunchFor, logOpen, setLogOpen, pool, loadExtra, unloadExtra,
    navCollapsed, setNavCollapsed, showPlanned, setShowPlanned, lastGen, setLastGen,
  }), [navCollapsed, setNavCollapsed, showPlanned, setShowPlanned, lastGen, pool, loadExtra, unloadExtra, lang, setLang, theme, setTheme, t, page, models, refreshModels, model, server, load, loadModel,
    loadModelByPath, unloadModel, clearFailure, reopenFailure, sampling, setSampling, toast, toasts, launchFor, logOpen]);

  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}
