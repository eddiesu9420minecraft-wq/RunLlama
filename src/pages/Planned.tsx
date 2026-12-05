import { useEffect, useState } from "react";
import { Clock } from "lucide-react";
import { api, type Discovery } from "../lib/api";
import type { TKey } from "../lib/i18n";
import { useStore, type Page } from "../lib/store";

const INFO: Partial<Record<Page, { title: TKey; version: string; scope: TKey }>> = {
  explore: { title: "nav_explore", version: "v0.2.0-alpha", scope: "pl_explore" },
  downloads: { title: "nav_downloads", version: "v0.2.0-alpha", scope: "pl_downloads" },
  image: { title: "nav_image", version: "v0.3.0-alpha", scope: "pl_image" },
  video: { title: "nav_video", version: "v0.3.0-alpha", scope: "pl_video" },
  voice: { title: "nav_voice", version: "v0.3.0-alpha+", scope: "pl_voice" },
  agent: { title: "nav_agent", version: "v0.4.0-alpha", scope: "pl_agent" },
  mcp: { title: "nav_mcp", version: "v0.4.0-alpha", scope: "pl_mcp" },
};

/**
 * Pages for features that do not exist yet. They state that plainly and
 * contain no controls; the only live data is what detection really found.
 */
export default function Planned({ page }: { page: Page }) {
  const { t } = useStore();
  const [disc, setDisc] = useState<Discovery | null>(null);
  useEffect(() => { api.discovery(false).then(setDisc).catch(() => {}); }, []);
  const info = INFO[page];
  if (!info) return null;
  const showComfy = page === "image" || page === "video";

  return (
    <div className="page">
      <div className="page-inner" style={{ maxWidth: 720 }}>
        <div className="page-head">
          <h1>{t(info.title)}</h1>
          <span className="badge">{t("planned")} · {info.version}</span>
        </div>
        <div className="panel">
          <div className="empty" style={{ height: 220 }}>
            <div>
              <div className="empty-icon"><Clock size={22} /></div>
              <h3>{t("pl_title")}</h3>
              <div className="muted" style={{ maxWidth: 460 }}>{t(info.scope)}</div>
            </div>
          </div>
        </div>
        {showComfy && disc && (
          <div className="note" style={{ marginTop: 14 }}>
            {disc.comfyui_dirs.length > 0
              ? <>{t("pl_comfy_found")} <span className="mono selectable">{disc.comfyui_dirs.join(", ")}</span></>
              : t("pl_comfy_none")}
          </div>
        )}
        {page === "explore" && disc?.ollama_exe && (
          <div className="note" style={{ marginTop: 14 }}>{t("pl_ollama_found")} <span className="mono selectable">{disc.ollama_exe}</span></div>
        )}
      </div>
    </div>
  );
}
