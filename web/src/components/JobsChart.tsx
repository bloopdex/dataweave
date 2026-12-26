import { useEffect, useId, useRef, useState } from "react";

export interface Day {
  date: string;
  succeeded: number;
  failed: number;
  total: number;
}

const H = 200;
const PAD = { l: 28, r: 8, t: 10, b: 24 };

/** Jobs per day, stacked: succeeded (bottom) and failed (top, hatched). Data straight from /overview. */
export function JobsChart({ days }: { days: Day[] }) {
  const [hover, setHover] = useState<number | null>(null);
  const [table, setTable] = useState(false);
  // Drawn at the container's pixel width, so text keeps its size on any screen.
  const box = useRef<HTMLDivElement>(null);
  const [W, setW] = useState(640);
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const ro = new ResizeObserver(([e]) => e && setW(Math.max(260, Math.round(e.contentRect.width))));
    ro.observe(el);
    return () => ro.disconnect();
  }, [table]);
  const hatch = useId().replaceAll(":", "");
  const max = Math.max(1, ...days.map((d) => d.total));
  const step = (W - PAD.l - PAD.r) / days.length;
  const bw = Math.min(22, step * 0.62);
  const every = Math.ceil(52 / step); // date labels need about 52 px each
  const y = (v: number) => PAD.t + (H - PAD.t - PAD.b) * (1 - v / max);
  const other = (d: Day) => Math.max(0, d.total - d.succeeded - d.failed);
  const label = (iso: string) => new Date(iso + "T00:00:00Z").toLocaleDateString(undefined, { month: "short", day: "numeric", timeZone: "UTC" });
  const h = hover === null ? null : days[hover];

  return (
    <div>
      <div className="mb-2 flex flex-wrap items-center justify-between gap-2 text-sm">
        <ul className="flex gap-4" aria-label="Legend">
          <li className="flex items-center gap-1.5">
            <span className="inline-block h-3 w-3 rounded-sm" style={{ background: "var(--chart-ok)" }} aria-hidden />
            Succeeded
          </li>
          <li className="flex items-center gap-1.5">
            <svg width="12" height="12" aria-hidden>
              <rect width="12" height="12" rx="2" fill={`url(#${hatch})`} />
            </svg>
            Failed or interrupted
          </li>
        </ul>
        <button type="button" className="btn btn-sm" onClick={() => setTable(!table)} aria-pressed={table}>
          {table ? "Show chart" : "Show table"}
        </button>
      </div>
      {table ? (
        <div tabIndex={0} role="region" aria-label="Scrollable table" className="overflow-x-auto">
          <table className="table">
            <caption className="sr-only">Jobs per day, last 14 days</caption>
            <thead>
              <tr>
                <th scope="col">Day (UTC)</th>
                <th scope="col">Succeeded</th>
                <th scope="col">Failed or interrupted</th>
                <th scope="col">Other</th>
                <th scope="col">Total</th>
              </tr>
            </thead>
            <tbody>
              {days.map((d) => (
                <tr key={d.date}>
                  <td>{label(d.date)}</td>
                  <td className="tabular-nums">{d.succeeded}</td>
                  <td className="tabular-nums">{d.failed}</td>
                  <td className="tabular-nums">{other(d)}</td>
                  <td className="tabular-nums">{d.total}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : (
        <div className="relative" ref={box}>
          <svg width={W} height={H} viewBox={`0 0 ${W} ${H}`} className="block" role="img" aria-label={`Jobs per day over the last ${days.length} days; ${days.reduce((a, d) => a + d.total, 0)} in total. Use “Show table” for the values.`}>
            <defs>
              <pattern id={hatch} width="5" height="5" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
                <rect width="5" height="5" fill="var(--chart-bad)" />
                <line x1="0" y1="0" x2="0" y2="5" stroke="var(--surface)" strokeWidth="1.6" />
              </pattern>
            </defs>
            {[0, max].map((v) => (
              <g key={v}>
                <line x1={PAD.l} x2={W - PAD.r} y1={y(v)} y2={y(v)} stroke="var(--border)" strokeWidth="1" />
                <text x={PAD.l - 6} y={y(v) + 4} textAnchor="end" fontSize="11" fill="var(--muted)">
                  {v}
                </text>
              </g>
            ))}
            {days.map((d, i) => {
              const cx = PAD.l + step * i + step / 2;
              const x = cx - bw / 2;
              const okTop = y(d.succeeded);
              const badTop = y(d.succeeded + d.failed);
              const base = y(0);
              return (
                <g key={d.date}>
                  {d.succeeded > 0 && <rect x={x} y={okTop} width={bw} height={Math.max(1, base - okTop)} rx="3" fill="var(--chart-ok)" />}
                  {d.failed > 0 && (
                    <rect x={x} y={badTop} width={bw} height={Math.max(1, okTop - badTop - (d.succeeded > 0 ? 2 : 0))} rx="3" fill={`url(#${hatch})`} />
                  )}
                  {i % every === 0 && (
                    <text x={cx} y={H - 6} textAnchor="middle" fontSize="11" fill="var(--muted)">
                      {label(d.date)}
                    </text>
                  )}
                  <rect
                    x={PAD.l + step * i}
                    y={PAD.t}
                    width={step}
                    height={H - PAD.t - PAD.b}
                    fill={hover === i ? "var(--surface-2)" : "transparent"}
                    fillOpacity={hover === i ? 0.5 : 0}
                    onMouseEnter={() => setHover(i)}
                    onMouseLeave={() => setHover(null)}
                  />
                </g>
              );
            })}
          </svg>
          {h && hover !== null && (
            <div
              className="card pointer-events-none absolute top-0 z-10 px-3 py-2 text-xs"
              style={{ left: `${Math.min(80, ((PAD.l + step * hover + step) / W) * 100)}%` }}
              role="status"
            >
              <p className="font-semibold">{label(h.date)}</p>
              <p>Succeeded: {h.succeeded}</p>
              <p>Failed or interrupted: {h.failed}</p>
              {other(h) > 0 && <p>Queued or running: {other(h)}</p>}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
