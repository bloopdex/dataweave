// The only way the dashboard talks to the server: /api/v1 with the session cookie and the CSRF header.
// Nothing here evaluates mappings or computes metrics; every number shown comes from a response.

export type Role = "viewer" | "operator" | "admin";

export interface User {
  id: number;
  username: string;
  role: Role;
  must_change_password: boolean;
  password_changed_at: string;
}

export interface Me {
  user: User;
  csrf_token: string;
}

export interface Diagnostic {
  severity: "error" | "warning";
  code: string;
  message: string;
  hint: string | null;
  line: number | null;
  column: number | null;
}

export class ApiError extends Error {
  status: number;
  code: string;
  details: Record<string, unknown> | undefined;
  constructor(status: number, code: string, message: string, details?: Record<string, unknown>) {
    super(message);
    this.status = status;
    this.code = code;
    this.details = details;
  }
  get diagnostics(): Diagnostic[] {
    return (this.details?.diagnostics as Diagnostic[] | undefined) ?? [];
  }
}

let csrf: string | null = null;
export function setCsrf(token: string | null) {
  csrf = token;
}

type Listener = (e: ApiError) => void;
const authListeners = new Set<Listener>();
/** Called when the server says the session is gone or a password change is required. */
export function onAuthProblem(l: Listener) {
  authListeners.add(l);
  return () => {
    authListeners.delete(l);
  };
}

