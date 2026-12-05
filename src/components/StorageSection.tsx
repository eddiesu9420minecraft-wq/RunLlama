import { Fragment, useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { FolderInput, RotateCw, X } from "lucide-react";
import { api, errText, type Residue, type StorageInfo } from "../lib/api";
import { confirmDialog } from "../lib/overlay";
import { bytes, fileSize } from "../lib/format";
import type { TKey } from "../lib/i18n";
import { useStore } from "../lib/store";

/** `vault://` storage root (formerly `ssd://`): where it is, what uses the space, and moving it. */
export default function StorageSection() {
  const { t, toast } = useStore();
  const [info, setInfo] = useState<StorageInfo | null>(null);
  const [residue, setResidue] = useState<Residue[]>([]);

  useEffect(() => {
    api.storageInfo().then(setInfo).catch(() => {});
    api.cleanupScan().then(setResidue).catch(() => {});
  }, []);

  const clean = async () => {
    const list = residue.map((r) => `${r.path} (${fileSize(r.size)})`).join(String.fromCharCode(10));
    if (!(await confirmDialog(t("cl_confirm"), list, { okLabel: t("cl_remove"), danger: true }))) return;
    const r = await api.cleanupRemove(residue.map((x) => x.path));
    toast(t("cl_done", { n: r.removed.length, size: fileSize(r.freed) }) + (r.failed.length ? " " + t("cl_failed", { n: r.failed.length }) : ""), r.failed.length ? "error" : "info");
    setResidue(await api.cleanupScan());
  };
  if (!info) return null;

  const errMsg = (m: string) => {
    const code = m.match(/storage_[a-z_]+/)?.[0];
    if (code) return t(("st_err_" + code.replace("storage_", "")) as TKey);
    if (m.startsWith("insufficient_space:")) {
      const [, need, free] = m.split(":");
      return t("dl_err_space", { need: bytes(Number(need), 1), free: bytes(Number(free), 1) });
    }
    return m;
  };

  const move = async () => {
    const picked = await open({ directory: true, multiple: false });
    if (typeof picked !== "string") return;
    if (!(await confirmDialog(t("st_move_q"), t("st_move_body", { to: picked })))) return;
    try {
      setInfo(await api.storageMove(picked));
    } catch (e) {
      toast(errMsg(errText(e)), "error");
    }
  };
  const total = info.parts.reduce((a, [, b]) => a + b, 0);
  const last = info.last_move;

  return (
    <>
      <h2>{t("st_title")}</h2>
      <div className="panel panel-pad">
        <div className="row" style={{ marginBottom: 10 }}>
          <span className="mono selectable grow ellipsis" title={info.root}>{info.scheme ?? "vault://"} → {info.root}</span>
          {!info.overridden && !info.pending_move_to && <button className="btn sm" onClick={() => void move()}><FolderInput size={13} />{t("st_move")}</button>}
        </div>
        <dl className="kv small">
          {info.parts.map(([k, v]) => (<Fragment key={k}><dt>{t(("st_part_" + k) as TKey)}</dt><dd>{fileSize(v)}</dd></Fragment>))}
          <dt>{t("st_total")}</dt><dd>{fileSize(total)}</dd>
          <dt>{t("st_free")}</dt><dd>{info.free_bytes != null ? bytes(info.free_bytes, 1) : "—"}</dd>
        </dl>
        {info.overridden && <div className="note" style={{ marginTop: 10 }}>{t("st_overridden")}</div>}
        {info.pending_move_to && (
          <div className="note warn row" style={{ marginTop: 10, flexWrap: "wrap" }}>
            <span className="grow">{t("st_pending", { to: info.pending_move_to })}</span>
            <button className="btn sm primary" onClick={() => void api.appRestart()}><RotateCw size={12} />{t("st_restart")}</button>
            <button className="btn sm ghost" onClick={async () => setInfo(await api.storageCancelMove())}><X size={12} />{t("st_cancel")}</button>
          </div>
        )}
        {last && (
          <div className={"note" + (last.ok ? "" : " err")} style={{ marginTop: 10 }}>
            {last.ok
              ? t("st_last_ok", { files: last.files, size: fileSize(last.bytes), how: t(last.method === "rename" ? "st_how_rename" : "st_how_copy") })
              : t("st_last_fail", { error: last.error ?? "" })}
            {last.left_behind.length > 0 && <div className="small">{t("st_left_behind", { n: last.left_behind.length })}</div>}
            {last.skipped_links.length > 0 && <div className="small">{t("st_skipped_links", { n: last.skipped_links.length })}</div>}
          </div>
        )}
        <div className="faint small" style={{ marginTop: 10 }}>{t("st_hint")}</div>
        <div className="faint small" style={{ marginTop: 4 }}>{t("st_vault_note")}</div>
        {residue.length > 0 && (
          <div className="note warn" style={{ marginTop: 10 }}>
            <div className="row">
              <span className="grow">{t("cl_found", { n: residue.length, size: fileSize(residue.reduce((a, r) => a + r.size, 0)) })}</span>
              <button className="btn sm" onClick={() => void clean()}>{t("cl_remove")}</button>
            </div>
            {residue.map((r) => <div key={r.path} className="mono small ellipsis" title={r.path}>{r.path} · {t(r.reason === "old_binary" ? "cl_old_binary" : "cl_leftover")}</div>)}
          </div>
        )}
      </div>
    </>
  );
}
