import { useState, type FormEvent } from "react";
import { Link, useNavigate, useSearchParams } from "react-router";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, CheckCircle2, MinusCircle, XCircle } from "lucide-react";
import { get, post, type Advice, type AdvisorCheck, type Connection, type Migration } from "../lib/api";
import { useAuth } from "../lib/auth";
import { useConnectors } from "../lib/connectors";
import { Card, Empty, ErrorNote, Field, Loading, PageHeader, Spinner } from "../components/ui";
import { SupportBadge } from "./Ecosystem";

const LEVEL = {
  kept: { label: "kept", cls: "text-ok", Icon: CheckCircle2 },
  limited: { label: "limited", cls: "text-warn", Icon: AlertTriangle },
  lost: { label: "not available", cls: "text-bad", Icon: XCircle },
} as const;

/** The required topics the path does not keep: a comparison against the server's levels, nothing re-derived. */
export function unmet(advice: Pick<Advice, "guarantees">, required: string[]): string[] {
  return advice.guarantees.filter((g) => required.includes(g.topic) && g.level !== "kept").map((g) => g.topic);
}

function AdviceView({ a, required, setRequired }: { a: Advice; required: string[]; setRequired: (r: string[]) => void }) {
  const missing = unmet(a, required);
  return (
    <div className="space-y-6 wrap-anywhere">
      <Card title={`${a.source} → ${a.destination}`} actions={a.status === "refused" ? <span className="badge bg-bad-soft text-bad"><XCircle aria-hidden size={13} />refused</span> : <SupportBadge status={a.status} />}>
        {a.refusal ? (
          <div role="alert" className="text-sm">
            <p className="font-medium">Refused before anything connects (E003):</p>
            <p className="mt-1 font-mono text-xs">{a.refusal}</p>
          </div>
        ) : (
          <div className="space-y-2 text-sm">
            <p>
              <span className="text-muted">Evidence:</span> {a.evidence}
            </p>
            {a.notes.map((n) => (
              <p key={n}>
                <span className="text-muted">Note:</span> {n}
              </p>
            ))}
          </div>
        )}
      </Card>

      {a.status !== "refused" && (
        <Card title="What this path keeps">
          <fieldset className="mb-4">
            <legend className="label">Requirements (select the guarantees you need)</legend>
            <div className="mt-1 flex flex-wrap gap-x-4 gap-y-1">
              {a.guarantees.map((g) => (
                <label key={g.topic} className="inline-flex items-center gap-1.5 text-sm">
                  <input type="checkbox" checked={required.includes(g.topic)} onChange={(e) => setRequired(e.target.checked ? [...required, g.topic] : required.filter((t) => t !== g.topic))} />
                  {g.topic}
                </label>
              ))}
            </div>
          </fieldset>
          {required.length > 0 && (
            <p role="status" className={`mb-4 text-sm font-medium ${missing.length ? "text-bad" : "text-ok"}`}>
              {missing.length ? `Not met on this path: ${missing.join(", ")}.` : "Every selected requirement is kept on this path."}
            </p>
          )}
          <ul className="space-y-2">
            {a.guarantees.map((g) => {
              const l = LEVEL[g.level];
              return (
                <li key={g.topic} className="flex gap-2 text-sm">
                  <l.Icon aria-hidden size={16} className={`mt-0.5 shrink-0 ${l.cls}`} />
                  <span>
                    <span className="font-medium">{g.topic}</span> <span className={l.cls}>({l.label})</span>: {g.text}
                  </span>
                </li>
              );
            })}
          </ul>
        </Card>
      )}

      <div className="grid gap-6 lg:grid-cols-2">
        {(["source", "destination"] as const).map((side) => {
          const c = a.configuration[side];
          const lim = a.limitations[side];
          return (
            <Card key={side} title={`${side === "source" ? "Source" : "Destination"}: ${a[side]}`}>
              <dl className="space-y-2 text-sm">
                <div>
                  <dt className="text-muted">Address</dt>
                  <dd className="font-mono text-xs">{c.addressing.url}</dd>
                </div>
                {c.addressing.ledger && (
                  <div>
                    <dt className="text-muted">Ledger</dt>
                    <dd>{c.addressing.ledger}</dd>
                  </div>
                )}
                <div>
                  <dt className="text-muted">Authentication</dt>
                  <dd>{c.auth.join("; ")}</dd>
                </div>
                <div>
                  <dt className="text-muted">Privileges needed</dt>
                  <dd>{c.privileges}</dd>
                </div>
                {c.mapping && (
                  <div>
                    <dt className="text-muted">Mapping</dt>
                    <dd>{c.mapping}</dd>
                  </div>
                )}
              </dl>
              {lim.length > 0 && (
                <>
                  <h3 className="mt-4 text-sm font-medium">Limitations</h3>
                  <ul className="mt-1 list-disc space-y-1 pl-5 text-sm">
                    {lim.map((l) => (
                      <li key={l}>{l}</li>
                    ))}
                  </ul>
                </>
              )}
              <p className="mt-3 text-sm">
                <Link className="link" to={`/ecosystem/${a[side]}`}>
                  {a[side]} details
                </Link>
              </p>
            </Card>
          );
        })}
      </div>

      <Card title="Tested alternatives">
        <div className="grid gap-4 text-sm sm:grid-cols-2">
          {[
            { label: `From ${a.source} to`, list: a.alternatives.destinations_from_source, href: (e: string) => `/advisor?source=${a.source}&destination=${e}` },
            { label: `To ${a.destination} from`, list: a.alternatives.sources_to_destination, href: (e: string) => `/advisor?source=${e}&destination=${a.destination}` },
          ].map(({ label, list, href }) => (
            <div key={label}>
              <h3 className="font-medium">{label}</h3>
              {list.length ? (
                <ul className="mt-1 flex flex-wrap gap-2">
                  {list.map((e) => (
                    <li key={e}>
                      <Link className="link font-mono text-xs" to={href(e)}>
                        {e}
                      </Link>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="mt-1 text-muted">none</p>
              )}
            </div>
          ))}
        </div>
      </Card>
    </div>
  );
}

function CheckResult({ r, sourceId, destinationId }: { r: AdvisorCheck; sourceId: number; destinationId: number }) {
  const nav = useNavigate();
  const qc = useQueryClient();
  const [name, setName] = useState("");
  const create = useMutation({
    mutationFn: () => post<Migration>("/migrations", { name: name.trim(), source_id: sourceId, destination_id: destinationId, body: r.draft!.body }),
    onSuccess: async (m) => {
      await qc.invalidateQueries({ queryKey: ["migrations"] });
      nav(`/migrations/${m.id}/studio`);
    },
  });
  if (!r.draft) return <p className="text-sm">The path is refused; nothing was read.</p>;
  const d = r.draft;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    create.mutate();
  };
  return (
    <div className="space-y-4 text-sm">
      <p>
        {d.matched.length} table{d.matched.length === 1 ? "" : "s"} matched by name
        {d.matched.length > 0 && <>: {d.matched.map((m) => m.table).join(", ")}</>}.
      </p>
      {d.unmatched_destination.length > 0 && <p>Destination tables without a source table of the same name (map them in the Studio): {d.unmatched_destination.join(", ")}.</p>}
      {d.unmatched_source.length > 0 && <p>Source tables no target reads: {d.unmatched_source.join(", ")}.</p>}
      {d.skipped_columns.length > 0 && <p>Columns a spec cannot name (left unassigned): {d.skipped_columns.join(", ")}.</p>}
      {r.message && <p role="alert">{r.message}</p>}
      {r.diagnostics.length > 0 && (
        <div role="alert">
          <h3 className="font-medium text-bad">The planner refuses the draft</h3>
          <ul className="mt-1 space-y-1">
            {r.diagnostics.map((x, i) => (
              <li key={i}>
                <span className="font-mono text-xs">{x.code}</span> {x.message}
                {x.hint && <span className="text-muted"> — {x.hint}</span>}
              </li>
            ))}
          </ul>
        </div>
      )}
      {r.plan && (
        <div>
          <p className="flex items-center gap-1.5 font-medium text-ok">
            <CheckCircle2 aria-hidden size={16} /> The planner accepts the draft ({r.plan.targets.length} target{r.plan.targets.length === 1 ? "" : "s"})
          </p>
          {r.plan.warnings.length > 0 && (
            <ul className="mt-2 space-y-1">
              {r.plan.warnings.map((w, i) => (
                <li key={i} className="flex gap-1.5">
                  <AlertTriangle aria-hidden size={14} className="mt-0.5 shrink-0 text-warn" />
                  <span>
                    <span className="font-mono text-xs">{w.code}</span> {w.message}
                  </span>
                </li>
              ))}
            </ul>
          )}
          <ul className="mt-2 space-y-1">
            {r.plan.targets.map((t) =>
              t.columns
                .filter((c) => c.conversion)
                .map((c) => (
                  <li key={`${t.name}.${c.name}`}>
                    <span className="font-mono text-xs">
                      {t.name}.{c.name}
                    </span>
                    : {c.conversion}
                  </li>
                )),
            )}
          </ul>
        </div>
      )}
      {d.matched.length > 0 && (
        <details>
          <summary className="cursor-pointer">The drafted mapping</summary>
          <pre className="mt-2 max-h-80 overflow-auto rounded bg-surface-2 p-3 font-mono text-xs">{d.body}</pre>
        </details>
      )}
      {d.matched.length > 0 && (
        <form onSubmit={submit} className="flex flex-wrap items-end gap-3">
          <Field label="Migration name">{(id) => <input id={id} className="input" value={name} onChange={(e) => setName(e.target.value)} required maxLength={64} />}</Field>
          <button type="submit" className="btn btn-primary" disabled={create.isPending || !name.trim()}>
            Create migration from this draft
          </button>
          <ErrorNote error={create.error} />
        </form>
      )}
    </div>
  );
}

function ConnectionCheck({ source, destination }: { source: string; destination: string }) {
  const conns = useQuery({ queryKey: ["connections"], queryFn: () => get<{ items: Connection[] }>("/connections") });
  const [src, setSrc] = useState("");
  const [dst, setDst] = useState("");
  const check = useMutation({ mutationFn: () => post<AdvisorCheck>("/advisor/check", { source_id: Number(src), destination_id: Number(dst) }) });
  if (conns.isLoading) return <Loading rows={2} label="Loading connections" />;
  if (conns.error) return <ErrorNote error={conns.error} />;
  const list = conns.data?.items ?? [];
  const srcs = list.filter((c) => c.engine === source);
  const dsts = list.filter((c) => c.engine === destination);
  if (!srcs.length || !dsts.length)
    return (
      <Empty title={`Needs a saved ${!srcs.length ? source : destination} connection`}>
        <Link to="/connections?new=1" className="link">
          Add a connection
        </Link>
      </Empty>
    );
  const submit = (e: FormEvent) => {
    e.preventDefault();
    check.mutate();
  };
  return (
    <>
      <p className="mb-3 text-sm text-muted">Reads both schemas through read-only sessions, drafts a mapping of same-name tables and columns, and compiles it with the planner. Nothing is written to either database.</p>
      <form onSubmit={submit} className="mb-4 flex flex-wrap items-end gap-3">
        {[
          { label: "Source connection", value: src, set: setSrc, items: srcs },
          { label: "Destination connection", value: dst, set: setDst, items: dsts },
        ].map(({ label, value, set, items }) => (
          <Field key={label} label={label}>
            {(id) => (
              <select id={id} className="input" value={value} onChange={(e) => set(e.target.value)} required>
                <option value="">Choose…</option>
                {items.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.name}
                  </option>
                ))}
              </select>
            )}
          </Field>
        ))}
        <button type="submit" className="btn btn-primary" disabled={check.isPending || !src || !dst}>
          Check
        </button>
      </form>
      {check.isPending && <Spinner label="Reading both schemas" />}
      <ErrorNote error={check.error} />
      {check.data && <CheckResult r={check.data} sourceId={Number(src)} destinationId={Number(dst)} />}
    </>
  );
}

