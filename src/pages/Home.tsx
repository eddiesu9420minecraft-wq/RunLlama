import { useEffect, useState } from "react";
import { HardDrive, MessageSquare } from "lucide-react";
import { api, type Discovery, type Snapshot } from "../lib/api";
import { bytes, ms, num, pct } from "../lib/format";
import LoadStatus from "../components/LoadStatus";
import { useStore } from "../lib/store";
import Logo from "../components/Logo";

export function useSnapshot(intervalMs: number): Snapshot | null {
  const [snap, setSnap] = useState<Snapshot | null>(null);
  useEffect(() => {
    let alive = true;
    const tick = () => {
      // No polling while the window is hidden.
      if (document.hidden) return;
      api.hwSnapshot().then((s) => alive && setSnap(s)).catch(() => {});
    };
    tick();
    const id = window.setInterval(tick, intervalMs);
    return () => { alive = false; window.clearInterval(id); };
  }, [intervalMs]);
  return snap;
}

export default function Home() {
  const { t, server, models, setPage, unloadModel, model } = useStore();
  const snap = useSnapshot(2500);
  const [disc, setDisc] = useState<Discovery | null>(null);
  const [activeExe, setActiveExe] = useState("");
  useEffect(() => {
    api.discovery(false).then(setDisc).catch(() => {});
    api.activeServerExe().then(setActiveExe).catch(() => setActiveExe(""));
  }, []);
  const llms = models.filter((m) => !m.is_mmproj);
  const gpu = snap?.gpus.slice().sort((a, b) => b.dedicated_total - a.dedicated_total)[0];

  return (
    <div className="page">
      <div className="page-inner">
        <div className="panel hero" style={{ marginBottom: 24 }}>
          <div className="brand-mark" style={{ width: 52, height: 52, borderRadius: 13 }}><Logo /></div>
          <div className="grow">
            <h1>RunLlama</h1>
            <div className="muted">{t("tagline")}</div>
          </div>
          <button className="btn" onClick={() => setPage("models")}><HardDrive size={15} />{t("home_open_models")}</button>
          <button className="btn primary" onClick={() => setPage("chat")}><MessageSquare size={15} />{t("home_open_chat")}</button>
        </div>

        <div className="split">
          <div>
            <h2>{t("home_active_model")}</h2>
            <div className="panel panel-pad">
              {server ? (
                <>
                  <div className="row" style={{ marginBottom: 10 }}>
                    <span className="dot ok" />
                    <b className="grow ellipsis">{server.model_name}</b>
                    <button className="btn sm" onClick={() => void unloadModel()}>{t("unload")}</button>
                  </div>
                  <dl className="kv">
                    <dt>{t("bench_load_time")} <span className="badge ok">{t("measured")}</span></dt><dd>{ms(server.load_ms)}</dd>
                    <dt>{t("chat_context")}</dt><dd>{server.n_ctx ?? "—"}</dd>
                    <dt>{t("bench_layers")}</dt><dd>{server.offloaded_layers ?? "—"}</dd>
                    <dt>{t("mon_vram")} (llama-server)</dt><dd>{bytes(snap?.process?.gpu_dedicated, 2)}</dd>
                    <dt>{t("mon_shared")} (llama-server)</dt><dd>{bytes(snap?.process?.gpu_shared, 2)}</dd>
                    <dt>{t("mon_proc_ram")}</dt><dd>{bytes(snap?.process?.rss, 2)}</dd>
                  </dl>
                </>
              ) : (
                (model.phase === "loading" || model.phase === "unloading") ? <LoadStatus /> : <div className="muted">{t("home_no_model_hint")}</div>
              )}
            </div>

            <h2>{t("home_local_models")}</h2>
            <div className="panel list">
              {llms.slice(0, 6).map((m) => (
                <div className="list-row" key={m.path}>
                  <div className="grow ellipsis">{m.file_name.replace(/\.gguf$/i, "")}</div>
                  <span className="faint small">{bytes(m.size_bytes, 2)}</span>
                  <span className="small" style={{ minWidth: 92, textAlign: "right" }}>
                    {m.measured_tps != null ? `${m.measured_tps.toFixed(1)} tok/s` : <span className="faint">{t("models_not_benchmarked")}</span>}
                  </span>
                </div>
              ))}
              {llms.length === 0 && <div className="list-row muted">{t("models_empty")}</div>}
              {llms.length > 6 && (
                <div className="list-row"><button className="btn ghost sm" onClick={() => setPage("models")}>{llms.length} {t("home_models_count")} →</button></div>
              )}
            </div>
          </div>

          <div>
            <h2>{t("home_hardware")}</h2>
            <div className="panel list">
              <div className="gauge-row">
                <div className="row"><span className="grow ellipsis">{snap?.cpu_name || "CPU"}</span><b>{num(snap?.cpu_percent, 0)}%</b></div>
                <div className="meter"><i style={{ width: `${snap?.cpu_percent ?? 0}%` }} /></div>
              </div>
              <div className="gauge-row">
                <div className="row"><span className="grow">{t("mon_ram")}</span><b>{bytes(snap?.ram_used)} / {bytes(snap?.ram_total)}</b></div>
                <div className="meter"><i style={{ width: `${pct(snap?.ram_used, snap?.ram_total)}%` }} /></div>
              </div>
              {gpu && (
                <div className="gauge-row">
                  <div className="row"><span className="grow ellipsis">{gpu.name} · {t("mon_vram")}</span><b>{bytes(gpu.dedicated_used)} / {bytes(gpu.dedicated_total)}</b></div>
                  <div className="meter"><i style={{ width: `${pct(gpu.dedicated_used, gpu.dedicated_total)}%` }} /></div>
                </div>
              )}
            </div>

            <h2>{t("home_backends")}</h2>
            <div className="panel list">
              <div className="list-row">
                <span style={{ width: 84 }}>llama.cpp</span>
                <span className="grow ellipsis small muted" title={activeExe}>{activeExe || t("home_not_found")}</span>
                {disc?.llama.find((i) => i.server_exe === activeExe)?.backends.map((b) => <span className="badge" key={b}>{b}</span>)}
              </div>
              <div className="list-row">
                <span style={{ width: 84 }}>Ollama</span>
                <span className="grow ellipsis small muted" title={disc?.ollama_exe ?? ""}>{disc?.ollama_exe ?? t("home_not_found")}</span>
              </div>
              <div className="list-row">
                <span style={{ width: 84 }}>ComfyUI</span>
                <span className="grow ellipsis small muted">{disc?.comfyui_dirs.join(", ") || t("home_not_found")}</span>
              </div>
            </div>
            <div className="faint small" style={{ marginTop: 14 }}>{t("home_privacy")}</div>
          </div>
        </div>
      </div>
    </div>
  );
}
