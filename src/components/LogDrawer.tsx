import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { Copy, X } from "lucide-react";
import { api } from "../lib/api";
import { useStore } from "../lib/store";

const MAX_LINES = 4000;

/** Raw llama.cpp output, exactly as the process printed it. */
export default function LogDrawer() {
  const { t, setLogOpen, server, toast } = useStore();
  const [lines, setLines] = useState<string[]>([]);
  const pending = useRef<string[]>([]);
  const box = useRef<HTMLDivElement>(null);
  const stick = useRef(true);

  useEffect(() => {
    let alive = true;
    api.serverLog().then((l) => alive && setLines(l));
    const un = listen<string[]>("llama-log", (e) => pending.current.push(...e.payload));
    // Batch UI updates: the log can emit bursts of lines.
    const id = window.setInterval(() => {
      if (pending.current.length === 0) return;
      const add = pending.current;
      pending.current = [];
      setLines((prev) => [...prev, ...add].slice(-MAX_LINES));
    }, 300);
    return () => {
      alive = false;
      window.clearInterval(id);
      void un.then((f) => f());
    };
  }, []);

  useEffect(() => {
    if (stick.current && box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [lines]);

  return (
    <>
      <div className="scrim" onClick={() => setLogOpen(false)} />
      <aside className="drawer wide">
        <div className="drawer-head">
          <h3>{t("log_title")}</h3>
          <button className="btn ghost icon" title={t("copy")} onClick={() => { void navigator.clipboard.writeText(lines.join("\n")); toast(t("copied")); }}><Copy size={15} /></button>
          <button className="btn ghost icon" title={t("close")} onClick={() => setLogOpen(false)}><X size={16} /></button>
        </div>
        {server && <div className="codeblock" style={{ margin: "12px 18px 0", borderRadius: 9 }}>{server.command_line}</div>}
        <div className="drawer-body log" ref={box}
          onScroll={(e) => { const el = e.currentTarget; stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40; }}>
          {lines.length === 0 ? <span className="faint">{t("log_empty")}</span> : lines.join("\n")}
        </div>
      </aside>
    </>
  );
}
