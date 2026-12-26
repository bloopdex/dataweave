import { useEffect, useState } from "react";
import { Link, useParams } from "react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Download } from "lucide-react";
import { get, type Job, type JobEvent, type VerificationReport } from "../lib/api";
import { Card, duration, Empty, ErrorNote, Loading, num, PageHeader, StatusBadge, Time } from "../components/ui";

const active = (s?: string) => s === "queued" || s === "running";

/** The job's events: everything recorded so far, then live over server-sent events until the job ends. */
function useEvents(id: string, live: boolean) {
  // Keyed by job, so another job's events never show while the new stream starts.
  const [got, setGot] = useState<{ id: string; events: JobEvent[] }>({ id, events: [] });
  const [streaming, setStreaming] = useState(false);
  const qc = useQueryClient();
  useEffect(() => {
    const es = new EventSource(`/api/v1/jobs/${id}/stream`);
    es.onopen = () => setStreaming(true);
    es.addEventListener("events", (e) => {
      const batch = JSON.parse((e as MessageEvent).data) as JobEvent[];
      setGot((prev) => {
        const kept = prev.id === id ? prev.events : [];
        const last = kept.at(-1)?.seq ?? 0;
        return { id, events: [...kept, ...batch.filter((b) => b.seq > last)] };
      });
      void qc.invalidateQueries({ queryKey: ["job", id] });
    });
    es.addEventListener("end", () => {
      es.close();
      setStreaming(false);
      void qc.invalidateQueries({ queryKey: ["job", id] });
    });
    es.onerror = () => {
      // The browser reconnects on its own (sending Last-Event-ID); a finished job sends `end` and closes.
      if (es.readyState === EventSource.CLOSED) setStreaming(false);
    };
    return () => es.close();
  }, [id, live, qc]);
  return { events: got.id === id ? got.events : [], streaming };
}

function describe(e: JobEvent): string {
  const f = e.fields as Record<string, unknown>;
  switch (e.name) {
    case "job_started":
      return `${f.kind} job started: ${f.source} → ${f.destination}`;
    case "run_started":
    case "run_resumed":
      return `${e.name === "run_resumed" ? "run resumed" : "run started"}: run ${String(f.run_id)}`;
    case "plan_compiled":
      return `plan ${String(f.plan_hash).slice(0, 12)} compiled (${f.targets} targets, ${f.warnings} warnings)`;
    case "batch_committed":
      return `${f.target}: batch ${f.seq} committed — read ${f.rows_read}, written ${f.rows_written}, rejected ${f.rows_rejected}`;
    case "target_completed":
    case "target_verified":
    case "run_completed":
    case "verification_finished":
    case "retry":
    case "job_finished":
      return `${e.name.replaceAll("_", " ")}${Object.keys(f).length ? ": " + Object.entries(f).filter(([, v]) => v !== null).map(([k, v]) => `${k} ${typeof v === "object" ? JSON.stringify(v) : v}`).join(", ") : ""}`;
    default:
      return `${e.name}: ${JSON.stringify(f)}`;
  }
}

