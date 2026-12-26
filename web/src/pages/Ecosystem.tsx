import { useMemo, useState } from "react";
import { Link, useParams } from "react-router";
import { ArrowRight, CheckCircle2, MinusCircle } from "lucide-react";
import type { Connectors, EngineInfo, Support } from "../lib/api";
import { engineInfo, useConnectors } from "../lib/connectors";
import { Card, Empty, ErrorNote, Field, Loading, PageHeader, Stat } from "../components/ui";

const usable = (s: Support) => s === "supported" || s === "supported with limitations";

/** Every number on the page, counted from the backend document: nothing is added or rounded up. */
export function ecosystemCounts(c: Connectors) {
  const byStatus: Record<string, number> = {};
  for (const x of c.candidates) byStatus[x.status] = (byStatus[x.status] ?? 0) + 1;
  return {
    engines: c.engines.length,
    sources: c.engines.filter((e) => usable(e.source)).length,
    destinations: c.engines.filter((e) => usable(e.destination)).length,
    paths: c.paths.length,
    limitedPaths: c.paths.filter((p) => p.status === "supported with limitations").length,
    candidates: byStatus,
  };
}

/** Case-insensitive search over name, display name and family, plus an exact family filter ("" = all). */
export function matches(e: { name: string; display: string; family: string }, query: string, family: string): boolean {
  const q = query.trim().toLowerCase();
  return (!family || e.family === family) && (!q || [e.name, e.display, e.family].some((s) => s.toLowerCase().includes(q)));
}

export function SupportBadge({ status }: { status: string }) {
  const ok = status === "supported";
  const limited = status === "supported with limitations";
  const cls = ok ? "bg-ok-soft text-ok" : limited ? "bg-warn-soft text-warn" : "bg-surface-2 text-muted";
  const Icon = ok || limited ? CheckCircle2 : MinusCircle;
  return (
    <span className={`badge ${cls}`}>
      <Icon aria-hidden size={13} />
      {status}
    </span>
  );
}

