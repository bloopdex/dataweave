import { useState, type FormEvent } from "react";
import { Link, useNavigate, useParams, useSearchParams } from "react-router";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CheckCircle2, Database, KeyRound, Loader2, Pencil, Plug, Plus, Trash2, XCircle } from "lucide-react";
import { ApiError, del, get, post, put, type Connection, type Engine } from "../lib/api";
import { useAuth } from "../lib/auth";
import { Card, ConfirmDialog, Empty, EngineLabel, ErrorNote, Field, Loading, Modal, PageHeader, Time } from "../components/ui";

const ENGINES: { value: Engine; label: string; example: string }[] = [
  { value: "postgres", label: "PostgreSQL", example: "postgres://reader@db.internal:5432/shop" },
  { value: "mysql", label: "MySQL", example: "mysql://reader@db.internal:3306/shop" },
  { value: "mariadb", label: "MariaDB", example: "mariadb://reader@db.internal:3306/shop" },
  { value: "sqlite", label: "SQLite", example: "shop.db" },
];

interface Form {
  name: string;
  engine: Engine;
  url: string;
  path: string;
  schema: string;
  ledger_schema: string;
  tls: "" | "disable" | "require" | "verify-full";
  password: string;
  clear_password: boolean;
}

const blank: Form = { name: "", engine: "postgres", url: "", path: "", schema: "", ledger_schema: "", tls: "", password: "", clear_password: false };

function toForm(c: Connection): Form {
  return {
    name: c.name,
    engine: c.engine,
    url: c.url ?? "",
    path: c.path ?? "",
    schema: c.schema ?? "",
    ledger_schema: c.ledger_schema ?? "",
    tls: c.tls ?? "",
    password: "",
    clear_password: false,
  };
}

