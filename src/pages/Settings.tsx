import { Fragment, useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { FolderPlus, RefreshCw } from "lucide-react";
import { api, errText, type AppInfo, type Discovery, type LlamaProbe } from "../lib/api";
import { LANGS } from "../lib/i18n";
import { useStore, type Theme } from "../lib/store";
import StorageSection from "../components/StorageSection";
import { Fold, InfoTip } from "../components/ui";

/** Components RunLlama links against or drives. Full texts: THIRD_PARTY_LICENSES.md. */
const THIRD_PARTY: [string, string][] = [
  ["llama.cpp (external, not bundled)", "MIT"],
  ["Tauri", "MIT / Apache-2.0"],
  ["React", "MIT"],
  ["SQLite (via rusqlite)", "Public Domain / MIT"],
  ["reqwest, tokio, serde, clap, sysinfo, walkdir", "MIT / Apache-2.0"],
  ["nvml-wrapper", "MIT / Apache-2.0"],
  ["Lucide Icons", "ISC"],
  ["react-markdown, remark, rehype", "MIT"],
  ["KaTeX", "MIT"],
  ["highlight.js", "BSD-3-Clause"],
];

export default function Settings() {
  const { t, lang, setLang, theme, setTheme, toast, refreshModels, showPlanned, setShowPlanned } = useStore();
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [disc, setDisc] = useState<Discovery | null>(null);
  const [dirs, setDirs] = useState<string[]>([]);
  const [activeExe, setActiveExe] = useState("");
  const [probe, setProbe] = useState<LlamaProbe | null>(null);
  const [busy, setBusy] = useState(false);

  const reload = async () => {
    setDirs(await api.modelDirs());
    const exe = await api.activeServerExe().catch(() => "");
    setActiveExe(exe);
    setProbe(exe ? await api.backendProbe(exe).catch(() => null) : null);
  };
  useEffect(() => {
    api.appInfo().then(setInfo);
    api.discovery(false).then(setDisc).catch(() => {});
    void reload();
  }, []);

  const useExe = async (exe: string) => {
    await api.settingsSet("llama_server_exe", exe);
    await reload();
  };
  const pickExe = async () => {
    const picked = await open({ multiple: false, filters: [{ name: "llama-server", extensions: ["exe", "*"] }] });
    if (typeof picked !== "string") return;
    if (!/llama-server(\.exe)?$/i.test(picked)) {
      toast("llama-server", "error");
      return;
    }
    await useExe(picked);
  };
  const addDir = async () => {
    const picked = await open({ directory: true, multiple: false });
    if (typeof picked !== "string") return;
    try {
      const r = await api.modelDirAdd(picked);
      toast(`${t("models_scan_done")} · +${r.added}`);
      await reload();
      await refreshModels();
    } catch (e) {
      toast(errText(e), "error");
    }
  };
  const removeDir = async (d: string) => {
    await api.modelDirRemove(d);
    await reload();
    await refreshModels();
  };
  const rediscover = async () => {
    setBusy(true);
    try {
      setDisc(await api.discovery(true));
      await reload();
      await refreshModels();
    } catch (e) {
      toast(errText(e), "error");
    } finally {
      setBusy(false);
    }
  };

  const themes: [Theme, string][] = [["system", t("set_theme_system")], ["light", t("set_theme_light")], ["dark", t("set_theme_dark")]];
  const hasVulkan = disc?.llama.some((i) => i.backends.includes("Vulkan"));

  return (
    <div className="page">
      <div className="page-inner" style={{ maxWidth: 820 }}>
        <div className="page-head"><h1>{t("set_title")}</h1></div>

        <h2>{t("set_appearance")}</h2>
        <div className="panel list">
          <div className="list-row">
            <span className="grow">{t("set_language")}</span>
            <div className="seg">{LANGS.map((l) => <button key={l.id} className={lang === l.id ? "on" : ""} onClick={() => setLang(l.id)}>{l.label}</button>)}</div>
          </div>
          <div className="list-row">
            <span className="grow">{t("set_theme")}</span>
            <div className="seg">{themes.map(([id, label]) => <button key={id} className={theme === id ? "on" : ""} onClick={() => setTheme(id)}>{label}</button>)}</div>
          </div>
        </div>

        <div className="row" style={{ marginTop: 28, marginBottom: 10 }}>
          <h2 style={{ margin: 0 }} className="grow">{t("set_engine")} <InfoTip text={t("set_engine_hint") + (!hasVulkan && disc ? " " + t("set_engine_vulkan_note") : "")} /></h2>
          <button className="btn sm icon" disabled={busy} title={t("models_discover")} onClick={() => void rediscover()}><RefreshCw size={13} /></button>
          <button className="btn sm" onClick={() => void pickExe()}>{t("set_engine_pick")}</button>
        </div>
        <div className="panel list">
          {disc && disc.llama.length === 0 && !activeExe && <div className="list-row muted">{t("set_engine_none")}</div>}
          {activeExe && !disc?.llama.some((i) => i.server_exe === activeExe) && (
            <div className="list-row"><span className="grow ellipsis mono selectable">{activeExe}</span><span className="badge ok">{t("set_engine_active")}</span></div>
          )}
          {disc?.llama.map((i) => (
            <div className="list-row" key={i.server_exe}>
              <span className="grow ellipsis mono selectable" title={i.server_exe}>{i.server_exe}</span>
              {i.backends.map((b) => <span className="badge" key={b}>{b}</span>)}
              {i.server_exe === activeExe
                ? <span className="badge ok">{t("set_engine_active")}</span>
                : <button className="btn sm" onClick={() => void useExe(i.server_exe)}>{t("set_engine_use")}</button>}
            </div>
          ))}
          {probe && (
            <div className="list-row" style={{ display: "block", padding: "0 16px" }}>
              <Fold title={`${t("chat_details")} · ${probe.version.split(" ")[0] ?? ""}`}>
              <dl className="kv grow">
                <dt>{t("set_engine_version")}</dt><dd className="selectable">{probe.version}</dd>
                {probe.devices.map((d) => (
                  <Fragment key={d.id}><dt>{d.id}</dt><dd>{d.name} · {d.total_mib} MiB ({d.free_mib} MiB free)</dd></Fragment>
                ))}
              </dl>
              </Fold>
            </div>
          )}
        </div>

        <div className="row" style={{ marginTop: 28, marginBottom: 10 }}>
          <h2 style={{ margin: 0 }} className="grow">{t("set_dirs")} <InfoTip text={t("set_dirs_hint")} /></h2>
          <button className="btn sm" onClick={() => void addDir()}><FolderPlus size={13} />{t("set_dirs_add")}</button>
        </div>
        <div className="panel list">
          {dirs.length === 0 && <div className="list-row muted">{t("models_empty")}</div>}
          {dirs.map((d) => (
            <div className="list-row" key={d}>
              <span className="grow ellipsis mono selectable" title={d}>{d}</span>
              <button className="btn sm ghost" onClick={() => void removeDir(d)}>{t("set_dirs_remove")}</button>
            </div>
          ))}
        </div>

        <StorageSection />

        <h2>{t("set_privacy")} <InfoTip text={t("set_privacy_body")} /></h2>
        <div className="panel list">
          <div className="list-row"><span className="grow">{t("set_data_dir")}</span><span className="mono selectable ellipsis faint" style={{ maxWidth: "60%" }} title={info?.data_dir}>{info?.data_dir}</span></div>
          <label className="list-row"><span className="grow">{t("set_show_planned")}</span><input type="checkbox" className="switch" checked={showPlanned} onChange={(e) => setShowPlanned(e.target.checked)} /></label>
        </div>

        <h2>{t("set_about")}</h2>
        <div className="panel panel-pad">
          <dl className="kv">
            <dt>RunLlama — by Pikara</dt><dd>{info?.version} · {t("set_license_pending")}</dd>
          </dl>
          <Fold title={t("set_third_party")}>
            <dl className="kv small">
              {THIRD_PARTY.map(([n, l]) => (<Fragment key={n}><dt>{n}</dt><dd>{l}</dd></Fragment>))}
            </dl>
          </Fold>
        </div>
      </div>
    </div>
  );
}
