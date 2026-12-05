// Renders RunLlama's own context menu, dialogs and tooltips, and keeps the
// web view from behaving like a browser (default menus, browser shortcuts,
// link navigation, dragging images out, new windows).
import { lazy, Suspense, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { ClipboardPaste, Copy, MousePointerSquareDashed, Scissors, Undo2 } from "lucide-react";
import { api, errText } from "../lib/api";
import { useStore } from "../lib/store";
import {
  confirmDialog, dialogChannel, menuChannel, openMenu, previewChannel, wasHandled,
  type DialogRequest, type MenuEntry, type MenuItem, type MenuRequest, type PreviewRequest,
} from "../lib/overlay";

const AttachmentPreview = lazy(() => import("./AttachmentPreview"));

function useChannel<T>(ch: { get(): T | null; subscribe(f: (v: T | null) => void): () => void }) {
  const [v, setV] = useState<T | null>(ch.get());
  useEffect(() => ch.subscribe(setV), [ch]);
  return v;
}

// ---- context menu ----------------------------------------------------------

function ContextMenu({ req }: { req: MenuRequest }) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ left: req.x, top: req.y });
  const close = (restore = true) => {
    menuChannel.set(null);
    if (restore) req.returnFocus?.focus?.({ preventScroll: true });
  };

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    const left = Math.max(4, Math.min(req.x, window.innerWidth - r.width - 4));
    const top = req.y + r.height > window.innerHeight - 4 ? Math.max(4, req.y - r.height) : req.y;
    setPos({ left, top });
    (el.querySelector<HTMLButtonElement>("button:not(:disabled)"))?.focus({ preventScroll: true });
  }, [req]);

  useEffect(() => {
    const down = (e: MouseEvent) => { if (!ref.current?.contains(e.target as Node)) close(false); };
    const away = () => close(false);
    const esc = (e: KeyboardEvent) => { if (e.key === "Escape" && !ref.current?.contains(e.target as Node)) { e.preventDefault(); close(); } };
    window.addEventListener("keydown", esc, true);
    window.addEventListener("mousedown", down, true);
    window.addEventListener("resize", away);
    window.addEventListener("blur", away);
    document.addEventListener("scroll", away, true);
    return () => {
      window.removeEventListener("mousedown", down, true);
      window.removeEventListener("keydown", esc, true);
      window.removeEventListener("resize", away);
      window.removeEventListener("blur", away);
      document.removeEventListener("scroll", away, true);
    };
  }); // eslint-disable-line react-hooks/exhaustive-deps

  const onKey = (e: ReactKeyboardEvent) => {
    const buttons = [...(ref.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? [])];
    const i = buttons.indexOf(document.activeElement as HTMLButtonElement);
    const go = (n: number) => buttons[(n + buttons.length) % buttons.length]?.focus();
    if (e.key === "ArrowDown") go(i + 1);
    else if (e.key === "ArrowUp") go(i - 1);
    else if (e.key === "Home") go(0);
    else if (e.key === "End") go(buttons.length - 1);
    else if (e.key === "Escape" || e.key === "Tab") close();
    else return;
    e.preventDefault();
    e.stopPropagation();
  };

  const run = (it: MenuItem) => {
    close();
    void Promise.resolve().then(it.action).catch(() => {});
  };

  return (
    <div className="ctx-menu" role="menu" ref={ref} style={pos} onKeyDown={onKey} onContextMenu={(e) => e.preventDefault()}>
      {req.items.map((it, i) =>
        it === "sep" ? <div key={i} className="ctx-sep" role="separator" /> : (
          <button key={i} role="menuitem" className={"ctx-item" + (it.danger ? " danger" : "")} disabled={it.disabled}
            onClick={() => run(it)}>
            <span className="ctx-icon">{it.icon}</span>
            <span className="ctx-label">{it.label}</span>
            {it.hint && <span className="ctx-hint">{it.hint}</span>}
          </button>
        ))}
    </div>
  );
}

