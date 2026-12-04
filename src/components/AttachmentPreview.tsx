// Full preview of one attachment. Loaded on demand (it pulls in pdf.js only
// for PDFs); contents are read from the backend store when the preview opens
// and released when it closes. Nothing inside a file is executed: code is only
// highlighted, PDFs are drawn by pdf.js without scripting.
import { useEffect, useMemo, useRef, useState } from "react";
import { ChevronLeft, ChevronRight, Copy, Download, FileQuestion, RefreshCw, Trash2, X } from "lucide-react";
import { api, errText, type Attachment } from "../lib/api";
import { attachmentData, copyImage, languageOf, parseDelimited, previewMode, saveAttachment } from "../lib/attachments";
import { fileSize, int } from "../lib/format";
import { previewChannel, type PreviewRequest } from "../lib/overlay";
import { useStore } from "../lib/store";
import Markdown from "./Markdown";

/** Beyond this many characters code is shown without highlighting. */
const HIGHLIGHT_LIMIT = 150_000;
const CSV_ROWS = 500;
/** Plain text is shown in steps so a 400k-character file does not build one huge DOM node. */
const PLAIN_STEP = 60_000;

function PlainText({ text }: { text: string }) {
  const { t } = useStore();
  const [shown, setShown] = useState(PLAIN_STEP);
  const cut = shown >= text.length ? text.length : Math.max(shown, text.indexOf("\n", shown) + 1 || text.length);
  return (
    <>
      <pre className="pv-plain selectable">{text.slice(0, cut)}</pre>
      {cut < text.length && (
        <button className="btn sm" style={{ margin: "10px 0" }} onClick={() => setShown(cut + PLAIN_STEP)}>
          {t("preview_more", { n: Math.round(((text.length - cut) / text.length) * 100) })}
        </button>
      )}
    </>
  );
}

