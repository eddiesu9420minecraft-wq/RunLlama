import { useEffect, useState } from "react";
import { save } from "@tauri-apps/plugin-dialog";
import { Download, Play, Square, Trash2 } from "lucide-react";
import { api, errText, type BenchConfig, type BenchProgress, type BenchmarkRow } from "../lib/api";
import { bytes, dateTime, int, ms, num } from "../lib/format";
import { useStore } from "../lib/store";
import { Fold, InfoTip } from "../components/ui";
import AutoTune from "../components/AutoTune";

const DEFAULT_PROMPT = "Write a detailed, well-structured explanation of how a transformer language model generates text, covering tokenization, embeddings, attention, the feed-forward layers and sampling. Use several paragraphs.";

function Result({ row }: { row: BenchmarkRow }) {
  const { t, toast, lang } = useStore();
  const r = row.result;
  const h = r.hardware;
  const s = r.summary;
  const f = (v: number | null, d = 1, u = "") => num(v, d, u);
  const exportAs = async (format: "json" | "csv" | "log") => {
    const ext = format === "log" ? "log" : format;
    const path = await save({ defaultPath: `runllama-bench-${r.model_name}-${row.id}.${ext}`, filters: [{ name: ext.toUpperCase(), extensions: [ext] }] });
    if (!path) return;
    try {
      await api.benchExport(row.id, format, path);
      toast(`${t("bench_exported")}: ${path}`);
    } catch (e) {
      toast(errText(e), "error");
    }
  };
  return (
    <div className="panel panel-pad">
      <div className="row" style={{ marginBottom: 12 }}>
        <b className="grow ellipsis">{r.model_name}</b>
        <span className="badge ok">{t("measured")}</span>
        <span className="faint small">{dateTime(row.created_at, lang)}</span>
      </div>
      <div className="bench-hero">
        <div><div className="mon-val">{f(s.gen_tps_avg, 2)}</div><div className="faint small">{t("bench_gen_speed")} · tok/s</div></div>
        <div><div className="mon-val">{f(s.prompt_tps_avg, 1)}</div><div className="faint small">{t("bench_prompt_speed")} · tok/s</div></div>
        <div><div className="mon-val">{ms(s.ttft_ms_avg)}</div><div className="faint small">{t("bench_ttft")}</div></div>
        <div><div className="mon-val">{bytes(h.proc_vram_dedicated_peak, 1)}</div><div className="faint small">{t("bench_vram")}</div></div>
      </div>
      <Fold title={t("chat_details")}>
      <div className="split" style={{ gap: 28 }}>
        <dl className="kv">
          <dt>{t("bench_gen_speed")}</dt><dd>{f(s.gen_tps_avg, 2, "tok/s")} <span className="faint">({f(s.gen_tps_min)}–{f(s.gen_tps_max)})</span></dd>
          <dt>{t("bench_tokens")}</dt><dd>{int(s.gen_tokens_total)}</dd>
          <dt>{t("bench_infer_time")}</dt><dd>{ms(s.total_ms)}</dd>
          <dt>{t("bench_load_time")}</dt><dd>{ms(r.load_ms)}</dd>
          <dt>{t("chat_context")}</dt><dd>{int(r.n_ctx)}</dd>
          <dt>{t("bench_layers")}</dt><dd>{r.offloaded_layers ?? "—"}</dd>
        </dl>
        <dl className="kv">
          <dt>{t("bench_vram")}</dt><dd>{bytes(h.proc_vram_dedicated_peak, 2)} <span className="faint">/ {bytes(h.vram_total, 2)}</span></dd>
          <dt>{t("bench_shared")}</dt><dd>{bytes(h.proc_vram_shared_peak, 2)}</dd>
          <dt>{t("bench_ram")}</dt><dd>{bytes(h.proc_ram_peak, 2)}</dd>
          <dt>{t("bench_cpu")}</dt><dd>{f(h.cpu_percent_avg, 0)}%</dd>
          <dt>{t("bench_gpu")}</dt><dd>{f(h.gpu_util_avg, 0)}% / {f(h.gpu_util_peak, 0)}%</dd>
          <dt>{t("bench_temp")}</dt><dd>{h.gpu_temp_peak == null ? t("mon_unsupported") : `${h.gpu_temp_peak.toFixed(0)} °C`}</dd>
          <dt>{t("bench_power")}</dt><dd>{h.gpu_power_avg == null ? t("mon_unsupported") : `${f(h.gpu_power_avg)} / ${f(h.gpu_power_peak)} W`}</dd>
          <dt>GPU</dt><dd className="ellipsis">{h.gpu_name ?? "—"}</dd>
        </dl>
      </div>
      <table className="table" style={{ marginTop: 12 }}>
        <thead><tr><th>#</th><th className="num">{t("bench_prompt_speed")}</th><th className="num">{t("bench_gen_speed")}</th><th className="num">tokens</th><th className="num">{t("bench_ttft")}</th><th className="num">{t("bench_infer_time")}</th></tr></thead>
        <tbody>
          {r.runs.map((x, i) => (
            <tr key={i}><td>{i + 1}</td><td className="num">{f(x.prompt_tps, 1)}</td><td className="num">{f(x.gen_tps, 2)}</td><td className="num">{int(x.gen_tokens)}</td><td className="num">{ms(x.ttft_ms)}</td><td className="num">{ms(x.total_ms)}</td></tr>
          ))}
        </tbody>
      </table>
      </Fold>
      <div className="row" style={{ marginTop: 4 }}>
        <button className="btn sm" onClick={() => void exportAs("json")}><Download size={13} />{t("bench_export_json")}</button>
        <button className="btn sm" onClick={() => void exportAs("csv")}><Download size={13} />{t("bench_export_csv")}</button>
        <button className="btn sm" onClick={() => void exportAs("log")}><Download size={13} />{t("bench_export_log")}</button>
      </div>
    </div>
  );
}

