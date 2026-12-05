import { useCallback, useEffect, useMemo, useState } from "react";
import {
  Ban, BarChart3, Copy, Eraser, KeyRound, Pencil, Play, Plus, Power, PowerOff, RotateCcw, RotateCw, Square, Trash2, X,
} from "lucide-react";
import {
  api, errText, type ApiKey, type ApiLimits, type ApiOverview, type IssuedKey, type KeySpec, type KeyStats, type UsageRow,
} from "../lib/api";
import { confirmDialog } from "../lib/overlay";
import { baseName, dateTime, int, num } from "../lib/format";
import type { TKey } from "../lib/i18n";
import { Fold, InfoTip } from "../components/ui";
import { useStore } from "../lib/store";

const NO_LIMITS: ApiLimits = { daily_tokens: null, monthly_tokens: null, total_tokens: null, rpm: null, tpm: null, max_concurrent: null };
const LIMIT_FIELDS: { k: keyof ApiLimits; label: TKey }[] = [
  { k: "daily_tokens", label: "am_daily" },
  { k: "monthly_tokens", label: "am_monthly" },
  { k: "total_tokens", label: "am_total" },
  { k: "rpm", label: "am_rpm" },
  { k: "tpm", label: "am_tpm" },
  { k: "max_concurrent", label: "am_concurrent" },
];

const nowSec = () => Math.floor(Date.now() / 1000);
const isExpired = (k: ApiKey) => k.status === "active" && k.expires_at != null && nowSec() >= k.expires_at;
const localDay = (d: Date) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
/** Expires at the end of the chosen local day. */
const dayToUnix = (day: string) => (day ? Math.floor(new Date(`${day}T00:00:00`).getTime() / 1000) + 86400 : null);
const unixToDay = (t: number | null) => (t == null ? "" : localDay(new Date((t - 1) * 1000)));

type Edit = { id: string | null; spec: KeySpec };

