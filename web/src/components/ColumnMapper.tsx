import { useState } from "react";
import { useMutation, useQuery } from "@tanstack/react-query";
import { get, post, schemaPath, type Schema, type SchemaColumn, type SchemaTable } from "../lib/api";
import { ErrorNote, Field, Loading } from "./ui";

/** One destination column's choice: a source column (optionally through a function), an expression, or nothing. */
export type Choice = { kind: "none" } | { kind: "column"; column: string; fn: string } | { kind: "expression"; text: string };

/** NOT NULL, without a default, identity or generation: a value must come from the mapping. */
export const required = (c: SchemaColumn) => !c.nullable && c.default === null && !c.identity && !c.generated;

/** The first choice offered for each destination column: the source column of the same name, if any. */
export function initialChoices(dst: SchemaTable, src: SchemaTable): Record<string, Choice> {
  const names = new Set(src.columns.map((c) => c.name));
  return Object.fromEntries(dst.columns.filter((c) => !c.generated).map((c) => [c.name, names.has(c.name) ? { kind: "column", column: c.name, fn: "" } : { kind: "none" }]));
}

/** The request for POST /mapping/target: chosen columns, and the source columns no choice reads as `ignore`. */
export function targetRequest(body: string, dst: SchemaTable, src: SchemaTable, choices: Record<string, Choice>) {
  const columns: { name: string; column?: string; function?: string; expression?: string }[] = [];
  const used = new Set<string>();
  for (const c of dst.columns) {
    const ch = choices[c.name];
    if (!ch || ch.kind === "none") continue;
    if (ch.kind === "expression") columns.push({ name: c.name, expression: ch.text });
    else {
      used.add(ch.column);
      columns.push({ name: c.name, column: ch.column, ...(ch.fn ? { function: ch.fn } : {}) });
    }
  }
  // A column named in a hand-written expression is not ignored either (a name inside a longer word keeps it too:
  // the planner then reports it as unread, E109, rather than the mapping silently dropping a column it reads).
  const texts = Object.values(choices).flatMap((ch) => (ch.kind === "expression" ? [ch.text] : []));
  const ignore = src.columns.map((c) => c.name).filter((n) => !used.has(n) && !texts.some((t) => t.includes(n)));
  return { body, table: dst.name, from: src.name, columns, ignore };
}

function TablePicker({ label, connection, value, onChange }: { label: string; connection: number; value: string; onChange: (t: SchemaTable | null) => void }) {
  const [q, setQ] = useState("");
  const s = useQuery({ queryKey: ["schema", connection, q, 0, 200], queryFn: () => get<Schema>(schemaPath(connection, q, 0, 200)), retry: false, staleTime: 30_000 });
  return (
    <div className="space-y-2">
      <Field label={`Find ${label.toLowerCase()} tables`}>{(id) => <input id={id} type="search" className="input" value={q} onChange={(e) => setQ(e.target.value)} placeholder="Part of a name" />}</Field>
      {s.isLoading ? (
        <Loading rows={1} label={`Reading the ${label.toLowerCase()} schema`} />
      ) : s.error ? (
        <ErrorNote error={s.error} />
      ) : (
        <Field label={`${label} table`} hint={s.data && s.data.matched > s.data.tables.length ? `Showing ${s.data.tables.length} of ${s.data.matched}; search to narrow.` : undefined}>
          {(id, d) => (
            <select id={id} aria-describedby={d} className="input" value={value} onChange={(e) => onChange(s.data?.tables.find((t) => t.name === e.target.value) ?? null)}>
              <option value="">Choose…</option>
              {s.data?.tables.map((t) => (
                <option key={t.name} value={t.name}>
                  {t.name}
                </option>
              ))}
            </select>
          )}
        </Field>
      )}
    </div>
  );
}

