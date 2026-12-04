import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { FolderOpen, Pencil, Plug, Plus, RefreshCw, Trash2 } from "lucide-react";
import { api, errText, type McpServer, type McpTool } from "../lib/api";
import { confirmDialog } from "../lib/overlay";
import type { TKey } from "../lib/i18n";
import { useStore } from "../lib/store";

const EMPTY: McpServer = { id: "", name: "", command: "", args: [], enabled: true, allowed: [] };

export default function Mcp() {
  const { t, toast } = useStore();
  const [servers, setServers] = useState<McpServer[]>([]);
  const [edit, setEdit] = useState<(McpServer & { argsText: string }) | null>(null);
  const [tools, setTools] = useState<Record<string, McpTool[]>>({});
  const [busy, setBusy] = useState<string | null>(null);

  const err = (e: unknown) => {
    const m = errText(e);
    const code = m.match(/mcp_[a-z_]+/)?.[0];
    const key = code ? (`mcp_err_${code}` as TKey) : null;
    const txt = key ? t(key) : "";
    toast(txt && txt !== key ? (m.includes(":") ? `${txt} (${m.split(":").slice(1).join(":").trim()})` : txt) : m, "error");
  };
  const reload = () => api.mcpServers().then(setServers).catch(err);
  useEffect(() => { void reload(); }, []); // eslint-disable-line react-hooks/exhaustive-deps

  const save = async () => {
    if (!edit) return;
    try {
      const { argsText, ...cfg } = edit;
      const saved = await api.mcpSave({ ...cfg, args: argsText.split(/\r?\n/).map((a) => a.trim()).filter(Boolean) });
      setEdit(null);
      setTools((x) => { const y = { ...x }; delete y[saved.id]; return y; });
      await reload();
    } catch (e) { err(e); }
  };

  const list = async (s: McpServer) => {
    setBusy(s.id);
    try { setTools((x) => ({ ...x, [s.id]: [] })); const ts = await api.mcpTools(s.id); setTools((x) => ({ ...x, [s.id]: ts })); }
    catch (e) { setTools((x) => { const y = { ...x }; delete y[s.id]; return y; }); err(e); }
    finally { setBusy(null); }
  };

  const toggle = async (s: McpServer, tool: string, on: boolean) => {
    const allowed = on ? [...new Set([...s.allowed, tool])] : s.allowed.filter((x) => x !== tool);
    try { await api.mcpSetAllowed(s.id, allowed); await reload(); } catch (e) { err(e); }
  };

  const browse = async () => {
    const p = await open({ multiple: false, filters: [{ name: "exe", extensions: ["exe"] }, { name: "*", extensions: ["*"] }] });
    if (typeof p === "string" && edit) setEdit({ ...edit, command: p });
  };

  return (
    <div className="page">
      <div className="page-inner">
        <div className="page-head">
          <h1>{t("nav_mcp")}</h1><span className="badge faint">alpha</span>
          <span className="grow" />
          {!edit && <button className="btn primary" onClick={() => setEdit({ ...EMPTY, argsText: "" })}><Plus size={13} />{t("mcp_add")}</button>}
        </div>
        <div className="faint small" style={{ marginBottom: 8 }}>{t("mcp_intro")}</div>
        <div className="note warn small" style={{ marginBottom: 14 }}>{t("mcp_warn")}</div>

        {edit && (
          <div className="panel panel-pad mcp-form" style={{ marginBottom: 16 }}>
            <label className="small muted">{t("mcp_name")}</label>
            <input className="input" value={edit.name} onChange={(e) => setEdit({ ...edit, name: e.target.value })} />
            <label className="small muted">{t("mcp_command")}</label>
            <div className="row" style={{ gap: 6 }}>
              <input className="input grow" value={edit.command} onChange={(e) => setEdit({ ...edit, command: e.target.value })} />
              <button className="btn icon" onClick={() => void browse()}><FolderOpen size={14} /></button>
            </div>
            <div className="faint small">{t("mcp_command_hint")}</div>
            <label className="small muted">{t("mcp_args")}</label>
            <textarea className="input" rows={3} value={edit.argsText} onChange={(e) => setEdit({ ...edit, argsText: e.target.value })} style={{ fontFamily: "var(--mono)", resize: "vertical" }} />
            <div className="row" style={{ gap: 8, marginTop: 8 }}>
              <span className="grow" />
              <button className="btn" onClick={() => setEdit(null)}>{t("cancel")}</button>
              <button className="btn primary" onClick={() => void save()}>{t("save")}</button>
            </div>
          </div>
        )}

        {servers.length === 0 && !edit && <div className="panel"><div className="empty" style={{ height: 140 }}><div><Plug size={22} /><h3>{t("mcp_empty")}</h3></div></div></div>}

        {servers.map((s) => {
          const ts = tools[s.id];
          return (
            <div key={s.id} className="panel panel-pad" style={{ marginBottom: 12 }}>
              <div className="row" style={{ gap: 8 }}>
                <Plug size={15} /><b>{s.name}</b>
                <code className="faint small ellipsis selectable grow">{[s.command, ...s.args].map((a) => (/\s/.test(a) ? `"${a}"` : a)).join(" ")}</code>
                <label className="row small" style={{ gap: 4 }}>
                  <input type="checkbox" checked={s.enabled} onChange={async (e) => { try { await api.mcpSave({ ...s, enabled: e.target.checked }); await reload(); } catch (x) { err(x); } }} />{t("mcp_enabled")}
                </label>
                <button className="btn sm" disabled={busy === s.id} onClick={() => void list(s)}><RefreshCw size={12} />{t("mcp_list_tools")}</button>
                <button className="btn sm ghost icon" onClick={() => setEdit({ ...s, argsText: s.args.join(String.fromCharCode(10)) })}><Pencil size={13} /></button>
                <button className="btn sm ghost icon danger" onClick={async () => { if (await confirmDialog(t("mcp_remove_q"), s.name, { danger: true })) { await api.mcpRemove(s.id).catch(err); await reload(); } }}><Trash2 size={13} /></button>
              </div>
              {ts && (
                <div style={{ marginTop: 10 }}>
                  <div className="faint small" style={{ marginBottom: 6 }}>{busy === s.id ? "…" : t("mcp_tools_count", { n: ts.length, k: ts.filter((x) => s.allowed.includes(x.name)).length })}</div>
                  <table className="table">
                    <tbody>
                      {ts.map((x) => (
                        <tr key={x.name}>
                          <td style={{ width: 70 }}>
                            <label className="row small" style={{ gap: 4 }}><input type="checkbox" checked={s.allowed.includes(x.name)} onChange={(e) => void toggle(s, x.name, e.target.checked)} />{t("mcp_allow")}</label>
                          </td>
                          <td><code>{x.name}</code></td>
                          <td className="small muted">{x.description}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}
