const GIB = 1024 ** 3;
const MIB = 1024 ** 2;

export function bytes(n: number | null | undefined, digits = 1): string {
  if (n == null) return "—";
  if (n >= GIB) return `${(n / GIB).toFixed(digits)} GB`;
  return `${Math.round(n / MIB)} MB`;
}

/** File sizes: B / KB / MB / GB, so small attachments do not read "0 MB". */
export function fileSize(n: number | null | undefined): string {
  if (n == null) return "—";
  if (n < 1024) return `${n} B`;
  if (n < MIB) return `${(n / 1024).toFixed(1)} KB`;
  return n < GIB ? `${(n / MIB).toFixed(1)} MB` : bytes(n, 2);
}

export function num(n: number | null | undefined, digits = 1, unit = ""): string {
  if (n == null || Number.isNaN(n)) return "—";
  return `${n.toFixed(digits)}${unit ? " " + unit : ""}`;
}

export function int(n: number | null | undefined): string {
  return n == null ? "—" : n.toLocaleString("en-US");
}

export function ms(n: number | null | undefined): string {
  if (n == null) return "—";
  return n >= 1000 ? `${(n / 1000).toFixed(2)} s` : `${Math.round(n)} ms`;
}

export function pct(used: number | null | undefined, total: number | null | undefined): number {
  if (!used || !total) return 0;
  return Math.max(0, Math.min(100, (used / total) * 100));
}

export function dateTime(iso: string, locale: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleString(locale, { dateStyle: "medium", timeStyle: "short" });
}

export function baseName(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}

export function dirName(path: string): string {
  const i = Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/"));
  return i > 0 ? path.slice(0, i) : path;
}