/** Builds one `[[target]]` block from the two schemas. The server writes it into the mapping; the planner judges it. */
export function ColumnMapper({ sourceId, destinationId, body, onApply }: { sourceId: number; destinationId: number; body: string; onApply: (body: string) => void }) {
  const [dst, setDst] = useState<SchemaTable | null>(null);
  const [src, setSrc] = useState<SchemaTable | null>(null);
  const [choices, setChoices] = useState<Record<string, Choice>>({});
  const fns = useQuery({ queryKey: ["functions"], queryFn: () => get<{ all: string[]; one_argument: string[] }>("/functions"), staleTime: Infinity });
  const apply = useMutation({
    mutationFn: () => post<{ body: string }>("/mapping/target", targetRequest(body, dst!, src!, choices)),
    onSuccess: (r) => onApply(r.body),
  });
  const pick = (d: SchemaTable | null, s: SchemaTable | null) => {
    setDst(d);
    setSrc(s);
    setChoices(d && s ? initialChoices(d, s) : {});
  };
  const set = (name: string, c: Choice) => setChoices({ ...choices, [name]: c });
  const missing = dst ? dst.columns.filter((c) => required(c) && (choices[c.name]?.kind ?? "none") === "none").map((c) => c.name) : [];
  return (
    <div className="space-y-4">
      <div className="grid gap-4 md:grid-cols-2">
        <TablePicker label="Destination" connection={destinationId} value={dst?.name ?? ""} onChange={(t) => pick(t, src)} />
        <TablePicker label="Source" connection={sourceId} value={src?.name ?? ""} onChange={(t) => pick(dst, t)} />
      </div>
      {dst && src && (
        <>
          <div tabIndex={0} role="region" aria-label="Column mapping" className="overflow-x-auto">
            <table className="table">
              <thead>
                <tr>
                  <th scope="col">Destination column</th>
                  <th scope="col">Value from</th>
                  <th scope="col">Function</th>
                </tr>
              </thead>
              <tbody>
                {dst.columns
                  .filter((c) => !c.generated)
                  .map((c) => {
                    const ch = choices[c.name] ?? { kind: "none" };
                    const sel = ch.kind === "column" ? `col:${ch.column}` : ch.kind;
                    return (
                      <tr key={c.name}>
                        <td>
                          <span className="font-mono text-xs">{c.name}</span> <span className="text-xs text-muted">{c.type}</span>
                          {required(c) && <span className="badge ml-1 bg-warn-soft text-warn">required</span>}
                        </td>
                        <td>
                          <label className="sr-only" htmlFor={`src-${c.name}`}>
                            Value for {c.name}
                          </label>
                          <select
                            id={`src-${c.name}`}
                            className="input"
                            value={sel}
                            onChange={(e) => {
                              const v = e.target.value;
                              set(c.name, v === "none" ? { kind: "none" } : v === "expression" ? { kind: "expression", text: "" } : { kind: "column", column: v.slice(4), fn: "" });
                            }}
                          >
                            <option value="none">{required(c) ? "Not mapped" : "Not mapped (default or NULL)"}</option>
                            {src.columns.map((s) => (
                              <option key={s.name} value={`col:${s.name}`}>
                                {s.name} ({s.type})
                              </option>
                            ))}
                            <option value="expression">Expression…</option>
                          </select>
                          {ch.kind === "expression" && (
                            <>
                              <label className="sr-only" htmlFor={`expr-${c.name}`}>
                                Expression for {c.name}
                              </label>
                              <input id={`expr-${c.name}`} className="input mt-1 font-mono text-xs" value={ch.text} onChange={(e) => set(c.name, { kind: "expression", text: e.target.value })} placeholder="e.g. round(total, 2)" />
                            </>
                          )}
                        </td>
                        <td>
                          {ch.kind === "column" && (
                            <>
                              <label className="sr-only" htmlFor={`fn-${c.name}`}>
                                Function for {c.name}
                              </label>
                              <select id={`fn-${c.name}`} className="input" value={ch.fn} onChange={(e) => set(c.name, { ...ch, fn: e.target.value })}>
                                <option value="">none (copy)</option>
                                {fns.data?.one_argument.map((f) => (
                                  <option key={f} value={f}>
                                    {f}()
                                  </option>
                                ))}
                              </select>
                            </>
                          )}
                        </td>
                      </tr>
                    );
                  })}
              </tbody>
            </table>
          </div>
          {missing.length > 0 && (
            <p role="status" className="text-sm text-warn">
              Required columns without a value: {missing.join(", ")}. The planner will refuse the mapping until each has one.
            </p>
          )}
          <div className="flex flex-wrap items-center gap-3">
            <button type="button" className="btn btn-primary" onClick={() => apply.mutate()} disabled={apply.isPending}>
              {`Write the ${dst.name} target into the mapping`}
            </button>
            <span className="text-sm text-muted">Replaces this table's [[target]] block (or adds one), then plans. Nothing is saved until you save the mapping.</span>
          </div>
          <ErrorNote error={apply.error} />
        </>
      )}
    </div>
  );
}
