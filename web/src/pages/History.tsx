import { useState } from "react";
import { Link, useNavigate } from "react-router";
import { useInfiniteQuery, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { History as HistoryIcon, Loader2, ShieldCheck } from "lucide-react";
import { get, post, type Job, type Migration, type Page } from "../lib/api";
import { useAuth } from "../lib/auth";
import { Card, Empty, ErrorNote, Field, Loading, PageHeader, StatusBadge, Time } from "../components/ui";
import { JobsTable } from "../components/JobsTable";

/** Jobs newest first, one page at a time from the server's cursor. */
function useJobs(filter: Record<string, string>) {
  const qs = new URLSearchParams(Object.entries(filter).filter(([, v]) => v !== ""));
  return useInfiniteQuery({
    queryKey: ["jobs", "history", qs.toString()],
    initialPageParam: null as number | null,
    queryFn: ({ pageParam }) => {
      const p = new URLSearchParams(qs);
      p.set("limit", "25");
      if (pageParam !== null) p.set("cursor", String(pageParam));
      return get<Page<Job>>(`/jobs?${p}`);
    },
    getNextPageParam: (last) => last.next_cursor,
    refetchInterval: 15_000,
  });
}

function MoreButton({ q }: { q: ReturnType<typeof useJobs> }) {
  if (!q.hasNextPage) return null;
  return (
    <div className="mt-4 flex justify-center">
      <button type="button" className="btn" onClick={() => void q.fetchNextPage()} disabled={q.isFetchingNextPage}>
        {q.isFetchingNextPage && <Loader2 size={15} className="animate-spin" aria-hidden />}
        Load older jobs
      </button>
    </div>
  );
}

export function History() {
  const [status, setStatus] = useState("");
  const [kind, setKind] = useState("");
  const q = useJobs({ status, kind });
  const jobs = q.data?.pages.flatMap((p) => p.items) ?? [];
  return (
    <>
      <PageHeader title="History" description="Every run and verification this server has executed. Open a job for its events and report downloads (JSON, CSV, HTML)." />
      <Card
        title="Jobs"
        actions={
          <div className="flex flex-wrap gap-3">
            <Field label="Status">
              {(id) => (
                <select id={id} className="input" value={status} onChange={(e) => setStatus(e.target.value)}>
                  <option value="">All</option>
                  <option value="succeeded">Succeeded</option>
                  <option value="verification_failed">Verification failed</option>
                  <option value="failed">Failed</option>
                  <option value="interrupted">Interrupted</option>
                  <option value="running">Running</option>
                  <option value="queued">Queued</option>
                </select>
              )}
            </Field>
            <Field label="Kind">
              {(id) => (
                <select id={id} className="input" value={kind} onChange={(e) => setKind(e.target.value)}>
                  <option value="">All</option>
                  <option value="run">Run</option>
                  <option value="verify">Verify</option>
                </select>
              )}
            </Field>
          </div>
        }
      >
        <ErrorNote error={q.error} />
        {q.isLoading ? (
          <Loading />
        ) : !jobs.length ? (
          <Empty icon={<HistoryIcon size={28} />} title="No jobs match">
            {status || kind ? "Change the filters to see other jobs." : "Jobs appear here once a migration is run or verified."}
          </Empty>
        ) : (
          <JobsTable jobs={jobs} />
        )}
        <MoreButton q={q} />
      </Card>
    </>
  );
}

export function Verification() {
  const { can } = useAuth();
  const qc = useQueryClient();
  const nav = useNavigate();
  const migrations = useQuery({ queryKey: ["migrations"], queryFn: () => get<{ items: Migration[] }>("/migrations"), refetchInterval: 15_000 });
  const reports = useJobs({ has_report: "true" });
  const jobs = reports.data?.pages.flatMap((p) => p.items) ?? [];
  // The newest report per migration: jobs come newest first.
  const latest = new Map<number, Job>();
  for (const j of jobs) if (j.migration_id !== null && !latest.has(j.migration_id)) latest.set(j.migration_id, j);
  const verify = useMutation({
    mutationFn: (id: number) => post<{ job_id: number }>(`/migrations/${id}/jobs`, { kind: "verify" }),
    onSuccess: async (r) => {
      await qc.invalidateQueries({ queryKey: ["jobs"] });
      nav(`/jobs/${r.job_id}`);
    },
  });
  return (
    <>
      <PageHeader
        title="Verification Center"
        description="Verification compares the destination with the source row by row, then checks relationships and invariants. Only a report whose every check passed is shown as passed."
      />
      <div className="space-y-6">
        <Card title="Migrations">
          <ErrorNote error={migrations.error ?? verify.error} />
          {migrations.isLoading ? (
            <Loading />
          ) : !migrations.data?.items.length ? (
            <Empty icon={<ShieldCheck size={28} />} title="No migrations to verify" />
          ) : (
            <div tabIndex={0} role="region" aria-label="Scrollable table" className="overflow-x-auto">
              <table className="table">
                <thead>
                  <tr>
                    <th scope="col">Migration</th>
                    <th scope="col">Latest verification</th>
                    <th scope="col">Report</th>
                    <th scope="col">
                      <span className="sr-only">Actions</span>
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {migrations.data.items.map((m) => {
                    const j = latest.get(m.id);
                    return (
                      <tr key={m.id}>
                        <td>
                          <Link to={`/migrations/${m.id}`} className="link font-medium">
                            {m.name}
                          </Link>
                        </td>
                        <td>{j ? <StatusBadge status={j.verification ?? "incomplete"} /> : <span className="text-sm text-muted">{reports.hasNextPage ? "Not in recent reports" : "Never verified"}</span>}</td>
                        <td>
                          {j ? (
                            <Link to={`/jobs/${j.id}`} className="link">
                              Job #{j.id}, <Time at={j.finished_at} />
                            </Link>
                          ) : (
                            "—"
                          )}
                        </td>
                        <td className="text-right">
                          {can("operator") && (
                            <button type="button" className="btn btn-sm" onClick={() => verify.mutate(m.id)} disabled={verify.isPending}>
                              <ShieldCheck size={14} aria-hidden /> Verify now
                            </button>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </Card>
        <Card title="Reports">
          <ErrorNote error={reports.error} />
          {reports.isLoading ? (
            <Loading />
          ) : !jobs.length ? (
            <Empty title="No verification reports yet">A report is written by every run that reaches verification and by every verify job.</Empty>
          ) : (
            <div tabIndex={0} role="region" aria-label="Scrollable table" className="overflow-x-auto">
              <table className="table">
                <thead>
                  <tr>
                    <th scope="col">Job</th>
                    <th scope="col">Migration</th>
                    <th scope="col">Kind</th>
                    <th scope="col">Outcome</th>
                    <th scope="col">Finished</th>
                  </tr>
                </thead>
                <tbody>
                  {jobs.map((j) => (
                    <tr key={j.id}>
                      <td>
                        <Link to={`/jobs/${j.id}`} className="link font-medium">
                          #{j.id}
                        </Link>
                      </td>
                      <td>{j.migration_name}</td>
                      <td className="capitalize">{j.kind}</td>
                      <td>
                        <StatusBadge status={j.verification ?? "incomplete"} />
                      </td>
                      <td>
                        <Time at={j.finished_at} />
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
          <MoreButton q={reports} />
        </Card>
      </div>
    </>
  );
}
