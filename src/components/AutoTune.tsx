import { useEffect, useMemo, useState } from "react";
import { Play, Square, Wand2 } from "lucide-react";
import { api, errText, type TuneResult, type TuneTrial } from "../lib/api";
import { confirmDialog } from "../lib/overlay";
import { fileSize, ms, num } from "../lib/format";
import { useStore } from "../lib/store";

/** Tries a few launch settings that keep the output the same and measures each for real. */
export default function AutoTune() {
  const { t, toast, models, server, model, loadModel, setPage } = useStore();
  const llms = useMemo(() => models.filter((m) => !m.is_mmproj), [models]);
  const [path, setPath] = useState("");
  const [running, setRunning] = useState(false);
  const [live, setLive] = useState<{ done: number; total: number; trials: TuneTrial[] } | null>(null);
  const [result, setResult] = useState<TuneResult | null>(null);

  useEffect(() => {
    api.autotuneLast().then((r) => { if (r) { setResult(r); setPath((p) => p || r.model_path); } }).catch(() => {});
  }, []);
  useEffect(() => { if (!path && server) setPath(server.model_path); }, [server, path]);

  const start = async () => {
    if (!path) return;
    if ((server || model.phase === "loading") && !(await confirmDialog(t("at_confirm"), t("at_confirm_body")))) return;
    setRunning(true);
    setResult(null);
    setLive({ done: 0, total: 0, trials: [] });
    try {
      const params = await api.profileGet(path);
      const r = await api.autotuneRun(params, { prompt_tokens: 1024, gen_tokens: 128, gen_runs: 2, max_trials: 6 }, (p) =>
        setLive((l) => ({ done: p.done, total: p.total, trials: [...(l?.trials ?? []), p.trial] })));
      setResult(r);
    } catch (e) {
      const m = errText(e);
      toast(m === "autotune_pool_busy" ? t("at_err_pool") : m, "error");
    } finally {
      setRunning(false);
      setLive(null);
    }
  };

  const apply = async (tr: TuneTrial) => {
    try {
      await api.profileSave(tr.params);
      toast(t("at_applied"));
      setPage("chat");
      void loadModel({ ...tr.params, api_key: null });
    } catch (e) {
      toast(errText(e), "error");
    }
  };

  const trials = live?.trials ?? result?.trials ?? [];
  const best = result?.best ?? null;
  const base = trials[0];

  return (
    <div className="panel panel-pad" style={{ marginBottom: 16 }}>
      <div className="row" style={{ marginBottom: 10 }}>
        <Wand2 size={16} /><b className="grow">AutoTune</b>
        <select className="select" style={{ maxWidth: 320 }} value={path} disabled={running} onChange={(e) => setPath(e.target.value)}>
          <option value="">{t("chat_select_model")}</option>
          {llms.map((m) => <option key={m.path} value={m.path}>{m.file_name.replace(/\.gguf$/i, "")}</option>)}
        </select>
        {running
          ? <button className="btn" onClick={() => void api.autotuneCancel()}><Square size={13} />{t("cancel")}</button>
          : <button className="btn primary" disabled={!path} onClick={() => void start()}><Play size={13} />{t("at_start")}</button>}
      </div>
      <div className="faint small" style={{ marginBottom: 10 }}>{t("at_intro")}</div>
      {running && <div className="row muted small" style={{ marginBottom: 8 }}><span className="dot loading" />{t("at_running", { done: live?.done ?? 0, total: live?.total || "…" })}</div>}
      {trials.length > 0 && (
        <div className="table-wrap">
          <table className="table">
            <thead>
              <tr>
                <th>{t("at_col_setting")}</th>
                <th className="num">tg tok/s</th>
                <th className="num">pp tok/s</th>
                <th className="num">TTFT</th>
                <th className="num">{t("at_col_load")}</th>
                <th className="num" title={t("at_disk_note")}>{t("at_col_disk")}</th>
                <th className="num">VRAM</th>
                <th className="num">RAM</th>
                <th className="num">CPU / GPU</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {trials.map((tr, i) => {
                const d = base?.tg_tps && tr.tg_tps ? (tr.tg_tps / base.tg_tps - 1) * 100 : null;
                return (
                  <tr key={i}>
                    <td>
                      <div className="row" style={{ gap: 6 }}>
                        <span>{tr.label === "current" ? t("at_current") : tr.changes.join(", ")}</span>
                        {i === best && <span className="badge ok">{t("at_best")}</span>}
                        {tr.offloaded_layers && <span className="badge faint">GPU {tr.offloaded_layers}</span>}
                      </div>
                      {tr.error && <div className="small" style={{ color: "var(--err)" }}>{tr.error}</div>}
                    </td>
                    <td className="num">{num(tr.tg_tps, 2)}{d != null && i > 0 && <span className="faint small"> ({d >= 0 ? "+" : ""}{d.toFixed(1)}%)</span>}</td>
                    <td className="num">{num(tr.pp_tps, 0)}</td>
                    <td className="num">{ms(tr.ttft_ms)}</td>
                    <td className="num">{ms(tr.load_ms)}</td>
                    <td className="num">{tr.load_disk_read != null ? fileSize(tr.load_disk_read) : "—"}</td>
                    <td className="num">{tr.hardware.proc_vram_dedicated_peak != null ? fileSize(tr.hardware.proc_vram_dedicated_peak) : "—"}</td>
                    <td className="num">{tr.hardware.proc_ram_peak != null ? fileSize(tr.hardware.proc_ram_peak) : "—"}</td>
                    <td className="num">{num(tr.hardware.proc_cpu_percent_avg, 0)}% / {num(tr.hardware.gpu_util_avg, 0)}%</td>
                    <td>{!running && !tr.error && i > 0 && <button className="btn sm" onClick={() => void apply(tr)}>{t("at_apply")}</button>}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
      {result && !running && <div className="faint small" style={{ marginTop: 8 }}>{t("at_note")}</div>}
    </div>
  );
}
