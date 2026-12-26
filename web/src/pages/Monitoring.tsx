import { useState } from "react";
import { Link } from "react-router";
import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { Loader2 } from "lucide-react";
import { get, type JobEvent, type Page } from "../lib/api";
import { Card, duration, Empty, ErrorNote, Field, Loading, num, PageHeader, Stat, Time } from "../components/ui";

interface SystemInfo {
  version: string;
  uptime_s: number;
  jobs: { queued: number; running: number; worker_slots: number; slots_busy: number };
  last_job_event_at: string | null;
  state_db_bytes: number;
}

type LogEvent = JobEvent & { job_id: number; migration_name: string };

const LEVEL: Record<string, string> = { info: "text-muted", warn: "text-warn", error: "text-bad" };

export function Monitoring() {
  const [level, setLevel] = useState("");
  const [live, setLive] = useState(true);
  const sys = useQuery({ queryKey: ["system"], queryFn: () => get<SystemInfo>("/system"), refetchInterval: live ? 5_000 : false });
  const log = useInfiniteQuery({
    queryKey: ["events", level],
    initialPageParam: null as number | null,
    queryFn: ({ pageParam }) => {
      const p = new URLSearchParams({ limit: "50" });
      if (level) p.set("level", level);
      if (pageParam !== null) p.set("cursor", String(pageParam));
      return get<Page<LogEvent>>(`/events?${p}`);
    },
    getNextPageParam: (last) => last.next_cursor,
    refetchInterval: live ? 5_000 : false,
  });
  const events = log.data?.pages.flatMap((p) => p.items) ?? [];
  const s = sys.data;
  return (
    <>
      <PageHeader title="Monitoring" description="The state of this server process and the event log of every job. Event fields carry counts and names, never row values or credentials." />
      <ErrorNote error={sys.error} />
      {s ? (
        <div className="mb-6 grid gap-4 sm:grid-cols-2 xl:grid-cols-4">
          <Stat label="Running jobs" value={`${num(s.jobs.running)} / ${num(s.jobs.worker_slots)}`} hint="Running / worker slots" />
          <Stat label="Queued jobs" value={num(s.jobs.queued)} hint="Waiting for a free slot" />
          <Stat label="Last job event" value={s.last_job_event_at ? <Time at={s.last_job_event_at} /> : "None"} />
          <Stat label="Server" value={`v${s.version}`} hint={`Up ${duration(s.uptime_s)}, state database ${(s.state_db_bytes / 1048576).toFixed(1)} MiB`} />
        </div>
      ) : (
        sys.isLoading && <Loading rows={1} />
      )}
      <Card
        title="Event log"
        actions={
          <div className="flex flex-wrap items-end gap-3">
            <Field label="Level">
              {(id) => (
                <select id={id} className="input" value={level} onChange={(e) => setLevel(e.target.value)}>
                  <option value="">All</option>
                  <option value="info">Info</option>
                  <option value="warn">Warning</option>
                  <option value="error">Error</option>
                </select>
              )}
            </Field>
            <label className="flex items-center gap-2 pb-2 text-sm">
              <input type="checkbox" checked={live} onChange={(e) => setLive(e.target.checked)} /> Refresh every 5 s
            </label>
          </div>
        }
      >
        <ErrorNote error={log.error} />
        {log.isLoading ? (
          <Loading />
        ) : !events.length ? (
          <Empty title="No events">{level ? "No events at this level." : "Jobs record their events here."}</Empty>
        ) : (
          <div tabIndex={0} role="region" aria-label="Scrollable table" className="overflow-x-auto">
            <table className="table">
              <thead>
                <tr>
                  <th scope="col">Time</th>
                  <th scope="col">Level</th>
                  <th scope="col">Job</th>
                  <th scope="col">Event</th>
                  <th scope="col">Fields</th>
                </tr>
              </thead>
              <tbody>
                {events.map((e) => (
                  <tr key={`${e.job_id}-${e.seq}`}>
                    <td className="whitespace-nowrap">
                      <Time at={e.at} />
                    </td>
                    <td className={`font-medium uppercase ${LEVEL[e.level] ?? ""}`}>{e.level}</td>
                    <td className="whitespace-nowrap">
                      <Link to={`/jobs/${e.job_id}`} className="link">
                        #{e.job_id}
                      </Link>{" "}
                      <span className="text-muted">{e.migration_name}</span>
                    </td>
                    <td className="font-mono text-xs">{e.name}</td>
                    <td className="max-w-md break-words font-mono text-xs text-muted">
                      {Object.entries(e.fields ?? {})
                        .map(([k, v]) => `${k}=${typeof v === "string" ? v : JSON.stringify(v)}`)
                        .join(" ")}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
        {log.hasNextPage && (
          <div className="mt-4 flex justify-center">
            <button type="button" className="btn" onClick={() => void log.fetchNextPage()} disabled={log.isFetchingNextPage}>
              {log.isFetchingNextPage && <Loader2 size={15} className="animate-spin" aria-hidden />}
              Load older events
            </button>
          </div>
        )}
      </Card>
    </>
  );
}
