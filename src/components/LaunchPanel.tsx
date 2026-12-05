import { useEffect, useMemo, useState } from "react";
import { Copy, RotateCcw, X } from "lucide-react";
import { api, errText, type Advice, type DeviceInfo, type LaunchParams, type PoolBudget } from "../lib/api";
import { bytes } from "../lib/format";
import { useStore } from "../lib/store";
import { Fold, InfoTip } from "./ui";

/** Mirrors `LaunchParams::default()` in runllama-core. */
const DEFAULTS: Omit<LaunchParams, "model_path" | "mmproj_path"> = {
  vision: "auto", device: "auto", gpu_layers: "auto", ctx_size: 8192, batch_size: 2048, ubatch_size: 512, threads: -1,
  flash_attn: "auto", cache_type_k: "f16", cache_type_v: "f16", cpu_moe: false, n_cpu_moe: 0, mlock: false,
  no_mmap: false, tensor_split: "", main_gpu: null, fit_target_mib: null, parallel: 1, host: "127.0.0.1",
  port: 0, extra_args: "",
};
const KV_TYPES = ["f16", "q8_0", "q5_1", "q5_0", "q4_1", "q4_0", "iq4_nl", "bf16", "f32"];
const CTX_PRESETS = [2048, 4096, 8192, 16384, 32768, 65536, 131072];

function NumField(p: { label: string; hint?: string; value: number; min?: number; onChange: (n: number) => void }) {
  return (
    <div className="field">
      <label>{p.label}{p.hint && <> <InfoTip text={p.hint} /></>}</label>
      <input className="input" type="number" value={p.value} min={p.min}
        onChange={(e) => p.onChange(e.target.value === "" ? 0 : Number(e.target.value))} />
    </div>
  );
}