export function Report({ jobId }: { jobId: number }) {
  const r = useQuery({ queryKey: ["report", jobId], queryFn: () => get<VerificationReport>(`/jobs/${jobId}/report?format=json`) });
  if (r.error) return <ErrorNote error={r.error} />;
  if (!r.data) return <Loading />;
  const rep = r.data;
  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center gap-3 text-sm">
        <StatusBadge status={rep.outcome} />
        <span className="text-muted">
          method {rep.method} · run <code>{rep.run_id}</code>
        </span>
        <span className="ml-auto flex gap-2">
          {(["json", "csv", "html"] as const).map((f) => (
            <a key={f} className="btn btn-sm" href={`/api/v1/jobs/${jobId}/report?format=${f}`} download>
              <Download size={14} aria-hidden /> {f.toUpperCase()}
            </a>
          ))}
        </span>
      </div>
      <div tabIndex={0} role="region" aria-label="Scrollable table" className="overflow-x-auto">
        <table className="table">
          <thead>
            <tr>
              <th scope="col">Target</th>
              <th scope="col">Status</th>
              <th scope="col">Expected rows</th>
              <th scope="col">Found rows</th>
              <th scope="col">Findings</th>
            </tr>
          </thead>
          <tbody>
            {rep.targets.map((t) => {
              const d = t.discrepancies;
              const n = d.missing.length + d.extra.length + d.duplicate.length + d.changed.length;
              return (
                <tr key={t.name}>
                  <td className="font-medium">{t.name}</td>
                  <td>
                    <StatusBadge status={t.status} />
                  </td>
                  <td className="tabular-nums">{num(t.expected_rows)}</td>
                  <td className="tabular-nums">{num(t.actual_rows)}</td>
                  <td className="text-sm">
                    {t.reason}
                    {n > 0 && (
                      <details className="mt-1">
                        <summary className="cursor-pointer text-accent">
                          {n} key-level finding{n === 1 ? "" : "s"}
                          {t.discrepancies_truncated ? " (truncated; see JSON)" : ""}
                        </summary>
                        <ul className="mt-1 space-y-0.5 font-mono text-xs">
                          {(["missing", "extra", "duplicate", "changed"] as const).flatMap((k) =>
                            d[k].slice(0, 50).map((x, i) => (
                              <li key={`${k}${i}`}>
                                {k}: key {JSON.stringify(x.key)}
                                {x.columns ? ` — columns ${x.columns.join(", ")}` : ""}
                              </li>
                            )),
                          )}
                        </ul>
                      </details>
                    )}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      {(rep.relationships.length > 0 || rep.invariants.length > 0) && (
        <ul className="space-y-1 text-sm">
          {rep.relationships.map((x) => (
            <li key={x.name} className="flex flex-wrap items-center gap-2">
              <StatusBadge status={x.status} /> relationship {x.name}: {x.dangling} dangling references
            </li>
          ))}
          {rep.invariants.map((x) => (
            <li key={x.name} className="flex flex-wrap items-center gap-2">
              <StatusBadge status={x.status} /> invariant “{x.name}”: expected {JSON.stringify(x.expected)}, found {JSON.stringify(x.actual)}
            </li>
          ))}
        </ul>
      )}
      <p className="text-xs text-muted">Reports name keys and columns; they never contain row values.</p>
    </div>
  );
}

export function JobDetail() {
  const { id = "" } = useParams();
  const q = useQuery({ queryKey: ["job", id], queryFn: () => get<Job>(`/jobs/${id}`), refetchInterval: (s) => (active(s.state.data?.status) ? 3_000 : false) });
  const j = q.data;
  const { events, streaming } = useEvents(id, active(j?.status));
  if (q.error) return <ErrorNote error={q.error} />;
  if (!j) return <Loading />;

  return (
    <>
      <PageHeader
        title={`Job #${j.id}`}
        description={
          <>
            {j.kind === "run" ? "Run (copy, then verify)" : "Verification"} of{" "}
            {j.migration_id ? (
              <Link to={`/migrations/${j.migration_id}`} className="link">
                {j.migration_name}
              </Link>
            ) : (
              j.migration_name
            )}{" "}
            · requested by {j.requested_by}
          </>
        }
        actions={<StatusBadge status={j.status} />}
      />
      {j.error && j.status !== "succeeded" && (
        <div className="mb-4">
          <ErrorNote error={new Error(j.error)} />
        </div>
      )}
      <div className="grid gap-4 sm:grid-cols-2 xl:grid-cols-4">
        {[
          ["Queued", <Time key="c" at={j.created_at} />],
          ["Started", <Time key="s" at={j.started_at} />],
          ["Finished", <Time key="f" at={j.finished_at} />],
          ["Duration", duration(j.duration_s)],
        ].map(([k, v]) => (
          <div key={String(k)} className="card p-4">
            <p className="text-sm text-muted">{k}</p>
            <p className="mt-1 font-medium">{v}</p>
          </div>
        ))}
      </div>
      <div className="mt-6 grid gap-6 xl:grid-cols-2">
        <Card title="Copy progress">
          {j.kind === "verify" ? (
            <p className="text-sm text-muted">A verification copies nothing.</p>
          ) : !j.progress?.length ? (
            <p className="text-sm text-muted">{active(j.status) ? "No batch committed yet." : "No batch was committed."}</p>
          ) : (
            <div tabIndex={0} role="region" aria-label="Scrollable table" className="overflow-x-auto">
              <table className="table">
                <thead>
                  <tr>
                    <th scope="col">Target</th>
                    <th scope="col">Batches</th>
                    <th scope="col">Read</th>
                    <th scope="col">Written</th>
                    <th scope="col">Rejected</th>
                  </tr>
                </thead>
                <tbody>
                  {j.progress.map((p) => (
                    <tr key={p.target}>
                      <td className="font-medium">{p.target}</td>
                      <td className="tabular-nums">{p.batches}</td>
                      <td className="tabular-nums">{num(p.rows_read)}</td>
                      <td className="tabular-nums">{num(p.rows_written)}</td>
                      <td className="tabular-nums">{num(p.rows_rejected)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              <p className="hint">Counts of committed batches in this job{j.summary?.resumed ? "; this run resumed earlier batches, included in the summary below" : ""}.</p>
            </div>
          )}
          {j.summary && (
            <p className="mt-3 text-sm">
              Run <code>{j.summary.run_id}</code> {j.summary.resumed ? "resumed and " : ""}copied {num(j.summary.targets.reduce((a, t) => a + t.written, 0))} rows in {num(j.summary.copy_duration_ms)} ms.
            </p>
          )}
        </Card>
        <Card title="Events" actions={streaming && <span className="text-xs text-muted">live</span>}>
          {events.length === 0 ? (
            <Empty title={active(j.status) ? "Waiting for the first event…" : "No events"} />
          ) : (
            <div tabIndex={0} role="region" aria-label="Job events" className="max-h-96 overflow-y-auto rounded">
            <ol className="space-y-1 font-mono text-xs" aria-live="polite" aria-relevant="additions">
              {events.map((e) => (
                <li key={e.seq} className={e.level === "error" ? "text-bad" : e.level === "warn" ? "text-warn" : ""}>
                  <span className="text-muted">{new Date(e.at).toLocaleTimeString()}</span> {describe(e)}
                </li>
              ))}
            </ol>
            </div>
          )}
        </Card>
      </div>
      <div className="mt-6">
        <Card title="Verification report">
          {j.has_report ? (
            <Report jobId={j.id} />
          ) : (
            <p className="text-sm text-muted">{active(j.status) ? "The report appears when verification finishes." : "This job did not complete a verification, so there is no report — it is not counted as verified."}</p>
          )}
        </Card>
      </div>
    </>
  );
}
