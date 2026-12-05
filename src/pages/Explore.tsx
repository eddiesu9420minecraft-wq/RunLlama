import { useCallback, useEffect, useMemo, useState } from "react";
import { Compass, Download, Eye, ExternalLink, Heart, Lock, Search } from "lucide-react";
import { api, errText, type FileOption, type RepoDetail, type RepoSummary, type Snapshot } from "../lib/api";
import { confirmDialog } from "../lib/overlay";
import { bytes, int } from "../lib/format";
import type { TKey } from "../lib/i18n";
import { InfoTip } from "../components/ui";
import { useStore } from "../lib/store";

const SORTS: [string, TKey][] = [["trendingScore", "ex_sort_trending"], ["downloads", "ex_sort_downloads"], ["likes", "ex_sort_likes"], ["lastModified", "ex_sort_updated"]];

/** Rough placement for a file of `size` bytes. Labelled as an estimate in the UI. */
function fitOf(size: number, snap: Snapshot | null): { key: TKey; cls: string } | null {
  if (!snap) return null;
  const gpu = [...snap.gpus].sort((a, b) => b.dedicated_total - a.dedicated_total)[0];
  const vram = gpu?.driver_total ?? gpu?.dedicated_total ?? 0;
  // Weights plus ~15% for KV cache and compute buffers at a modest context.
  const need = size * 1.15;
  if (vram > 0 && need <= vram - 1024 ** 3) return { key: "ex_fit_gpu", cls: "ok" };
  if (need <= vram + snap.ram_total * 0.7) return { key: vram > 0 ? "ex_fit_partial" : "ex_fit_cpu", cls: "" };
  return { key: "ex_fit_too_big", cls: "err" };
}

function params(n: number | null): string {
  if (n == null) return "—";
  return n >= 1e9 ? `${(n / 1e9).toFixed(n >= 1e10 ? 0 : 1)}B` : `${Math.round(n / 1e6)}M`;
}

/** Survives page switches so coming back from Downloads keeps the search and selection. */
const memo: { query: string; sort: string; results: RepoSummary[] | null; selected: string | null; detail: RepoDetail | null } =
  { query: "", sort: "trendingScore", results: null, selected: null, detail: null };

