import { useEffect, useState } from "react";
import { ScrollText, X } from "lucide-react";
import { useStore } from "../lib/store";
import type { TKey } from "../lib/i18n";

/** Seconds since `startMs` (Unix ms), ticking while mounted. */
export function useElapsed(startMs: number | null | undefined): string {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!startMs) return;
    setNow(Date.now());
    const id = window.setInterval(() => setNow(Date.now()), 200);
    return () => window.clearInterval(id);
  }, [startMs]);
  if (!startMs) return "";
  return (Math.max(0, now - startMs) / 1000).toFixed(1) + " s";
}

const STAGE_KEYS: Record<string, TKey> = {
  stopping_previous: "stage_stopping_previous",
  starting: "stage_starting",
  fit: "stage_fit",
  tensors: "stage_tensors",
  context: "stage_context",
  warmup: "stage_warmup",
  mmproj: "stage_mmproj",
};

/**
 * Live status of the load in progress: the stage llama.cpp last reported, the
 * elapsed wall time and a cancel button. llama.cpp gives no percentage, so the
 * bar is indeterminate on purpose.
 */
export default function LoadStatus({ compact }: { compact?: boolean }) {
  const { model, t, unloadModel, setLogOpen } = useStore();
  const elapsed = useElapsed(model.phase === "loading" ? model.load_started_ms : null);
  if (model.phase !== "loading" && model.phase !== "unloading") return null;
  const unloading = model.phase === "unloading";
  const stage = unloading ? t("status_unloading") : t(STAGE_KEYS[model.stage ?? "starting"] ?? "stage_starting");
  const layers = model.info?.offloaded_layers;
  return (
    <div className={"load-status" + (compact ? " compact" : "")}>
      <div className="row">
        <span className="dot loading" />
        {!compact && <b className="ellipsis">{model.model_name}</b>}
        <span className="muted ellipsis">{stage}</span>
        {layers && !unloading && <span className="faint small">GPU {layers}</span>}
        <span className="grow" />
        {!unloading && <span className="mono small load-elapsed">{elapsed}</span>}
        {!compact && !unloading && (
          <button className="btn ghost sm icon" title={t("log_title")} onClick={() => setLogOpen(true)}><ScrollText size={13} /></button>
        )}
        {!unloading && (
          <button className="btn sm" onClick={() => void unloadModel()}><X size={12} />{t("load_cancel")}</button>
        )}
      </div>
      <div className="meter indeterminate"><i /></div>
      {!compact && <div className="faint small">{t("load_no_percent")}</div>}
    </div>
  );
}