export function Advisor() {
  const { can } = useAuth();
  const c = useConnectors();
  const [params, setParams] = useSearchParams();
  const source = params.get("source") ?? "";
  const destination = params.get("destination") ?? "";
  const [required, setRequired] = useState<string[]>([]);
  const advice = useQuery({
    queryKey: ["advice", source, destination],
    queryFn: () => get<Advice>(`/connectors/${encodeURIComponent(source)}/${encodeURIComponent(destination)}`),
    enabled: !!source && !!destination,
    staleTime: Infinity,
  });
  const set = (k: string, v: string) => {
    const p = new URLSearchParams(params);
    if (v) p.set(k, v);
    else p.delete(k);
    setParams(p, { replace: true });
  };
  if (c.isLoading) return <Loading rows={4} label="Loading the engines" />;
  if (c.error || !c.data) return <ErrorNote error={c.error} />;
  return (
    <>
      <PageHeader
        title="Compatibility advisor"
        description="What a source → destination path keeps and loses, from the engine descriptors and the tested matrix the planner itself uses."
        actions={
          <Link to="/ecosystem" className="btn">
            Ecosystem
          </Link>
        }
      />
      <Card className="mb-6">
        <div className="grid gap-4 sm:grid-cols-2">
          {(["source", "destination"] as const).map((side) => (
            <Field key={side} label={side === "source" ? "Source engine" : "Destination engine"}>
              {(id) => (
                <select id={id} className="input" value={side === "source" ? source : destination} onChange={(e) => set(side, e.target.value)}>
                  <option value="">Choose…</option>
                  {c.data!.engines.map((e) => (
                    <option key={e.name} value={e.name} disabled={(side === "source" ? e.source : e.destination) === "unsupported"}>
                      {e.display}
                      {(side === "source" ? e.source : e.destination) === "unsupported" ? ` — not a ${side}` : ""}
                    </option>
                  ))}
                </select>
              )}
            </Field>
          ))}
        </div>
      </Card>
      {!source || !destination ? (
        <Empty icon={<MinusCircle aria-hidden />} title="Choose a source and a destination engine" />
      ) : advice.isLoading ? (
        <Loading rows={5} label="Loading the advice" />
      ) : advice.error || !advice.data ? (
        <ErrorNote error={advice.error} />
      ) : (
        <>
          <AdviceView a={advice.data} required={required} setRequired={setRequired} />
          {advice.data.status !== "refused" && (
            <Card title="Check with saved connections" className="mt-6">
              {can("operator") ? <ConnectionCheck source={source} destination={destination} /> : <p className="text-sm text-muted">Checking connections needs the operator role.</p>}
            </Card>
          )}
        </>
      )}
    </>
  );
}