/** Cut / copy / paste / undo / select all for text fields, done without the browser menu. */
function editMenu(el: HTMLInputElement | HTMLTextAreaElement, t: ReturnType<typeof useStore>["t"], toast: ReturnType<typeof useStore>["toast"]): MenuEntry[] {
  const start = el.selectionStart ?? 0;
  const end = el.selectionEnd ?? 0;
  const selected = el.value.slice(start, end);
  const restore = () => { el.focus(); el.setSelectionRange(start, end); };
  const readOnly = el.readOnly || el.disabled;
  return [
    { label: t("menu_cut"), icon: <Scissors size={14} />, hint: "Ctrl+X", disabled: !selected || readOnly, action: async () => {
      await api.clipboardWriteText(selected);
      restore();
      document.execCommand("delete");
    } },
    { label: t("menu_copy"), icon: <Copy size={14} />, hint: "Ctrl+C", disabled: !selected, action: async () => { await api.clipboardWriteText(selected); restore(); } },
    { label: t("menu_paste"), icon: <ClipboardPaste size={14} />, hint: "Ctrl+V", disabled: readOnly, action: async () => {
      let text = "";
      try { text = await api.clipboardReadText(); } catch { /* clipboard holds no text */ }
      restore();
      if (text) document.execCommand("insertText", false, text);
      else toast(t("menu_paste_empty"));
    } },
    "sep",
    { label: t("menu_undo"), icon: <Undo2 size={14} />, hint: "Ctrl+Z", disabled: readOnly, action: () => { restore(); document.execCommand("undo"); } },
    { label: t("menu_select_all"), icon: <MousePointerSquareDashed size={14} />, hint: "Ctrl+A", action: () => { el.focus(); el.select(); } },
  ];
}

// ---- dialogs -----------------------------------------------------------------

function Dialog({ req }: { req: DialogRequest }) {
  const { t } = useStore();
  const [value, setValue] = useState(req.value ?? "");
  const input = useRef<HTMLInputElement>(null);
  const ok = useRef<HTMLButtonElement>(null);
  const done = (v: string | boolean | null) => {
    dialogChannel.set(null);
    req.resolve(v);
  };
  useEffect(() => {
    setValue(req.value ?? "");
    if (req.kind === "prompt") { input.current?.focus(); input.current?.select(); } else ok.current?.focus();
  }, [req]);
  const submit = () => done(req.kind === "prompt" ? value : true);
  return (
    <>
      <div className="scrim overlay-scrim" onMouseDown={() => done(req.kind === "prompt" ? null : false)} />
      <div className="dialog rl-dialog" role="dialog" aria-modal="true" aria-label={req.title}
        onKeyDown={(e) => {
          if (e.key === "Escape") { e.preventDefault(); done(req.kind === "prompt" ? null : false); }
          if (e.key === "Enter" && !e.nativeEvent.isComposing && (req.kind !== "prompt" || e.target === input.current)) { e.preventDefault(); submit(); }
        }}>
        <h3>{req.title}</h3>
        {req.body && <div className="dialog-body">{req.body}</div>}
        {req.kind === "prompt" && <input ref={input} className="input" value={value} onChange={(e) => setValue(e.target.value)} />}
        <div className="row" style={{ justifyContent: "flex-end", marginTop: 16, gap: 8 }}>
          {req.kind !== "alert" && <button className="btn" onClick={() => done(req.kind === "prompt" ? null : false)}>{t("cancel")}</button>}
          <button ref={ok} className={"btn " + (req.danger ? "danger" : "primary")} onClick={submit}
            disabled={req.kind === "prompt" && !value.trim()}>{req.okLabel ?? t("ok")}</button>
        </div>
      </div>
    </>
  );
}

// ---- tooltips ----------------------------------------------------------------

/**
 * Replaces native `title` tooltips with RunLlama's own. The title moves to
 * `data-tip` (and to `aria-label` when the element has no other name, so screen
 * readers keep it).
 */