export async function api<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = { Accept: "application/json" };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  if (method !== "GET" && csrf) headers["X-CSRF-Token"] = csrf;
  let res: Response;
  try {
    res = await fetch(`/api/v1${path}`, {
      method,
      headers,
      credentials: "same-origin",
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(0, "network", "The server cannot be reached. Check that weftcheck-server is running.");
  }
  if (res.status === 204) return undefined as T;
  const text = await res.text();
  let data: unknown = undefined;
  try {
    data = text ? JSON.parse(text) : undefined;
  } catch {
    /* non-JSON bodies are handled below */
  }
  if (!res.ok) {
    const err = (data as { error?: { code: string; message: string; details?: Record<string, unknown> } })?.error;
    const e = new ApiError(res.status, err?.code ?? "http_" + res.status, err?.message ?? (text || res.statusText), err?.details);
    if ((res.status === 401 && path !== "/auth/login") || e.code === "password_change_required") {
      authListeners.forEach((l) => l(e));
    }
    throw e;
  }
  return data as T;
}

export const get = <T>(path: string) => api<T>("GET", path);
export const post = <T>(path: string, body: unknown = {}) => api<T>("POST", path, body);
export const put = <T>(path: string, body: unknown) => api<T>("PUT", path, body);
export const patch = <T>(path: string, body: unknown) => api<T>("PATCH", path, body);
export const del = <T>(path: string, body: unknown = {}) => api<T>("DELETE", path, body);

// ------------------------------------------------------------------------------------------------- resources

/** An engine's spec name; the list of engines and what each supports come from GET /connectors. */
export type Engine = string;

export type Support = "supported" | "supported with limitations" | "planned" | "evaluated, deferred" | "needs research" | "unsupported";

export interface EngineInfo {
  name: string;
  display: string;
  family: string;
  connector: string;
  connector_version: string;
  tested_versions: string;
  source: Support;
  destination: Support;
  addressing:
    | { kind: "file" }
    | { kind: "server"; url: string; schemes: string[]; default_port: number; default_schema: string; ledger: "own_schema" | "destination_schema" };
  auth: string[];
  capabilities: Record<string, boolean | string>;
  privileges: { source: string; destination: string };
  mapping: string | null;
  limitations: string[];
}

export interface PathInfo {
  source: string;
  destination: string;
  status: Support;
  evidence: string;
  notes: string[];
}

export interface Connectors {
  format: string;
  version: string;
  sources: string[];
  destinations: string[];
  engines: EngineInfo[];
  candidates: { name: string; display: string; family: string; status: Support; reason: string }[];
  paths: PathInfo[];
}

export interface Connection {
  id: number;
  name: string;
  engine: Engine;
  url: string | null;
  path: string | null;
  schema: string | null;
  ledger_schema: string | null;
  tls: "disable" | "require" | "verify-full" | null;
  /** Key-value engines: keyspace name → key prefix. */
  keyspaces: Record<string, string> | null;
  has_password: boolean;
  created_at: string;
  updated_at: string;
  used_by_migrations: number;
}

export interface Ref {
  id: number;
  name: string;
  engine: Engine;
}

export type JobStatus = "queued" | "running" | "succeeded" | "verification_failed" | "failed" | "interrupted";

export interface Migration {
  id: number;
  name: string;
  source: Ref;
  destination: Ref;
  created_at: string;
  updated_at: string;
  last_job_status: JobStatus | null;
  last_job_finished_at: string | null;
  active_schedules: number;
  body?: string;
  path_supported?: boolean;
}

export interface Job {
  id: number;
  migration_id: number | null;
  migration_name: string;
  kind: "run" | "verify";
  status: JobStatus;
  requested_by: string;
  schedule_id: number | null;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  duration_s: number | null;
  run_id: string | null;
  rows_written: number | null;
  error: string | null;
  verification: string | null;
  has_report: boolean;
  summary?: RunSummary | null;
  progress?: Progress[];
}

export interface RunSummary {
  run_id: string;
  resumed: boolean;
  copy_duration_ms: number;
  targets: { name: string; read: number; written: number; filtered: number; rejected: number; batches: number }[];
}

export interface Progress {
  target: string | null;
  rows_read: number | null;
  rows_written: number | null;
  rows_rejected: number | null;
  batches: number;
}

export interface JobEvent {
  seq: number;
  at: string;
  level: "info" | "warn" | "error";
  name: string;
  fields: Record<string, unknown>;
}

export interface Page<T> {
  items: T[];
  next_cursor: number | null;
}

export interface Schedule {
  id: number;
  migration_id: number;
  migration_name: string;
  kind: "run" | "verify";
  interval_minutes: number;
  enabled: boolean;
  next_run_at: string;
  last_job_id: number | null;
  last_outcome: string | null;
  created_by: string;
  created_at: string;
}

export interface Overview {
  connections: number;
  migrations: number;
  schedules_enabled: number;
  jobs_active: number;
  last_30_days: {
    jobs_by_status: Partial<Record<JobStatus, number>>;
    rows_written: number;
    verifications_passed: number;
    verifications_not_passed: number;
  };
  daily: { date: string; succeeded: number; failed: number; total: number }[];
  recent_jobs: Job[];
  next_schedule: { migration_name: string; at: string; kind: string } | null;
}

export interface Discrepancy {
  key: unknown;
  source_key?: unknown;
  columns?: string[];
  copies?: number;
}

export interface VerificationReport {
  format: string;
  outcome: string;
  method: string;
  run_id: string;
  spec_hash: string;
  plan_hash: string;
  tool_version: string;
  targets: {
    name: string;
    source: string;
    status: string;
    reason: string;
    expected_rows: number;
    actual_rows: number;
    discrepancies: { missing: Discrepancy[]; extra: Discrepancy[]; duplicate: Discrepancy[]; changed: Discrepancy[] };
    discrepancies_truncated?: boolean;
    uncomputable_rows?: { source_key: unknown; reason: string }[];
  }[];
  relationships: { name: string; status: string; dangling: number }[];
  invariants: { name: string; status: string; expected: unknown; actual: unknown }[];
}

export interface Cell {
  text?: string;
  truncated?: boolean;
  masked?: boolean;
}

export interface Preview {
  target: string;
  targets: string[];
  source_columns: string[];
  destination_columns: string[];
  masking: string;
  rows: {
    source: Record<string, Cell | null>;
    result:
      | { outcome: "row"; values: Record<string, Cell | null> }
      | { outcome: "filtered" }
      | { outcome: "row_error"; reason: string };
  }[];
}

export interface PlanColumn {
  name: string;
  expression: string;
  expression_type: string;
  nullable: boolean;
  column_type: string;
  native: string;
  conversion: string;
}

export interface PlanDoc {
  plan: {
    hash: string;
    targets: {
      name: string;
      source: string;
      source_key: string[];
      destination_key: string[];
      filtered: boolean;
      columns: PlanColumn[];
      unassigned: { name: string; reason: string }[];
    }[];
    relationships: { name: string; child: string; parent: string }[];
    warnings: { code: string; message: string }[];
  };
  description: string;
  writes: boolean;
}

export interface LedgerRun {
  run_id: string;
  created_at: string;
  status: "completed" | "incomplete" | "abandoned";
  last_verification: string | null;
  same_spec: boolean;
  tool_version: string;
  targets: { name: string; batches: number; written: number; rejected: number }[];
}

/** GET /connectors/{source}/{destination}: what a path keeps and loses, from the engine descriptors and the matrix. */
export interface Advice {
  format: string;
  source: string;
  destination: string;
  status: Support | "refused";
  refusal: string | null;
  evidence: string | null;
  notes: string[];
  guarantees: { topic: string; level: "kept" | "limited" | "lost"; text: string }[];
  configuration: Record<"source" | "destination", { addressing: { kind: string; url: string; ledger?: string }; auth: string[]; privileges: string; mapping: string | null }>;
  limitations: { source: string[]; destination: string[] };
  alternatives: { destinations_from_source: string[]; sources_to_destination: string[] };
}

/** POST /advisor/check: a same-name draft of two saved connections, compiled by the planner (writes nothing). */
export interface AdvisorCheck {
  advice: Advice;
  draft: {
    body: string;
    matched: { table: string; from: string }[];
    unmatched_destination: string[];
    unmatched_source: string[];
    skipped_columns: string[];
  } | null;
  plan: PlanDoc["plan"] | null;
  diagnostics: Diagnostic[];
  message?: string;
}

export interface SchemaColumn {
  name: string;
  type: string;
  native: string;
  nullable: boolean;
  default: string | null;
  identity: boolean;
  generated: boolean;
}

export interface SchemaTable {
  name: string;
  primary_key: string[];
  uniques: string[][];
  estimated_rows: number | null;
  columns: SchemaColumn[];
  foreign_keys: { name: string; columns: string[]; parent_table: string; parent_columns: string[] }[];
}

/** GET /connections/{id}/schema?q=&offset=&limit=: one page of the tables matching `q` (metadata, never values). */
export interface Schema {
  engine: string;
  namespace: string;
  total: number;
  matched: number;
  offset: number;
  limit: number;
  tables: SchemaTable[];
}

export const schemaPath = (id: number | string, q = "", offset = 0, limit = 50) =>
  `/connections/${id}/schema?${new URLSearchParams({ q, offset: String(offset), limit: String(limit) })}`;
