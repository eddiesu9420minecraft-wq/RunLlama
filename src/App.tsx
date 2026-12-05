import { lazy, Suspense } from "react";
import {
  Activity, Bot, Compass, Cpu, Download, Film, Gauge, HardDrive, Home as HomeIcon, Image as ImageIcon, KeyRound, Layers, MemoryStick,
  MessageSquare, Mic, PanelLeftClose, PanelLeftOpen, Plug, ScrollText, Server, Settings as SettingsIcon, Zap, type LucideIcon,
} from "lucide-react";
import { bytes, int, num } from "./lib/format";
import { useStore, type Page } from "./lib/store";
import type { TKey } from "./lib/i18n";
import Home, { useSnapshot } from "./pages/Home";
import Models from "./pages/Models";
import Monitor from "./pages/Monitor";
import Benchmark from "./pages/Benchmark";
import Settings from "./pages/Settings";
import ApiService from "./pages/ApiService";
import ApiManager from "./pages/ApiManager";
import Planned from "./pages/Planned";
import Agent from "./pages/Agent";
import Mcp from "./pages/Mcp";
import Explore from "./pages/Explore";
import Downloads from "./pages/Downloads";
import LaunchPanel from "./components/LaunchPanel";
import { useElapsed } from "./components/LoadStatus";
import LoadFailure from "./components/LoadFailure";
import LogDrawer from "./components/LogDrawer";
import Logo from "./components/Logo";
import OverlayHost from "./components/OverlayHost";

// The chat page pulls in the Markdown / KaTeX / highlight.js stack.
const Chat = lazy(() => import("./pages/Chat"));

interface NavItem { id: Page; icon: LucideIcon; label: TKey; planned?: boolean }
const NAV: { group?: TKey; items: NavItem[] }[] = [
  { items: [{ id: "home", icon: HomeIcon, label: "nav_home" }, { id: "chat", icon: MessageSquare, label: "nav_chat" }] },
  { group: "grp_models", items: [
    { id: "explore", icon: Compass, label: "nav_explore" },
    { id: "models", icon: HardDrive, label: "nav_models" },
    { id: "downloads", icon: Download, label: "nav_downloads" },
  ] },
  { group: "grp_create", items: [
    { id: "image", icon: ImageIcon, label: "nav_image", planned: true },
    { id: "video", icon: Film, label: "nav_video", planned: true },
    { id: "voice", icon: Mic, label: "nav_voice", planned: true },
  ] },
  { group: "grp_tools", items: [
    { id: "agent", icon: Bot, label: "nav_agent" },
    { id: "mcp", icon: Plug, label: "nav_mcp" },
    { id: "api", icon: Server, label: "nav_api" },
    { id: "apikeys", icon: KeyRound, label: "nav_api_mgmt" },
  ] },
  { group: "grp_system", items: [
    { id: "bench", icon: Gauge, label: "nav_bench" },
    { id: "monitor", icon: Activity, label: "nav_monitor" },
    { id: "settings", icon: SettingsIcon, label: "nav_settings" },
  ] },
];

function Sidebar() {
  const { page, setPage, t, navCollapsed, setNavCollapsed, showPlanned } = useStore();
  const tipSide = navCollapsed ? "right" : undefined;
  return (
    <nav className={"sidebar" + (navCollapsed ? " collapsed" : "")}>
      <div className="brand">
        <div className="brand-mark"><Logo /></div>
        {!navCollapsed && <div className="brand-name">RunLlama</div>}
      </div>
      <div className="nav-scroll">
        {NAV.map((g, gi) => {
          const items = g.items.filter((it) => !it.planned || showPlanned);
          if (!items.length) return null;
          return (
            <div className="nav-group" key={gi}>
              {g.group && (navCollapsed ? gi > 0 && <div className="nav-sep" /> : <div className="nav-group-label">{t(g.group)}</div>)}
              {items.map((it) => (
                <button key={it.id} className={"nav-item" + (page === it.id ? " active" : "")} onClick={() => setPage(it.id)}
                  title={navCollapsed ? t(it.label) : undefined} data-tip-side={tipSide} aria-label={t(it.label)}>
                  <it.icon size={17} strokeWidth={1.8} />
                  {!navCollapsed && <span>{t(it.label)}</span>}
                  {!navCollapsed && it.planned && <span className="nav-tag">{t("planned")}</span>}
                </button>
              ))}
            </div>
          );
        })}
      </div>
      <button className="nav-item nav-toggle" onClick={() => setNavCollapsed(!navCollapsed)}
        title={t(navCollapsed ? "nav_expand" : "nav_collapse")} data-tip-side={tipSide}>
        {navCollapsed ? <PanelLeftOpen size={17} strokeWidth={1.8} /> : <PanelLeftClose size={17} strokeWidth={1.8} />}
      </button>
    </nav>
  );
}