function Tooltip() {
  const [tip, setTip] = useState<{ text: string; x: number; y: number; below: boolean; right?: boolean } | null>(null);
  const timer = useRef(0);
  useEffect(() => {
    const adopt = (el: Element | null): HTMLElement | null => {
      const host = el?.closest?.("[title],[data-tip]") as HTMLElement | null;
      if (!host) return null;
      const title = host.getAttribute("title");
      if (title != null) {
        host.removeAttribute("title");
        if (title) {
          host.dataset.tip = title;
          if (!host.getAttribute("aria-label") && !host.textContent?.trim()) host.setAttribute("aria-label", title);
        }
      }
      return host.dataset.tip ? host : null;
    };
    const show = (host: HTMLElement) => {
      window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => {
        if (!host.isConnected) return;
        const r = host.getBoundingClientRect();
        // Icon-only navigation: the tip goes to the right of the item.
        if (host.dataset.tipSide === "right") {
          setTip({ text: host.dataset.tip!, x: r.right + 8, y: r.top + r.height / 2, below: false, right: true });
          return;
        }
        const below = r.bottom + 40 < window.innerHeight;
        setTip({ text: host.dataset.tip!, x: r.left + r.width / 2, y: below ? r.bottom + 6 : r.top - 6, below });
      }, 450);
    };
    const hide = () => { window.clearTimeout(timer.current); setTip(null); };
    const over = (e: Event) => { const h = adopt(e.target as Element); if (h) show(h); else hide(); };
    const focus = (e: FocusEvent) => {
      const el = e.target as HTMLElement;
      const h = adopt(el);
      if (h && el.matches?.(":focus-visible")) show(h);
    };
    // Convert titles as soon as elements appear, so the native tooltip can never show first.
    const sweep = (root: ParentNode) => root.querySelectorAll?.("[title]").forEach((el) => adopt(el));
    sweep(document);
    const mo = new MutationObserver((records) => {
      for (const r of records) {
        if (r.type === "attributes") adopt(r.target as Element);
        else r.addedNodes.forEach((n) => { if (n instanceof Element) { if (n.hasAttribute("title")) adopt(n); sweep(n); } });
      }
    });
    mo.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["title"] });
    document.addEventListener("pointerover", over, true);
    document.addEventListener("focusin", focus, true);
    document.addEventListener("pointerdown", hide, true);
    document.addEventListener("focusout", hide, true);
    document.addEventListener("keydown", hide, true);
    document.addEventListener("scroll", hide, true);
    return () => {
      mo.disconnect();
      document.removeEventListener("pointerover", over, true);
      document.removeEventListener("focusin", focus, true);
      document.removeEventListener("pointerdown", hide, true);
      document.removeEventListener("focusout", hide, true);
      document.removeEventListener("keydown", hide, true);
      document.removeEventListener("scroll", hide, true);
    };
  }, []);
  const ref = useRef<HTMLDivElement>(null);
  const [left, setLeft] = useState(0);
  useLayoutEffect(() => {
    if (!tip || !ref.current) return;
    const w = ref.current.offsetWidth;
    setLeft(tip.right ? tip.x : Math.max(4, Math.min(tip.x - w / 2, window.innerWidth - w - 4)));
  }, [tip]);
  if (!tip) return null;
  return <div ref={ref} className="rl-tooltip" role="tooltip" style={{ left, top: tip.y, transform: tip.right ? "translateY(-50%)" : tip.below ? undefined : "translateY(-100%)" }}>{tip.text}</div>;
}

// ---- browser behaviour guards ------------------------------------------------

