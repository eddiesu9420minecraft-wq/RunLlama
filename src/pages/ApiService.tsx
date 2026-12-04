import { useEffect, useState } from "react";
import { Copy, Eye, EyeOff } from "lucide-react";
import { api } from "../lib/api";
import { useStore } from "../lib/store";

export default function ApiService() {
  const { t, server, toast, setPage } = useStore();
  const [key, setKey] = useState<string | null>(null);
  const [show, setShow] = useState(false);
  useEffect(() => {
    setShow(false);
    api.serverApiKey().then(setKey).catch(() => setKey(null));
  }, [server?.pid]);

  const copy = (text: string) => { void navigator.clipboard.writeText(text); toast(t("copied")); };
  const base = server ? `${server.base_url}/v1` : "";
  const example = server
    ? `curl ${base}/chat/completions \\\n  -H "Authorization: Bearer ${show && key ? key : "<API_KEY>"}" \\\n  -H "Content-Type: application/json" \\\n  -d "{\\"messages\\":[{\\"role\\":\\"user\\",\\"content\\":\\"Hello\\"}]}"`
    : "";

  return (
    <div className="page">
      <div className="page-inner" style={{ maxWidth: 820 }}>
        <div className="page-head"><h1>{t("api_title")}</h1></div>
        <div className="muted" style={{ marginBottom: 16 }}>{t("api_intro")}</div>

        {!server ? (
          <div className="panel panel-pad row">
            <span className="muted grow">{t("no_model_loaded")}</span>
            <button className="btn" onClick={() => setPage("models")}>{t("nav_models")}</button>
          </div>
        ) : (
          <>
            <div className="panel list">
              <div className="list-row">
                <span style={{ width: 110 }} className="muted">{t("api_base_url")}</span>
                <span className="grow mono selectable">{base}</span>
                <button className="btn ghost sm icon" title={t("copy")} onClick={() => copy(base)}><Copy size={13} /></button>
              </div>
              <div className="list-row">
                <span style={{ width: 110 }} className="muted">{t("api_listen")}</span>
                <span className="grow mono">{server.host}:{server.port}</span>
                <span className="faint small ellipsis">{server.model_name}</span>
              </div>
              <div className="list-row">
                <span style={{ width: 110 }} className="muted">{t("api_key")}</span>
                <span className="grow mono selectable ellipsis">{key ? (show ? key : "•".repeat(24)) : "—"}</span>
                {key && <button className="btn ghost sm icon" title={show ? t("api_hide") : t("api_show")} onClick={() => setShow((v) => !v)}>{show ? <EyeOff size={13} /> : <Eye size={13} />}</button>}
                {key && <button className="btn ghost sm icon" title={t("copy")} onClick={() => copy(key)}><Copy size={13} /></button>}
              </div>
            </div>
            <div className="faint small" style={{ marginTop: 8 }}>{t("api_key_note")}</div>

            <h2>{t("api_endpoints")}</h2>
            <div className="panel list">
              {["GET  /v1/models", "POST /v1/chat/completions", "POST /v1/embeddings"].map((e) => (
                <div className="list-row mono" key={e}>{e}</div>
              ))}
            </div>
            <div className="faint small" style={{ marginTop: 8 }}>{t("api_embeddings_note")}</div>

            <h2>{t("api_example")}</h2>
            <div style={{ position: "relative" }}>
              <div className="codeblock" style={{ paddingRight: 40 }}>{example}</div>
              <button className="btn ghost sm icon" style={{ position: "absolute", top: 6, right: 6 }} title={t("copy")}
                onClick={() => copy(example.replace("<API_KEY>", key ?? "<API_KEY>"))}><Copy size={14} /></button>
            </div>
          </>
        )}
        <div className="note" style={{ marginTop: 18 }}>{t("api_lan_hint")}</div>
        <div className="faint small" style={{ marginTop: 10 }}>{t("api_standalone_note")}</div>
      </div>
    </div>
  );
}