/** Model state and performance, in one place at the bottom of the window. */
function StatusBar() {
  const { t, server, model, setPage, reopenFailure, lastGen, setLogOpen } = useStore();
  const elapsed = useElapsed(model.phase === "loading" ? model.load_started_ms : null);
  const snap = useSnapshot(5000, !!server);
  const proc = server ? snap?.process : null;
  return (
    <footer className="statusbar">
      <button className="sb-item" onClick={() => (model.phase === "failed" ? reopenFailure() : setPage("models"))}>
        {model.phase === "loading" ? (
          <><span className="dot loading" /><span className="ellipsis">{model.model_name}</span><span className="mono faint">{elapsed}</span></>
        ) : model.phase === "unloading" ? (
          <><span className="dot loading" />{t("status_unloading")}</>
        ) : model.phase === "failed" ? (
          <><span className="dot err" /><span className="ellipsis">{t("status_failed")} · {model.model_name}</span></>
        ) : server ? (
          <><span className="dot ok" /><span className="ellipsis">{server.model_name}</span></>
        ) : (
          <><span className="dot" />{t("no_model_loaded")}</>
        )}
      </button>
      <span className="grow" />
      {server && lastGen?.tps != null && <span className="sb-item" title={t("sb_last_speed")}><Zap size={12} />{num(lastGen.tps, 1)} tok/s</span>}
      {server?.n_ctx != null && (
        <span className="sb-item" title={t("chat_context")}>
          <Layers size={12} />{lastGen?.ctx != null ? `${int(lastGen.ctx)} / ` : ""}{int(server.n_ctx)}
        </span>
      )}
      {server?.offloaded_layers && <span className="sb-item" title={t("bench_layers")}>GPU {server.offloaded_layers}</span>}
      {proc && <span className="sb-item" title={`${t("mon_vram")} · llama-server`}><Cpu size={12} />{bytes(proc.gpu_dedicated, 1)}</span>}
      {proc && <span className="sb-item" title={`${t("mon_proc_ram")} · llama-server`}><MemoryStick size={12} />{bytes(proc.rss, 1)}</span>}
      <button className="sb-item icon" title={t("log_title")} onClick={() => setLogOpen(true)}><ScrollText size={13} /></button>
    </footer>
  );
}

function PageView() {
  const { page } = useStore();
  switch (page) {
    case "home": return <Home />;
    case "chat": return <Suspense fallback={<div className="page" />}><Chat /></Suspense>;
    case "models": return <Models />;
    case "monitor": return <Monitor />;
    case "bench": return <Benchmark />;
    case "settings": return <Settings />;
    case "api": return <ApiService />;
    case "apikeys": return <ApiManager />;
    case "explore": return <Explore />;
    case "downloads": return <Downloads />;
    case "agent": return <Agent />;
    case "mcp": return <Mcp />;
    default: return <Planned page={page} />;
  }
}

export default function App() {
  const { toasts, launchFor, load, logOpen } = useStore();
  return (
    <div className="app">
      <Sidebar />
      <div className="main">
        <main className="main-body"><PageView /></main>
        <StatusBar />
      </div>
      {launchFor && <LaunchPanel modelPath={launchFor} />}
      {load.failure && <LoadFailure />}
      {logOpen && <LogDrawer />}
      <OverlayHost />
      <div className="toasts" role="status" aria-live="polite">
        {toasts.map((x) => <div key={x.id} className={"toast " + x.kind}>{x.msg}</div>)}
      </div>
    </div>
  );
}