/** Browser shortcuts that make no sense in an app. Editing keys are left alone. */
function isBrowserShortcut(e: KeyboardEvent): boolean {
  const k = e.key.toLowerCase();
  const ctrl = e.ctrlKey || e.metaKey;
  if (["f3", "f5", "f7", "f12", "browserback", "browserforward", "browserrefresh", "browsersearch", "browserhome"].includes(k)) return true;
  if (e.altKey && ["arrowleft", "arrowright", "home"].includes(k)) return true;
  if (ctrl && e.shiftKey && ["i", "j", "c", "r", "delete", "b", "o", "n", "p", "t", "w", "m"].includes(k)) return true;
  if (ctrl && !e.shiftKey && ["r", "p", "u", "s", "f", "g", "h", "j", "l", "n", "o", "t", "w", "d", "e", "k", "+", "=", "-", "0"].includes(k)) return true;
  return false;
}

function useBrowserGuards() {
  const { t, toast } = useStore();
  const tRef = useRef(t);
  tRef.current = t;
  useEffect(() => {
    // Fallback context menu: text fields get an edit menu, selected text a
    // copy menu, everything else nothing. The browser menu never shows.
    const onMenu = (e: MouseEvent) => {
      e.preventDefault();
      if (wasHandled(e)) return;
      const target = e.target as HTMLElement;
      const field = target.closest?.("textarea, input:not([type=checkbox]):not([type=radio]):not([type=range]):not([type=button])") as HTMLInputElement | HTMLTextAreaElement | null;
      const fake = { preventDefault() {}, stopPropagation() {}, clientX: e.clientX, clientY: e.clientY, currentTarget: field ?? target };
      if (field) {
        openMenu(fake, editMenu(field, tRef.current, toast));
        return;
      }
      const sel = window.getSelection()?.toString() ?? "";
      if (sel) {
        openMenu(fake, [{ label: tRef.current("menu_copy"), icon: <Copy size={14} />, hint: "Ctrl+C", action: async () => { await api.clipboardWriteText(sel); } }]);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (isBrowserShortcut(e)) { e.preventDefault(); e.stopPropagation(); }
    };
    const onWheel = (e: WheelEvent) => { if (e.ctrlKey) e.preventDefault(); };
    // Links never navigate the app window; http(s) links can be opened in the
    // default browser after a confirmation.
    const onClick = (e: MouseEvent) => {
      const a = (e.target as HTMLElement).closest?.("a[href]") as HTMLAnchorElement | null;
      if (!a) return;
      e.preventDefault();
      if (e.type !== "click" || e.button !== 0) return;
      const href = a.getAttribute("href") ?? "";
      if (!/^https?:\/\//i.test(href)) return;
      void (async () => {
        if (!(await confirmDialog(tRef.current("link_open_title"), href, { okLabel: tRef.current("menu_open_link") }))) return;
        try { await api.openExternal(href); } catch (err) { toast(errText(err), "error"); }
      })();
    };
    const onDrag = (e: DragEvent) => {
      const el = e.target as HTMLElement;
      if (el?.closest?.("img, a")) e.preventDefault();
    };
    window.open = () => null;
    document.addEventListener("contextmenu", onMenu);
    document.addEventListener("keydown", onKey, true);
    document.addEventListener("wheel", onWheel, { passive: false, capture: true });
    document.addEventListener("click", onClick, true);
    document.addEventListener("auxclick", onClick, true);
    document.addEventListener("dragstart", onDrag, true);
    return () => {
      document.removeEventListener("contextmenu", onMenu);
      document.removeEventListener("keydown", onKey, true);
      document.removeEventListener("wheel", onWheel, true);
      document.removeEventListener("click", onClick, true);
      document.removeEventListener("auxclick", onClick, true);
      document.removeEventListener("dragstart", onDrag, true);
    };
  }, [toast]);
}

export default function OverlayHost() {
  useBrowserGuards();
  const menu = useChannel(menuChannel);
  const dialog = useChannel(dialogChannel);
  const preview = useChannel<PreviewRequest>(previewChannel);
  return (
    <>
      {preview && <Suspense fallback={null}><AttachmentPreview req={preview} /></Suspense>}
      {dialog && <Dialog req={dialog} />}
      {menu && <ContextMenu req={menu} />}
      <Tooltip />
    </>
  );
}
