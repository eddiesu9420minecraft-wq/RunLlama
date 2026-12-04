import { useEffect, useMemo, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { FolderOpen, FolderSearch, Import, Layers, Play, RefreshCw, SlidersHorizontal, Square, Trash2, X } from "lucide-react";
import { openMenu } from "../lib/overlay";
import { useElapsed } from "../components/LoadStatus";
import { api, errText, type ModelRow } from "../lib/api";
import { bytes, dirName, int } from "../lib/format";
import { useStore } from "../lib/store";

export default function Models() {
  const { t, models, refreshModels, model, loadModelByPath, unloadModel, reopenFailure, setLaunchFor, toast, setPage, pool, unloadExtra, server } = useStore();
  const elapsed = useElapsed(model.phase === "loading" ? model.load_started_ms : null);
  // Guards the gap between a click and the runtime's first state event.
  const [requesting, setRequesting] = useState<string | null>(null);
  const requestLoad = async (path: string) => {
    if (requesting) return;
    setRequesting(path);
    try { await loadModelByPath(path); } finally { setRequesting(null); }
  };
  const [busy, setBusy] = useState(false);
  const [filter, setFilter] = useState("");
  const [removing, setRemoving] = useState<ModelRow | null>(null);
  const [deleteFile, setDeleteFile] = useState(false);

  const rows = useMemo(() => {
    const q = filter.trim().toLowerCase();
    return models.filter((m) => !m.is_mmproj && (!q || m.file_name.toLowerCase().includes(q) || (m.arch ?? "").includes(q)));
  }, [models, filter]);

  const run = async (fn: () => Promise<string | void>) => {
    setBusy(true);
    try {
      const msg = await fn();
      await refreshModels();
      if (msg) toast(msg);
    } catch (e) {
      toast(errText(e), "error");
    } finally {
      setBusy(false);
    }
  };

  // Files added or removed while RunLlama runs (e.g. a downloaded mmproj) show up when this page opens.
  useEffect(() => {
    void api.modelsScan().then(() => refreshModels()).catch(() => {});
  }, [refreshModels]);

  const scan = () => run(async () => {
    const r = await api.modelsScan();
    return `${t("models_scan_done")} · ${r.found} (+${r.added} / -${r.removed})`;
  });
  const discover = () => run(async () => {
    await api.discovery(true);
    return t("models_scan_done");
  });
  const importFile = async () => {
    const picked = await open({ multiple: false, filters: [{ name: "GGUF", extensions: ["gguf"] }] });
    if (typeof picked !== "string") return;
    await run(async () => { await api.modelImport(picked); });
  };
  const confirmRemove = async () => {
    if (!removing) return;
    const m = removing;
    setRemoving(null);
    await run(async () => { await api.modelDelete(m.path, deleteFile); });
  };

  return (
    <div className="page">
      <div className="page-inner">
        <div className="page-head">
          <h1>{t("models_title")}</h1>
          <input className="input" style={{ width: 200 }} placeholder={t("models_filter")} value={filter} onChange={(e) => setFilter(e.target.value)} />
          <button className="btn" disabled={busy} onClick={discover}><FolderSearch size={15} />{t("models_discover")}</button>
          <button className="btn" disabled={busy} onClick={scan}><RefreshCw size={15} />{t("models_scan")}</button>
          <button className="btn primary" disabled={busy} onClick={importFile}><Import size={15} />{t("models_import")}</button>
        </div>

        {rows.length === 0 ? (
          <div className="panel panel-pad muted">{t("models_empty")}</div>
        ) : (
          <div className="panel table-wrap">
            <table className="table">
              <thead>
                <tr>
                  <th>{t("models_col_name")}</th>
                  <th>{t("models_col_arch")}</th>
                  <th>{t("models_col_quant")}</th>
                  <th className="num">{t("models_col_size")}</th>
                  <th className="num wide-only">{t("models_col_ctx")}</th>
                  <th className="num">{t("models_col_speed")}</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {rows.map((m) => {
                  // One runtime, one state: this row is whatever the ModelManager says it is.
                  const phase = model.model_path === m.path ? model.phase : "idle";
                  const extra = pool.find((x) => x.model_path === m.path) ?? null;
                  if (extra) {
                    return (
                      <tr key={m.path}>
                        <td className="name-cell">
                          <div className="row" style={{ gap: 6 }}>
                            <span className="ellipsis" style={{ fontWeight: 560 }} title={m.name ?? m.file_name}>{m.file_name.replace(/\.gguf$/i, "")}</span>
                            <span className={"badge" + (extra.phase === "ready" ? " ok" : extra.phase === "failed" ? " err" : " accent")} title={extra.failure?.message}>
                              {t("pool_tag")} · {t(extra.phase === "ready" ? "status_ready" : extra.phase === "failed" ? "status_failed" : "status_loading")}
                            </span>
                            {extra.info?.offloaded_layers && <span className="badge faint">GPU {extra.info.offloaded_layers}</span>}
                          </div>
                          <div className="faint small ellipsis selectable" title={m.path}>{dirName(m.path)}</div>
                        </td>
                        <td>{m.arch ?? "—"}</td>
                        <td>{m.quant ?? "—"}</td>
                        <td className="num">{bytes(m.size_bytes, 2)}</td>
                        <td className="num wide-only">{int(m.ctx_train)}</td>
                        <td className="num">{m.measured_tps != null ? `${m.measured_tps.toFixed(1)} tok/s` : "—"}</td>
                        <td>
                          <div className="cell-actions">
                            <button className="btn sm" onClick={() => void unloadExtra(m.path)}><Square size={12} />{t(extra.phase === "loading" ? "load_cancel" : "unload")}</button>
                          </div>
                        </td>
                      </tr>
                    );
                  }
                  return (
                    <tr key={m.path} onContextMenu={(e) => openMenu(e, [
                      { label: phase === "failed" ? t("retry") : t("menu_start"), icon: <Play size={14} />, disabled: phase === "ready" || phase === "loading" || phase === "unloading" || requesting !== null, action: () => void requestLoad(m.path) },
                      { label: phase === "loading" ? t("load_cancel") : t("menu_stop"), icon: <Square size={14} />, disabled: phase !== "ready" && phase !== "loading", action: () => void unloadModel() },
                      { label: t("menu_settings"), icon: <SlidersHorizontal size={14} />, action: () => setLaunchFor(m.path) },
                      ...(server && server.model_path !== m.path && !m.is_mmproj ? [{ label: t("pool_load_menu"), icon: <Layers size={14} />, action: () => setLaunchFor(m.path) }] : []),
                      { label: t("menu_open_folder"), icon: <FolderOpen size={14} />, action: () => void api.revealPath(m.path).catch((err) => toast(errText(err), "error")) },
                      "sep",
                      { label: t("menu_remove"), icon: <Trash2 size={14} />, danger: true, action: () => { setDeleteFile(false); setRemoving(m); } },
                    ])}>
                      <td className="name-cell">
                        <div className="row" style={{ gap: 6 }}>
                          <span className="ellipsis" style={{ fontWeight: 560 }} title={m.name ?? m.file_name}>{m.file_name.replace(/\.gguf$/i, "")}</span>
                          {phase === "ready" && <span className="badge ok">{t("status_ready")}</span>}
                          {phase === "loading" && <span className="badge accent"><span className="dot loading" />{t("status_loading")} · {elapsed}</span>}
                          {phase === "unloading" && <span className="badge">{t("status_unloading")}</span>}
                          {phase === "failed" && <button className="badge err" title={model.failure?.message} onClick={reopenFailure}>{t("status_failed")} · {t("load_view_error")}</button>}
                          {phase === "idle" && <span className="badge faint">{t("status_idle")}</span>}
                          {m.mmproj_path && <span className="badge accent" title={m.mmproj_path}>{t("models_vision")}</span>}
                          {(m.expert_count ?? 0) > 1 && <span className="badge">{t("models_moe")}</span>}
                        </div>
                        <div className="faint small ellipsis selectable" title={m.path}>
                          {dirName(m.path)}{m.license ? ` · ${t("models_license")}: ${m.license}` : ""}
                        </div>
                      </td>
                      <td>{m.arch ?? "—"}{m.size_label ? <span className="faint"> · {m.size_label}</span> : null}</td>
                      <td>{m.quant ?? "—"}</td>
                      <td className="num">{bytes(m.size_bytes, 2)}</td>
                      <td className="num wide-only">{int(m.ctx_train)}</td>
                      <td className="num">
                        {m.measured_tps != null
                          ? <span title={t("measured")}>{m.measured_tps.toFixed(1)} tok/s</span>
                          : <button className="btn ghost sm faint" title={t("nav_bench")} onClick={() => setPage("bench")}>{t("models_not_benchmarked")}</button>}
                      </td>
                      <td>
                        <div className="cell-actions">
                          {phase === "ready" ? (
                            <button className="btn sm" onClick={() => void unloadModel()}><Square size={12} />{t("unload")}</button>
                          ) : phase === "loading" ? (
                            <button className="btn sm" onClick={() => void unloadModel()}><X size={12} />{t("load_cancel")}</button>
                          ) : (
                            <button className="btn sm" disabled={phase === "unloading" || requesting !== null} onClick={() => void requestLoad(m.path)}>
                              <Play size={12} />{phase === "failed" ? t("retry") : t("load")}
                            </button>
                          )}
                          <button className="btn sm icon" title={t("models_settings")} onClick={() => setLaunchFor(m.path)}><SlidersHorizontal size={13} /></button>
                          <button className="btn sm icon ghost" title={t("models_remove_title")} onClick={() => { setDeleteFile(false); setRemoving(m); }}><Trash2 size={13} /></button>
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {removing && (
        <>
          <div className="scrim" onClick={() => setRemoving(null)} />
          <div className="dialog">
            <h3>{t("models_remove_title")}</h3>
            <div className="codeblock" style={{ marginBottom: 12 }}>{removing.path}</div>
            <label className="check"><input type="radio" checked={!deleteFile} onChange={() => setDeleteFile(false)} />{t("models_remove_index")}</label>
            <label className="check"><input type="radio" checked={deleteFile} onChange={() => setDeleteFile(true)} />{t("models_remove_file")} ({bytes(removing.size_bytes, 2)})</label>
            {deleteFile && <div className="note err" style={{ marginTop: 8 }}>{t("models_remove_warn")}</div>}
            <div className="row" style={{ justifyContent: "flex-end", marginTop: 16 }}>
              <button className="btn" onClick={() => setRemoving(null)}>{t("cancel")}</button>
              <button className={"btn " + (deleteFile ? "danger" : "primary")} onClick={confirmRemove}>{t("delete")}</button>
            </div>
          </div>
        </>
      )}
    </div>
  );
}
