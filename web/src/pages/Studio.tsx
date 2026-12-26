import { useEffect, useRef, useState } from "react";
import { Link, useParams } from "react-router";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, CheckCircle2, EyeOff, Loader2, Play, Save, Table2 } from "lucide-react";
import { ApiError, get, post, put, type Cell, type Diagnostic, type Migration, type PlanDoc, type Preview } from "../lib/api";
import { useAuth } from "../lib/auth";
import { Card, Empty, ErrorNote, Loading, PageHeader } from "../components/ui";
import { ColumnMapper } from "../components/ColumnMapper";

interface Validation {
  valid: boolean;
  diagnostics: Diagnostic[];
  message?: string;
  body_lines: number;
}

function CellView({ c }: { c: Cell | null | undefined }) {
  if (c === null || c === undefined) return <span className="text-muted">NULL</span>;
  if (c.masked)
    return (
      <span className="inline-flex items-center gap-1 text-muted" title="Hidden: the column name suggests a secret or personal identifier">
        <EyeOff size={13} aria-hidden /> masked
      </span>
    );
  return (
    <span className="font-mono text-xs">
      {c.text}
      {c.truncated && <span className="text-muted">…</span>}
    </span>
  );
}

/** The mapping editor. Every check here runs on the server, in the core: parse, compile, transform. */
export function Studio() {
  const { id } = useParams();
  const { can } = useAuth();
  const qc = useQueryClient();
  const m = useQuery({ queryKey: ["migrations", id], queryFn: () => get<Migration>(`/migrations/${id}`) });
  const [body, setBody] = useState<string | null>(null);
  const [validation, setValidation] = useState<Validation | null>(null);
  const [target, setTarget] = useState<string>("");
  const editor = useRef<HTMLTextAreaElement>(null);
  const gutter = useRef<HTMLDivElement>(null);
  const text = body ?? m.data?.body ?? "";
  const dirty = body !== null && body !== m.data?.body;
  const readOnly = !can("operator");

  // Validate as the user types (debounced): the server's spec parser, no database connection.
  useEffect(() => {
    if (!m.data) return;
    const t = setTimeout(() => {
      post<Validation>(`/migrations/${id}/validate`, { body: text })
        .then(setValidation)
        .catch(() => setValidation(null));
    }, 400);
    return () => clearTimeout(t);
  }, [text, id, m.data]);

  useEffect(() => {
    const warn = (e: BeforeUnloadEvent) => {
      if (dirty) e.preventDefault();
    };
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [dirty]);

  const save = useMutation({
    mutationFn: () => put<Migration>(`/migrations/${id}`, { name: m.data!.name, source_id: m.data!.source.id, destination_id: m.data!.destination.id, body: text }),
    onSuccess: (saved) => {
      qc.setQueryData(["migrations", id], saved);
      setBody(null);
    },
  });
  const plan = useMutation({ mutationFn: (b?: string) => post<PlanDoc>(`/migrations/${id}/plan`, { body: b ?? text }) });
  const preview = useMutation({ mutationFn: (t: string) => post<Preview>(`/migrations/${id}/preview`, { body: text, target: t || undefined, limit: 10 }) });

  const goToLine = (line: number) => {
    const ta = editor.current;
    if (!ta) return;
    const lines = ta.value.split("\n");
    const pos = lines.slice(0, line - 1).reduce((a, l) => a + l.length + 1, 0);
    ta.focus();
    ta.setSelectionRange(pos, pos + (lines[line - 1]?.length ?? 0));
  };

  if (m.error) return <ErrorNote error={m.error} />;
  if (!m.data) return <Loading />;
  const lineCount = text.split("\n").length;
  const bodyLines = validation?.body_lines ?? lineCount;
  const diags = validation?.diagnostics ?? [];
  const planErr = plan.error as ApiError | null;

  return (
    <>
      <PageHeader
        title="Transformation Studio"
        description={
          <>
            <Link to={`/migrations/${id}`} className="link">
              {m.data.name}
            </Link>{" "}
            · {m.data.source.name} → {m.data.destination.name}. Expressions are checked and evaluated by the Weftcheck core on the server — the same code as a run.
          </>
        }
        actions={
          !readOnly && (
            <>
              <button type="button" className="btn" onClick={() => plan.mutate()} disabled={plan.isPending}>
                {plan.isPending ? <Loader2 size={15} className="animate-spin" aria-hidden /> : <Play size={15} aria-hidden />}
                Plan (dry run)
              </button>
              <button type="button" className="btn btn-primary" onClick={() => save.mutate()} disabled={!dirty || save.isPending}>
                {save.isPending ? <Loader2 size={15} className="animate-spin" aria-hidden /> : <Save size={15} aria-hidden />}
                {dirty ? "Save mapping" : "Saved"}
              </button>
            </>
          )
        }
      />
      <ErrorNote error={save.error} />
      <div className="grid gap-6 xl:grid-cols-[minmax(0,1.1fr)_minmax(0,1fr)]">
        <Card
          title="Mapping (TOML)"
          actions={
            <span aria-live="polite" className="text-sm">
              {validation === null ? (
                <span className="text-muted">Checking…</span>
              ) : validation.valid ? (
                <span className="inline-flex items-center gap-1 text-ok">
                  <CheckCircle2 size={15} aria-hidden /> Valid syntax and structure
                </span>
              ) : (
                <span className="inline-flex items-center gap-1 text-bad">
                  <AlertTriangle size={15} aria-hidden /> {diags.length || 1} problem{diags.length === 1 ? "" : "s"}
                </span>
              )}
            </span>
          }
        >
          <div className="flex overflow-hidden rounded-lg border border-border-strong bg-surface-2 focus-within:ring-2 focus-within:ring-accent">
            <div ref={gutter} aria-hidden className="select-none overflow-hidden border-r border-border px-2 py-2 text-right font-mono text-xs leading-5 text-muted" style={{ maxHeight: "32rem" }}>
              {Array.from({ length: lineCount }, (_, i) => (
                <div key={i} className={diags.some((d) => d.line === i + 1) ? "font-bold text-bad" : ""}>
                  {i + 1}
                </div>
              ))}
            </div>
            <label htmlFor="mapping" className="sr-only">
              Mapping body
            </label>
            <textarea
              id="mapping"
              ref={editor}
              value={text}
              readOnly={readOnly}
              onChange={(e) => setBody(e.target.value)}
              onScroll={(e) => {
                if (gutter.current) gutter.current.scrollTop = e.currentTarget.scrollTop;
              }}
              spellCheck={false}
              wrap="off"
              className="min-h-[24rem] w-full resize-y bg-transparent px-3 py-2 font-mono text-xs leading-5 outline-none"
              style={{ maxHeight: "32rem", tabSize: 2 }}
              aria-invalid={validation ? !validation.valid : undefined}
              aria-describedby="mapping-problems"
            />
          </div>
          <div id="mapping-problems" className="mt-3 space-y-2">
            {validation && !validation.valid && !diags.length && validation.message && <ErrorNote error={new Error(validation.message)} />}
            {diags.map((d, i) => (
              <div key={i} className={`rounded-md border px-3 py-2 text-sm ${d.severity === "error" ? "border-bad/40 bg-bad-soft" : "border-warn/40 bg-warn-soft"}`}>
                <span className="font-mono text-xs font-semibold">{d.code}</span> {d.message}
                {d.line !== null && d.line <= bodyLines && (
                  <button type="button" className="link ml-2 text-xs" onClick={() => goToLine(d.line!)}>
                    line {d.line}
                  </button>
                )}
                {d.line !== null && d.line > bodyLines && <span className="ml-2 text-xs text-muted">(in the generated connection sections)</span>}
                {d.hint && <p className="mt-1 text-xs text-muted">{d.hint}</p>}
              </div>
            ))}
          </div>
          <p className="hint mt-3">
            Only <code>version</code>, <code>[run]</code>, <code>[[target]]</code> and <code>[[invariant]]</code> belong here; the source and destination come from the migration's connections. Reference: docs/spec-language.md.
          </p>
        </Card>

        <div className="space-y-6">
          <Card title="Plan">
            {readOnly ? (
              <p className="text-sm text-muted">Planning connects to both databases; it needs the operator role.</p>
            ) : planErr ? (
              <div className="space-y-2">
                <ErrorNote error={planErr} />
                {planErr.diagnostics.map((d, i) => (
                  <p key={i} className="text-sm">
                    <span className="font-mono text-xs font-semibold">{d.code}</span> {d.message}
                    {d.line !== null && d.line <= bodyLines && (
                      <button type="button" className="link ml-2 text-xs" onClick={() => goToLine(d.line!)}>
                        line {d.line}
                      </button>
                    )}
                  </p>
                ))}
              </div>
            ) : !plan.data ? (
              <p className="text-sm text-muted">The dry run reads both schemas through read-only sessions and compiles the plan: types, conversions and order. It writes nothing.</p>
            ) : (
              <div className="space-y-4">
                <p className="text-sm">
                  <CheckCircle2 size={15} className="mr-1 inline text-ok" aria-hidden />
                  Plan <code>{plan.data.plan.hash.slice(0, 12)}</code> compiles. Nothing was written.
                </p>
                {plan.data.plan.warnings.map((w, i) => (
                  <p key={i} className="rounded-md border border-warn/40 bg-warn-soft px-3 py-2 text-sm">
                    <span className="font-mono text-xs font-semibold">{w.code}</span> {w.message}
                  </p>
                ))}
                {plan.data.plan.targets.map((t) => (
                  <details key={t.name} open={plan.data!.plan.targets.length === 1} className="rounded-lg border border-border">
                    <summary className="cursor-pointer px-3 py-2 text-sm font-medium">
                      {t.source} → {t.name} <span className="font-normal text-muted">· key {t.destination_key.join(", ")}{t.filtered ? " · filtered" : ""}</span>
                    </summary>
                    <div tabIndex={0} role="region" aria-label="Scrollable table" className="overflow-x-auto border-t border-border">
                      <table className="table">
                        <thead>
                          <tr>
                            <th scope="col">Column</th>
                            <th scope="col">Expression</th>
                            <th scope="col">Type</th>
                            <th scope="col">Conversion</th>
                          </tr>
                        </thead>
                        <tbody>
                          {t.columns.map((c) => (
                            <tr key={c.name}>
                              <td className="font-mono text-xs">{c.name}</td>
                              <td className="font-mono text-xs">{c.expression}</td>
                              <td className="font-mono text-xs text-muted">
                                {c.expression_type} → {c.native}
                              </td>
                              <td className="text-xs">{c.conversion}</td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                    {t.unassigned.length > 0 && <p className="border-t border-border px-3 py-2 text-xs text-muted">Not assigned: {t.unassigned.map((u) => `${u.name} (${u.reason})`).join("; ")}</p>}
                  </details>
                ))}
              </div>
            )}
          </Card>

          <Card
            title="Preview"
            actions={
              !readOnly && (
                <div className="flex items-center gap-2">
                  {preview.data && preview.data.targets.length > 1 && (
                    <>
                      <label htmlFor="pv-target" className="sr-only">
                        Target
                      </label>
                      <select id="pv-target" className="input w-auto" value={target || preview.data.target} onChange={(e) => setTarget(e.target.value)}>
                        {preview.data.targets.map((t) => (
                          <option key={t}>{t}</option>
                        ))}
                      </select>
                    </>
                  )}
                  <button type="button" className="btn btn-sm" onClick={() => preview.mutate(target)} disabled={preview.isPending}>
                    {preview.isPending ? <Loader2 size={14} className="animate-spin" aria-hidden /> : <Table2 size={14} aria-hidden />}
                    Preview 10 rows
                  </button>
                </div>
              )
            }
          >
            {readOnly ? (
              <p className="text-sm text-muted">Previews read source rows; they need the operator role.</p>
            ) : preview.error ? (
              <ErrorNote error={preview.error} />
            ) : !preview.data ? (
              <p className="text-sm text-muted">Transforms the first source rows exactly as a run would. Nothing is stored; columns that look sensitive are masked.</p>
            ) : !preview.data.rows.length ? (
              <Empty title="The source table has no rows" />
            ) : (
              <div className="space-y-2">
                <p className="text-xs text-muted">
                  {preview.data.target}: {preview.data.masking}.
                </p>
                <div tabIndex={0} role="region" aria-label="Scrollable table" className="overflow-x-auto">
                  <table className="table">
                    <thead>
                      <tr>
                        <th scope="col">#</th>
                        {preview.data.destination_columns.map((c) => (
                          <th key={c} scope="col" className="normal-case">
                            {c}
                          </th>
                        ))}
                      </tr>
                    </thead>
                    <tbody>
                      {preview.data.rows.map((r, i) => (
                        <tr key={i}>
                          <td className="text-muted">{i + 1}</td>
                          {r.result.outcome === "row"
                            ? preview.data!.destination_columns.map((c) => (
                                <td key={c}>
                                  <CellView c={(r.result as { values: Record<string, Cell | null> }).values[c]} />
                                </td>
                              ))
                            : (
                              <td colSpan={preview.data!.destination_columns.length} className={r.result.outcome === "row_error" ? "text-sm text-bad" : "text-sm text-muted"}>
                                {r.result.outcome === "row_error" ? `Row error: ${r.result.reason}` : "Filtered out by the target's filter"}
                              </td>
                            )}
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            )}
          </Card>
        </div>
      </div>
      {!readOnly && (
        <Card title="Column mapper" className="mt-6">
          <p className="mb-4 text-sm text-muted">
            Choose a destination and a source table, then where each destination column's value comes from. The server writes the [[target]] block into the mapping above and the dry run checks it: required columns, types, conversions and lossy changes appear in the plan.
          </p>
          <ColumnMapper
            sourceId={m.data.source.id}
            destinationId={m.data.destination.id}
            body={text}
            onApply={(b) => {
              setBody(b);
              plan.mutate(b);
            }}
          />
        </Card>
      )}
    </>
  );
}