function ConnectionForm({ open, editing, onClose }: { open: boolean; editing: Connection | null; onClose: (saved?: Connection) => void }) {
  const qc = useQueryClient();
  const [f, setF] = useState<Form>(blank);
  // Each opening starts from the edited connection (or blank): reset during render, not in an effect.
  const [shown, setShown] = useState<{ open: boolean; editing: Connection | null }>({ open, editing });
  if (shown.open !== open || shown.editing !== editing) {
    setShown({ open, editing });
    if (open) setF(editing ? toForm(editing) : blank);
  }
  const sqlite = f.engine === "sqlite";
  const set = <K extends keyof Form>(k: K, v: Form[K]) => setF((x) => ({ ...x, [k]: v }));
  const save = useMutation({
    mutationFn: () => {
      const body = {
        name: f.name.trim(),
        engine: f.engine,
        url: sqlite ? null : f.url.trim() || null,
        path: sqlite ? f.path.trim() || null : null,
        schema: sqlite ? null : f.schema.trim() || null,
        ledger_schema: sqlite || f.engine !== "postgres" ? null : f.ledger_schema.trim() || null,
        tls: sqlite ? null : f.tls || null,
        password: !sqlite && f.password ? f.password : null,
        clear_password: f.clear_password,
      };
      return editing ? put<Connection>(`/connections/${editing.id}`, body) : post<Connection>("/connections", body);
    },
    onSuccess: async (c) => {
      await qc.invalidateQueries({ queryKey: ["connections"] });
      onClose(c);
    },
  });
  const ex = ENGINES.find((e) => e.value === f.engine)!;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    save.mutate();
  };

  return (
    <Modal
      open={open}
      title={editing ? `Edit ${editing.name}` : "New connection"}
      onClose={() => onClose()}
      footer={
        <>
          <button type="button" className="btn" onClick={() => onClose()}>
            Cancel
          </button>
          <button type="submit" form="conn-form" className="btn btn-primary" disabled={save.isPending || !f.name.trim()}>
            {save.isPending && <Loader2 size={15} className="animate-spin" aria-hidden />}
            {editing ? "Save changes" : "Create connection"}
          </button>
        </>
      }
    >
      <form id="conn-form" onSubmit={submit} className="grid gap-4 sm:grid-cols-2">
        <div className="sm:col-span-2">
          <Field label="Name">{(id) => <input id={id} className="input" value={f.name} onChange={(e) => set("name", e.target.value)} required maxLength={64} />}</Field>
        </div>
        <div className="sm:col-span-2">
          <Field label="Engine">
            {(id) => (
              <select id={id} className="input" value={f.engine} onChange={(e) => set("engine", e.target.value as Engine)}>
                {ENGINES.map((e) => (
                  <option key={e.value} value={e.value}>
                    {e.label}
                  </option>
                ))}
              </select>
            )}
          </Field>
        </div>
        {sqlite ? (
          <div className="sm:col-span-2">
            <Field label="Database file" hint="A file name inside the server's data/sqlite directory, ending in .db, .sqlite or .sqlite3.">
              {(id, d) => <input id={id} aria-describedby={d} className="input font-mono" value={f.path} onChange={(e) => set("path", e.target.value)} placeholder={ex.example} required />}
            </Field>
          </div>
        ) : (
          <>
            <div className="sm:col-span-2">
              <Field label="URL" hint="user@host[:port]/database — without a password.">
                {(id, d) => <input id={id} aria-describedby={d} className="input font-mono" value={f.url} onChange={(e) => set("url", e.target.value)} placeholder={ex.example} required spellCheck={false} />}
              </Field>
            </div>
            <Field label="Password" hint={editing?.has_password ? "Stored and encrypted. Leave empty to keep it." : "Encrypted at rest; never shown again."}>
              {(id, d) => (
                <input
                  id={id}
                  aria-describedby={d}
                  className="input"
                  type="password"
                  value={f.password}
                  onChange={(e) => set("password", e.target.value)}
                  autoComplete="new-password"
                  disabled={f.clear_password}
                />
              )}
            </Field>
            <Field label="TLS" hint="Default: verify-full, or disable on loopback.">
              {(id, d) => (
                <select id={id} aria-describedby={d} className="input" value={f.tls} onChange={(e) => set("tls", e.target.value as Form["tls"])}>
                  <option value="">Default</option>
                  <option value="verify-full">verify-full (certificate and host name)</option>
                  <option value="require">require (encrypted, not authenticated)</option>
                  <option value="disable">disable (plain text)</option>
                </select>
              )}
            </Field>
            <Field label="Schema" hint={f.engine === "postgres" ? "Default: public." : "Default: the URL's database."}>
              {(id, d) => <input id={id} aria-describedby={d} className="input" value={f.schema} onChange={(e) => set("schema", e.target.value)} />}
            </Field>
            {f.engine === "postgres" && (
              <Field label="Ledger schema" hint="Destination only. Default: weftcheck.">
                {(id, d) => <input id={id} aria-describedby={d} className="input" value={f.ledger_schema} onChange={(e) => set("ledger_schema", e.target.value)} />}
              </Field>
            )}
            {editing?.has_password && (
              <label className="flex items-center gap-2 text-sm sm:col-span-2">
                <input type="checkbox" checked={f.clear_password} onChange={(e) => set("clear_password", e.target.checked)} />
                Remove the stored password
              </label>
            )}
          </>
        )}
        <div className="sm:col-span-2">
          <ErrorNote error={save.error} />
        </div>
      </form>
    </Modal>
  );
}

function TestButton({ c }: { c: Connection }) {
  const [role, setRole] = useState<"source" | "destination">("source");
  const t = useMutation({ mutationFn: () => post<{ ok: boolean; tables?: number; elapsed_ms: number; error?: { message: string } }>(`/connections/${c.id}/test`, { role }) });
  return (
    <div className="flex flex-wrap items-center gap-2">
      <label className="sr-only" htmlFor={`role-${c.id}`}>
        Test as
      </label>
      <select id={`role-${c.id}`} className="input w-auto" value={role} onChange={(e) => setRole(e.target.value as typeof role)}>
        <option value="source">as source (read-only)</option>
        <option value="destination">as destination</option>
      </select>
      <button type="button" className="btn" onClick={() => t.mutate()} disabled={t.isPending}>
        {t.isPending ? <Loader2 size={15} className="animate-spin" aria-hidden /> : <Plug size={15} aria-hidden />}
        Test connection
      </button>
      <div aria-live="polite" className="text-sm">
        {t.data?.ok && (
          <span className="inline-flex items-center gap-1 text-ok">
            <CheckCircle2 size={15} aria-hidden /> Connected: {t.data.tables} tables, {t.data.elapsed_ms} ms
          </span>
        )}
        {t.data && !t.data.ok && (
          <span className="inline-flex items-center gap-1 text-bad">
            <XCircle size={15} aria-hidden /> {t.data.error?.message}
          </span>
        )}
        {t.error && <span className="text-bad">{(t.error as ApiError).message}</span>}
      </div>
    </div>
  );
}