export default function LaunchPanel({ modelPath }: { modelPath: string }) {
  const { t, models, setLaunchFor, loadModel, toast, setPage, server, pool, loadExtra } = useStore();
  const [budget, setBudget] = useState<PoolBudget | null>(null);
  // "Load alongside" makes sense when another model is already loaded.
  const canExtra = server != null && server.model_path !== modelPath && !pool.some((x) => x.model_path === modelPath);
  const model = models.find((m) => m.path === modelPath);
  const [p, setP] = useState<LaunchParams | null>(null);
  const [advice, setAdvice] = useState<Advice | null>(null);
  const [devices, setDevices] = useState<DeviceInfo[]>([]);
  const [command, setCommand] = useState("");
  const [cmdError, setCmdError] = useState("");
  const [apiKey, setApiKey] = useState("");
  const mmprojs = useMemo(() => models.filter((m) => m.is_mmproj), [models]);

  useEffect(() => {
    api.profileGet(modelPath).then(setP).catch((e) => toast(errText(e), "error"));
    api.activeServerExe().then((exe) => api.backendProbe(exe)).then((pr) => setDevices(pr.devices)).catch(() => setDevices([]));
  }, [modelPath, toast]);

  // Estimate and command preview follow the form (debounced).
  useEffect(() => {
    if (!p) return;
    const id = window.setTimeout(() => {
      api.advise(p.model_path, p.ctx_size, p.cache_type_k).then(setAdvice).catch(() => setAdvice(null));
      if (canExtra) api.poolBudget({ ...p, vision: p.vision === "cpu" ? "cpu" : "gpu" }).then(setBudget).catch(() => setBudget(null));
      api.commandPreview({ ...p, api_key: apiKey || null })
        .then((c) => { setCommand(c); setCmdError(""); })
        .catch((e) => { setCommand(""); setCmdError(errText(e)); });
    }, 250);
    return () => window.clearTimeout(id);
  }, [p, apiKey, canExtra]);

  if (!p || !model) return null;
  const set = (patch: Partial<LaunchParams>) => setP({ ...p, ...patch });
  const lan = p.host !== "127.0.0.1";
  const close = () => setLaunchFor(null);

  const saveAndLoad = async () => {
    try {
      await api.profileSave(p);
    } catch (e) {
      toast(errText(e), "error");
      return;
    }
    close();
    setPage("chat");
    void loadModel({ ...p, api_key: apiKey || null });
  };

  const saveAndLoadExtra = async () => {
    try {
      await api.profileSave(p);
    } catch (e) {
      toast(errText(e), "error");
      return;
    }
    if (await loadExtra({ ...p, api_key: null })) {
      toast(t("pool_loading_toast"));
      close();
    }
  };

  const reset = () => setP({ ...DEFAULTS, model_path: p.model_path, mmproj_path: model.mmproj_path });

  const noteText = (n: string): string | null => {
    switch (n) {
      case "full_gpu": return t("lp_note_full_gpu");
      case "partial_offload": return t("lp_note_partial");
      case "cpu_only": return t("lp_note_cpu_only");
      case "reduce_ctx": return advice?.alt_ctx_full_offload ? t("lp_note_reduce_ctx", { n: advice.alt_ctx_full_offload }) : null;
      case "quantize_kv": return advice?.alt_layers_kv_q8 ? t("lp_note_kv_q8", { n: advice.alt_layers_kv_q8 }) : null;
      case "exceeds_memory": return t("lp_note_exceeds");
      case "moe_cpu_experts": return t("lp_note_moe");
      case "missing_metadata": return t("lp_note_missing");
      default: return null;
    }
  };

  return (
    <>
      <div className="scrim" onClick={close} />
      <aside className="drawer">
        <div className="drawer-head">
          <h3 className="ellipsis">{t("lp_title")} — {model.file_name.replace(/\.gguf$/i, "")}</h3>
          <button className="btn ghost icon" onClick={close} title={t("close")}><X size={16} /></button>
        </div>
        <div className="drawer-body">
          <h2>{t("lp_memory_plan")} <span className="badge est">{t("estimate")}</span> <InfoTip text={t("lp_estimate_note")} /></h2>
          {advice && (
            <div className="panel panel-pad" style={{ marginBottom: 6 }}>
              <div className="row">
                <span className="grow">{t("lp_suggest_layers")}</span>
                <b style={{ fontVariantNumeric: "tabular-nums" }}>{advice.suggested_gpu_layers} / {advice.layers_total}</b>
                <button className="btn sm" onClick={() => set({ gpu_layers: String(advice.suggested_gpu_layers) })}>{t("lp_apply")}</button>
              </div>
              <Fold title={t("chat_details")}>
              <dl className="kv">
                <dt>{t("lp_model_weights")}</dt><dd>{bytes(advice.model_bytes, 2)}</dd>
                <dt>{t("lp_kv_cache")} ({advice.ctx_size} · {advice.kv_type})</dt><dd>{bytes(advice.kv_bytes, 2)}</dd>
                <dt>{t("lp_overhead")}</dt><dd>{bytes(advice.overhead_bytes)}</dd>
                <dt>{t("lp_reserve")}</dt><dd>{bytes(advice.reserve_bytes)}</dd>
                <dt>{t("lp_vram_free")}</dt><dd>{bytes(advice.vram_free, 2)} / {bytes(advice.vram_total, 2)}</dd>
              </dl>
              </Fold>
              <div style={{ display: "grid", gap: 6 }}>
                {advice.notes.map((n) => {
                  const text = noteText(n);
                  if (!text) return null;
                  const warn = n === "exceeds_memory" || n === "partial_offload" || n === "cpu_only";
                  return (
                    <div key={n} className={"note" + (warn ? " warn" : "")}>
                      {text}
                      {n === "reduce_ctx" && advice.alt_ctx_full_offload && (
                        <button className="btn sm" style={{ marginLeft: 8 }} onClick={() => set({ ctx_size: advice.alt_ctx_full_offload! })}>{t("lp_apply")}</button>
                      )}
                      {n === "quantize_kv" && (
                        <button className="btn sm" style={{ marginLeft: 8 }} onClick={() => set({ cache_type_k: "q8_0", cache_type_v: "q8_0" })}>{t("lp_apply")}</button>
                      )}
                      {n === "moe_cpu_experts" && (
                        <button className="btn sm" style={{ marginLeft: 8 }} onClick={() => set({ cpu_moe: true })}>{t("lp_apply")}</button>
                      )}
                    </div>
                  );
                })}
              </div>
            </div>
          )}

          <h2>llama.cpp</h2>
          <div className="form-grid">
            <div className="field">
              <label>{t("lp_device")}</label>
              <select className="select" value={p.device} onChange={(e) => set({ device: e.target.value })}>
                <option value="auto">{t("auto")}</option>
                {devices.map((d) => <option key={d.id} value={d.id}>{d.id} — {d.name}</option>)}
                {devices.length > 1 && <option value={devices.map((d) => d.id).join(",")}>{devices.map((d) => d.id).join(" + ")}</option>}
                <option value="cpu">{t("lp_device_cpu")}</option>
              </select>
            </div>
            <div className="field">
              <label>{t("lp_gpu_layers")} <InfoTip text={t("lp_gpu_layers_hint")} /></label>
              <input className="input" value={p.gpu_layers} disabled={p.device === "cpu"} onChange={(e) => set({ gpu_layers: e.target.value.trim() })} />
            </div>
            <div className="field">
              <label>{t("lp_ctx")} <InfoTip text={t("lp_ctx_hint") + (model.ctx_train ? ` · max ${model.ctx_train}` : "")} /></label>
              <input className="input" type="number" min={0} list="ctx-presets" value={p.ctx_size} onChange={(e) => set({ ctx_size: Number(e.target.value) || 0 })} />
              <datalist id="ctx-presets">{CTX_PRESETS.map((c) => <option key={c} value={c} />)}</datalist>
            </div>
            <div className="field">
              <label>{t("models_mmproj")}</label>
              <select className="select" value={p.mmproj_path ?? ""} onChange={(e) => set({ mmproj_path: e.target.value || null })}>
                <option value="">{t("none")}</option>
                {mmprojs.map((m) => <option key={m.path} value={m.path}>{m.file_name}</option>)}
              </select>
            </div>
            {p.mmproj_path && (
              <div className="field">
                <label>{t("lp_vision")} <InfoTip text={t(p.vision === "cpu" ? "lp_vision_cpu_hint" : p.vision === "gpu" ? "lp_vision_gpu_hint" : "lp_vision_auto_hint")} /></label>
                <select className="select" value={p.vision === "defer" ? "auto" : p.vision} onChange={(e) => set({ vision: e.target.value })}>
                  <option value="auto">{t("lp_vision_auto")}</option>
                  <option value="gpu">{t("lp_vision_gpu")}</option>
                  <option value="cpu">{t("lp_vision_cpu")}</option>
                </select>
              </div>
            )}
          </div>

          <div style={{ height: 14 }} />
          <Fold title={t("lp_advanced")}>
          <div className="form-grid">
            <NumField label={t("lp_batch")} value={p.batch_size} min={1} onChange={(n) => set({ batch_size: n })} />
            <NumField label={t("lp_ubatch")} value={p.ubatch_size} min={1} onChange={(n) => set({ ubatch_size: n })} />
            <NumField label={t("lp_threads")} hint={t("lp_threads_hint")} value={p.threads} min={-1} onChange={(n) => set({ threads: n })} />
            <div className="field">
              <label>{t("lp_flash")}</label>
              <select className="select" value={p.flash_attn} onChange={(e) => set({ flash_attn: e.target.value })}>
                <option value="auto">{t("auto")}</option><option value="on">{t("on")}</option><option value="off">{t("off")}</option>
              </select>
            </div>
            <div className="field">
              <label>{t("lp_kv_k")}</label>
              <select className="select" value={p.cache_type_k} onChange={(e) => set({ cache_type_k: e.target.value })}>
                {KV_TYPES.map((k) => <option key={k}>{k}</option>)}
              </select>
            </div>
            <div className="field">
              <label>{t("lp_kv_v")}</label>
              <select className="select" value={p.cache_type_v} onChange={(e) => set({ cache_type_v: e.target.value })}>
                {KV_TYPES.map((k) => <option key={k}>{k}</option>)}
              </select>
            </div>

            <label className="check"><input type="checkbox" checked={p.cpu_moe} onChange={(e) => set({ cpu_moe: e.target.checked })} />{t("lp_cpu_moe")}</label>
            <label className="check"><input type="checkbox" checked={p.mlock} onChange={(e) => set({ mlock: e.target.checked })} />{t("lp_mlock")}</label>
            <label className="check"><input type="checkbox" checked={p.no_mmap} onChange={(e) => set({ no_mmap: e.target.checked })} />{t("lp_no_mmap")}</label>
            <NumField label={t("lp_n_cpu_moe")} value={p.n_cpu_moe} min={0} onChange={(n) => set({ n_cpu_moe: n })} />
            <div className="field">
              <label>{t("lp_fit_target")}</label>
              <input className="input" type="number" min={0} placeholder="1024" value={p.fit_target_mib ?? ""}
                onChange={(e) => set({ fit_target_mib: e.target.value === "" ? null : Number(e.target.value) })} />
            </div>
            <div className="field">
              <label>{t("lp_tensor_split")}</label>
              <input className="input" placeholder="3,1" value={p.tensor_split} onChange={(e) => set({ tensor_split: e.target.value.trim() })} />
            </div>
          </div>
          <div className="field" style={{ marginTop: 12 }}>
            <label>{t("lp_extra")} <InfoTip text={t("lp_extra_hint")} /></label>
            <input className="input mono" value={p.extra_args} onChange={(e) => set({ extra_args: e.target.value })} spellCheck={false} />
          </div>
          </Fold>

          <Fold title={t("lp_network")} open={lan}>
          <div className="form-grid">
            <div className="field">
              <label>{t("lp_host")}</label>
              <select className="select" value={lan ? "0.0.0.0" : "127.0.0.1"} onChange={(e) => set({ host: e.target.value })}>
                <option value="127.0.0.1">{t("lp_host_local")}</option>
                <option value="0.0.0.0">{t("lp_host_lan")}</option>
              </select>
            </div>
            <NumField label={t("lp_port")} hint={t("lp_port_hint")} value={p.port} min={0} onChange={(n) => set({ port: Math.max(0, Math.min(65535, n)) })} />
            <div className="field">
              <label>{t("lp_api_key")} <InfoTip text={t("lp_api_key_hint")} /></label>
              <input className="input mono" type="password" value={apiKey} onChange={(e) => setApiKey(e.target.value)} autoComplete="off" />
            </div>
          </div>
          </Fold>
          {lan && <div className="note warn" style={{ marginBottom: 10 }}>{t("lp_lan_warn")}</div>}

          {cmdError && <div className="note err">{cmdError}</div>}
          <Fold title={t("lp_command")}>
          {cmdError ? null : (
            <div style={{ position: "relative" }}>
              <div className="codeblock" style={{ paddingRight: 40 }}>{command}</div>
              <button className="btn ghost sm icon" style={{ position: "absolute", top: 6, right: 6 }} title={t("copy")}
                onClick={() => { void api.clipboardWriteText(command); toast(t("copied")); }}><Copy size={14} /></button>
            </div>
          )}
          </Fold>
        </div>
        {canExtra && budget && (
          <div className={"note" + (budget.ok ? "" : " warn")} style={{ margin: "0 16px 10px" }} title={t("pool_budget_note")}>
            {t(budget.ok ? "pool_budget_ok" : "pool_budget_no", { need: bytes(budget.need, 1), avail: bytes(budget.available, 1) })}
          </div>
        )}
        <div className="drawer-foot">
          <button className="btn ghost" onClick={reset}><RotateCcw size={14} />{t("lp_reset")}</button>
          <div className="grow" />
          <button className="btn" onClick={close}>{t("cancel")}</button>
          <button className="btn" disabled={!!cmdError} onClick={async () => { try { await api.profileSave(p); toast(t("save")); close(); } catch (e) { toast(errText(e), "error"); } }}>{t("save")}</button>
          {canExtra && <button className="btn" disabled={!!cmdError || (budget != null && !budget.ok)} title={t("pool_load_hint")} onClick={() => void saveAndLoadExtra()}>{t("pool_load")}</button>}
          <button className="btn primary" disabled={!!cmdError} onClick={saveAndLoad}>{t("lp_save_load")}</button>
        </div>
      </aside>
    </>
  );
}
