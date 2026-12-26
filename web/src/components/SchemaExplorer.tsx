import { useState, type FormEvent } from "react";
import { useQuery } from "@tanstack/react-query";
import { ChevronLeft, ChevronRight, KeyRound, Loader2, Search } from "lucide-react";
import { ApiError, get, schemaPath, type Schema, type SchemaTable } from "../lib/api";
import { engineInfo, useConnectors } from "../lib/connectors";
import { Empty, ErrorNote, Field, Loading } from "./ui";

const PAGE = 25;

/** "1–25 of 40 matching (120 tables)", from the server's counts. */
export function pageLabel(s: Pick<Schema, "offset" | "matched" | "total" | "tables">): string {
  if (s.matched === 0) return `No table matches (${s.total} in all)`;
  const range = `${s.offset + 1}–${s.offset + s.tables.length}`;
  return s.matched === s.total ? `${range} of ${s.total} tables` : `${range} of ${s.matched} matching (${s.total} tables)`;
}

function TableView({ t }: { t: SchemaTable }) {
  const keyed = new Set(t.primary_key);
  return (
    <details className="rounded-lg border border-border">
      <summary className="cursor-pointer px-3 py-2 font-medium">
        {t.name}{" "}
        <span className="text-sm font-normal text-muted">
          · {t.columns.length} columns · key {t.primary_key.join(", ") || "none"}
          {t.estimated_rows !== null ? ` · about ${t.estimated_rows.toLocaleString()} rows (estimate)` : ""}
        </span>
      </summary>
      <div className="border-t border-border">
        <div tabIndex={0} role="region" aria-label={`Columns of ${t.name}`} className="overflow-x-auto">
          <table className="table">
            <thead>
              <tr>
                <th scope="col">Column</th>
                <th scope="col">Weftcheck type</th>
                <th scope="col">Native type</th>
                <th scope="col">Nullable</th>
                <th scope="col">Default</th>
              </tr>
            </thead>
            <tbody>
              {t.columns.map((c) => (
                <tr key={c.name}>
                  <td className="font-mono text-xs">
                    {keyed.has(c.name) && <KeyRound size={12} className="mr-1 inline text-accent" aria-label="primary key" />}
                    {c.name}
                    {c.identity && <span className="ml-1 text-muted">(identity)</span>}
                    {c.generated && <span className="ml-1 text-muted">(generated)</span>}
                  </td>
                  <td className="font-mono text-xs">{c.type}</td>
                  <td className="font-mono text-xs text-muted">{c.native}</td>
                  <td>{c.nullable ? "yes" : "no"}</td>
                  <td className="max-w-xs truncate font-mono text-xs" title={c.default ?? ""}>
                    {c.default ?? <span className="text-muted">—</span>}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        {(t.uniques.length > 0 || t.foreign_keys.length > 0) && (
          <ul className="space-y-1 border-t border-border px-3 py-2 text-sm">
            {t.uniques.map((u) => (
              <li key={u.join(",")}>
                <span className="text-muted">Unique:</span> <span className="font-mono text-xs">{u.join(", ")}</span>
              </li>
            ))}
            {t.foreign_keys.map((f) => (
              <li key={f.name}>
                <span className="text-muted">Foreign key {f.name}:</span>{" "}
                <span className="font-mono text-xs">
                  ({f.columns.join(", ")}) → {f.parent_table}({f.parent_columns.join(", ")})
                </span>
              </li>
            ))}
          </ul>
        )}
      </div>
    </details>
  );
}

/** The tables of one connection as Weftcheck reads them: searched and paged on the server, metadata only. */
export function SchemaExplorer({ id, engine }: { id: number; engine: string }) {
  const connectors = useConnectors();
  const info = engineInfo(connectors.data, engine);
  const [draft, setDraft] = useState("");
  const [q, setQ] = useState("");
  const [offset, setOffset] = useState(0);
  const s = useQuery({ queryKey: ["schema", id, q, offset], queryFn: () => get<Schema>(schemaPath(id, q, offset, PAGE)), retry: false, staleTime: 30_000 });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    setQ(draft.trim());
    setOffset(0);
  };
  const err = s.error as ApiError | null;
  return (
    <div className="space-y-4">
      {info?.mapping && (
        <p className="rounded-md border border-border bg-surface-2 px-3 py-2 text-sm">
          <span className="font-medium">How {info.display} is read as tables:</span> {info.mapping}
        </p>
      )}
      <form onSubmit={submit} className="flex flex-wrap items-end gap-2" role="search">
        <Field label="Find tables">{(fid) => <input id={fid} type="search" className="input" value={draft} onChange={(e) => setDraft(e.target.value)} placeholder="Part of a name" />}</Field>
        <button type="submit" className="btn btn-sm">
          <Search size={14} aria-hidden /> Search
        </button>
      </form>
      {s.isLoading ? (
        <Loading label="Reading the schema" />
      ) : err ? (
        <div role="alert" className="space-y-1">
          <ErrorNote error={err} />
          {err.status === 403 && <p className="text-sm text-muted">Reading a schema needs the operator role.</p>}
          {(err.code === "database_error" || err.code === "connection_failed") && (
            <p className="text-sm text-muted">
              If the database refused the read, the connection's user needs the read privileges listed for {info?.display ?? engine} on its Ecosystem page: {info?.privileges.source}
            </p>
          )}
        </div>
      ) : !s.data ? null : s.data.tables.length === 0 ? (
        <Empty title={q ? `No table matches "${q}"` : "No tables"} />
      ) : (
        <>
          <div className="flex flex-wrap items-center justify-between gap-2 text-sm">
            <span aria-live="polite">
              {pageLabel(s.data)}
              {s.isFetching && <Loader2 size={13} className="ml-2 inline animate-spin" aria-label="Refreshing" />}
            </span>
            <span className="flex gap-2">
              <button type="button" className="btn btn-sm" onClick={() => setOffset(Math.max(0, offset - PAGE))} disabled={offset === 0}>
                <ChevronLeft size={14} aria-hidden /> Previous
              </button>
              <button type="button" className="btn btn-sm" onClick={() => setOffset(offset + PAGE)} disabled={offset + s.data.tables.length >= s.data.matched}>
                Next <ChevronRight size={14} aria-hidden />
              </button>
            </span>
          </div>
          <div className="space-y-3">
            {s.data.tables.map((t) => (
              <TableView key={t.name} t={t} />
            ))}
          </div>
        </>
      )}
    </div>
  );
}
