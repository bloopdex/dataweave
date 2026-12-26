# HTTP API v1

The dashboard's only backend. Every path below starts with `/api/v1`. Request and response bodies are JSON
unless a row says otherwise.

## Conventions

- **Authentication.** Sign in with `POST /auth/login`. The response sets the `weftcheck_session` cookie (HttpOnly,
  SameSite=Strict) and returns a `csrf_token`. Each request is checked against the server's session store: nothing
  the client holds is trusted.
- **CSRF.** Every `POST`, `PUT`, `PATCH` and `DELETE` must send `X-CSRF-Token: <csrf_token>`.
- **Roles.** Each path's minimum role is in the tables below. A lower role gets 403 `forbidden`.
- **Errors** are `{"error": {"code": "...", "message": "...", "details": {...}?}}`:

  | Status | Code | Meaning |
  |---|---|---|
  | 400 | `bad_request` | Malformed input |
  | 401 | `unauthorized`, `session_expired`, `invalid_credentials` | Not signed in, or the session or credentials are not valid |
  | 403 | `forbidden`, `password_change_required` | Not allowed, or the user must change their password first |
  | 404 | `not_found` | No such item |
  | 409 | `conflict`, `precondition_failed`, `ledger_error` | State does not allow it |
  | 421 | `unknown_host` | The Host header is not accepted |
  | 422 | `spec_invalid`, `row_error` | `details.diagnostics` has code, message, line, column, hint |
  | 428 | `confirmation_required` | Send `"confirm": "<name>"` |
  | 429 | `rate_limited` | Too many requests |
  | 502 | `connection_failed`, `database_error` | A database could not be reached or refused a statement |

- **Confirmation.** Destructive or writing actions need `"confirm"` set to the item's exact name (or the run id).
  Without it they return 428.
- **Pagination.** Lists that can grow take `?limit=` (1–200, default 50) and `?cursor=`. They return
  `{"items": [...], "next_cursor": n | null}`, newest first.
- **Times** are RFC 3339 UTC strings.

## Endpoints

### Setup and session

| Method and path | Role | Purpose |
|---|---|---|
| `GET /setup` | none | `{"needed": bool}` |
| `POST /setup` | none | `{token, username, password}`: create the first administrator, signed in |
| `POST /auth/login` | none | `{username, password}`: `{user, csrf_token}` and the cookie |
| `POST /auth/logout` | any | End this session |
| `GET /auth/me` | any | `{user, csrf_token}` |
| `POST /auth/password` | any | `{current_password, new_password}`; ends the user's other sessions |

### Users

| Method and path | Role | Purpose |
|---|---|---|
| `GET /users` | admin | Users, with locked and active-session counts |
| `POST /users` | admin | `{username, role, password}`; the user must change the password at first sign-in |
| `PATCH /users/{id}` | admin | `{role?, disabled?, unlock?}`; a role change or disabling ends the user's sessions |
| `POST /users/{id}/password` | admin | `{password}`: reset (must change at next sign-in) |

### Connections

| Method and path | Role | Purpose |
|---|---|---|
| `GET /connections` | viewer | Connections, never with passwords (`has_password` only) |
| `POST /connections` | operator | `{name, engine, url? \| path?, schema?, ledger_schema?, tls?, password?}` |
| `GET /connections/{id}` | viewer | One connection |
| `PUT /connections/{id}` | operator | Same body; `password` absent keeps it, `clear_password: true` removes it |
| `DELETE /connections/{id}` | operator | `{confirm: name}`; refused while a migration uses it |
| `POST /connections/{id}/test` | operator | `{role: "source" \| "destination"}`: `{ok, tables, elapsed_ms, error?}` |
| `GET /connections/{id}/schema?q=&offset=&limit=` | operator | The schema as Weftcheck models it, read through a read-only session: names, types, keys, uniques, foreign keys and defaults, never values. Tables whose name contains `q` (case-insensitive), `limit` 1–200 (default 50) from `offset`, with `engine`, `total` and `matched` counts |

### Migrations