function fenced(text: string, lang: string): string {
  const longest = Math.max(2, ...[...text.matchAll(/`+/g)].map((m) => m[0].length));
  const fence = "`".repeat(longest + 1);
  return `${fence}${lang}\n${text}\n${fence}`;
}

function TextView({ a, text }: { a: Attachment; text: string }) {
  const { t } = useStore();
  const mode = previewMode(a);
  const [source, setSource] = useState(false);
  const big = text.length > HIGHLIGHT_LIMIT;
  const body = useMemo(() => {
    if (mode === "csv") return null;
    if (big) return null;
    if (mode === "markdown" && !source) return text;
    if (mode === "json") {
      try { return fenced(JSON.stringify(JSON.parse(text), null, 2), "json"); } catch { return fenced(text, "json"); }
    }
    if (mode === "markdown") return fenced(text, "markdown");
    if (mode === "code") return fenced(text, languageOf(a.name) ?? "");
    return null;
  }, [a.name, big, mode, source, text]);

  if (mode === "csv") {
    const rows = parseDelimited(text, a.name.toLowerCase().endsWith(".tsv") ? "\t" : ",", CSV_ROWS + 1);
    const [head, ...rest] = rows;
    return (
      <div className="pv-scroll">
        {rows.length > CSV_ROWS && <div className="note" style={{ marginBottom: 8 }}>{t("preview_rows", { n: CSV_ROWS })}</div>}
        <table className="table pv-table selectable">
          {head && <thead><tr>{head.map((c, i) => <th key={i}>{c}</th>)}</tr></thead>}
          <tbody>{rest.slice(0, CSV_ROWS).map((r, i) => <tr key={i}>{r.map((c, j) => <td key={j}>{c}</td>)}</tr>)}</tbody>
        </table>
      </div>
    );
  }
  return (
    <div className="pv-scroll">
      {mode === "markdown" && (
        <div className="seg" style={{ marginBottom: 10 }}>
          <button className={source ? "" : "on"} onClick={() => setSource(false)}>{t("preview_rendered")}</button>
          <button className={source ? "on" : ""} onClick={() => setSource(true)}>{t("preview_source")}</button>
        </div>
      )}
      {big && <div className="note" style={{ marginBottom: 8 }}>{t("preview_plain_large")}</div>}
      {body != null ? <Markdown text={body} /> : <PlainText text={text} />}
    </div>
  );
}

function PdfView({ a, text }: { a: Attachment; text: string }) {
  const { t } = useStore();
  const [tab, setTab] = useState<"pages" | "text">(a.id ? "pages" : "text");
  const [pages, setPages] = useState(0);
  const [page, setPage] = useState(1);
  const [err, setErr] = useState<string | null>(null);
  const doc = useRef<import("pdfjs-dist").PDFDocumentProxy | null>(null);
  const loading = useRef<{ destroy(): Promise<void> } | null>(null);
  const worker = useRef<{ destroy(): void } | null>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!a.id || tab !== "pages" || doc.current) return;
    let cancelled = false;
    (async () => {
      try {
        const [pdfjs, workerUrl] = await Promise.all([import("pdfjs-dist"), import("pdfjs-dist/build/pdf.worker.min.mjs?url")]);
        pdfjs.GlobalWorkerOptions.workerSrc = workerUrl.default;
        // A worker owned by this preview, terminated when it closes so its memory is returned.
        const w = new pdfjs.PDFWorker();
        worker.current = w;
        const data = new Uint8Array(await api.attachmentOriginal(a.id!));
        const task = pdfjs.getDocument({
          data, worker: w, enableXfa: false, isOffscreenCanvasSupported: true,
          cMapUrl: "/pdfjs/cmaps/", cMapPacked: true, standardFontDataUrl: "/pdfjs/standard_fonts/",
          wasmUrl: "/pdfjs/wasm/", iccUrl: "/pdfjs/iccs/",
        });
        loading.current = task;
        const d = await task.promise;
        if (cancelled) { void task.destroy(); return; }
        doc.current = d;
        setPages(d.numPages);
      } catch (e) {
        if (!cancelled) setErr(errText(e));
      }
    })();
    return () => { cancelled = true; };
  }, [a.id, tab]);

  // Frees the parsed document (and the worker's copy) when the preview closes.
  useEffect(() => () => {
    const task = loading.current;
    const w = worker.current;
    loading.current = null;
    worker.current = null;
    doc.current = null;
    void (task ? task.destroy() : Promise.resolve()).finally(() => w?.destroy());
  }, []);

  useEffect(() => {
    const d = doc.current;
    const c = canvas.current;
    if (!d || !c || tab !== "pages" || !pages) return;
    let task: { cancel(): void; promise: Promise<void> } | null = null;
    let alive = true;
    (async () => {
      const p = await d.getPage(page);
      if (!alive) return;
      const base = p.getViewport({ scale: 1 });
      const width = Math.max(200, (box.current?.clientWidth ?? 800) - 24);
      const scale = Math.min(2.5, width / base.width);
      const dpr = window.devicePixelRatio || 1;
      const vp = p.getViewport({ scale: scale * dpr });
      c.width = Math.floor(vp.width);
      c.height = Math.floor(vp.height);
      c.style.width = `${Math.floor(vp.width / dpr)}px`;
      c.style.height = `${Math.floor(vp.height / dpr)}px`;
      task = p.render({ canvas: c, viewport: vp });
      await task.promise.catch(() => {});
      p.cleanup();
    })().catch((e) => alive && setErr(errText(e)));
    return () => {
      alive = false;
      task?.cancel();
      // Drop the page bitmap at once (page change re-sizes it; closing frees it).
      c.width = 0;
      c.height = 0;
    };
  }, [page, pages, tab]);

  useEffect(() => {
    const k = (e: KeyboardEvent) => {
      if (tab !== "pages") return;
      if (e.key === "ArrowRight" || e.key === "PageDown") setPage((p) => Math.min(pages, p + 1));
      if (e.key === "ArrowLeft" || e.key === "PageUp") setPage((p) => Math.max(1, p - 1));
    };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, [pages, tab]);

  return (
    <div className="pv-pdf">
      <div className="row" style={{ gap: 8, marginBottom: 8 }}>
        <div className="seg">
          {a.id && <button className={tab === "pages" ? "on" : ""} onClick={() => setTab("pages")}>{t("preview_pages")}</button>}
          <button className={tab === "text" ? "on" : ""} onClick={() => setTab("text")}>{t("preview_text")}</button>
        </div>
        {tab === "pages" && pages > 0 && (
          <div className="row" style={{ gap: 4, marginLeft: "auto" }}>
            <button className="btn sm icon" disabled={page <= 1} onClick={() => setPage(page - 1)} title={t("preview_prev")}><ChevronLeft size={14} /></button>
            <span className="mono">{t("preview_page", { n: page, total: pages })}</span>
            <button className="btn sm icon" disabled={page >= pages} onClick={() => setPage(page + 1)} title={t("preview_next")}><ChevronRight size={14} /></button>
          </div>
        )}
      </div>
      {tab === "text" ? <div className="pv-scroll"><PlainText text={text} /></div> : (
        <div className="pv-scroll pv-canvas-box" ref={box}>
          {err ? <div className="note warn">{t("preview_failed")}: {err}</div> : !pages ? <div className="faint">{t("loading")}</div> : <canvas ref={canvas} />}
        </div>
      )}
    </div>
  );
}

function FileInfo({ a }: { a: Attachment }) {
  const { t } = useStore();
  return (
    <div className="pv-info">
      <FileQuestion size={40} strokeWidth={1.4} />
      <table className="pv-kv">
        <tbody>
          <tr><th>{t("preview_name")}</th><td className="selectable">{a.name}</td></tr>
          <tr><th>{t("preview_size")}</th><td>{a.size != null ? `${fileSize(a.size)} (${int(a.size)} B)` : "—"}</td></tr>
          <tr><th>{t("preview_type")}</th><td className="mono">{a.mime ?? "—"}</td></tr>
          {a.id && <tr><th>SHA-256</th><td className="mono selectable" style={{ wordBreak: "break-all" }}>{a.id}</td></tr>}
          {a.error && <tr><th>{t("preview_reason")}</th><td>{a.error}</td></tr>}
        </tbody>
      </table>
      <div className="note">{t("preview_not_readable")}</div>
    </div>
  );
}

export default function AttachmentPreview({ req }: { req: PreviewRequest }) {
  const { t, toast } = useStore();
  const a = req.attachment;
  const mode = previewMode(a);
  const [data, setData] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [actual, setActual] = useState(false);
  const close = () => previewChannel.set(null);

  useEffect(() => {
    if (mode === "file") return;
    let alive = true;
    attachmentData(a).then((d) => alive && setData(d), (e) => alive && setErr(errText(e)));
    return () => { alive = false; };
  }, [a, mode]);

  useEffect(() => {
    const k = (e: KeyboardEvent) => { if (e.key === "Escape") { e.preventDefault(); close(); } };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  }, []);

  const meta = [a.size != null ? fileSize(a.size) : null, a.mime, a.source && /→/.test(a.source) ? t("preview_converted", { s: a.source }) : null,
    a.chars != null ? t("preview_chars", { n: int(a.chars) }) : null, a.truncated ? t("preview_truncated") : null].filter(Boolean).join(" · ");

  return (
    <>
      <div className="scrim overlay-scrim" onMouseDown={close} />
      <div className="preview" role="dialog" aria-modal="true" aria-label={a.name}>
        <div className="pv-head">
          <div style={{ minWidth: 0 }}>
            <div className="pv-title ellipsis">{a.name}</div>
            <div className="faint pv-meta">{meta}</div>
          </div>
          <div className="row" style={{ gap: 6, marginLeft: "auto" }}>
            {mode === "image" && <button className="btn sm" onClick={() => void copyImage(a).then(() => toast(t("copied")), (e) => toast(errText(e), "error"))}><Copy size={13} />{t("menu_copy_image")}</button>}
            <button className="btn sm" onClick={() => void saveAttachment(a).then((p) => p && toast(`${t("saved")}: ${p}`), (e) => toast(errText(e), "error"))}><Download size={13} />{t("menu_save_as")}</button>
            {req.onReplace && <button className="btn sm" onClick={() => { close(); req.onReplace!(); }}><RefreshCw size={13} />{t("menu_reselect")}</button>}
            {req.onRemove && <button className="btn sm" onClick={() => { close(); req.onRemove!(); }}><Trash2 size={13} />{t("menu_remove")}</button>}
            <button className="btn ghost sm icon" onClick={close} title={t("close")}><X size={15} /></button>
          </div>
        </div>
        <div className="pv-body">
          {err ? <div className="note warn">{t("preview_failed")}: {err}</div>
            : mode === "file" ? <FileInfo a={a} />
            : data == null ? <div className="faint">{t("loading")}</div>
            : mode === "image" ? (
              <div className={"pv-image" + (actual ? " actual" : "")} onClick={() => setActual(!actual)} title={actual ? t("preview_fit") : t("preview_actual")}>
                <img src={data} alt={a.name} />
              </div>
            )
            : mode === "pdf" ? <PdfView a={a} text={data} />
            : <TextView a={a} text={data} />}
        </div>
      </div>
    </>
  );
}
