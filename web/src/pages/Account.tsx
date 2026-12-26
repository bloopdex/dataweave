import { useState, type FormEvent } from "react";
import { useSearchParams } from "react-router";
import { useQueryClient } from "@tanstack/react-query";
import { Loader2 } from "lucide-react";
import { ApiError, post } from "../lib/api";
import { useAuth } from "../lib/auth";
import { Card, ErrorNote, Field, PageHeader, Time } from "../components/ui";

export function Account() {
  const { me } = useAuth();
  const qc = useQueryClient();
  const [params] = useSearchParams();
  const required = params.get("required") === "1" || !!me?.user.must_change_password;
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [repeat, setRepeat] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ApiError | null>(null);
  const [done, setDone] = useState(false);
  const mismatch = repeat.length > 0 && repeat !== next;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    setDone(false);
    try {
      await post("/auth/password", { current_password: current, new_password: next });
      setCurrent("");
      setNext("");
      setRepeat("");
      setDone(true);
      await qc.invalidateQueries({ queryKey: ["me"] });
    } catch (err) {
      setError(err as ApiError);
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <PageHeader title="Account" description={me ? `${me.user.username} · ${me.user.role}` : undefined} />
      {required && !done && (
        <div role="alert" className="mb-4 rounded-lg border border-warn/40 bg-warn-soft px-4 py-3 text-sm text-warn">
          Choose a new password before continuing. The current one was set by an administrator.
        </div>
      )}
      <div className="grid gap-6 lg:grid-cols-2">
        <Card title="Change password">
          <form onSubmit={submit} className="space-y-4">
            <Field label="Current password">
              {(id) => <input id={id} className="input" type="password" value={current} onChange={(e) => setCurrent(e.target.value)} autoComplete="current-password" required />}
            </Field>
            <Field label="New password" hint="At least 12 characters, not your username. Your other sessions end.">
              {(id, d) => <input id={id} aria-describedby={d} className="input" type="password" value={next} onChange={(e) => setNext(e.target.value)} autoComplete="new-password" required />}
            </Field>
            <Field label="Repeat new password" error={mismatch ? "The passwords differ." : null}>
              {(id, d) => <input id={id} aria-describedby={d} aria-invalid={mismatch} className="input" type="password" value={repeat} onChange={(e) => setRepeat(e.target.value)} autoComplete="new-password" required />}
            </Field>
            <ErrorNote error={error} />
            {done && (
              <p role="status" className="text-sm text-ok">
                Password changed. Other sessions were signed out.
              </p>
            )}
            <button type="submit" className="btn btn-primary" disabled={busy || !current || next.length < 12 || next !== repeat}>
              {busy && <Loader2 size={15} className="animate-spin" aria-hidden />}
              Change password
            </button>
          </form>
        </Card>
        <Card title="Session">
          <dl className="space-y-2 text-sm">
            <div className="flex justify-between gap-4">
              <dt className="text-muted">Role</dt>
              <dd className="font-medium">{me?.user.role}</dd>
            </div>
            <div className="flex justify-between gap-4">
              <dt className="text-muted">Password last changed</dt>
              <dd>
                <Time at={me?.user.password_changed_at} />
              </dd>
            </div>
          </dl>
          <p className="mt-4 text-sm text-muted">Sessions end after inactivity or at their maximum age (set by the server administrator), and at sign-out.</p>
        </Card>
      </div>
    </>
  );
}
