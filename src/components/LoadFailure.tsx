import { useStore } from "../lib/store";
import type { LaunchParams } from "../lib/api";

/** Shown when llama-server could not load the model. Every button relaunches with real, changed parameters. */
export default function LoadFailure() {
  const { t, load, clearFailure, loadModel, setLogOpen } = useStore();
  const f = load.failure;
  if (!f) return null;
  const p = f.params;
  const retry = (patch: Partial<LaunchParams>) => void loadModel({ ...p, ...patch });

  // "auto" already failed, so halving starts from the layer count llama.cpp reported or a conservative guess.
  const current = Number(p.gpu_layers);
  const halved = Number.isFinite(current) && current > 0 ? Math.floor(current / 2) : 12;
  const oom = f.kind === "oom";

  return (
    <>
      <div className="scrim" onClick={clearFailure} />
      <div className="dialog">
        <h3>{t("lf_title")}</h3>
        <div className={"note " + (oom ? "warn" : "err")} style={{ marginBottom: 12 }}>{f.message}</div>
        {(oom || f.kind === "exit") && (
          <>
            <div className="muted" style={{ marginBottom: 8 }}>{oom ? t("lf_oom") : t("lf_exit")}</div>
            <div className="row" style={{ flexWrap: "wrap", marginBottom: 14 }}>
              {p.device !== "cpu" && <button className="btn" onClick={() => retry({ gpu_layers: String(halved) })}>{t("lf_fix_layers")} ({halved})</button>}
              {(p.ctx_size === 0 || p.ctx_size > 4096) && <button className="btn" onClick={() => retry({ ctx_size: 4096 })}>{t("lf_fix_ctx")}</button>}
              {p.cache_type_k !== "q8_0" && <button className="btn" onClick={() => retry({ cache_type_k: "q8_0", cache_type_v: "q8_0" })}>{t("lf_fix_kv")}</button>}
              {p.device !== "cpu" && <button className="btn" onClick={() => retry({ device: "cpu" })}>{t("lf_fix_cpu")}</button>}
            </div>
          </>
        )}
        {f.command_line && <div className="codeblock" style={{ marginBottom: 12 }}>{f.command_line}</div>}
        {f.log_tail.length > 0 && (
          <>
            <div className="small muted" style={{ marginBottom: 6 }}>{t("lf_log")}</div>
            <div className="codeblock log" style={{ maxHeight: 220, overflowY: "auto" }}>{f.log_tail.slice(-40).join("\n")}</div>
          </>
        )}
        <div className="row" style={{ justifyContent: "flex-end", marginTop: 14 }}>
          <button className="btn" onClick={() => { clearFailure(); setLogOpen(true); }}>{t("chat_view_log")}</button>
          <button className="btn" onClick={() => retry({})}>{t("retry")}</button>
          <button className="btn primary" onClick={clearFailure}>{t("close")}</button>
        </div>
      </div>
    </>
  );
}
