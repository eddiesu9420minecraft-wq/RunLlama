import { useCallback, useEffect, useMemo, useRef, useState, type ClipboardEvent } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import {
  ArrowUp, ChevronRight, Copy, FileText, Paperclip, Pencil, Plus, RefreshCw, ScrollText, SlidersHorizontal, Square, Trash2, X,
} from "lucide-react";
import { api, errText, type AttachResult, type Attachment, type ChatStats, type Conversation, type Message, type Sampling } from "../lib/api";
import { dirName, int, ms, num, pct } from "../lib/format";
import LoadStatus from "../components/LoadStatus";
import { useStore } from "../lib/store";
import Markdown from "../components/Markdown";
import { splitThink } from "../lib/think";

const ATTACH_EXT = [
  "png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff", "pdf", "docx",
  "txt", "md", "markdown", "json", "jsonl", "csv", "tsv", "log", "ini", "cfg", "conf", "env", "srt", "vtt",
  "py", "js", "mjs", "cjs", "ts", "tsx", "jsx", "rs", "c", "cc", "cpp", "h", "hpp", "cs", "java", "kt", "go", "rb", "php", "swift",
  "lua", "r", "m", "sql", "html", "htm", "css", "scss", "vue", "svelte", "yaml", "yml", "toml", "xml", "sh", "bash", "ps1", "bat", "cmd",
];

function toApiMessages(systemPrompt: string, msgs: Message[]): unknown[] {
  const out: unknown[] = [];
  if (systemPrompt.trim()) out.push({ role: "system", content: systemPrompt });
  for (const m of msgs) {
    if (m.role === "assistant") {
      out.push({ role: "assistant", content: splitThink(m.content, m.reasoning).content });
      continue;
    }
    const texts = m.attachments.filter((a) => a.kind === "text");
    const images = m.attachments.filter((a) => a.kind === "image");
    let text = m.content;
    for (const f of texts) text += `\n\n[${f.name}]\n\`\`\`\n${f.data}\n\`\`\``;
    if (images.length === 0) out.push({ role: "user", content: text });
    else out.push({ role: "user", content: [{ type: "text", text }, ...images.map((i) => ({ type: "image_url", image_url: { url: i.data } }))] });
  }
  return out;
}

function StatsLine({ s }: { s: ChatStats & { model?: string } }) {
  const { t } = useStore();
  return (
    <div className="msg-stats">
      {s.model && <span>{s.model}</span>}
      {/* A stopped request ends before llama-server sends its timings; show nothing rather than a guess. */}
      {s.server_timings && <span>{t("chat_stat_gen")} {num(s.gen_tps, 1)} tok/s · {int(s.gen_tokens)} {t("chat_stat_tokens")}</span>}
      {s.server_timings && <span>{t("chat_stat_prompt")} {num(s.prompt_tps, 0)} tok/s · {int(s.prompt_tokens)} {t("chat_stat_tokens")}</span>}
      <span>{t("chat_stat_ttft")} {ms(s.ttft_ms)}</span>
      <span>{ms(s.total_ms)}</span>
      {s.finish_reason === "cancelled" && <span>{t("chat_stopped")}</span>}
      {s.finish_reason === "length" && <span style={{ color: "var(--warn)" }}>{t("chat_truncated")}</span>}
    </div>
  );
}

function Reasoning({ text, live }: { text: string; live: boolean }) {
  const { t } = useStore();
  if (!text) return null;
  return (
    <details className="reasoning" open={live || undefined}>
      <summary><ChevronRight size={13} />{live ? t("chat_thinking_live") : t("chat_thinking")}</summary>
      <div className="reasoning-body selectable">{text}</div>
    </details>
  );
}

function SamplingField(p: { label: string; value: number; step: number; onChange: (n: number) => void }) {
  return (
    <div className="field">
      <label>{p.label}</label>
      <input className="input" type="number" step={p.step} value={p.value} onChange={(e) => e.target.value !== "" && p.onChange(Number(e.target.value))} />
    </div>
  );
}

