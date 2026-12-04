// Helpers for attachments kept in the backend store.
import { save } from "@tauri-apps/plugin-dialog";
import { api, type Attachment } from "./api";

// Converted contents read from the store, kept briefly so a conversation does
// not re-read every image for each request. Bounded so a long chat full of
// images does not grow RAM without limit.
const CACHE_LIMIT = 48 * 1024 * 1024; // characters
const cache = new Map<string, string>();
let cached = 0;

export async function attachmentData(a: Attachment): Promise<string> {
  if (a.data != null) return a.data;
  if (!a.id || a.kind === "file") return "";
  const hit = cache.get(a.id);
  if (hit != null) {
    cache.delete(a.id);
    cache.set(a.id, hit);
    return hit;
  }
  const data = await api.attachmentPayload(a.id);
  cache.set(a.id, data);
  cached += data.length;
  for (const [k, v] of cache) {
    if (cached <= CACHE_LIMIT) break;
    cache.delete(k);
    cached -= v.length;
  }
  return data;
}

/** What the model receives for a file whose content could not be read. */
export function fileNote(a: Attachment): string {
  return `[Attachment: ${a.name} (${a.mime ?? "unknown type"}, ${a.size ?? "?"} bytes) — its content could not be read, only this description is included]`;
}

export function extOf(name: string): string {
  const i = name.lastIndexOf(".");
  return i === -1 ? "" : name.slice(i + 1).toLowerCase();
}

/** highlight.js language for a file name, or null for plain text. */
export function languageOf(name: string): string | null {
  const map: Record<string, string> = {
    py: "python", js: "javascript", mjs: "javascript", cjs: "javascript", jsx: "javascript", ts: "typescript", tsx: "typescript",
    rs: "rust", c: "c", h: "c", cc: "cpp", cpp: "cpp", hpp: "cpp", cs: "csharp", java: "java", kt: "kotlin", go: "go", rb: "ruby",
    php: "php", swift: "swift", lua: "lua", r: "r", sql: "sql", html: "xml", htm: "xml", xml: "xml", vue: "xml", svelte: "xml",
    css: "css", scss: "scss", json: "json", jsonl: "json", yaml: "yaml", yml: "yaml", toml: "ini", ini: "ini", cfg: "ini", conf: "ini",
    sh: "bash", bash: "bash", ps1: "powershell", bat: "dos", cmd: "dos", md: "markdown", markdown: "markdown", m: "objectivec",
  };
  return map[extOf(name)] ?? null;
}

export function previewMode(a: Attachment): "image" | "pdf" | "markdown" | "csv" | "json" | "code" | "text" | "file" {
  if (a.kind === "image") return "image";
  if (a.kind === "file") return "file";
  const ext = extOf(a.name);
  if (a.mime === "application/pdf" || ext === "pdf") return "pdf";
  if (ext === "md" || ext === "markdown") return "markdown";
  if (ext === "csv" || ext === "tsv") return "csv";
  if (ext === "json") return "json";
  return languageOf(a.name) ? "code" : "text";
}

/** Asks where to save, then writes the original file. Returns the path or null. */
export async function saveAttachment(a: Attachment): Promise<string | null> {
  const dest = await save({ defaultPath: a.name });
  if (!dest) return null;
  if (a.id) await api.attachmentSave(dest, { id: a.id });
  else if (a.kind === "image" && a.data) await api.attachmentSave(dest, { dataUrl: a.data });
  else if (a.data != null) await api.saveTextFile(dest, a.data);
  else return null;
  return dest;
}

export async function copyImage(a: Attachment): Promise<void> {
  if (a.id) await api.clipboardWriteImage({ id: a.id });
  else if (a.data) await api.clipboardWriteImage({ dataUrl: a.data });
}

/** Minimal CSV/TSV parser (quoted fields, escaped quotes). */
export function parseDelimited(text: string, sep: string, maxRows: number): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let field = "";
  let quoted = false;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quoted) {
      if (c === '"' && text[i + 1] === '"') { field += '"'; i++; }
      else if (c === '"') quoted = false;
      else field += c;
    } else if (c === '"' && field === "") quoted = true;
    else if (c === sep) { row.push(field); field = ""; }
    else if (c === "\n" || c === "\r") {
      if (c === "\r" && text[i + 1] === "\n") i++;
      row.push(field); field = "";
      rows.push(row); row = [];
      if (rows.length >= maxRows) return rows;
    } else field += c;
  }
  if (field !== "" || row.length) { row.push(field); rows.push(row); }
  return rows;
}
