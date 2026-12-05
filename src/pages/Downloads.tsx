import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { Check, Download, FolderOpen, KeyRound, Pause, Play, Trash2, X } from "lucide-react";
import { api, errText, type DlTask, type HubSettings } from "../lib/api";
import { confirmDialog, promptDialog } from "../lib/overlay";
import { bytes } from "../lib/format";
import type { TKey } from "../lib/i18n";
import { useStore } from "../lib/store";
import { Fold, InfoTip } from "../components/ui";
import { hubError } from "./Explore";

const LIMITS = [0, 1, 2, 5, 10, 20, 50]; // MB/s, 0 = unlimited

function eta(s: number | null): string {
  if (s == null || !isFinite(s)) return "—";
  if (s < 60) return `${Math.ceil(s)}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${Math.round(s % 60)}s`;
  return `${Math.floor(s / 3600)}h ${Math.round((s % 3600) / 60)}m`;
}

export default function Downloads() {
  const { t, toast, refreshModels } = useStore();
  const [tasks, setTasks] = useState<DlTask[]>([]);
  const [settings, setSettings] = useState<HubSettings | null>(null);

  useEffect(() => {
    api.hubDownloads().then(setTasks).catch(() => {});
    api.hubSettings().then(setSettings).catch(() => {});
    let lastDone = -1;
    const un = listen<DlTask[]>("hub-downloads", (e) => {
      setTasks(e.payload);
      const done = e.payload.filter((x) => x.state === "done").length;
      if (lastDone >= 0 && done > lastDone) void refreshModels();
      lastDone = done;
    });
    return () => { void un.then((f) => f()); };
  }, [refreshModels]);

  const act = async (id: string, action: "pause" | "resume" | "cancel" | "remove") => {
    try {
      await api.hubAction(id, action);
      setTasks(await api.hubDownloads());
    } catch (e) {
      toast(errText(e), "error");
    }
  };

  const saveConfig = async (patch: Partial<HubSettings["config"]>) => {
    if (!settings) return;
    try {
      setSettings(await api.hubSettingsSet(null, { ...settings.config, ...patch }));
    } catch (e) {
      toast(errText(e), "error");
    }
  };

  const pickDir = async () => {
    const picked = await open({ directory: true, multiple: false });
    if (typeof picked !== "string") return;
    try {
      setSettings(await api.hubSettingsSet(picked, null));
    } catch (e) {
      toast(errText(e), "error");
    }
  };

  const setToken = async () => {
    const v = await promptDialog(t("dl_token_title"), "", t("dl_token_body"));
    if (v == null || !v.trim()) return;
    try {
      await api.hubTokenSet(v);
      setSettings(await api.hubSettings());
      toast(t("dl_token_saved"));
    } catch (e) {
      toast(hubError(errText(e), t), "error");
    }
  };
  const clearToken = async () => {
    if (!(await confirmDialog(t("dl_token_clear_q")))) return;
    await api.hubTokenSet(null).catch(() => {});
    setSettings(await api.hubSettings());
  };

  const active = tasks.filter((x) => ["queued", "running", "verifying", "paused"].includes(x.state));
  const finished = tasks.filter((x) => !active.includes(x)).sort((a, b) => (b.finished_at ?? b.created_at).localeCompare(a.finished_at ?? a.created_at));
  const totalSpeed = tasks.reduce((a, x) => a + (x.state === "running" ? x.speed_bps : 0), 0);

  const row = (x: DlTask) => {
    const pct = x.size > 0 ? Math.min(100, (x.downloaded / x.size) * 100) : 0;
    const name = x.file.split("/").pop()!;
    return (
      <div key={x.id} className="list-row" style={{ alignItems: "flex-start" }}>
        <div className="grow">
          <div className="row" style={{ gap: 6 }}>
            <span className="ellipsis selectable" style={{ fontWeight: 560 }} title={x.dest}>{name}</span>
            <span className={"badge" + (x.state === "done" ? " ok" : x.state === "failed" ? " err" : x.state === "running" ? " accent" : "")}>{t(("dl_state_" + x.state) as TKey)}</span>
            {x.state === "done" && (x.verified ? <span className="badge ok" title={x.sha256 ?? ""}><Check size={11} style={{ marginRight: 3 }} />SHA256</span> : <span className="badge faint">{t("dl_unverified")}</span>)}
          </div>
          <div className="faint small ellipsis">{x.repo}</div>
          {x.state !== "done" && x.state !== "cancelled" && (
            <div className="row" style={{ marginTop: 6, gap: 10 }}>
              <div className={"meter" + (x.state === "verifying" ? " indeterminate" : "")} style={{ flex: 1 }}><i style={{ width: `${pct}%` }} /></div>
              <span className="small muted" style={{ fontVariantNumeric: "tabular-nums", whiteSpace: "nowrap" }}>
                {bytes(x.downloaded, 1)} / {bytes(x.size, 1)}
                {x.state === "running" && ` · ${bytes(x.speed_bps, 1)}/s · ${t("dl_eta")} ${eta(x.eta_s)}`}
              </span>
            </div>
          )}
          {x.state === "done" && <div className="small muted">{bytes(x.size, 2)}</div>}
          {x.error && x.state === "failed" && <div className="note err small" style={{ marginTop: 6 }}>{hubError(x.error, t)}</div>}
        </div>
        <div className="cell-actions">
          {(x.state === "running" || x.state === "queued") && <button className="btn sm" onClick={() => void act(x.id, "pause")}><Pause size={12} />{t("dl_pause")}</button>}
          {(x.state === "paused" || x.state === "failed") && <button className="btn sm" onClick={() => void act(x.id, "resume")}><Play size={12} />{t(x.state === "failed" ? "dl_retry" : "dl_resume")}</button>}
          {x.state === "done" && <button className="btn sm" onClick={() => void api.hubReveal(x.id).catch((e) => toast(errText(e), "error"))}><FolderOpen size={12} />{t("dl_reveal")}</button>}
          {active.includes(x) || x.state === "failed" ? (
            <button className="btn sm ghost danger" title={t("dl_cancel_hint")} onClick={async () => { if (await confirmDialog(t("dl_cancel_q"), name, { danger: true })) void act(x.id, "cancel"); }}><X size={12} />{t("dl_cancel")}</button>
          ) : (
            <button className="btn sm ghost icon" title={t("dl_remove_hint")} onClick={() => void act(x.id, "remove")}><Trash2 size={13} /></button>
          )}
        </div>
      </div>
    );
  };

  return (
    <div className="page">
      <div className="page-inner">
        <div className="page-head">
          <h1>{t("nav_downloads")}</h1>
          {totalSpeed > 0 && <span className="muted small">{bytes(totalSpeed, 1)}/s</span>}
        </div>

        <div className="panel" style={{ marginBottom: 16 }}>
          {tasks.length === 0 ? (
            <div className="empty" style={{ height: 160 }}><div><div className="empty-icon"><Download size={22} /></div><h3>{t("dl_empty_title")}</h3></div></div>
          ) : (
            <div className="list">{active.map(row)}{finished.map(row)}</div>
          )}
        </div>

        {settings && (
          <div className="panel panel-pad">
            <Fold title={t("dl_settings")}>
            <div className="field" style={{ marginBottom: 12 }}>
              <label>{t("dl_folder")}</label>
              <div className="row">
                <span className="mono ellipsis selectable grow" title={settings.download_dir}>{settings.download_dir}</span>
                <button className="btn sm" onClick={() => void pickDir()}><FolderOpen size={12} />{t("dl_change")}</button>
              </div>
              <span className="hint">{settings.free_bytes != null ? t("dl_free", { free: bytes(settings.free_bytes, 1) }) : t("dl_free_unknown")} <InfoTip text={t("dl_folder_hint")} /></span>
            </div>
            <div className="row" style={{ gap: 16, flexWrap: "wrap", marginBottom: 12 }}>
              <div className="field" style={{ width: 180 }}>
                <label>{t("dl_parallel")}</label>
                <select className="select" value={settings.config.max_parallel} onChange={(e) => void saveConfig({ max_parallel: Number(e.target.value) })}>
                  {[1, 2, 3, 4, 5, 6].map((n) => <option key={n} value={n}>{n}</option>)}
                </select>
              </div>
              <div className="field" style={{ width: 180 }}>
                <label>{t("dl_limit")}</label>
                <select className="select" value={Math.round(settings.config.limit_bps / 1048576)} onChange={(e) => void saveConfig({ limit_bps: Number(e.target.value) * 1048576 })}>
                  {LIMITS.map((n) => <option key={n} value={n}>{n === 0 ? t("dl_unlimited") : `${n} MB/s`}</option>)}
                </select>
              </div>
            </div>
            <div className="field">
              <label>{t("dl_token")} <InfoTip text={t("dl_token_hint")} /></label>
              <div className="row">
                <span className="muted small grow">{settings.has_token ? t("dl_token_set") : t("dl_token_none")}</span>
                <button className="btn sm" onClick={() => void setToken()}><KeyRound size={12} />{t(settings.has_token ? "dl_token_replace" : "dl_token_add")}</button>
                {settings.has_token && <button className="btn sm ghost danger" onClick={() => void clearToken()}>{t("dl_token_clear")}</button>}
              </div>
            </div>
            </Fold>
          </div>
        )}
      </div>
    </div>
  );
}