export default function Explore() {
  const { t, toast, setPage, models } = useStore();
  const [query, setQuery] = useState(memo.query);
  const [sort, setSort] = useState(memo.sort);
  const [results, setResults] = useState<RepoSummary[] | null>(memo.results);
  const [searching, setSearching] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(memo.selected);
  const [detail, setDetail] = useState<RepoDetail | null>(memo.detail);
  const [loadingDetail, setLoadingDetail] = useState(false);
  const [snap, setSnap] = useState<Snapshot | null>(null);
  const [hasToken, setHasToken] = useState(false);

  const search = useCallback(async (q: string, s: string) => {
    setSearching(true);
    setError(null);
    try {
      const r = await api.hubSearch(q, s);
      Object.assign(memo, { query: q, sort: s, results: r });
      setResults(r);
    } catch (e) {
      setError(errText(e));
    } finally {
      setSearching(false);
    }
  }, []);

  useEffect(() => {
    if (memo.results == null) void search("", "trendingScore");
    api.hwSnapshot().then(setSnap).catch(() => {});
    api.hubSettings().then((s) => setHasToken(s.has_token)).catch(() => {});
  }, [search]);

  useEffect(() => {
    if (!selected) return;
    memo.selected = selected;
    if (memo.detail?.id === selected) return;
    let alive = true;
    setLoadingDetail(true);
    setDetail(null);
    api.hubRepo(selected)
      .then((d) => { memo.detail = d; if (alive) setDetail(d); })
      .catch((e) => alive && toast(hubError(errText(e), t), "error"))
      .finally(() => alive && setLoadingDetail(false));
    return () => { alive = false; };
  }, [selected, t, toast]);

  // Same file name and size already in the library.
  const owned = useMemo(() => new Set(models.map((m) => `${m.file_name.toLowerCase()}|${m.size_bytes}`)), [models]);
  const isOwned = (o: FileOption) => detail != null && o.files.every((p) => {
    const f = detail.files.find((x) => x.path === p);
    return f && owned.has(`${p.split("/").pop()!.toLowerCase()}|${f.size}`);
  });

  const enqueue = async (opts: FileOption[]) => {
    if (!detail) return;
    const files = detail.files.filter((f) => opts.some((o) => o.files.includes(f.path)));
    try {
      const r = await api.hubEnqueue(detail.id, files);
      if (r.added.length) toast(t("ex_queued", { n: r.added.length }));
      for (const s of r.skipped) toast(`${s.file.split("/").pop()}: ${t(("dl_skip_" + s.reason) as TKey)}${s.path ? ` (${s.path})` : ""}`);
      if (r.added.length) setPage("downloads");
    } catch (e) {
      toast(hubError(errText(e), t), "error");
    }
  };

  const projector = detail?.options.find((o) => o.kind === "mmproj" && /f16/i.test(o.label)) ?? detail?.options.find((o) => o.kind === "mmproj");
  const gated = detail && detail.gated !== "false";

  return (
    <div className="page">
      <div className="page-inner" style={{ maxWidth: 1240 }}>
        <div className="page-head">
          <h1 style={{ flex: "none" }}>{t("nav_explore")}</h1><InfoTip text={t("ex_source_note")} /><span className="grow" />
          <form className="row" style={{ flex: 1, maxWidth: 560 }} onSubmit={(e) => { e.preventDefault(); void search(query, sort); }}>
            <input className="input" placeholder={t("ex_search_ph")} value={query} onChange={(e) => setQuery(e.target.value)} />
            <select className="select" style={{ width: 130 }} value={sort} onChange={(e) => { setSort(e.target.value); void search(query, e.target.value); }}>
              {SORTS.map(([v, k]) => <option key={v} value={v}>{t(k)}</option>)}
            </select>
            <button className="btn primary" disabled={searching} type="submit"><Search size={15} />{t("ex_search")}</button>
          </form>
        </div>

        <div className="explore">
          <div className="panel explore-list">
            {error ? (
              <div className="panel-pad"><div className="note err">{hubError(error, t)}</div></div>
            ) : results == null ? (
              <div className="panel-pad muted">{searching ? t("ex_searching") : ""}</div>
            ) : results.length === 0 ? (
              <div className="panel-pad muted">{t("ex_no_results")}</div>
            ) : (
              <div className="list">
                {results.map((r) => (
                  <button key={r.id} className={"list-row explore-item" + (selected === r.id ? " active" : "")} onClick={() => setSelected(r.id)}>
                    <div style={{ minWidth: 0, flex: 1, textAlign: "left" }}>
                      <div className="ellipsis" style={{ fontWeight: 560 }}>{r.id.split("/")[1]}</div>
                      <div className="faint small ellipsis">{r.id.split("/")[0]}</div>
                    </div>
                    <div className="explore-meta">
                      {r.vision && <span className="badge accent">{t("models_vision")}</span>}
                      {r.gated !== "false" && <span className="badge" title={t("ex_gated")}><Lock size={11} /></span>}
                      <span className="faint small row" style={{ gap: 3 }}><Download size={11} />{compact(r.downloads)}</span>
                      <span className="faint small row" style={{ gap: 3 }}><Heart size={11} />{compact(r.likes)}</span>
                    </div>
                  </button>
                ))}
              </div>
            )}
          </div>

          <div className="panel explore-detail">
            {!selected ? (
              <div className="empty"><div><div className="empty-icon"><Compass size={22} /></div><h3>{t("ex_pick_title")}</h3></div></div>
            ) : loadingDetail || !detail ? (
              <div className="panel-pad muted">{loadingDetail ? t("ex_loading") : ""}</div>
            ) : (
              <div className="panel-pad">
                <div className="row" style={{ flexWrap: "wrap", gap: 8 }}>
                  <h2 style={{ margin: 0 }} className="selectable">{detail.id}</h2>
                  <button className="btn ghost sm" onClick={async () => {
                    if (await confirmDialog(t("link_open_title"), `https://huggingface.co/${detail.id}`)) void api.openExternal(`https://huggingface.co/${detail.id}`);
                  }}><ExternalLink size={13} />Hugging Face</button>
                </div>
                <div className="row" style={{ flexWrap: "wrap", gap: 6, margin: "10px 0 14px" }}>
                  {detail.architecture && <span className="badge">{detail.architecture}</span>}
                  {detail.params != null && <span className="badge">{params(detail.params)} {t("ex_params")}</span>}
                  {detail.context_length != null && <span className="badge">{t("models_col_ctx")} {int(detail.context_length)}</span>}
                  {detail.license && <span className="badge">{t("models_license")}: {detail.license}</span>}
                  {detail.vision && <span className="badge accent"><Eye size={11} style={{ marginRight: 4 }} />{t("models_vision")}</span>}
                  {gated && <span className="badge"><Lock size={11} style={{ marginRight: 4 }} />{t("ex_gated")}</span>}
                </div>
                {gated && !hasToken && (
                  <div className="note warn" style={{ marginBottom: 12 }}>
                    {t("ex_gated_hint")} <button className="btn ghost sm" onClick={() => setPage("downloads")}>{t("nav_downloads")}</button>
                  </div>
                )}
                {detail.options.length === 0 ? (
                  <div className="muted">{t("ex_no_gguf")}</div>
                ) : (
                  <div className="table-wrap">
                    <table className="table">
                      <thead>
                        <tr>
                          <th>{t("ex_col_file")}</th>
                          <th>{t("models_col_quant")}</th>
                          <th className="num">{t("models_col_size")}</th>
                          <th>{t("ex_col_fit")}</th>
                          <th />
                        </tr>
                      </thead>
                      <tbody>
                        {detail.options.map((o) => {
                          const fit = o.kind === "model" ? fitOf(o.size, snap) : null;
                          const have = isOwned(o);
                          return (
                            <tr key={o.key}>
                              <td className="name-cell">
                                <div className="row" style={{ gap: 6 }}>
                                  <span className="ellipsis selectable" title={o.files.join("\n")}>{o.label}</span>
                                  {o.kind === "mmproj" && <span className="badge accent">{t("ex_projector")}</span>}
                                  {!o.complete && <span className="badge err">{t("ex_incomplete")}</span>}
                                  {have && <span className="badge ok">{t("ex_owned")}</span>}
                                </div>
                              </td>
                              <td>{o.quant ?? "—"}</td>
                              <td className="num">{bytes(o.size, 2)}</td>
                              <td>{fit ? <span className={"badge est " + fit.cls} title={t("ex_fit_note")}>{t(fit.key)}</span> : <span className="faint">—</span>}</td>
                              <td>
                                <div className="cell-actions">
                                  <button className="btn sm" disabled={!o.complete || have} onClick={() => void enqueue([o])}><Download size={12} />{t("ex_download")}</button>
                                  {o.kind === "model" && projector && (
                                    <button className="btn sm" disabled={!o.complete || have} title={projector.label} onClick={() => void enqueue([o, projector])}>
                                      <Eye size={12} />{t("ex_download_vision")}
                                    </button>
                                  )}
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
            )}
          </div>
        </div>
      </div>
    </div>
  );
}

function compact(n: number): string {
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)}M`;
  if (n >= 1e3) return `${(n / 1e3).toFixed(1)}k`;
  return String(n);
}

/** Turns backend error codes into sentences. */
export function hubError(msg: string, t: (k: TKey, v?: Record<string, string | number>) => string): string {
  if (msg.startsWith("insufficient_space:")) {
    const [, need, free] = msg.split(":");
    return t("dl_err_space", { need: bytes(Number(need), 2), free: bytes(Number(free), 2) });
  }
  if (msg.startsWith("hub_auth")) return t("dl_err_auth");
  if (msg === "hub_not_found") return t("dl_err_not_found");
  if (msg === "hub_rate_limited") return t("dl_err_rate");
  if (msg === "hub_token_format") return t("dl_err_token_format");
  if (msg.startsWith("sha256_mismatch")) return t("dl_err_sha");
  if (/error sending request|dns|connect/i.test(msg)) return t("dl_err_network");
  return msg;
}