| Method and path | Role | Purpose |
|---|---|---|
| `GET /migrations` | viewer | Migrations with last job status, plus a starter `template` |
| `POST /migrations` | operator | `{name, source_id, destination_id, body}`; the pair must be in the matrix |
| `GET /migrations/{id}` | viewer | One migration, with `body` and `path_supported` |
| `PUT /migrations/{id}` | operator | Same body; refused while a job is active |
| `DELETE /migrations/{id}` | operator | `{confirm: name}`; job history is kept, schedules are removed |
| `POST /migrations/{id}/validate` | viewer | `{body?}`: parse only, no connection; `{valid, diagnostics}` |
| `POST /migrations/{id}/plan` | operator | `{body?}`: the dry run, which compiles against both live schemas and writes nothing |
| `POST /migrations/{id}/preview` | operator | `{body?, target?, limit?≤20}`: transformed sample rows, sensitive columns masked |
| `GET /migrations/{id}/export` | viewer | The body as a TOML template, without connections or credentials |
| `GET /migrations/{id}/history` | viewer | Runs recorded in the destination's ledger |
| `POST /migrations/{id}/runs/{run_id}/abandon` | operator | `{confirm: run_id}`: give up an incomplete run; written rows remain |
| `POST /migrations/{id}/jobs` | operator | `{kind: "run" \| "verify", confirm?}`; a run needs `confirm: name`. Returns 202 `{job_id}`, or 409 if a job is active |

### Jobs

| Method and path | Role | Purpose |
|---|---|---|
| `GET /jobs` | viewer | `?migration_id&status&kind`, paginated |
| `GET /jobs/{id}` | viewer | One job, with `summary` and `progress` (per-target totals of committed batches) |
| `GET /jobs/{id}/events` | viewer | `?after=seq&limit=`: the job's events in order |
| `GET /jobs/{id}/stream` | viewer | Server-sent events: `events` (arrays of events, `id` = last seq), then `end` |
| `GET /jobs/{id}/report?format=json\|csv\|html` | viewer | The verification report as an attachment |
| `GET /events` | viewer | Recent events of all jobs, `?level=`, paginated |

### Schedules

| Method and path | Role | Purpose |
|---|---|---|
| `GET /schedules` | viewer | Schedules, with last outcome and next time |
| `POST /schedules` | operator | `{migration_id, kind, interval_minutes 5–44640, start_in_minutes?, confirm?}`; a `run` schedule needs `confirm: name` |
| `PATCH /schedules/{id}` | operator | `{enabled?, interval_minutes?}` |
| `DELETE /schedules/{id}` | operator | Remove |

### System

| Method and path | Role | Purpose |
|---|---|---|
| `GET /overview` | viewer | Counts, 30-day job outcomes, rows written, 14-day daily series, recent jobs, next schedule |
| `GET /system` | viewer | Version, uptime, job slots, state database size |
| `GET /connectors` | none | Engines with their declared capabilities, the evaluated candidates and the tested matrix (same as `weftcheck connectors --json`, format `weftcheck.connectors/v1`) |
| `GET /connectors/{source}/{destination}` | none | What a path keeps and loses: status or refusal (E003), evidence, notes, guarantees (`kept`, `limited`, `lost`), configuration, privileges, limitations and tested alternatives. Same as `weftcheck connectors SOURCE DEST --json`, format `weftcheck.advice/v1`; 404 for an unknown engine |
| `POST /advisor/check` | operator | `{source_id, destination_id}`: reads both saved connections through read-only sessions, drafts a same-name mapping, and compiles it. Returns `advice`, `draft` (`body`, `matched`, unmatched tables, `skipped_columns`), and `plan` or `diagnostics`. Writes nothing to either database |
| `GET /functions` | none | The expression functions (`all`) and those taking one argument (`one_argument`), from the core |
| `POST /mapping/target` | operator | `{body, table, from, columns: [{name, column?, function?, expression?}], ignore?}`: writes one `[[target]]` block (names quoted as the spec requires) and puts it in place of that table's block, or after the others. Returns `{body, block}`. Text only: nothing connects and nothing is saved |
| `GET /audit` | admin | The audit log, paginated |
| `GET /settings` | admin | Effective settings and transport; HTTPS is reported only as far as the server knows it |
| `GET /backup` | admin | Connections without passwords, migrations and schedules |

Outside `/api/v1`: `GET /healthz` (liveness) and `GET /readyz` (state database answers). Neither needs
authentication, and neither checks the Host header.