export function Ecosystem() {
  const q = useConnectors();
  const [query, setQuery] = useState("");
  const [family, setFamily] = useState("");
  const families = useMemo(() => [...new Set([...(q.data?.engines ?? []), ...(q.data?.candidates ?? [])].map((e) => e.family))].sort(), [q.data]);
  if (q.isLoading) return <Loading rows={6} label="Loading the engines" />;
  if (q.error || !q.data) return <ErrorNote error={q.error} />;
  const c = q.data;
  const n = ecosystemCounts(c);
  const engines = c.engines.filter((e) => matches(e, query, family));
  const candidates = c.candidates.filter((e) => matches(e, query, family));
  const names = c.engines.map((e) => e.name);

  return (
    <>
      <PageHeader
        title="Ecosystem"
        description={
          <>
            The engines this server can read and write, the tested source → destination paths and the engines that are not available. Everything here comes from{" "}
            <code>GET /api/v1/connectors</code>, the same document as <code>weftcheck connectors --json</code>.
          </>
        }
        actions={
          <Link to="/advisor" className="btn btn-primary">
            Compatibility advisor
          </Link>
        }
      />
      <div className="mb-6 grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
        <Stat label="Engines" value={n.engines} hint={`connector format ${c.format}`} />
        <Stat label="As a source" value={n.sources} hint={`of ${n.engines} engines`} />
        <Stat label="As a destination" value={n.destinations} hint={`of ${n.engines} engines`} />
        <Stat label="Tested paths" value={n.paths} hint={`${n.limitedPaths} with limitations; every other pair is refused`} />
      </div>

      <div className="mb-4 flex flex-wrap items-end gap-4" role="search">
        <Field label="Search engines">{(id) => <input id={id} type="search" className="input" value={query} onChange={(e) => setQuery(e.target.value)} placeholder="Name or family" />}</Field>
        <Field label="Family">
          {(id) => (
            <select id={id} className="input" value={family} onChange={(e) => setFamily(e.target.value)}>
              <option value="">All families</option>
              {families.map((f) => (
                <option key={f}>{f}</option>
              ))}
            </select>
          )}
        </Field>
      </div>

      <Card title={`Available engines (${engines.length} of ${n.engines})`} className="mb-6">
        {engines.length === 0 ? (
          <Empty title="No available engine matches" />
        ) : (
          <div tabIndex={0} role="region" aria-label="Available engines" className="overflow-x-auto">
            <table className="table">
              <thead>
                <tr>
                  <th scope="col">Engine</th>
                  <th scope="col">Family</th>
                  <th scope="col">Source</th>
                  <th scope="col">Destination</th>
                  <th scope="col">Connector</th>
                  <th scope="col">Tested against</th>
                  <th scope="col">Limitations</th>
                </tr>
              </thead>
              <tbody>
                {engines.map((e) => (
                  <tr key={e.name}>
                    <td>
                      <Link className="link" to={`/ecosystem/${e.name}`}>
                        {e.display}
                      </Link>{" "}
                      <span className="font-mono text-xs text-muted">{e.name}</span>
                    </td>
                    <td className="text-sm">{e.family}</td>
                    <td>
                      <SupportBadge status={e.source} />
                    </td>
                    <td>
                      <SupportBadge status={e.destination} />
                    </td>
                    <td className="font-mono text-xs">
                      {e.connector} {e.connector_version}
                    </td>
                    <td className="text-sm">{e.tested_versions}</td>
                    <td className="text-sm">
                      {e.limitations.length ? (
                        <Link className="link" to={`/ecosystem/${e.name}#limitations`}>
                          {e.limitations.length} documented
                        </Link>
                      ) : (
                        "none"
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Card>

      <Card title="Tested paths" className="mb-6">
        <p className="mb-3 text-sm text-muted">
          A cell is a path with an end-to-end migrate-and-verify test against real servers. An empty cell is refused before anything connects (E003). Select a cell for what the path keeps and loses.
        </p>
        <div tabIndex={0} role="region" aria-label="Compatibility matrix" className="overflow-x-auto">
          <table className="table text-xs">
            <thead>
              <tr>
                <th scope="col">from \ to</th>
                {names.map((d) => (
                  <th key={d} scope="col" className="font-mono">
                    {d}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {names.map((s) => (
                <tr key={s}>
                  <th scope="row" className="font-mono">
                    {s}
                  </th>
                  {names.map((d) => {
                    const p = c.paths.find((x) => x.source === s && x.destination === d);
                    return (
                      <td key={d}>
                        {p ? (
                          <Link className="link" to={`/advisor?source=${s}&destination=${d}`}>
                            <span className="sr-only">{`${s} to ${d}: `}</span>
                            {p.status === "supported" ? "tested" : "limited"}
                          </Link>
                        ) : (
                          <Link className="text-muted hover:underline" to={`/advisor?source=${s}&destination=${d}`}>
                            <span className="sr-only">{`${s} to ${d}: refused`}</span>
                            <span aria-hidden>–</span>
                          </Link>
                        )}
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </Card>

      <Card title={`Not available (${candidates.length} of ${c.candidates.length})`}>
        <p className="mb-3 text-sm text-muted">
          Engines that were asked about or evaluated. None of them can be selected for a connection; the status and reason are the server's.
          {Object.keys(n.candidates).length > 0 && <> {Object.entries(n.candidates).map(([s, k]) => `${k} ${s}`).join(", ")}.</>}
        </p>
        {candidates.length === 0 ? (
          <Empty title="No candidate matches" />
        ) : (
          <div tabIndex={0} role="region" aria-label="Engines not available" className="overflow-x-auto">
            <table className="table">
              <thead>
                <tr>
                  <th scope="col">Engine</th>
                  <th scope="col">Family</th>
                  <th scope="col">Status</th>
                  <th scope="col">Why</th>
                </tr>
              </thead>
              <tbody>
                {candidates.map((e) => (
                  <tr key={e.name}>
                    <td>{e.display}</td>
                    <td className="text-sm">{e.family}</td>
                    <td>
                      <SupportBadge status={e.status} />
                    </td>
                    <td className="text-sm">{e.reason}</td>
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

function capability(v: boolean | string) {
  if (v === true) return "yes";
  if (v === false) return "no";
  return v;
}

export function EngineDetail() {
  const { engine = "" } = useParams();
  const q = useConnectors();
  if (q.isLoading) return <Loading rows={6} label="Loading the engine" />;
  if (q.error || !q.data) return <ErrorNote error={q.error} />;
  const e: EngineInfo | undefined = engineInfo(q.data, engine);
  if (!e)
    return (
      <>
        <PageHeader title="Engine not found" />
        <Empty title={`No available engine is named ${engine}`}>
          <Link to="/ecosystem" className="link">
            All engines
          </Link>
        </Empty>
      </>
    );
  const to = q.data.paths.filter((p) => p.source === e.name);
  const from = q.data.paths.filter((p) => p.destination === e.name);
  return (
    <>
      <PageHeader
        title={e.display}
        description={
          <>
            {e.family} · connector <code>{e.connector}</code> {e.connector_version} · tested against {e.tested_versions}
          </>
        }
        actions={
          <Link to="/ecosystem" className="btn">
            All engines
          </Link>
        }
      />
      <div className="grid gap-6 lg:grid-cols-2">
        <Card title="Roles">
          <dl className="space-y-2 text-sm">
            <div className="flex gap-2">
              <dt className="w-28 text-muted">Source</dt>
              <dd>
                <SupportBadge status={e.source} />
              </dd>
            </div>
            <div className="flex gap-2">
              <dt className="w-28 text-muted">Destination</dt>
              <dd>
                <SupportBadge status={e.destination} />
              </dd>
            </div>
            <div className="flex gap-2">
              <dt className="w-28 text-muted">Authentication</dt>
              <dd>{e.auth.join("; ")}</dd>
            </div>
            <div className="flex gap-2">
              <dt className="w-28 shrink-0 text-muted">As a source</dt>
              <dd>{e.privileges.source}</dd>
            </div>
            <div className="flex gap-2">
              <dt className="w-28 shrink-0 text-muted">As a destination</dt>
              <dd>{e.privileges.destination}</dd>
            </div>
          </dl>
        </Card>
        <Card title="Capabilities">
          <dl className="space-y-1 text-sm">
            {Object.entries(e.capabilities).map(([k, v]) => (
              <div key={k} className="flex gap-2">
                <dt className="w-44 shrink-0 font-mono text-xs text-muted">{k}</dt>
                <dd>{capability(v)}</dd>
              </div>
            ))}
          </dl>
        </Card>
        {e.mapping && (
          <Card title="How it maps to tables" className="lg:col-span-2">
            <p className="text-sm">{e.mapping}</p>
          </Card>
        )}
        <section id="limitations" className="lg:col-span-2">
          <Card title={`Limitations (${e.limitations.length})`}>
            {e.limitations.length === 0 ? (
              <p className="text-sm text-muted">None documented.</p>
            ) : (
              <ul className="list-disc space-y-1 pl-5 text-sm">
                {e.limitations.map((l) => (
                  <li key={l}>{l}</li>
                ))}
              </ul>
            )}
          </Card>
        </section>
        {[
          { title: `Migrates to (${to.length})`, paths: to },
          { title: `Migrates from (${from.length})`, paths: from },
        ].map(({ title, paths }) => (
          <Card key={title} title={title}>
            {paths.length === 0 ? (
              <p className="text-sm text-muted">No tested path.</p>
            ) : (
              <ul className="space-y-1 text-sm">
                {paths.map((p) => (
                  <li key={`${p.source}-${p.destination}`}>
                    <Link className="link inline-flex items-center gap-1" to={`/advisor?source=${p.source}&destination=${p.destination}`}>
                      {p.source} <ArrowRight aria-label="to" size={13} /> {p.destination}
                    </Link>{" "}
                    <span className="text-muted">({p.status})</span>
                  </li>
                ))}
              </ul>
            )}
          </Card>
        ))}
      </div>
    </>
  );
}
