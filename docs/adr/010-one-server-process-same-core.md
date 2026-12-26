# ADR-010: One server process on the same core; state in SQLite; sealed credentials

- Status: accepted (2026-12-26)

**Context.** 2.0 adds a dashboard with accounts, stored connections, jobs and schedules. The brief rules out a
second transformation engine and needless distributed services, and the CLI must keep working.

**Decision.**
1. **`weftcheck-server` is a separate binary.** It runs one process: axum on tokio, with the synchronous core and
   drivers on blocking worker threads. It calls the same functions as the CLI:
   - `spec::parse`;
   - `plan::compile`, `run::run`, `verify::verify`, `run::abandon`;
   - `weftcheck_connectors`;
   - `weftcheck_core::json`, for the plan, schema and history documents.

   Previews call `TargetPlan::transform`. The browser never evaluates mappings.
2. **A server migration is a mapping body plus two connection references.** The full spec is the body followed by
   generated `[source]` and `[destination]` sections. The generator is the TOML serializer, so no value can inject
   a key. Passwords are attached after parsing through `Endpoint.password`, so spec text, ledger and plan never
   contain them. This is the same property the CLI gets from `password_env`.
3. **State lives in one SQLite database** in the data directory, in WAL mode. It holds users, sessions,
   connections, migrations, jobs, job events, schedules and the audit log. Migrated rows are never stored there.
4. **Credentials are sealed.**
   - Connection passwords: XChaCha20-Poly1305 under a 256-bit key file or environment variable, with the row id
     as associated data.
   - Account passwords: Argon2id.
   - Session tokens: stored as BLAKE3 hashes.
5. **Authentication is checked on the server for every request.** The cookie session is HttpOnly and
   SameSite=Strict; unsafe methods also need a CSRF token header. Roles are viewer < operator < admin.
6. **Safe exposure is enforced at start.**
   - Plain HTTP is served only on loopback.
   - Remote access needs either TLS here (rustls) or a declared HTTPS reverse proxy.
   - The Host header is checked against an allow-list.
7. **Jobs are rows.** A worker claims queued rows; the engine's events are persisted as they occur, and they are
   the only progress shown. The enqueue transaction allows one active job per migration. The destination's
   migration lock still guards against every other writer.

**Consequences.**
- Single binary plus static files: the server runs on a laptop, a VM or in a container, with no broker or external
  database.
- State queries run on one shared connection. Fine at dashboard scale; a pool is the upgrade path (a `shortcut:`
  comment marks it).
- Progress arrives on the SSE stream within about a second, because the server polls the events table.
- No mid-run cancellation. A run is resumable, so stopping the server is the cancel: the job is marked
  `interrupted` and the next run resumes.

**Revisit when** there are many concurrent users or many simultaneous jobs; when a horizontally scaled deployment
is needed, which would mean shared state outside SQLite; or when single sign-on (OIDC) is required.
