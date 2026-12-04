import { lazy, Suspense } from "react";
import {
  Activity, Bot, Compass, Cpu, Download, Film, Gauge, HardDrive, Home as HomeIcon, Image as ImageIcon,
  MessageSquare, Mic, Plug, Server, Settings as SettingsIcon, type LucideIcon,
} from "lucide-react";
import { useStore, type Page } from "./lib/store";
import type { TKey } from "./lib/i18n";
import Home from "./pages/Home";
import Models from "./pages/Models";
import Monitor from "./pages/Monitor";
import Benchmark from "./pages/Benchmark";
import Settings from "./pages/Settings";
import ApiService from "./pages/ApiService";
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
  ] },
  { group: "grp_system", items: [
    { id: "bench", icon: Gauge, label: "nav_bench" },
    { id: "monitor", icon: Activity, label: "nav_monitor" },
    { id: "settings", icon: SettingsIcon, label: "nav_settings" },
  ] },
];

function Sidebar() {
  const { page, setPage, t, server, model } = useStore();
  const elapsed = useElapsed(model.phase === "loading" ? model.load_started_ms : null);
  return (
    <nav className="sidebar">
      <div className="brand">
        <div className="brand-mark"><Logo /></div>
        <div>
          <div className="brand-name">RunLlama</div>
          <div className="brand-sub">by Pikara</div>
        </div>
      </div>
      <div className="nav-scroll">
        {NAV.map((g, gi) => (
          <div className="nav-group" key={gi}>
            {g.group && <div className="nav-group-label">{t(g.group)}</div>}
            {g.items.map((it) => (
              <button key={it.id} className={"nav-item" + (page === it.id ? " active" : "")} onClick={() => setPage(it.id)}>
                <it.icon size={16} strokeWidth={1.9} />
                <span>{t(it.label)}</span>
                {it.planned && <span className="nav-tag">{t("planned")}</span>}
              </button>
            ))}
          </div>
        ))}
      </div>
      <div className="sidebar-foot">
        <Cpu size={14} />
        <div className="foot-text">
          {model.phase === "loading" ? (
            <><span className="dot loading" /><span className="ellipsis">{t("status_loading")} {model.model_name}</span><span className="mono faint">{elapsed}</span></>
          ) : model.phase === "unloading" ? (
            <><span className="dot loading" />{t("status_unloading")}</>
          ) : model.phase === "failed" ? (
            <><span className="dot err" /><span className="ellipsis">{t("status_failed")} · {model.model_name}</span></>
          ) : server ? (
            <><span className="dot ok" />{server.model_name}</>
          ) : (
            <><span className="dot" />{t("no_model_loaded")}</>
          )}
        </div>
      </div>
    </nav>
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
      <main className="main"><PageView /></main>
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
