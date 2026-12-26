import { useState, type FormEvent } from "react";
import { Link, useSearchParams } from "react-router";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CalendarClock, Pause, Play, Plus, Trash2 } from "lucide-react";
import { del, get, patch, post, type Migration, type Schedule } from "../lib/api";
import { useAuth } from "../lib/auth";
import { Card, ConfirmDialog, Empty, ErrorNote, Field, Loading, Modal, PageHeader, StatusBadge, Time } from "../components/ui";

export function every(minutes: number): string {
  if (minutes % 1440 === 0) return minutes === 1440 ? "every day" : `every ${minutes / 1440} days`;
  if (minutes % 60 === 0) return minutes === 60 ? "every hour" : `every ${minutes / 60} hours`;
  return `every ${minutes} minutes`;
}

export function Schedules() {
  const { can } = useAuth();
  const qc = useQueryClient();
  const [params, setParams] = useSearchParams();
  const preselect = params.get("migration");
  const [creating, setCreating] = useState(preselect !== null);
  const [removing, setRemoving] = useState<Schedule | null>(null);
  const q = useQuery({ queryKey: ["schedules"], queryFn: () => get<{ items: Schedule[] }>("/schedules"), refetchInterval: 15_000 });
  const done = () => qc.invalidateQueries({ queryKey: ["schedules"] });
  const toggle = useMutation({ mutationFn: (s: Schedule) => patch(`/schedules/${s.id}`, { enabled: !s.enabled }), onSuccess: done });
  const remove = useMutation({
    mutationFn: (s: Schedule) => del(`/schedules/${s.id}`),
    onSuccess: async () => {
      setRemoving(null);
      await done();
    },
  });
  return (
    <>
      <PageHeader
        title="Schedules"
        description="A schedule starts a run or a verification at a fixed interval. If the previous job of the migration is still active when one is due, it is skipped and recorded, never stacked."
        actions={
          can("operator") && (
            <button type="button" className="btn btn-primary" onClick={() => setCreating(true)}>
              <Plus size={16} aria-hidden /> New schedule
            </button>
          )
        }
      />
      <ErrorNote error={q.error ?? toggle.error} />
      <Card>
        {q.isLoading ? (
          <Loading />
        ) : !q.data?.items.length ? (
          <Empty icon={<CalendarClock size={28} />} title="No schedules">
            Nothing runs on its own until you add a schedule.
          </Empty>
        ) : (
          <div tabIndex={0} role="region" aria-label="Scrollable table" className="overflow-x-auto">
            <table className="table">
              <thead>
                <tr>
                  <th scope="col">Migration</th>
                  <th scope="col">Kind</th>
                  <th scope="col">Interval</th>
                  <th scope="col">State</th>
                  <th scope="col">Next</th>
                  <th scope="col">Last outcome</th>
                  <th scope="col">
                    <span className="sr-only">Actions</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {q.data.items.map((s) => (
                  <tr key={s.id}>
                    <td>
                      <Link to={`/migrations/${s.migration_id}`} className="link font-medium">
                        {s.migration_name}
                      </Link>
                    </td>
                    <td className="capitalize">{s.kind}</td>
                    <td>{every(s.interval_minutes)}</td>
                    <td>{s.enabled ? <span className="badge bg-ok-soft text-ok">Enabled</span> : <span className="badge bg-surface-2 text-muted">Paused</span>}</td>
                    <td>{s.enabled ? <Time at={s.next_run_at} /> : "—"}</td>
                    <td className="text-sm">
                      {s.last_job_id ? (
                        <Link to={`/jobs/${s.last_job_id}`} className="link">
                          Job #{s.last_job_id}
                        </Link>
                      ) : null}
                      {s.last_outcome && <span className="block text-muted">{s.last_outcome}</span>}
                      {!s.last_job_id && !s.last_outcome && "—"}
                    </td>
                    <td className="whitespace-nowrap text-right">
                      {can("operator") && (
                        <div className="flex justify-end gap-1">
                          <button type="button" className="btn btn-sm" onClick={() => toggle.mutate(s)} disabled={toggle.isPending}>
                            {s.enabled ? <Pause size={14} aria-hidden /> : <Play size={14} aria-hidden />}
                            {s.enabled ? "Pause" : "Resume"}
                            <span className="sr-only"> schedule of {s.migration_name}</span>
                          </button>
                          <button type="button" className="btn btn-sm btn-ghost text-bad" onClick={() => setRemoving(s)}>
                            <Trash2 size={14} aria-hidden />
                            <span className="sr-only">Delete schedule of {s.migration_name}</span>
                          </button>
                        </div>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Card>
      <NewSchedule
        open={creating}
        preselect={preselect}
        onClose={() => {
          setCreating(false);
          if (preselect !== null) setParams({}, { replace: true });
        }}
      />
      <ConfirmDialog
        open={removing !== null}
        title="Delete schedule"
        confirmText={removing?.migration_name ?? ""}
        actionLabel="Delete schedule"
        danger
        busy={remove.isPending}
        error={remove.error}
        onConfirm={() => removing && remove.mutate(removing)}
        onClose={() => setRemoving(null)}
      >
        <p>
          The {removing?.kind} schedule of <strong>{removing?.migration_name}</strong> stops. Past jobs and their reports are kept.
        </p>
      </ConfirmDialog>
    </>
  );
}

function NewSchedule({ open, preselect, onClose }: { open: boolean; preselect: string | null; onClose: () => void }) {
  const qc = useQueryClient();
  const migrations = useQuery({ queryKey: ["migrations"], queryFn: () => get<{ items: Migration[] }>("/migrations"), enabled: open });
  const [migrationId, setMigrationId] = useState(preselect ?? "");
  const [kind, setKind] = useState<"verify" | "run">("verify");
  const [amount, setAmount] = useState("1");
  const [unit, setUnit] = useState<"minutes" | "hours" | "days">("days");
  const [confirm, setConfirm] = useState("");
  const m = migrations.data?.items.find((x) => String(x.id) === migrationId);
  const minutes = Number(amount) * (unit === "days" ? 1440 : unit === "hours" ? 60 : 1);
  const create = useMutation({
    mutationFn: () =>
      post("/schedules", { migration_id: Number(migrationId), kind, interval_minutes: minutes, ...(kind === "run" ? { confirm } : {}) }),
    onSuccess: async () => {
      await qc.invalidateQueries({ queryKey: ["schedules"] });
      onClose();
    },
  });
  const valid = m && Number.isInteger(minutes) && minutes >= 5 && minutes <= 44640 && (kind === "verify" || confirm === m.name);
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (valid) create.mutate();
  };
  return (
    <Modal
      open={open}
      title="New schedule"
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" form="schedule-form" className="btn btn-primary" disabled={!valid || create.isPending}>
            Create schedule
          </button>
        </>
      }
    >
      <form id="schedule-form" onSubmit={submit} className="space-y-4">
        <Field label="Migration">
          {(id) => (
            <select id={id} className="input" value={migrationId} onChange={(e) => setMigrationId(e.target.value)} required>
              <option value="">Choose a migration</option>
              {migrations.data?.items.map((x) => (
                <option key={x.id} value={x.id}>
                  {x.name}
                </option>
              ))}
            </select>
          )}
        </Field>
        <fieldset>
          <legend className="label">What to do</legend>
          <div className="flex flex-wrap gap-4 text-sm">
            <label className="flex items-center gap-2">
              <input type="radio" name="kind" checked={kind === "verify"} onChange={() => setKind("verify")} /> Verify (reads only)
            </label>
            <label className="flex items-center gap-2">
              <input type="radio" name="kind" checked={kind === "run"} onChange={() => setKind("run")} /> Run (writes to the destination)
            </label>
          </div>
        </fieldset>
        <div className="grid grid-cols-2 gap-3">
          <Field label="Every" hint="Between 5 minutes and 31 days.">
            {(id, d) => <input id={id} aria-describedby={d} className="input" type="number" min={1} value={amount} onChange={(e) => setAmount(e.target.value)} required />}
          </Field>
          <Field label="Unit">
            {(id) => (
              <select id={id} className="input" value={unit} onChange={(e) => setUnit(e.target.value as typeof unit)}>
                <option value="minutes">minutes</option>
                <option value="hours">hours</option>
                <option value="days">days</option>
              </select>
            )}
          </Field>
        </div>
        {kind === "run" && m && (
          <Field label={`Type ${m.name} to confirm`} hint="Each scheduled run copies into the destination without asking again.">
            {(id, d) => <input id={id} aria-describedby={d} className="input font-mono" value={confirm} onChange={(e) => setConfirm(e.target.value)} autoComplete="off" spellCheck={false} />}
          </Field>
        )}
        {m?.last_job_status && (
          <p className="text-sm text-muted">
            Last job of this migration: <StatusBadge status={m.last_job_status} />
          </p>
        )}
        <ErrorNote error={create.error} />
      </form>
    </Modal>
  );
}