export default function ApiManager() {
  const { t, toast, models, lang } = useStore();
  const [ov, setOv] = useState<ApiOverview | null>(null);
  const [cfg, setCfg] = useState<{ port: string; lan: boolean; autostart: boolean } | null>(null);
  const [keys, setKeys] = useState<ApiKey[]>([]);
  const [edit, setEdit] = useState<Edit | null>(null);
  const [issued, setIssued] = useState<{ name: string; secret: string } | null>(null);
  const [statsFor, setStatsFor] = useState<string>("");
  const [stats, setStats] = useState<KeyStats | null>(null);
  const [busy, setBusy] = useState(false);

  const err = useCallback((e: unknown) => {
    const m = errText(e);
    const key = `am_err_${m}` as TKey;
    const txt = /^[a-z_]+$/.test(m) ? t(key) : "";
    toast(txt && txt !== key ? txt : m, "error");
  }, [t, toast]);

  const reloadKeys = useCallback(() => api.apiKeysList().then(setKeys).catch(err), [err]);
  const applyOv = (o: ApiOverview) => {
    setOv(o);
    setCfg((c) => c ?? { port: String(o.config.port), lan: o.config.lan, autostart: o.config.autostart });
  };
  useEffect(() => {
    void reloadKeys();
    const tick = () => api.apiOverview().then(applyOv).catch(() => {});
    void tick();
    const h = setInterval(tick, 3000);
    return () => clearInterval(h);
  }, [reloadKeys]);
  useEffect(() => {
    const load = () => api.apiStats(statsFor || null, 30).then(setStats).catch(() => {});
    void load();
    const h = setInterval(load, 5000);
    return () => clearInterval(h);
  }, [statsFor, keys]);

  const copy = (text: string) => { void api.clipboardWriteText(text); toast(t("copied")); };
  const run = async (f: () => Promise<ApiOverview>) => {
    setBusy(true);
    try { applyOv(await f()); } catch (e) { err(e); } finally { setBusy(false); }
  };
  const saveCfg = async () => {
    if (!cfg) return;
    const port = Number(cfg.port);
    if (!Number.isInteger(port) || port < 1024 || port > 65535) { toast(t("am_err_port_range"), "error"); return; }
    await run(() => api.apiConfigSet({ port, lan: cfg.lan, autostart: cfg.autostart }));
    toast(t("am_settings_note"));
  };

  const keyAction = async (f: () => Promise<unknown>) => {
    try { const r = await f(); await reloadKeys(); return r; } catch (e) { err(e); return null; }
  };
  const show = (r: IssuedKey | null) => r && setIssued({ name: r.key.name, secret: r.secret });

  const saveEdit = async () => {
    if (!edit) return;
    const name = edit.spec.name.trim();
    if (!name || name.length > 64) { toast(t("am_err_name"), "error"); return; }
    const spec = { ...edit.spec, name };
    if (edit.id) {
      if (await keyAction(() => api.apiKeyUpdate(edit.id!, spec))) setEdit(null);
    } else {
      const r = (await keyAction(() => api.apiKeyCreate(spec))) as IssuedKey | null;
      if (r) { setEdit(null); show(r); }
    }
  };

  const st = ov?.status;
  const running = !!st?.running;
  const base = running ? st!.base_url : `http://127.0.0.1:${ov?.config.port ?? ""}/v1`;
  const example = `curl ${base}/chat/completions \\\n  -H "Authorization: Bearer <API_KEY>" \\\n  -H "Content-Type: application/json" \\\n  -d "{\\"messages\\":[{\\"role\\":\\"user\\",\\"content\\":\\"Hello\\"}]}"`;
  const libraryModels = useMemo(() => models.filter((m) => !m.is_mmproj), [models]);
  const today = localDay(new Date());

  return (
    <div className="page">
      <div className="page-inner" style={{ maxWidth: 980 }}>
        <div className="page-head">
          <h1 style={{ flex: "none" }}>{t("nav_api_mgmt")}</h1><InfoTip text={[t("am_intro"), t("am_errors_note")].join(String.fromCharCode(10))} />
          <span className="grow" />
          <span className="row small muted" style={{ gap: 6 }}><span className={"dot" + (running ? " ok" : "")} />{t(running ? "am_running" : "am_stopped")}</span>
          {running ? (
            <>
              <button className="btn" disabled={busy} onClick={() => void run(api.apiServerRestart)}><RotateCw size={13} />{t("am_restart")}</button>
              <button className="btn" disabled={busy} onClick={() => void run(api.apiServerStop)}><Square size={12} />{t("am_stop")}</button>
            </>
          ) : (
            <button className="btn primary" disabled={busy} onClick={() => void run(api.apiServerStart)}><Play size={13} />{t("am_start")}</button>
          )}
        </div>

        <div className="panel list">
          <div className="list-row">
            <span style={{ width: 120 }} className="muted">{t("api_base_url")}</span>
            <span className="grow mono selectable">{base}</span>
            <button className="btn ghost sm icon" title={t("copy")} onClick={() => copy(base)}><Copy size={13} /></button>
          </div>
          <div className="list-row">
            <span style={{ width: 120 }} className="muted">{t("api_listen")}</span>
            <span className="grow mono">{running ? `${st!.host}:${st!.port}` : "—"}</span>
            {running && st!.inflight > 0 && <span className="badge accent">{st!.inflight} …</span>}
            {running && st!.auth_failures > 0 && <span className="badge" title={t("am_auth_failures")}>401 × {st!.auth_failures}</span>}
          </div>
          <div className="list-row">
            <span style={{ width: 120 }} className="muted">{t("am_models_now")}</span>
            {st && st.models.length > 0
              ? <span className="grow mono small ellipsis">{st.models.join(", ")}</span>
              : <span className="grow faint small">{t("am_no_model")}</span>}
          </div>
        </div>
        {running && st!.lan && <div className="note warn" style={{ marginTop: 10 }}>{t("lp_lan_warn")}</div>}

        {cfg && (
          <div style={{ marginTop: 12 }}>
            <Fold title={t("am_settings")} open={cfg.lan}>
              <div className="form-grid">
                <div className="field">
                  <label>{t("am_port")}</label>
                  <input className="input" inputMode="numeric" value={cfg.port} onChange={(e) => setCfg({ ...cfg, port: e.target.value.replace(/\D/g, "") })} />
                </div>
                <div className="field">
                  <label>{t("am_access")}</label>
                  <select className="select" value={cfg.lan ? "lan" : "local"} onChange={(e) => setCfg({ ...cfg, lan: e.target.value === "lan" })}>
                    <option value="local">{t("lp_host_local")}</option>
                    <option value="lan">{t("lp_host_lan")}</option>
                  </select>
                </div>
                <label className="check"><input type="checkbox" checked={cfg.autostart} onChange={(e) => setCfg({ ...cfg, autostart: e.target.checked })} />{t("am_autostart")}</label>
              </div>
              {cfg.lan && <div className="note warn" style={{ marginTop: 10 }}>{t("lp_lan_warn")}</div>}
              <div className="row" style={{ marginTop: 10, gap: 8 }}>
                <span className="faint small grow">{t("am_settings_note")}</span>
                <button className="btn primary sm" disabled={busy} onClick={() => void saveCfg()}>{t("save")}</button>
              </div>
            </Fold>
          </div>
        )}

        <div className="section-head row" style={{ marginTop: 22, marginBottom: 8 }}>
          <h2 style={{ margin: 0 }}>{t("am_keys")}</h2>
          <span className="grow" />
          <button className="btn primary sm" onClick={() => setEdit({ id: null, spec: { name: "", expires_at: null, models: [], limits: { ...NO_LIMITS } } })}>
            <Plus size={13} />{t("am_new_key")}
          </button>
        </div>
        {keys.length === 0 ? (
          <div className="panel"><div className="empty" style={{ height: 130 }}><div><KeyRound size={22} /><h3>{t("am_no_keys")}</h3></div></div></div>
        ) : (
          <div className="panel table-wrap">
            <table className="table">
              <thead>
                <tr>
                  <th>{t("am_name")}</th>
                  <th>API Key</th>
                  <th>{t("am_models")}</th>
                  <th className="num">{t("am_used")}</th>
                  <th>{t("am_expires")}</th>
                  <th>{t("am_last_used")}</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {keys.map((k) => {
                  const expired = isExpired(k);
                  const status = expired ? "expired" : k.status;
                  const q = k.quota.day === today ? k.quota.day_tokens : 0;
                  const lim = k.limits;
                  const limits = LIMIT_FIELDS.filter((f) => lim[f.k] != null).map((f) => `${t(f.label)}: ${int(lim[f.k])}`).join(String.fromCharCode(10));
                  return (
                    <tr key={k.id} style={{ opacity: k.status === "revoked" ? 0.55 : 1 }}>
                      <td>
                        <div className="row" style={{ gap: 6 }}>
                          <b className="ellipsis" style={{ maxWidth: 160 }}>{k.name}</b>
                          {status !== "active" && <span className="badge">{t(`am_status_${status}` as TKey)}</span>}
                        </div>
                      </td>
                      <td><code className="small">{k.hint}</code></td>
                      <td className="small">
                        {k.models.length === 0 ? <span className="muted">{t("am_models_all")}</span>
                          : <span className="ellipsis" style={{ display: "inline-block", maxWidth: 160 }} title={k.models.join(String.fromCharCode(10))}>{k.models.map(baseName).join(", ")}</span>}
                      </td>
                      <td className="num small">
                        <span title={`${t("am_today")}: ${int(q)} · ${t("am_total")}: ${int(k.quota.total_tokens)}`}>
                          {int(q)}{lim.daily_tokens != null ? ` / ${int(lim.daily_tokens)}` : ""}
                        </span>
                        {limits && <InfoTip text={limits} />}
                      </td>
                      <td className="small">{k.expires_at == null ? <span className="muted">{t("am_never")}</span> : unixToDay(k.expires_at)}</td>
                      <td className="small muted">{k.last_used_at ? dateTime(k.last_used_at, lang) : "—"}</td>
                      <td className="cell-actions" style={{ whiteSpace: "nowrap" }}>
                        <button className="btn ghost sm icon" title={t("am_stats")} onClick={() => setStatsFor(k.id)}><BarChart3 size={13} /></button>
                        {k.status !== "revoked" ? (
                          <>
                            <button className="btn ghost sm icon" title={t("am_edit")} onClick={() => setEdit({ id: k.id, spec: { name: k.name, expires_at: k.expires_at, models: [...k.models], limits: { ...NO_LIMITS, ...k.limits } } })}><Pencil size={13} /></button>
                            <button className="btn ghost sm icon" title={t("am_reset_key")} onClick={async () => {
                              if (await confirmDialog(t("am_reset_key_q"), `${k.name} — ${t("am_reset_key_body")}`, { danger: true, okLabel: t("am_reset_key") })) show((await keyAction(() => api.apiKeyReset(k.id))) as IssuedKey | null);
                            }}><RotateCcw size={13} /></button>
                            <button className="btn ghost sm icon" title={t(k.status === "active" ? "am_disable" : "am_enable")} onClick={() => void keyAction(() => api.apiKeySetEnabled(k.id, k.status !== "active"))}>
                              {k.status === "active" ? <PowerOff size={13} /> : <Power size={13} />}
                            </button>
                            <button className="btn ghost sm icon" title={t("am_reset_usage")} onClick={async () => {
                              if (await confirmDialog(t("am_reset_usage_q"), `${k.name} — ${t("am_reset_usage_body")}`)) void keyAction(() => api.apiKeyResetUsage(k.id, false));
                            }}><Eraser size={13} /></button>
                            <button className="btn ghost sm icon danger" title={t("am_revoke")} onClick={async () => {
                              if (await confirmDialog(t("am_revoke_q"), `${k.name} — ${t("am_revoke_body")}`, { danger: true, okLabel: t("am_revoke") })) void keyAction(() => api.apiKeyRevoke(k.id));
                            }}><Ban size={13} /></button>
                          </>
                        ) : (
                          <button className="btn ghost sm icon danger" title={t("delete")} onClick={async () => {
                            if (await confirmDialog(t("am_delete_q"), k.name, { danger: true, okLabel: t("delete") })) {
                              await keyAction(() => api.apiKeyDelete(k.id));
                              if (statsFor === k.id) setStatsFor("");
                            }
                          }}><Trash2 size={13} /></button>
                        )}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}

        <div className="section-head row" style={{ marginTop: 22, marginBottom: 8 }}>
          <h2 style={{ margin: 0 }}>{t("am_stats")} <InfoTip text={t("am_stats_note")} /></h2>
          <span className="grow" />
          <select className="select" style={{ width: 200 }} value={statsFor} onChange={(e) => setStatsFor(e.target.value)}>
            <option value="">{t("am_all_keys")}</option>
            {keys.map((k) => <option key={k.id} value={k.id}>{k.name}</option>)}
          </select>
        </div>
        {stats && <StatsView stats={stats} />}

        <div style={{ marginTop: 18 }}>
          <Fold title={t("am_example")}>
            <div style={{ position: "relative" }}>
              <div className="codeblock" style={{ paddingRight: 40 }}>{example}</div>
              <button className="btn ghost sm icon" style={{ position: "absolute", top: 6, right: 6 }} title={t("copy")} onClick={() => copy(example)}><Copy size={14} /></button>
            </div>
            <div className="panel list" style={{ marginTop: 10 }}>
              {["GET  /v1/models", "POST /v1/chat/completions", "POST /v1/completions", "POST /v1/embeddings"].map((e) => <div className="list-row mono small" key={e}>{e}</div>)}
            </div>
          </Fold>
        </div>
      </div>

      {edit && (
        <>
          <div className="scrim" onClick={() => setEdit(null)} />
          <aside className="drawer">
            <div className="drawer-head">
              <h3>{edit.id ? t("am_edit") : t("am_new_key")}</h3>
              <button className="btn ghost icon" onClick={() => setEdit(null)} title={t("close")}><X size={16} /></button>
            </div>
            <div className="drawer-body">
              <div className="form-grid" style={{ gridTemplateColumns: "1fr 1fr" }}>
                <div className="field">
                  <label>{t("am_name")}</label>
                  <input className="input" autoFocus maxLength={64} value={edit.spec.name} onChange={(e) => setEdit({ ...edit, spec: { ...edit.spec, name: e.target.value } })} />
                </div>
                <div className="field">
                  <label>{t("am_expires")}</label>
                  <input className="input" type="date" min={today} value={unixToDay(edit.spec.expires_at)}
                    onChange={(e) => setEdit({ ...edit, spec: { ...edit.spec, expires_at: dayToUnix(e.target.value) } })} />
                </div>
              </div>

              <h2>{t("am_models")} <InfoTip text={t("am_models_hint")} /></h2>
              <div className="panel list">
                {libraryModels.length === 0 && <div className="list-row faint small">—</div>}
                {libraryModels.map((m) => (
                  <label className="list-row" key={m.path} style={{ cursor: "pointer" }}>
                    <input type="checkbox" checked={edit.spec.models.includes(m.path)} onChange={(e) => {
                      const ms = e.target.checked ? [...edit.spec.models, m.path] : edit.spec.models.filter((x) => x !== m.path);
                      setEdit({ ...edit, spec: { ...edit.spec, models: ms } });
                    }} />
                    <span className="grow ellipsis small" title={m.path}>{m.file_name}</span>
                  </label>
                ))}
                {/* Paths that are no longer in the library stay visible so they can be removed. */}
                {edit.spec.models.filter((p) => !libraryModels.some((m) => m.path === p)).map((p) => (
                  <label className="list-row" key={p}>
                    <input type="checkbox" checked onChange={() => setEdit({ ...edit, spec: { ...edit.spec, models: edit.spec.models.filter((x) => x !== p) } })} />
                    <span className="grow ellipsis small faint" title={p}>{baseName(p)}</span>
                  </label>
                ))}
              </div>

              <h2>{t("am_limits")} <InfoTip text={t("am_limits_hint")} /></h2>
              <div className="form-grid">
                {LIMIT_FIELDS.map((f) => (
                  <div className="field" key={f.k}>
                    <label>{t(f.label)}</label>
                    <input className="input" inputMode="numeric" placeholder={t("am_unlimited")} value={edit.spec.limits[f.k] ?? ""}
                      onChange={(e) => {
                        const v = e.target.value.replace(/\D/g, "");
                        setEdit({ ...edit, spec: { ...edit.spec, limits: { ...edit.spec.limits, [f.k]: v === "" || Number(v) === 0 ? null : Number(v) } } });
                      }} />
                  </div>
                ))}
              </div>
            </div>
            <div className="drawer-foot">
              <button className="btn" onClick={() => setEdit(null)}>{t("cancel")}</button>
              <button className="btn primary" onClick={() => void saveEdit()}>{edit.id ? t("save") : t("am_new_key")}</button>
            </div>
          </aside>
        </>
      )}

      {issued && (
        <>
          <div className="scrim" />
          <div className="dialog" role="dialog" aria-label={t("am_secret_title")}>
            <h3 style={{ marginTop: 0 }}>{t("am_secret_title")} · {issued.name}</h3>
            <div className="note warn small" style={{ marginBottom: 12 }}>{t("am_secret_note")}</div>
            <div className="row" style={{ gap: 6 }}>
              <code className="codeblock selectable grow" style={{ margin: 0, wordBreak: "break-all" }} data-testid="issued-secret">{issued.secret}</code>
              <button className="btn icon" title={t("copy")} onClick={() => copy(issued.secret)}><Copy size={14} /></button>
            </div>
            <div className="row" style={{ marginTop: 14 }}>
              <span className="grow" />
              <button className="btn primary" onClick={() => setIssued(null)}>{t("am_done")}</button>
            </div>
          </div>
        </>
      )}
    </div>
  );
}

function StatsView({ stats }: { stats: KeyStats }) {
  const { t } = useStore();
  const s = stats.total;
  const tiles: [string, string][] = [
    [t("am_requests"), int(s.requests)],
    [t("am_tokens_in"), int(s.prompt_tokens)],
    [t("am_tokens_out"), int(s.completion_tokens)],
    [t("am_avg_speed"), stats.avg_tps != null ? `${num(stats.avg_tps, 1)} tok/s` : "—"],
    [t("am_avg_latency"), stats.avg_latency_ms != null ? `${int(Math.round(stats.avg_latency_ms))} ms` : "—"],
    [t("am_success"), stats.success_rate != null ? `${num(stats.success_rate * 100, 1)}%` : "—"],
    [t("am_errors"), int(s.errors)],
    [t("am_rejected"), int(s.rejected)],
  ];
  // Every day of the last 30, including days without requests.
  const days = useMemo(() => {
    const by = new Map(stats.daily.map((r) => [r.period, r]));
    const out: UsageRow[] = [];
    for (let i = 29; i >= 0; i--) {
      const d = new Date();
      d.setDate(d.getDate() - i);
      const k = localDay(d);
      out.push(by.get(k) ?? { period: k, requests: 0, ok: 0, errors: 0, rejected: 0, prompt_tokens: 0, completion_tokens: 0, latency_ms: 0, gen_tokens: 0, gen_ms: 0 });
    }
    return out;
  }, [stats.daily]);
  return (
    <>
      <div className="panel panel-pad" style={{ display: "grid", gridTemplateColumns: "repeat(4, 1fr)", gap: "12px 18px" }}>
        {tiles.map(([label, v]) => (
          <div key={label}>
            <div className="faint small">{label}</div>
            <div style={{ fontSize: 17, fontWeight: 600, fontVariantNumeric: "tabular-nums" }}>{v}</div>
          </div>
        ))}
      </div>
      <div style={{ display: "grid", gridTemplateColumns: "2fr 1fr", gap: 12, marginTop: 12 }}>
        <div className="panel panel-pad">
          <div className="small muted" style={{ marginBottom: 6 }}>{t("am_daily_chart")}</div>
          <Bars rows={days} label={(r) => r.period.slice(5)} />
        </div>
        <div className="panel panel-pad">
          <div className="small muted" style={{ marginBottom: 6 }}>{t("am_monthly_chart")}</div>
          <Bars rows={stats.monthly.slice(-12)} label={(r) => r.period} slots={6} />
        </div>
      </div>
      <div className="row faint small" style={{ gap: 14, marginTop: 6 }}>
        <span className="row" style={{ gap: 5 }}><i style={{ width: 9, height: 9, borderRadius: 2, background: "var(--accent)", display: "inline-block" }} />{t("am_tokens_out")}</span>
        <span className="row" style={{ gap: 5 }}><i style={{ width: 9, height: 9, borderRadius: 2, background: "color-mix(in srgb, var(--accent) 38%, transparent)", display: "inline-block" }} />{t("am_tokens_in")}</span>
      </div>
    </>
  );
}

/** Stacked bars: input tokens below, output tokens on top. Hover a bar for the numbers. */
function Bars({ rows, label, slots = 0 }: { rows: UsageRow[]; label: (r: UsageRow) => string; slots?: number }) {
  const { t } = useStore();
  const H = 110;
  const max = Math.max(1, ...rows.map((r) => r.prompt_tokens + r.completion_tokens));
  if (!rows.length) return <div className="faint small" style={{ height: H, display: "grid", placeItems: "center" }}>—</div>;
  // At least `slots` bar widths, so one month does not fill the whole chart.
  const w = 100 / Math.max(rows.length, slots);
  return (
    <div>
      <svg viewBox={`0 0 100 ${H}`} preserveAspectRatio="none" style={{ width: "100%", height: H, display: "block" }}>
        {rows.map((r, i) => {
          const hi = (r.prompt_tokens / max) * (H - 2);
          const ho = (r.completion_tokens / max) * (H - 2);
          return (
            <g key={r.period}>
              <title>{`${r.period}\n${t("am_requests")}: ${int(r.requests)}\n${t("am_tokens_in")}: ${int(r.prompt_tokens)}\n${t("am_tokens_out")}: ${int(r.completion_tokens)}`}</title>
              <rect x={i * w + w * 0.15} width={w * 0.7} y={H - hi} height={hi} fill="color-mix(in srgb, var(--accent) 38%, transparent)" />
              <rect x={i * w + w * 0.15} width={w * 0.7} y={H - hi - ho} height={ho} fill="var(--accent)" />
              <rect x={i * w} width={w} y={0} height={H} fill="transparent" />
            </g>
          );
        })}
      </svg>
      <div className="row faint" style={{ fontSize: 10.5, marginTop: 3 }}>
        <span>{label(rows[0])}</span><span className="grow" />{rows.length > 1 && <span>{label(rows[rows.length - 1])}</span>}
      </div>
    </div>
  );
}
