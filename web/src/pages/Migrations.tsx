import { useMemo, useState, type FormEvent } from "react";
import { Link, useNavigate, useParams } from "react-router";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowRight, Download, FlaskConical, Loader2, Play, Plus, ShieldCheck, Trash2, Workflow } from "lucide-react";
import { ApiError, del, get, post, type Connection, type Job, type LedgerRun, type Migration, type Page, type Schedule } from "../lib/api";
import { useAuth } from "../lib/auth";
import { Card, ConfirmDialog, Empty, EngineLabel, ErrorNote, Field, Loading, num, PageHeader, StatusBadge, Time } from "../components/ui";
import { JobsTable } from "../components/JobsTable";
import { every } from "./Schedules";

export function Migrations() {
  const { can } = useAuth();
  const q = useQuery({ queryKey: ["migrations"], queryFn: () => get<{ items: Migration[] }>("/migrations"), refetchInterval: 15_000 });
  return (
    <>
      <PageHeader
        title="Migrations"
        description="A migration is a mapping from a source connection to a destination connection. Runs copy and then verify."
        actions={
          can("operator") && (
            <Link to="/migrations/new" className="btn btn-primary">
              <Plus size={16} aria-hidden /> New migration
            </Link>
          )
        }
      />
      <ErrorNote error={q.error} />
      <Card>
        {q.isLoading ? (
          <Loading />
        ) : !q.data?.items.length ? (
          <Empty icon={<Workflow size={28} />} title="No migrations">
            Create one from two connections; Weftcheck offers only the source → destination paths it has tested.
          </Empty>
        ) : (
          <div tabIndex={0} role="region" aria-label="Scrollable table" className="overflow-x-auto">
            <table className="table">
              <thead>
                <tr>
                  <th scope="col">Name</th>
                  <th scope="col">Path</th>
                  <th scope="col">Last job</th>
                  <th scope="col">Finished</th>
                  <th scope="col">Schedules</th>
                </tr>
              </thead>
              <tbody>
                {q.data.items.map((m) => (
                  <tr key={m.id}>
                    <td>
                      <Link to={`/migrations/${m.id}`} className="link font-medium">
                        {m.name}
                      </Link>
                    </td>
                    <td className="text-sm">
                      {m.source.name} <ArrowRight size={13} className="inline" aria-label="to" /> {m.destination.name}
                      <span className="block text-xs text-muted">
                        <EngineLabel engine={m.source.engine} /> → <EngineLabel engine={m.destination.engine} />
                      </span>
                    </td>
                    <td>
                      <StatusBadge status={m.last_job_status} />
                    </td>
                    <td>
                      <Time at={m.last_job_finished_at} />
                    </td>
                    <td className="tabular-nums">{m.active_schedules || "—"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Card>
    </>
  );
}

interface Matrix {
  paths: { source: string; destination: string }[];
}

export function NewMigration() {
  const nav = useNavigate();
  const qc = useQueryClient();
  const conns = useQuery({ queryKey: ["connections"], queryFn: () => get<{ items: Connection[] }>("/connections") });
  const matrix = useQuery({ queryKey: ["connectors"], queryFn: () => get<Matrix>("/connectors") });
  const tmpl = useQuery({ queryKey: ["migrations"], queryFn: () => get<{ items: Migration[]; template: string }>("/migrations") });
  const [name, setName] = useState("");
  const [src, setSrc] = useState("");
  const [dst, setDst] = useState("");
  const list = conns.data?.items ?? [];
  const byId = (id: string) => list.find((c) => String(c.id) === id);
  const supported = (s?: Connection, d?: Connection) => !!s && !!d && !!matrix.data?.paths.some((p) => p.source === s.engine && p.destination === d.engine);
  const ok = supported(byId(src), byId(dst));
  const create = useMutation({
    mutationFn: () => post<Migration>("/migrations", { name: name.trim(), source_id: Number(src), destination_id: Number(dst), body: tmpl.data?.template ?? "version = 1\n" }),
    onSuccess: async (m) => {
      await qc.invalidateQueries({ queryKey: ["migrations"] });
      nav(`/migrations/${m.id}/studio`);
    },
  });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    create.mutate();
  };

  return (
    <>
      <PageHeader title="New migration" description="Choose the two connections. You write the mapping in the Transformation Studio next." />
      <Card className="max-w-2xl">
        {list.length < 1 ? (
          <Empty title="Add connections first">
            <Link to="/connections?new=1" className="link">
              Add a connection
            </Link>
          </Empty>
        ) : (
          <form onSubmit={submit} className="space-y-4">
            <Field label="Name">{(id) => <input id={id} className="input" value={name} onChange={(e) => setName(e.target.value)} required maxLength={64} />}</Field>
            <div className="grid gap-4 sm:grid-cols-2">
              <Field label="Source">
                {(id) => (
                  <select id={id} className="input" value={src} onChange={(e) => setSrc(e.target.value)} required>
                    <option value="">Choose…</option>
                    {list.map((c) => (
                      <option key={c.id} value={c.id}>
                        {c.name} ({c.engine})
                      </option>
                    ))}
                  </select>
                )}
              </Field>
              <Field label="Destination">
                {(id) => (
                  <select id={id} className="input" value={dst} onChange={(e) => setDst(e.target.value)} required>
                    <option value="">Choose…</option>
                    {list.map((c) => (
                      <option key={c.id} value={c.id} disabled={!!src && !supported(byId(src), c)}>
                        {c.name} ({c.engine}){src && !supported(byId(src), c) ? " — path not tested" : ""}
                      </option>
                    ))}
                  </select>
                )}
              </Field>
            </div>
            {src && dst && !ok && (
              <p role="alert" className="text-sm text-bad">
                This source → destination pair is not in the tested compatibility matrix.
              </p>
            )}
            <ErrorNote error={create.error} />
            <button type="submit" className="btn btn-primary" disabled={!ok || !name.trim() || create.isPending}>
              {create.isPending && <Loader2 size={15} className="animate-spin" aria-hidden />}
              Create and open the Studio
            </button>
          </form>
        )}
      </Card>
    </>
  );
}

function LedgerHistory({ m }: { m: Migration }) {
  const { can } = useAuth();
  const qc = useQueryClient();
  const [show, setShow] = useState(false);
  const [abandon, setAbandon] = useState<string | null>(null);
  const q = useQuery({ queryKey: ["ledger", m.id], queryFn: () => get<{ runs: LedgerRun[] }>(`/migrations/${m.id}/history`), enabled: show, retry: false });
  const ab = useMutation({
    mutationFn: (run: string) => post(`/migrations/${m.id}/runs/${encodeURIComponent(run)}/abandon`, { confirm: run }),
    onSuccess: async () => {
      setAbandon(null);
      await qc.invalidateQueries({ queryKey: ["ledger", m.id] });
    },
  });
  return (
    <Card
      title="Runs in the destination ledger"
      actions={
        <button type="button" className="btn btn-sm" onClick={() => (show ? q.refetch() : setShow(true))} disabled={q.isFetching}>
          {q.isFetching && <Loader2 size={14} className="animate-spin" aria-hidden />}
          {show ? "Refresh" : "Read ledger"}
        </button>
      }
    >
      {!show ? (
        <p className="text-sm text-muted">The ledger in the destination database is the record of every run, including runs started from the CLI.</p>
      ) : q.error ? (
        <ErrorNote error={q.error} />
      ) : !q.data ? (
        <Loading />
      ) : !q.data.runs.length ? (
        <Empty title="No runs recorded in the destination" />
      ) : (
        <div tabIndex={0} role="region" aria-label="Scrollable table" className="overflow-x-auto">
          <table className="table">
            <thead>
              <tr>
                <th scope="col">Run</th>
                <th scope="col">Started</th>
                <th scope="col">Status</th>
                <th scope="col">Last verification</th>
                <th scope="col">Rows written</th>
                <th scope="col">
                  <span className="sr-only">Actions</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {[...q.data.runs].reverse().map((r) => (
                <tr key={r.run_id}>
                  <td className="font-mono text-xs">
                    {r.run_id}
                    {!r.same_spec && <span className="block text-muted">other specification</span>}
                  </td>
                  <td>
                    <Time at={r.created_at} />
                  </td>
                  <td>
                    <StatusBadge status={r.status} />
                  </td>
                  <td className="text-sm">{r.last_verification ?? "—"}</td>
                  <td className="tabular-nums">{num(r.targets.reduce((a, t) => a + t.written, 0))}</td>
                  <td className="text-right">
                    {r.status === "incomplete" && can("operator") && (
                      <button type="button" className="btn btn-sm" onClick={() => setAbandon(r.run_id)}>
                        Abandon
                      </button>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      <ConfirmDialog
        open={!!abandon}
        title="Abandon this run?"
        confirmText={abandon ?? ""}
        actionLabel="Abandon run"
        danger
        busy={ab.isPending}
        error={ab.error}
        onConfirm={() => abandon && ab.mutate(abandon)}
        onClose={() => setAbandon(null)}
      >
        <p>The next run starts fresh instead of resuming this one. Rows this run already wrote stay in the destination: Weftcheck never deletes data.</p>
      </ConfirmDialog>
    </Card>
  );
}

export function MigrationDetail() {
  const { id } = useParams();
  const { can } = useAuth();
  const nav = useNavigate();
  const qc = useQueryClient();
  const m = useQuery({ queryKey: ["migrations", id], queryFn: () => get<Migration>(`/migrations/${id}`) });
  const jobs = useQuery({
    queryKey: ["jobs", { migration: id }],
    queryFn: () => get<Page<Job>>(`/jobs?migration_id=${id}&limit=20`),
    refetchInterval: (q) => (q.state.data?.items.some((j) => j.status === "queued" || j.status === "running") ? 2_000 : 15_000),
  });
  const schedules = useQuery({ queryKey: ["schedules"], queryFn: () => get<{ items: Schedule[] }>("/schedules") });
  const [runOpen, setRunOpen] = useState(false);
  const [delOpen, setDelOpen] = useState(false);
  const start = useMutation({
    mutationFn: (kind: "run" | "verify") => post<{ job_id: number }>(`/migrations/${id}/jobs`, kind === "run" ? { kind, confirm: m.data?.name } : { kind }),
    onSuccess: async (r) => {
      setRunOpen(false);
      await qc.invalidateQueries({ queryKey: ["jobs"] });
      nav(`/jobs/${r.job_id}`);
    },
  });
  const remove = useMutation({
    mutationFn: () => del(`/migrations/${id}`, { confirm: m.data?.name }),
    onSuccess: async () => {
      await qc.invalidateQueries({ queryKey: ["migrations"] });
      nav("/migrations");
    },
  });
  const active = useMemo(() => jobs.data?.items.find((j) => j.status === "queued" || j.status === "running"), [jobs.data]);
  const mine = schedules.data?.items.filter((s) => String(s.migration_id) === id) ?? [];
  if (m.error) return <ErrorNote error={m.error} />;
  const d = m.data;
  if (!d) return <Loading />;

  return (
    <>
      <PageHeader
        title={d.name}
        description={
          <>
            {d.source.name} (<EngineLabel engine={d.source.engine} />) → {d.destination.name} (<EngineLabel engine={d.destination.engine} />)
          </>
        }
        actions={
          <>
            <Link to={`/migrations/${d.id}/studio`} className="btn">
              <FlaskConical size={15} aria-hidden /> Transformation Studio
            </Link>
            <a href={`/api/v1/migrations/${d.id}/export`} className="btn" download>
              <Download size={15} aria-hidden /> Export template
            </a>
            {can("operator") && (
              <>
                <button type="button" className="btn" onClick={() => start.mutate("verify")} disabled={!!active || start.isPending}>
                  <ShieldCheck size={15} aria-hidden /> Verify
                </button>
                <button type="button" className="btn btn-primary" onClick={() => setRunOpen(true)} disabled={!!active || !d.path_supported}>
                  <Play size={15} aria-hidden /> Run
                </button>
              </>
            )}
          </>
        }
      />
      {active && (
        <div role="status" className="mb-4 flex flex-wrap items-center gap-2 rounded-lg border border-accent/30 bg-accent-soft px-4 py-2 text-sm">
          <StatusBadge status={active.status} /> {active.kind} job #{active.id} is active; a new job can start when it finishes.
          <Link to={`/jobs/${active.id}`} className="link">
            Follow it
          </Link>
        </div>
      )}
      {start.error && !runOpen && <ErrorNote error={start.error} />}
      {!d.path_supported && <ErrorNote error={new Error("This source → destination pair is not in the tested compatibility matrix; runs are refused.")} />}
      <div className="space-y-6">
        <Card title="Jobs">{jobs.data?.items.length ? <JobsTable jobs={jobs.data.items} showMigration={false} /> : jobs.isLoading ? <Loading /> : <Empty title="No jobs yet" />}</Card>
        <div className="grid gap-6 lg:grid-cols-2">
          <Card
            title="Schedules"
            actions={
              <Link to={`/schedules?migration=${d.id}`} className="link text-sm">
                Manage
              </Link>
            }
          >
            {mine.length ? (
              <ul className="space-y-2 text-sm">
                {mine.map((s) => (
                  <li key={s.id} className="flex flex-wrap items-center justify-between gap-2">
                    <span>
                      <span className="capitalize">{s.kind}</span> {every(s.interval_minutes)}
                    </span>
                    <span className="text-muted">{s.enabled ? <>next <Time at={s.next_run_at} /></> : "paused"}</span>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="text-sm text-muted">Not scheduled.</p>
            )}
          </Card>
          <Card title="Details">
            <dl className="space-y-2 text-sm">
              <div className="flex justify-between gap-4">
                <dt className="text-muted">Created</dt>
                <dd>
                  <Time at={d.created_at} />
                </dd>
              </div>
              <div className="flex justify-between gap-4">
                <dt className="text-muted">Mapping changed</dt>
                <dd>
                  <Time at={d.updated_at} />
                </dd>
              </div>
            </dl>
            {can("operator") && (
              <button type="button" className="btn mt-4" onClick={() => setDelOpen(true)} disabled={!!active}>
                <Trash2 size={15} aria-hidden /> Delete migration
              </button>
            )}
          </Card>
        </div>
        <LedgerHistory m={d} />
      </div>
      <ConfirmDialog
        open={runOpen}
        title={`Run ${d.name}?`}
        confirmText={d.name}
        actionLabel="Start run"
        busy={start.isPending}
        error={start.error as ApiError | null}
        onConfirm={() => start.mutate("run")}
        onClose={() => setRunOpen(false)}
      >
        <p>
          A run <strong>writes</strong> to <strong>{d.destination.name}</strong>: it inserts the mapped rows (or resumes an incomplete run), then verifies the result. Weftcheck never updates or deletes
          existing rows, and refuses a non-empty destination table unless the mapping allows it.
        </p>
      </ConfirmDialog>
      <ConfirmDialog
        open={delOpen}
        title={`Delete ${d.name}?`}
        confirmText={d.name}
        actionLabel="Delete migration"
        danger
        busy={remove.isPending}
        error={remove.error}
        onConfirm={() => remove.mutate()}
        onClose={() => setDelOpen(false)}
      >
        <p>The mapping and its schedules are removed from Weftcheck. Job history stays. No database is changed; the destination ledger keeps its record of runs.</p>
      </ConfirmDialog>
    </>
  );
}
