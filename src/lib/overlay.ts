// App-wide overlays that replace the browser's own: context menus, confirm /
// prompt dialogs and the attachment preview. Pages call these functions; the
// hosts in components/OverlayHost.tsx render them.
import type { ReactNode } from "react";
import type { Attachment } from "./api";

export interface MenuItem {
  label: string;
  icon?: ReactNode;
  hint?: string;
  disabled?: boolean;
  danger?: boolean;
  action: () => void | Promise<void>;
}
export type MenuEntry = MenuItem | "sep";

export interface MenuRequest { x: number; y: number; items: MenuEntry[]; returnFocus: HTMLElement | null }

export interface DialogRequest {
  kind: "confirm" | "prompt" | "alert";
  title: string;
  body?: string;
  value?: string;
  okLabel?: string;
  danger?: boolean;
  resolve: (v: string | boolean | null) => void;
}

export interface PreviewRequest {
  attachment: Attachment;
  /** Composer only: remove or replace the attachment from the preview. */
  onRemove?: () => void;
  onReplace?: () => void;
}

type Listener<T> = (v: T | null) => void;
function channel<T>() {
  let current: T | null = null;
  const subs = new Set<Listener<T>>();
  return {
    get: () => current,
    set(v: T | null) {
      current = v;
      subs.forEach((f) => f(v));
    },
    subscribe(f: Listener<T>) {
      subs.add(f);
      return () => { subs.delete(f); };
    },
  };
}

export const menuChannel = channel<MenuRequest>();
export const dialogChannel = channel<DialogRequest>();
export const previewChannel = channel<PreviewRequest>();

/** Marks a contextmenu event as handled so the global fallback menu stays away. */
const HANDLED = Symbol("rl-menu");

export function openMenu(e: { preventDefault(): void; stopPropagation(): void; clientX: number; clientY: number; currentTarget: EventTarget | null; nativeEvent?: Event }, items: MenuEntry[]) {
  e.preventDefault();
  e.stopPropagation();
  if (e.nativeEvent) (e.nativeEvent as unknown as Record<symbol, boolean>)[HANDLED] = true;
  const el = e.currentTarget instanceof HTMLElement ? e.currentTarget : null;
  let { clientX: x, clientY: y } = e;
  // Opened from the keyboard (Shift+F10 / Menu key): place it at the element.
  if (x === 0 && y === 0 && el) {
    const r = el.getBoundingClientRect();
    x = r.left + Math.min(24, r.width / 2);
    y = r.top + Math.min(24, r.height / 2);
  }
  const visible = items.filter((it, i, a) => it !== "sep" || (i > 0 && i < a.length - 1 && a[i - 1] !== "sep"));
  menuChannel.set({ x, y, items: visible, returnFocus: (document.activeElement as HTMLElement) ?? el });
}

export function wasHandled(e: Event): boolean {
  return !!(e as unknown as Record<symbol, boolean>)[HANDLED];
}

function ask(req: Omit<DialogRequest, "resolve">) {
  return new Promise<string | boolean | null>((resolve) => dialogChannel.set({ ...req, resolve }));
}

export const confirmDialog = (title: string, body?: string, opts: { okLabel?: string; danger?: boolean } = {}) =>
  ask({ kind: "confirm", title, body, ...opts }).then((v) => v === true);
export const promptDialog = (title: string, value = "", body?: string) =>
  ask({ kind: "prompt", title, body, value }).then((v) => (typeof v === "string" ? v : null));
export const alertDialog = (title: string, body?: string) => ask({ kind: "alert", title, body }).then(() => undefined);

export const openPreview = (req: PreviewRequest) => previewChannel.set(req);
