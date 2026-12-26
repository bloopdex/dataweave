# Weftcheck 2.0: feature status

The statuses are:
- **Implemented**: the code exists.
- **Tested**: an automated test exercises it. Those tests run against real databases or the real server, unless
  marked *unit*.
- **Partially supported**: part of it works; the rest is stated.
- **Planned**: not built; a candidate for a later version.
- **Unsupported**: not built, and out of scope.

## Databases and paths

| Feature | Status | Evidence |
|---|---|---|
| PostgreSQL source and destination (18.x; 13+ by design) | Implemented, Tested | `weftcheck-postgres` tests, CLI tests, E1–E5 |
| MySQL 8.4 source and destination | Implemented, Tested | `weftcheck-mysql/tests/mysql.rs` (Linux CI service container, local Windows server) |
| MariaDB 11.8 source and destination | Implemented, Tested | Same suite, run for each server type |
| SQLite source (STRICT and ordinary tables, read-only) | Implemented, Tested | `weftcheck-sqlite` tests |
| SQLite destination (STRICT tables) | Implemented, Tested | E4 and the matrix test |
| 16 source → destination paths | Implemented, Tested | `weftcheck-connectors/tests/matrix.rs::every_listed_path_migrates_and_verifies` |
| Any pair not in the matrix | Unsupported (refused with E003) | `compat` tests |
| SQL Server, Oracle, MongoDB and other engines | Planned | docs/2.0/database-research.md |
| Fractional-second precision (`timestamp(p)`, `DATETIME(fsp)`) | Implemented, Tested | Rounding is a row error, never silent |

## CLI (unchanged surface, extended engines)

| Feature | Status | Evidence |
|---|---|---|
| `check`, `plan`, `run`, `verify`, `history`, `abandon`, `connectors` | Implemented, Tested | `weftcheck-cli/tests/cli.rs` |
| Crash and resume at every failpoint | Implemented, Tested | `a_process_crash_at_every_failpoint_resumes_exactly` |
| Verifying a copy made by another tool | Planned | docs/limitations.md |
| CDC and incremental sync | Planned | feature-evaluation.md |

## Server and API

| Feature | Status | Evidence |
|---|---|---|
| API v1: versioned, a consistent error envelope, cursor pagination | Implemented, Tested | e2e (`the_dashboard_api_end_to_end`) |
| Accounts, Argon2id, sessions with idle and maximum age, lockout, rate limits | Implemented, Tested | e2e; `crypto` unit tests |
| Roles: Viewer, Operator, Admin, enforced on the server | Implemented, Tested | e2e; browser viewer test |
| First-run setup token; `reset-password` recovery | Implemented, Tested | e2e (setup); recovery by hand |
| Credentials sealed with XChaCha20-Poly1305, write-only | Implemented, Tested | e2e; `crypto` unit tests |
| Jobs (run and verify), queue, one active job per migration | Implemented, Tested | e2e |
| Live progress (SSE) | Implemented, Tested | Browser test (job page); the stream polls the database every second |
| Schedules that never overlap | Implemented, Tested | e2e ("schedules never stack runs") |
| Reports: JSON, CSV (formula-safe), HTML (escaped) | Implemented, Tested | e2e; `reports` unit test; browser CSV check |
| Dry-run plan, masked preview, template export | Implemented, Tested | e2e; browser |
| Configuration backup without credentials | Partially supported: export only, no restore endpoint | e2e |
| TLS in the server, or a declared HTTPS proxy; plain HTTP on loopback only | Implemented, Tested | `tls_serves_https_only`; `config` unit tests; Docker smoke in CI |
| Host allow-list, Origin check, CSRF, security headers | Implemented, Tested | e2e |
| Audit log | Implemented, Tested | e2e; browser |
| Cancelling a running job | Unsupported in 2.0 | limitations.md |
| Several server replicas | Unsupported | limitations.md (one process, one SQLite state) |
| Notifications (email, webhooks) | Planned | feature-evaluation.md |

## Dashboard

| Feature | Status | Evidence |
|---|---|---|
| Overview from recorded data | Implemented, Tested | Browser workflow |
| Connections: create, test, schema browser, delete with confirmation | Implemented, Tested | Browser workflow |
| Migrations, and the Transformation Studio (validation, plan, preview) | Implemented, Tested | Browser workflow |
| Confirmed run, job page, verification report and downloads | Implemented, Tested | Browser workflow |
| History, Verification Center, schedules, monitoring | Implemented, Tested | Browser workflow |
| Users, audit log, settings with the real HTTPS state, backup | Implemented, Tested | Browser workflow |
| Light and dark themes, phone layout, WCAG 2.1 AA (axe) | Implemented, Tested | Browser workflow: axe on every page, in both themes and at 390 px |
| Interval editing of an existing schedule | Partially supported: the API supports it; the dashboard pauses, resumes and deletes | — |

## Delivery

| Feature | Status | Evidence |
|---|---|---|
| CI: lint, tests (Linux with MySQL and MariaDB containers, Windows), supply chain, web, docker | Implemented, Tested | GitHub Actions on every PR |
| CodeQL, Dependabot | Implemented | GitHub Actions |
| Release workflow: version and changelog checks, archives, checksums, GitHub release, GHCR image | Implemented | First run on the v2.0.0 tag; see the completion report |
| Container image (distroless, non-root, health check) and Compose behind Caddy | Implemented, Tested (image smoke in CI); Compose not run | CI `docker` job |
| Automatic deployment to a server | Unsupported without the owner's infrastructure and credentials | — |
