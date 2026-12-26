# Security review: Weftcheck 2.0 (server, API, dashboard)

Scope: `weftcheck-server`, its API v1 and the dashboard, added in 2.0. The CLI and the connectors are covered by
[docs/security.md](../security.md). Method: a review of the code of each area below, done against the brief's
threat list.

Evidence is named by test. Test names are exact:
- in `crates/weftcheck-server/src/`, unless a path is given;
- `e2e` means `api/tests_e2e.rs::the_dashboard_api_end_to_end`, which runs against real SQLite and the real router;
- `browser` means `web/e2e/workflow.spec.ts`, Playwright against the real server binary.

Each finding has one of three outcomes:
- **Mitigated**: a control exists, and a test exercises it.
- **By design**: the risk is inherent to a feature and is bounded by a control.
- **Accepted, documented**: a residual risk is stated in [limitations](../limitations.md).

## SQL injection

- **State database.** Every query to the state database uses bound parameters (`rusqlite::params!`). No user value
  is formatted into SQL. Only constant column lists are interpolated (`JOB_COLS`, `USER_COLS`).
- **Migration databases.** Connection fields become a spec through the TOML serializer, never by string
  concatenation. A mapping body cannot declare endpoints, and a field cannot inject TOML keys.
  - Evidence: `specs::tests::bodies_cannot_name_endpoints_and_values_cannot_inject`.
- **Inside the engines.**
  - Values are bound parameters; identifiers are quoted.
  - Destination SQL passes the statement guard (ADR-008).
  - Invariant queries run read-only.
- **Outcome:** mitigated.

## Cross-site scripting

- **Dashboard.** React escapes all text. The dashboard has no `dangerouslySetInnerHTML`, `innerHTML` or `eval`
  (checked by grep).
- **Content-Security-Policy.** Every response, refusals included, carries this CSP:
  - `default-src 'self'; script-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'`;
  - the theme script is a file, not inline, so `script-src` needs no `'unsafe-inline'`.
- **HTML reports.** Reports are self-contained, and every value is escaped.
  - Evidence: `reports::tests::exports_escape_their_input`.
- **Other headers.** `X-Frame-Options: DENY` and `X-Content-Type-Options: nosniff` (e2e).
- **Outcome:** mitigated.
- **Residual:** `style-src 'unsafe-inline'` remains, for React style attributes. It allows no script.

## Cross-site request forgery

- **Cookie.** The session cookie is `HttpOnly; SameSite=Strict`, and `Secure` whenever HTTPS is in use.
- **Token.** Every unsafe method needs `X-CSRF-Token`, which must match the session's token (compared in
  constant time).
  - Evidence: e2e, "unsafe methods need the CSRF token".
- **Origin.** A foreign `Origin` header is refused with 403 before routing.
- **Outcome:** mitigated.

## Authentication bypass, brute force and session fixation

- **Enforcement.** The server enforces authentication on every route through the `Auth` extractor. The dashboard's
  own redirects are only for convenience.
  - Evidence: browser, "the server refuses the API call itself" (`GET /api/v1/users` returns 403 for a viewer).
  - Evidence: e2e, the viewer role checks.
- **Passwords.**
  - Hashed with Argon2id.
  - Policy: 12 to 256 characters, and not the username.
  - An unknown user is checked against a dummy hash, so response timing does not reveal which accounts exist.
  - Evidence: `crypto::tests::passwords_hash_and_verify`; e2e checks for the `$argon2id$` prefix.
- **Brute force.**
  - An account locks after 5 failures, for 15 minutes; the right password is refused while it is locked.
  - Sign-in is limited to 10 attempts per 5 minutes per IP.
  - All requests are limited to 1,200 per minute per IP.
  - Evidence: e2e, "locked after 5 failures, even with the right password", and 429.
- **Session fixation.** The server never accepts a session identifier chosen by the client.
  - Each sign-in creates a new 256-bit token; only its BLAKE3 hash is stored.
  - Changing the password ends the user's other sessions.
  - An admin's role change, disable or password reset ends all sessions of that user.
- **First password.** A password set by an administrator must be changed at first sign-in. The server blocks
  every other endpoint until it is (e2e, `password_change_required`; browser, viewer test).
- **Setup.** It is one-time, and needs a token printed on the server's console. A second setup returns 409 (e2e).
- **Outcome:** mitigated.

## Insecure direct object references

- Weftcheck 2.0 has one shared workspace. Connections, migrations, jobs and schedules belong to the installation,
  not to a user. Access is decided by role:
  - Viewer: read;
  - Operator: change and execute;
  - Admin: users, audit log, settings and backup.
- No endpoint takes a user identifier, except the admin-only user endpoints. A user changes only their own password,
  identified by the session.
- **Outcome:** by design. Per-user or per-team ownership is future work (feature-evaluation.md).

## Server-side request forgery

- An operator can make the server connect to any host and port named in a connection: the connection test, schema
  reading, plan, preview and run all do this. That is the feature: the server must reach the databases.
