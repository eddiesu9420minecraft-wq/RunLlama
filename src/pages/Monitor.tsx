import { useEffect, useRef, useState } from "react";
import { bytes, num, pct } from "../lib/format";
import { useStore } from "../lib/store";
import { useSnapshot } from "./Home";

const HISTORY = 90;

function Spark({ data, max, shared }: { data: number[]; max: number; shared?: boolean }) {
  const pts = data.map((v, i) => `${(i / (HISTORY - 1)) * 100},${40 - (Math.min(v, max) / (max || 1)) * 38}`).join(" ");
  return (
    <svg className={"spark" + (shared ? " shared" : "")} viewBox="0 0 100 42" preserveAspectRatio="none">
      <polyline points={pts} />
    </svg>
  );
}

function useHistory(value: number | null | undefined, ts: number | undefined): number[] {
  const ref = useRef<number[]>([]);
  const [, bump] = useState(0);
  useEffect(() => {
    if (ts == null) return;
    ref.current = [...ref.current, value ?? 0].slice(-HISTORY);
    bump((n) => n + 1);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ts]);
  return ref.current;
}

function Tile(p: { title: string; value: string; sub?: string; data: number[]; max: number; shared?: boolean }) {
  return (
    <div className="panel panel-pad">
      <div className="row"><span className="muted grow ellipsis">{p.title}</span><span className="faint small">{p.sub}</span></div>
      <div className="mon-val">{p.value}</div>
      <Spark data={p.data} max={p.max} shared={p.shared} />
    </div>
  );
}

export default function Monitor() {
  const { t, server } = useStore();
  const snap = useSnapshot(1000);
  const gpus = snap?.gpus ?? [];
  const main = gpus.slice().sort((a, b) => b.dedicated_total - a.dedicated_total)[0];
  const ts = snap?.ts_ms;

  const cpuH = useHistory(snap?.cpu_percent, ts);
  const ramH = useHistory(snap ? pct(snap.ram_used, snap.ram_total) : 0, ts);
  const vramH = useHistory(main ? pct(main.dedicated_used, main.dedicated_total) : 0, ts);
  const utilH = useHistory(main?.util_percent, ts);
  const sharedH = useHistory(main ? pct(main.shared_used, main.shared_total) : 0, ts);

  const na = t("mon_unsupported");
  return (
    <div className="page">
      <div className="page-inner">
        <div className="page-head"><h1>{t("mon_title")}</h1></div>

        <div className="mon-grid">
          <Tile title={`${t("mon_cpu")} · ${snap?.cpu_name ?? ""}`} sub={snap ? `${snap.cpu_threads} ${t("mon_threads")}` : ""}
            value={`${num(snap?.cpu_percent, 0)}%`} data={cpuH} max={100} />
          <Tile title={t("mon_ram")} sub={snap ? `${bytes(snap.ram_used)} / ${bytes(snap.ram_total)}` : ""}
            value={`${num(snap ? pct(snap.ram_used, snap.ram_total) : null, 0)}%`} data={ramH} max={100} />
          {main && (
            <>
              <Tile title={`${t("mon_vram")} · ${main.name}`} sub={`${bytes(main.dedicated_used, 2)} / ${bytes(main.dedicated_total, 2)}`}
                value={main.dedicated_used == null ? "—" : bytes(main.dedicated_used, 2)} data={vramH} max={100} />
              <Tile title={t("mon_util")} sub={main.util_percent == null ? na : ""}
                value={main.util_percent == null ? "—" : `${main.util_percent.toFixed(0)}%`} data={utilH} max={100} />
              <Tile title={t("mon_shared")} sub={`${bytes(main.shared_used, 2)} / ${bytes(main.shared_total, 2)}`}
                value={main.shared_used == null ? "—" : bytes(main.shared_used, 2)} data={sharedH} max={100} shared />
              <div className="panel panel-pad">
                <dl className="kv">
                  <dt>{t("mon_temp")}</dt><dd>{main.temp_c == null ? na : `${main.temp_c.toFixed(0)} °C`}</dd>
                  <dt>{t("mon_power")}</dt><dd>{main.power_w == null ? na : `${main.power_w.toFixed(1)} W`}</dd>
                </dl>
                <div className="note" style={{ marginTop: 12 }}>{t("mon_shared_note")}</div>
              </div>
            </>
          )}
        </div>

        {gpus.length > 1 && (
          <>
            <h2>GPU</h2>
            <div className="panel table-wrap">
              <table className="table">
                <thead><tr><th>GPU</th><th className="num">{t("mon_vram")}</th><th className="num">{t("mon_shared")}</th><th className="num">{t("mon_util")}</th><th className="num">{t("mon_temp")}</th><th className="num">{t("mon_power")}</th></tr></thead>
                <tbody>
                  {gpus.map((g) => (
                    <tr key={g.name}>
                      <td>{g.name}</td>
                      <td className="num">{bytes(g.dedicated_used, 2)} / {bytes(g.dedicated_total, 2)}</td>
                      <td className="num">{bytes(g.shared_used, 2)} / {bytes(g.shared_total, 2)}</td>
                      <td className="num">{g.util_percent == null ? <span className="faint">{na}</span> : `${g.util_percent.toFixed(0)}%`}</td>
                      <td className="num">{g.temp_c == null ? <span className="faint">{na}</span> : `${g.temp_c.toFixed(0)} °C`}</td>
                      <td className="num">{g.power_w == null ? <span className="faint">{na}</span> : `${g.power_w.toFixed(1)} W`}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </>
        )}

        <h2>{t("mon_process")}</h2>
        <div className="panel panel-pad">
          {server && snap?.process ? (
            <dl className="kv">
              <dt>{server.model_name}</dt><dd className="faint">PID {snap.process.pid}</dd>
              <dt>{t("mon_vram")}</dt><dd>{bytes(snap.process.gpu_dedicated, 2)}</dd>
              <dt>{t("mon_shared")}</dt><dd>{bytes(snap.process.gpu_shared, 2)}</dd>
              <dt>{t("mon_proc_ram")}</dt><dd>{bytes(snap.process.rss, 2)}</dd>
              <dt>{t("mon_proc_cpu")}</dt><dd>{num(snap.process.cpu_percent, 1)}%</dd>
            </dl>
          ) : <span className="muted">{t("no_model_loaded")}</span>}
        </div>
        <div className="faint small" style={{ marginTop: 14 }}>{t("mon_sources")}</div>
      </div>
    </div>
  );
}