export default function Chat() {
  const { t, models, model, server, loadModelByPath, reopenFailure, sampling, setSampling, toast, setLogOpen, setLaunchFor } = useStore();
  const [convs, setConvs] = useState<Conversation[]>([]);
  const [convId, setConvId] = useState<string | null>(null);
  const [messages, setMessages] = useState<Message[]>([]);
  const [systemPrompt, setSystemPrompt] = useState("");
  const [input, setInput] = useState("");
  const [attachments, setAttachments] = useState<Attachment[]>([]);
  const [busy, setBusy] = useState(false);
  const [live, setLive] = useState<{ content: string; reasoning: string } | null>(null);
  const [showSettings, setShowSettings] = useState(false);
  const [editing, setEditing] = useState<{ id: string; text: string } | null>(null);
  const [ctxTokens, setCtxTokens] = useState<number | null>(null);

  const liveRef = useRef({ content: "", reasoning: "" });
  const raf = useRef(0);
  const scroller = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const [dropping, setDropping] = useState(false);
  const textarea = useRef<HTMLTextAreaElement>(null);

  const llms = useMemo(() => models.filter((m) => !m.is_mmproj), [models]);
  const conv = convs.find((c) => c.id === convId) ?? null;
  // The same file name can exist in several folders; show the folder then.
  const modelLabel = (m: (typeof llms)[number]) => {
    const name = m.file_name.replace(/\.gguf$/i, "");
    return llms.filter((o) => o.file_name === m.file_name).length > 1 ? `${name} — ${dirName(m.path)}` : name;
  };

  const refreshConvs = useCallback(async () => setConvs(await api.convList()), []);
  useEffect(() => { void refreshConvs(); }, [refreshConvs]);

  const openConv = useCallback(async (id: string | null) => {
    setConvId(id);
    setEditing(null);
    setCtxTokens(null);
    if (!id) {
      setMessages([]);
      setSystemPrompt("");
      return;
    }
    const msgs = await api.convMessages(id);
    setMessages(msgs);
    const last = [...msgs].reverse().find((m) => m.stats?.context_tokens != null);
    setCtxTokens(last?.stats?.context_tokens ?? null);
  }, []);

  useEffect(() => {
    if (conv) setSystemPrompt(conv.system_prompt);
  }, [conv?.id]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (stick.current && scroller.current) scroller.current.scrollTop = scroller.current.scrollHeight;
  }, [messages, live]);

  useEffect(() => {
    const el = textarea.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = Math.min(el.scrollHeight, 220) + "px";
  }, [input]);

  /** Streams a completion for `history` and stores the assistant message. */
  const generate = useCallback(async (cid: string, history: Message[], sys: string, samp: Sampling) => {
    setBusy(true);
    liveRef.current = { content: "", reasoning: "" };
    setLive({ content: "", reasoning: "" });
    stick.current = true;
    try {
      const reply = await api.chatSend(toApiMessages(sys, history), samp, (ev) => {
        if (ev.type === "content") liveRef.current.content += ev.text;
        else liveRef.current.reasoning += ev.text;
        // One state update per frame, however many tokens arrived.
        if (!raf.current) {
          raf.current = requestAnimationFrame(() => {
            raf.current = 0;
            setLive({ ...liveRef.current });
          });
        }
      });
      if (reply.content || reply.reasoning) {
        const stats = { ...reply.stats, model: server?.model_name };
        const saved = await api.msgAdd(cid, "assistant", reply.content, reply.reasoning, [], stats);
        setMessages((m) => [...m, saved]);
        if (reply.stats.context_tokens != null) setCtxTokens(reply.stats.context_tokens);
      }
    } catch (e) {
      toast(errText(e), "error");
    } finally {
      cancelAnimationFrame(raf.current);
      raf.current = 0;
      setLive(null);
      setBusy(false);
      void refreshConvs();
    }
  }, [refreshConvs, server?.model_name, toast]);

  const send = async () => {
    const text = input.trim();
    if ((!text && attachments.length === 0) || busy || !server) return;
    if (!server.multimodal && attachments.some((a) => a.kind === "image")) {
      toast(t("chat_attach_no_vision"), "error");
      return;
    }
    let cid = convId;
    try {
      if (!cid) {
        const title = (text || attachments[0]?.name || t("chat_new")).replace(/\s+/g, " ").slice(0, 48);
        const c = await api.convCreate(title, server.model_path, systemPrompt);
        cid = c.id;
        setConvId(c.id);
      } else if (conv && conv.system_prompt !== systemPrompt) {
        await api.convUpdate(cid, { systemPrompt });
      }
      const userMsg = await api.msgAdd(cid, "user", text, "", attachments, null);
      const history = [...messages, userMsg];
      setMessages(history);
      setInput("");
      setAttachments([]);
      await generate(cid, history, systemPrompt, sampling);
    } catch (e) {
      toast(errText(e), "error");
    }
  };

  const regenerate = async () => {
    if (!convId || busy || !server) return;
    const lastUserIdx = messages.map((m) => m.role).lastIndexOf("user");
    if (lastUserIdx === -1) return;
    const history = messages.slice(0, lastUserIdx + 1);
    await api.msgTruncate(convId, messages[lastUserIdx].seq, false);
    setMessages(history);
    await generate(convId, history, systemPrompt, sampling);
  };

  const saveEdit = async () => {
    if (!editing || !convId || busy || !server) return;
    const idx = messages.findIndex((m) => m.id === editing.id);
    if (idx === -1) return;
    const original = messages[idx];
    await api.msgTruncate(convId, original.seq, true);
    const userMsg = await api.msgAdd(convId, "user", editing.text.trim(), "", original.attachments, null);
    const history = [...messages.slice(0, idx), userMsg];
    setMessages(history);
    setEditing(null);
    await generate(convId, history, systemPrompt, sampling);
  };

  const removeConv = async (id: string) => {
    if (!window.confirm(t("chat_delete_confirm"))) return;
    await api.convDelete(id);
    if (id === convId) await openConv(null);
    await refreshConvs();
  };

  // Files are read and converted by the backend: the type comes from the
  // content, WebP/GIF/BMP/TIFF become PNG, legacy text encodings are detected,
  // PDF and DOCX text is extracted.
  const addResult = useCallback((r: AttachResult) => {
    for (const x of r.refused) {
      const key = x.code === "too_large" ? "chat_attach_err_too_large"
        : x.code === "unsupported" ? "chat_attach_err_unsupported"
        : x.code === "no_text" ? "chat_attach_err_no_text" : "chat_attach_err_other";
      toast(t(key, { name: x.name, detail: x.detail }), "error");
    }
    for (const x of r.loaded) {
      const conv = x.source.match(/^(\w+)→png$/);
      if (conv) toast(t("chat_attach_converted", { name: x.name, from: conv[1].toUpperCase() }));
      if (x.truncated) toast(t("chat_attach_truncated", { name: x.name, n: x.data.length }), "error");
    }
    if (r.loaded.length) setAttachments((a) => [...a, ...r.loaded.map((x) => ({ kind: x.kind, name: x.name, data: x.data }))]);
  }, [t, toast]);

  const attachPaths = useCallback(async (paths: string[]) => {
    if (!paths.length) return;
    try {
      addResult(await api.attachmentsRead(paths));
    } catch (e) {
      toast(errText(e), "error");
    }
  }, [addResult, toast]);

  const pickFiles = async () => {
    const picked = await open({ multiple: true, filters: [{ name: t("chat_attach"), extensions: ATTACH_EXT }, { name: "*", extensions: ["*"] }] });
    if (!picked) return;
    await attachPaths(Array.isArray(picked) ? picked : [picked]);
  };

  // Tauri handles OS file drops itself (the page never sees an HTML5 drop), so listen to its event.
  useEffect(() => {
    let off: (() => void) | undefined;
    let alive = true;
    void getCurrentWebview().onDragDropEvent((ev) => {
      const p = ev.payload;
      if (p.type === "enter" || p.type === "over") setDropping(true);
      else if (p.type === "leave") setDropping(false);
      else if (p.type === "drop") {
        setDropping(false);
        void attachPaths(p.paths);
      }
    }).then((f) => { if (alive) off = f; else f(); });
    return () => { alive = false; off?.(); };
  }, [attachPaths]);

  const onPaste = async (e: ClipboardEvent) => {
    const files = Array.from(e.clipboardData.files);
    if (!files.length) return; // plain text paste stays the default behaviour
    e.preventDefault();
    for (const f of files) {
      try {
        const name = f.name && f.name !== "image.png" ? f.name : `pasted-${new Date().toISOString().replace(/[:.]/g, "-")}.${(f.type.split("/")[1] || "bin").replace("jpeg", "jpg")}`;
        addResult(await api.attachmentBytes(name, new Uint8Array(await f.arrayBuffer())));
      } catch (err) {
        toast(errText(err), "error");
      }
    }
  };

  // The selector always shows what the shared runtime has (or is loading); it never loads on its own.
  const selectedPath = model.phase === "idle" ? "" : model.model_path ?? "";
  const switching = model.phase === "loading" || model.phase === "unloading";
  const lastAssistantId = [...messages].reverse().find((m) => m.role === "assistant")?.id;
  const liveView = live ? splitThink(live.content, live.reasoning, true) : null;

  return (
    <div className="chat">
      <aside className="conv-list">
        <div className="conv-list-head">
          <button className="btn" style={{ width: "100%" }} onClick={() => void openConv(null)}><Plus size={15} />{t("chat_new")}</button>
        </div>
        <div className="conv-items">
          {convs.length === 0 && <div className="faint small" style={{ padding: "6px 10px" }}>{t("chat_no_history")}</div>}
          {convs.map((c) => (
            <div key={c.id} className={"conv-item" + (c.id === convId ? " active" : "")} onClick={() => !busy && void openConv(c.id)}>
              <span className="title" title={c.title}>{c.title}</span>
              <button className="btn ghost sm icon" title={t("delete")} onClick={(e) => { e.stopPropagation(); void removeConv(c.id); }}><Trash2 size={13} /></button>
            </div>
          ))}
        </div>
      </aside>

      <section className="chat-main">
        <div className="chat-top">
          <select className="select" value={selectedPath} disabled={busy || model.phase === "unloading"}
            onChange={(e) => e.target.value && e.target.value !== server?.model_path && void loadModelByPath(e.target.value)}>
            <option value="">{t("chat_select_model")}</option>
            {llms.map((m) => <option key={m.path} value={m.path}>{modelLabel(m)}</option>)}
          </select>
          {switching ? <LoadStatus compact />
            : server ? <span className="row muted small"><span className="dot ok" />{t("ready")} · {ms(server.load_ms)} · GPU {server.offloaded_layers ?? "—"}</span>
            : model.phase === "failed" ? <button className="btn ghost sm" onClick={reopenFailure}><span className="dot err" />{t("status_failed")} · {t("load_view_error")}</button>
            : null}
          <div className="grow" />
          {server?.n_ctx != null && (
            <div className="ctx-meter" title={t("chat_context")}>
              <div className="meter"><i style={{ width: `${pct(ctxTokens, server.n_ctx)}%` }} /></div>
              <span>{int(ctxTokens ?? 0)} / {int(server.n_ctx)}</span>
            </div>
          )}
          {selectedPath && <button className="btn ghost icon" title={t("models_settings")} onClick={() => setLaunchFor(selectedPath)}><SlidersHorizontal size={15} /></button>}
          <button className="btn ghost icon" title={t("log_title")} onClick={() => setLogOpen(true)}><ScrollText size={15} /></button>
          <button className={"btn icon " + (showSettings ? "" : "ghost")} title={t("chat_settings")} onClick={() => setShowSettings((v) => !v)}><FileText size={15} /></button>
        </div>

        <div style={{ flex: 1, display: "flex", minHeight: 0 }}>
          <div style={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column" }}>
            <div className="messages" ref={scroller}
              onScroll={(e) => { const el = e.currentTarget; stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 60; }}>
              {messages.length === 0 && !live ? (
                <div className="empty"><div><h3>{t("chat_empty_title")}</h3><div>{t("chat_empty_hint")}</div></div></div>
              ) : (
                <div className="msg-col">
                  {messages.map((m) => {
                    if (m.role === "user") {
                      const images = m.attachments.filter((a) => a.kind === "image");
                      const files = m.attachments.filter((a) => a.kind === "text");
                      return (
                        <div className="msg user" key={m.id}>
                          {images.length > 0 && <div className="msg-images">{images.map((a, i) => <img key={i} src={a.data} alt={a.name} />)}</div>}
                          {files.length > 0 && <div className="attach-chips">{files.map((a, i) => <span className="chip" key={i}><FileText size={13} /><span className="ellipsis">{a.name}</span></span>)}</div>}
                          {editing?.id === m.id ? (
                            <div style={{ width: "86%" }}>
                              <textarea className="textarea" rows={3} value={editing.text} onChange={(e) => setEditing({ id: m.id, text: e.target.value })} autoFocus />
                              <div className="row" style={{ justifyContent: "flex-end", marginTop: 6 }}>
                                <button className="btn sm" onClick={() => setEditing(null)}>{t("cancel")}</button>
                                <button className="btn sm primary" disabled={busy || !server || !editing.text.trim()} onClick={() => void saveEdit()}>{t("chat_edit_send")}</button>
                              </div>
                            </div>
                          ) : (
                            <>
                              {m.content && <div className="bubble selectable">{m.content}</div>}
                              <div className="actions">
                                <button className="btn ghost sm icon" title={t("copy")} onClick={() => { void navigator.clipboard.writeText(m.content); toast(t("copied")); }}><Copy size={13} /></button>
                                <button className="btn ghost sm icon" title={t("chat_edit")} disabled={busy} onClick={() => setEditing({ id: m.id, text: m.content })}><Pencil size={13} /></button>
                              </div>
                            </>
                          )}
                        </div>
                      );
                    }
                    const v = splitThink(m.content, m.reasoning);
                    return (
                      <div className="msg assistant" key={m.id}>
                        <Reasoning text={v.reasoning} live={false} />
                        <Markdown text={v.content} />
                        {m.stats && <StatsLine s={m.stats} />}
                        <div className="actions">
                          <button className="btn ghost sm icon" title={t("copy")} onClick={() => { void navigator.clipboard.writeText(v.content); toast(t("copied")); }}><Copy size={13} /></button>
                          {m.id === lastAssistantId && <button className="btn ghost sm icon" title={t("chat_regen")} disabled={busy || !server} onClick={() => void regenerate()}><RefreshCw size={13} /></button>}
                        </div>
                      </div>
                    );
                  })}
                  {liveView && (
                    <div className="msg assistant">
                      <Reasoning text={liveView.reasoning} live={!liveView.content} />
                      {liveView.content ? <Markdown text={liveView.content} /> : !liveView.reasoning && <span className="cursor" />}
                    </div>
                  )}
                </div>
              )}
            </div>

            <div className="composer-wrap">
              <div className={"composer" + (dropping ? " dropping" : "")}>
                {dropping && <div className="drop-hint">{t("chat_attach_drop")}</div>}
                {attachments.length > 0 && (
                  <div className="attach-chips">
                    {attachments.map((a, i) => (
                      <span className="chip" key={i}>
                        {a.kind === "image" ? <img src={a.data} alt="" /> : <FileText size={13} />}
                        <span className="ellipsis">{a.name}</span>
                        <button className="btn ghost sm icon" style={{ width: 18, height: 18 }} onClick={() => setAttachments((x) => x.filter((_, j) => j !== i))}><X size={12} /></button>
                      </span>
                    ))}
                  </div>
                )}
                <textarea ref={textarea} rows={1} value={input} onPaste={(e) => void onPaste(e)} placeholder={server ? t("chat_placeholder") : switching ? t("chat_model_loading") : t("chat_select_model")}
                  onChange={(e) => setInput(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                      e.preventDefault();
                      void send();
                    }
                  }} />
                <div className="composer-bar">
                  <button className="btn ghost sm icon" title={t("chat_attach")} onClick={() => void pickFiles()}><Paperclip size={15} /></button>
                  <div className="grow" />
                  {busy ? (
                    <button className="btn sm" onClick={() => void api.chatCancel()}><Square size={12} />{t("chat_stop")}</button>
                  ) : (
                    <button className="btn sm primary icon" title={t("chat_send")} disabled={!server || (!input.trim() && attachments.length === 0)} onClick={() => void send()}><ArrowUp size={15} /></button>
                  )}
                </div>
              </div>
            </div>
          </div>

          {showSettings && (
            <aside className="side-panel">
              <h2>{t("chat_system_prompt")}</h2>
              <textarea className="textarea" rows={5} value={systemPrompt} placeholder={t("chat_system_placeholder")}
                onChange={(e) => setSystemPrompt(e.target.value)}
                onBlur={() => { if (convId && conv && conv.system_prompt !== systemPrompt) void api.convUpdate(convId, { systemPrompt }).then(refreshConvs); }} />
              <h2>{t("chat_sampling")}</h2>
              <SamplingField label="Temperature" step={0.05} value={sampling.temperature} onChange={(n) => setSampling({ ...sampling, temperature: n })} />
              <SamplingField label="Top P" step={0.01} value={sampling.top_p} onChange={(n) => setSampling({ ...sampling, top_p: n })} />
              <SamplingField label="Top K" step={1} value={sampling.top_k} onChange={(n) => setSampling({ ...sampling, top_k: Math.round(n) })} />
              <SamplingField label="Min P" step={0.01} value={sampling.min_p} onChange={(n) => setSampling({ ...sampling, min_p: n })} />
              <SamplingField label="Repeat Penalty" step={0.01} value={sampling.repeat_penalty} onChange={(n) => setSampling({ ...sampling, repeat_penalty: n })} />
              <SamplingField label={t("chat_seed")} step={1} value={sampling.seed} onChange={(n) => setSampling({ ...sampling, seed: Math.round(n) })} />
              <SamplingField label={t("chat_max_tokens")} step={1} value={sampling.max_tokens} onChange={(n) => setSampling({ ...sampling, max_tokens: Math.round(n) })} />
            </aside>
          )}
        </div>
      </section>
    </div>
  );
}