- **Bounds:**
  - only the operator role can do it;
  - only the PostgreSQL and MySQL wire protocols are spoken, never HTTP;
  - URLs with passwords or query parameters are refused;
  - every test, schema read, plan and preview is written to the audit log;
  - `GET` is never used to fetch a URL.
- **Outcome:** accepted, documented. A failed test reports reachability ("connection refused" versus a timeout), so
  an operator could probe internal hosts. Restrict the server's network egress to the database subnets.

## Credential exposure

- **At rest.** Connection passwords are sealed with XChaCha20-Poly1305 under a 256-bit key (`data_dir/secret.key`,
  mode 0600, or `WEFTCHECK_SECRET_KEY`). The ciphertext is bound to its row ID, so copying it to another row fails.
  - Evidence: `crypto::tests::sealed_values_are_bound_to_their_row`; e2e, "stored encrypted".
- **In responses.** Passwords are write-only: a connection says only `has_password`.
  - Evidence: e2e, the listing and the detail never contain the password.
- **In URLs.** A URL with an embedded password is refused (e2e).
- **In backups and templates.** Backups leave passwords out and say `had_password` (e2e). Exported templates contain
  the mapping body only, never connection fields.
- **In the frontend.** It never receives a password, and so never holds one.
- **Outcome:** mitigated.

## Unauthorized or accidental execution

- **Who.** Runs and verifications need the operator role.
- **Confirmation.** A run needs the migration's exact name in `confirm`; otherwise the server answers 428. This is
  enforced by the server, not only by the dialog.
- **Scheduled runs.** The same confirmation is needed when the schedule is created, and scheduled runs never
  overlap: a schedule that comes due while the previous job is active is skipped and recorded (e2e).
- **Destructive operations.** The engine cannot issue `UPDATE`, `DELETE`, `TRUNCATE`, `DROP` or `ALTER` on a
  destination (the statement guard). Abandoning a run deletes nothing.
- **Other deletions.** Deleting a connection or migration needs its typed name. A connection that a migration still
  uses cannot be deleted (e2e).
- **Outcome:** mitigated.

## Unsafe exports

- **CSV.** A cell that starts with `=`, `+`, `-`, `@`, tab or CR is prefixed with `'`.
  - Evidence: `reports::tests::exports_escape_their_input`, which includes an invariant named `=HYPERLINK(1)`.
- **HTML.** HTML is escaped, and reports load no external resources.
- **Previews.**
  - At most 20 rows, and values are capped at 200 characters.
  - Columns whose names look sensitive are masked: password, secret, token, card, ssn, iban, key, hash.
  - Previews are limited to 30 per minute and are audited.
  - Evidence: e2e, `password_hash` is masked; browser, the secret value never appears.
- **Downloads.** Every download is served with `Content-Disposition: attachment`.
- **Outcome:** mitigated.
- **Residual:** masking is by column name, so a secret held in an innocently named column is shown. The preview
  says so.

## Path traversal

- **Static files.** Only normal path components are served; `..`, `\`, `:` and NUL are refused.
  - Evidence: `web::tests::traversal_is_refused`.
- **SQLite connections.** A SQLite connection names a file inside `data_dir/sqlite`, chosen by a name pattern, never
  a path.
  - Evidence: e2e, `../state.db` is refused; `specs::tests::validation`.
- **Outcome:** mitigated.

## Log leakage

- **Events.** Job events carry counts, names and identifiers, never row values or credentials. The MySQL and
  MariaDB adapters remove row values from server error messages.
- **Audit log.** It records the actor, the action, the target and the outcome, never a password.
- **Console.** The server prints only the setup token, at first start, which the operator needs.
- **Outcome:** mitigated.
- **Residual:** an error from a database server is shown as that server sends it, apart from the value redaction
  above. Such errors can name tables and columns.

## Transport and remote access

- **Plain HTTP** is served only on a loopback address. To bind elsewhere, the server needs either TLS (it loads a
  certificate) or `--behind-proxy` with an `https://` public URL; otherwise it refuses to start.
  - Evidence: `config::tests::plain_http_is_refused_off_loopback`; the TLS test `tls_serves_https_only`.
- **Host allow-list.** An unexpected Host header gets 421, which blocks DNS rebinding (e2e).
- **HSTS** is sent when cookies are secure.
- **HTTPS status.** The settings page reports HTTPS honestly:
  - "enabled" only with a certificate loaded;
  - "reported by proxy" only when the proxy sent `X-Forwarded-Proto: https`;
  - "disabled" on loopback (browser test).
- **Outcome:** mitigated.

## Dependencies

- `cargo deny` runs in CI: advisories, bans, licenses and sources.
  - One advisory is ignored, with its reason: RUSTSEC-2025-0134, an "unmaintained" notice for `rustls-pemfile`,
    which reaches the build only through `mysql`.
- `npm audit --audit-level=high` runs in CI and reports 0 vulnerabilities.
- CodeQL scans actions, JavaScript/TypeScript and Rust. Dependabot covers cargo, npm, actions and docker.