export function Connections() {
  const { can } = useAuth();
  const [params, setParams] = useSearchParams();
  const q = useQuery({ queryKey: ["connections"], queryFn: () => get<{ items: Connection[] }>("/connections") });
  const [editing, setEditing] = useState<Connection | null>(null);
  const [formOpen, setFormOpen] = useState(params.get("new") === "1");
  const nav = useNavigate();

  const open = (c: Connection | null) => {
    setEditing(c);
    setFormOpen(true);
  };

  return (
    <>
      <PageHeader
        title="Connections"
        description="Databases Weftcheck reads from and writes to. Passwords are encrypted on the server and never sent back."
        actions={
          can("operator") && (
            <button type="button" className="btn btn-primary" onClick={() => open(null)}>
              <Plus size={16} aria-hidden /> New connection
            </button>
          )
        }
      />
      <ErrorNote error={q.error} />
      <Card>
        {q.isLoading ? (
          <Loading />
        ) : !q.data?.items.length ? (
          <Empty icon={<Database size={28} />} title="No connections">
            Add the source and destination databases of a migration.
          </Empty>
        ) : (
          <div tabIndex={0} role="region" aria-label="Scrollable table" className="overflow-x-auto">
            <table className="table">
              <thead>
                <tr>
                  <th scope="col">Name</th>
                  <th scope="col">Engine</th>
                  <th scope="col">Location</th>
                  <th scope="col">TLS</th>
                  <th scope="col">Password</th>
                  <th scope="col">Used by</th>
                  <th scope="col">
                    <span className="sr-only">Actions</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {q.data.items.map((c) => (
                  <tr key={c.id}>
                    <td>
                      <Link to={`/connections/${c.id}`} className="link font-medium">
                        {c.name}
                      </Link>
                    </td>
                    <td>
                      <EngineLabel engine={c.engine} />
                    </td>
                    <td className="max-w-xs truncate font-mono text-xs" title={c.url ?? c.path ?? ""}>
                      {c.url ?? c.path}
                    </td>
                    <td className="text-sm">{c.engine === "sqlite" ? "—" : (c.tls ?? "default")}</td>
                    <td>{c.has_password ? <span className="badge bg-surface-2"><KeyRound size={12} aria-hidden /> stored</span> : <span className="text-sm text-muted">none</span>}</td>
                    <td className="tabular-nums">{c.used_by_migrations} migration{c.used_by_migrations === 1 ? "" : "s"}</td>
                    <td className="text-right">
                      {can("operator") && (
                        <button type="button" className="btn btn-ghost btn-sm" onClick={() => open(c)} aria-label={`Edit ${c.name}`}>
                          <Pencil size={15} aria-hidden />
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Card>
      <ConnectionForm
        open={formOpen}
        editing={editing}
        onClose={(saved) => {
          setFormOpen(false);
          if (params.get("new")) setParams({});
          if (saved && !editing) nav(`/connections/${saved.id}`);
        }}
      />
    </>
  );
}

interface Schema {
  namespace: string;
  tables: { name: string; primary_key: string[]; estimated_rows: number | null; columns: { name: string; type: string; native: string; nullable: boolean }[]; foreign_keys: { name: string; columns: string[]; parent_table: string }[] }[];
}

export function ConnectionDetail() {
  const { id } = useParams();
  const { can } = useAuth();
  const nav = useNavigate();
  const qc = useQueryClient();
  const q = useQuery({ queryKey: ["connections", id], queryFn: () => get<Connection>(`/connections/${id}`) });
  const [showSchema, setShowSchema] = useState(false);
  const schema = useQuery({ queryKey: ["schema", id], queryFn: () => get<Schema>(`/connections/${id}/schema`), enabled: showSchema && can("operator"), retry: false });
  const [editOpen, setEditOpen] = useState(false);
  const [delOpen, setDelOpen] = useState(false);
  const remove = useMutation({
    mutationFn: () => del(`/connections/${id}`, { confirm: q.data?.name }),
    onSuccess: async () => {
      await qc.invalidateQueries({ queryKey: ["connections"] });
      nav("/connections");
    },
  });
  const c = q.data;
  if (q.error) return <ErrorNote error={q.error} />;
  if (!c) return <Loading />;

  return (
    <>
      <PageHeader
        title={c.name}
        description={
          <>
            <EngineLabel engine={c.engine} /> · <span className="font-mono">{c.url ?? c.path}</span>
          </>
        }
        actions={
          can("operator") && (
            <>
              <button type="button" className="btn" onClick={() => setEditOpen(true)}>
                <Pencil size={15} aria-hidden /> Edit
              </button>
              <button type="button" className="btn" onClick={() => setDelOpen(true)} disabled={c.used_by_migrations > 0} title={c.used_by_migrations > 0 ? "Migrations use this connection" : undefined}>
                <Trash2 size={15} aria-hidden /> Delete
              </button>
            </>
          )
        }
      />
      <div className="grid gap-6 lg:grid-cols-3">
        <Card title="Details" className="lg:col-span-1">
          <dl className="space-y-2 text-sm">
            {[
              ["Engine", <EngineLabel key="e" engine={c.engine} />],
              ["Schema", c.schema ?? "default"],
              ...(c.engine === "postgres" ? [["Ledger schema", c.ledger_schema ?? "weftcheck"]] : []),
              ["TLS", c.engine === "sqlite" ? "not applicable" : (c.tls ?? "default")],
              ["Password", c.has_password ? "stored, encrypted" : "none"],
              ["Used by", `${c.used_by_migrations} migration(s)`],
              ["Updated", <Time key="t" at={c.updated_at} />],
            ].map(([k, v]) => (
              <div key={String(k)} className="flex justify-between gap-4">
                <dt className="text-muted">{k}</dt>
                <dd className="text-right">{v}</dd>
              </div>
            ))}
          </dl>
        </Card>
        <div className="space-y-6 lg:col-span-2">
          {can("operator") && (
            <Card title="Test">
              <TestButton c={c} />
            </Card>
          )}
          <Card
            title="Schema"
            actions={
              can("operator") && (
                <button type="button" className="btn btn-sm" onClick={() => (showSchema ? schema.refetch() : setShowSchema(true))} disabled={schema.isFetching}>
                  {schema.isFetching && <Loader2 size={14} className="animate-spin" aria-hidden />}
                  {showSchema ? "Refresh" : "Read schema"}
                </button>
              )
            }
          >
            {!can("operator") ? (
              <p className="text-sm text-muted">Reading a schema connects to the database; it needs the operator role.</p>
            ) : !showSchema ? (
              <p className="text-sm text-muted">Reads the tables and columns through a read-only session, as Weftcheck models them.</p>
            ) : schema.error ? (
              <ErrorNote error={schema.error} />
            ) : !schema.data ? (
              <Loading />
            ) : schema.data.tables.length === 0 ? (
              <Empty title="No tables" />
            ) : (
              <div className="space-y-4">
                {schema.data.tables.map((t) => (
                  <details key={t.name} className="rounded-lg border border-border">
                    <summary className="cursor-pointer px-3 py-2 font-medium">
                      {t.name} <span className="text-sm font-normal text-muted">· {t.columns.length} columns · key {t.primary_key.join(", ") || "none"}{t.estimated_rows !== null ? ` · ~${t.estimated_rows.toLocaleString()} rows` : ""}</span>
                    </summary>
                    <div tabIndex={0} role="region" aria-label="Scrollable table" className="overflow-x-auto border-t border-border">
                      <table className="table">
                        <thead>
                          <tr>
                            <th scope="col">Column</th>
                            <th scope="col">Weftcheck type</th>
                            <th scope="col">Native type</th>
                            <th scope="col">Nullable</th>
                          </tr>
                        </thead>
                        <tbody>
                          {t.columns.map((col) => (
                            <tr key={col.name}>
                              <td className="font-mono text-xs">{col.name}</td>
                              <td className="font-mono text-xs">{col.type}</td>
                              <td className="font-mono text-xs text-muted">{col.native}</td>
                              <td>{col.nullable ? "yes" : "no"}</td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  </details>
                ))}
              </div>
            )}
          </Card>
        </div>
      </div>
      <ConnectionForm open={editOpen} editing={c} onClose={() => setEditOpen(false)} />
      <ConfirmDialog
        open={delOpen}
        title={`Delete ${c.name}?`}
        confirmText={c.name}
        actionLabel="Delete connection"
        danger
        busy={remove.isPending}
        error={remove.error}
        onConfirm={() => remove.mutate()}
        onClose={() => setDelOpen(false)}
      >
        <p>The connection and its stored password are removed from Weftcheck. No database is changed.</p>
      </ConfirmDialog>
    </>
  );
}