export default function Benchmark() {
  const { t, server, toast, refreshModels, setPage, lang } = useStore();
  const [cfg, setCfg] = useState<BenchConfig>({ prompt: DEFAULT_PROMPT, max_tokens: 256, runs: 3, warmup: true });
  const [running, setRunning] = useState(false);
  const [progress, setProgress] = useState<BenchProgress[]>([]);
  const [history, setHistory] = useState<BenchmarkRow[]>([]);
  const [selected, setSelected] = useState<number | null>(null);

  const refresh = async () => setHistory(await api.benchList());
  useEffect(() => { void refresh(); }, []);

  const start = async () => {
    setRunning(true);
    setProgress([]);
    try {
      const row = await api.benchRun(cfg, (p) => setProgress((x) => [...x, p]));
      await refresh();
      setSelected(row.id);
      void refreshModels();
    } catch (e) {
      toast(errText(e), "error");
    } finally {
      setRunning(false);
    }
  };

  const current = history.find((h) => h.id === selected) ?? history[0];

  return (
    <div className="page">
      <div className="page-inner">
        <div className="page-head"><h1>{t("bench_title")}</h1><InfoTip text={t("bench_intro")} /></div>

        <div className="panel panel-pad">
          {!server ? (
            <div className="row">
              <span className="muted grow">{t("bench_need_model")}</span>
              <button className="btn" onClick={() => setPage("models")}>{t("nav_models")}</button>
            </div>
          ) : (
            <>
              <div className="row" style={{ marginBottom: 12 }}>
                <span className="dot ok" /><b className="grow ellipsis">{server.model_name}</b>
                <span className="faint small">ctx {server.n_ctx ?? "—"} · GPU {server.offloaded_layers ?? "—"}</span>
              </div>
              <div className="form-grid" style={{ marginBottom: 12 }}>
                <div className="field"><label>{t("bench_runs")}</label>
                  <input className="input" type="number" min={1} max={50} value={cfg.runs} disabled={running} onChange={(e) => setCfg({ ...cfg, runs: Math.max(1, Math.min(50, Number(e.target.value) || 1)) })} /></div>
                <div className="field"><label>{t("bench_max_tokens")}</label>
                  <input className="input" type="number" min={1} max={8192} value={cfg.max_tokens} disabled={running} onChange={(e) => setCfg({ ...cfg, max_tokens: Math.max(1, Math.min(8192, Number(e.target.value) || 1)) })} /></div>
                <label className="check" style={{ alignSelf: "end" }}><input type="checkbox" checked={cfg.warmup} disabled={running} onChange={(e) => setCfg({ ...cfg, warmup: e.target.checked })} />{t("bench_warmup")}</label>
              </div>
              <Fold title={t("bench_prompt")}>
                <textarea className="textarea" rows={2} value={cfg.prompt} disabled={running} onChange={(e) => setCfg({ ...cfg, prompt: e.target.value })} />
              </Fold>
              <div className="row">
                {running
                  ? <button className="btn" onClick={() => void api.benchCancel()}><Square size={13} />{t("cancel")}</button>
                  : <button className="btn primary" disabled={!cfg.prompt.trim()} onClick={() => void start()}><Play size={13} />{t("bench_start")}</button>}
                {running && <span className="row muted small"><span className="dot loading" />{t("bench_running")} {progress.length}/{cfg.runs}</span>}
                {progress.map((p) => (
                  <span className="badge" key={p.run}>{t("bench_run_n", { n: p.run })}: {num(p.stats.gen_tps, 1)} tok/s</span>
                ))}
              </div>
            </>
          )}
        </div>

        <AutoTune />

        <h2>{t("bench_history")}</h2>
        {history.length === 0 ? <div className="panel panel-pad muted">{t("bench_none")}</div> : (
          <>
            {current && <Result row={current} />}
            <div className="panel table-wrap" style={{ marginTop: 16 }}>
              <table className="table">
                <thead><tr><th>{t("models_col_name")}</th><th className="num">{t("bench_gen_speed")}</th><th className="num">{t("bench_prompt_speed")}</th><th className="num">{t("bench_vram")}</th><th className="num">{t("bench_layers")}</th><th className="wide-only" /><th /></tr></thead>
                <tbody>
                  {history.map((h) => (
                    <tr key={h.id} onClick={() => setSelected(h.id)} style={current?.id === h.id ? { background: "var(--active)" } : undefined}>
                      <td className="ellipsis" style={{ maxWidth: 300 }}>{h.model_name}</td>
                      <td className="num">{num(h.result.summary?.gen_tps_avg, 2)} tok/s</td>
                      <td className="num">{num(h.result.summary?.prompt_tps_avg, 0)} tok/s</td>
                      <td className="num">{bytes(h.result.hardware?.proc_vram_dedicated_peak, 2)}</td>
                      <td className="num">{h.result.offloaded_layers ?? "—"}</td>
                      <td className="num faint small wide-only">{dateTime(h.created_at, lang)}</td>
                      <td><div className="cell-actions"><button className="btn ghost sm icon" title={t("delete")} onClick={async (e) => { e.stopPropagation(); await api.benchDelete(h.id); await refresh(); void refreshModels(); }}><Trash2 size={13} /></button></div></td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
