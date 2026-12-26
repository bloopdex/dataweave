# Weftcheck 2.0 — Phase A audit and gap analysis

Date: 2026-12-26. Baseline commit `71a2b31` (v1.0.0 plus the maintenance handoff). Product name: **Weftcheck**
(ADR-001), developed as BloopLab project "DataWeave".

## 1. Baseline, observed

| Check | Result |
|---|---|
| `cargo fmt --all --check` | clean |
| `cargo clippy --workspace --all-targets --all-features -D warnings` | clean |
| `cargo test --workspace --all-features`, real PostgreSQL 18.7, `WEFTCHECK_REQUIRE_PG=1` (Windows 11) | **82 passed**, 0 failed, 1 ignored (the benchmark, by design) |
| First hosted CI run (tag `v1.0.0`, run 51883033707) | windows-2025 **passed**, supply-chain **passed**, ubuntu-24.04 **failed** |

The Linux failure is a real defect, found as soon as CI ran for the first time. `tls_modes_against_a_real_server`
wrote the server key with default permissions. PostgreSQL on Unix ignores such a key and leaves SSL off, while
`SHOW ssl` still says `on`. This is a test-harness defect, not a product one. PR #1 fixes it, and also closes a
reload race.

Benchmark baseline (docs/performance.md, 1M rows, i5-14400F):

| Measure | Result |
|---|---|
| run | 18.17 s (55k rows/s) |
| verify | 12.60 s |

## 2. What exists (kept)

- **Core** (`weftcheck-core`):
  - canonical type model;
  - typed mapping language with parser, checker and evaluator;
  - compiler to a hashed plan;
  - batch executor whose ledger is crash-safe and resumable;
  - verifier: keyed multiset hash, drill-down, drift detection, relationships and invariants;
  - structured events.
- **Adapters:**
  - PostgreSQL as source and destination, with TLS;
  - SQLite as destination only, STRICT tables.
- **CLI** commands: `check`, `plan`, `discover`, `run`, `verify`, `history`, `abandon`. Exit codes 0 to 3.
- **Safety properties**, all tested:
  - no DDL except the ledger;
  - no UPDATE or DELETE, enforced by a statement guard;
  - secrets only via `password_env`;
  - redacted endpoint descriptions;
  - row values never in events or errors.
- **Evidence:**
  - fault corpus E1: 20 faults detected, 6 controls;
  - diagnostics corpus;
  - differential evaluator against PostgreSQL: 4,000 cases;
  - spec mutation test;
  - TLS test;
  - password-auth test.

None of this is replaced. 2.0 extends the adapter set and adds a server around the same core. The core is
not duplicated.

## 3. Gap analysis

| Area (brief phase) | State at 1.0 | Gap for 2.0 | Decision |
|---|---|---|---|
| Multi-database (B) | PG→PG, PG→SQLite | Sources are PG only (spec error E003). Only two engines. No compatibility matrix. No cross-engine tests. | Add MySQL and MariaDB (source and destination) and SQLite (source). Add a registry (`weftcheck-connectors`) and a compatibility matrix in code, backed by a test per pair. Research the other candidates and classify them (docs/2.0/database-research.md). |
| Type mapping (B) | PG and SQLite rules (ADR-007) | Model gaps: 8-bit and 24-bit integers, unsigned integers, fractional-second precision. The 1.0 limitation "timestamp(p) rounding is caught only by verification" remains. | Add `Int{8,24}`, a column `unsigned` flag and a column `fraction_digits`. Values that would round or overflow become row errors. One mapping document per engine. |
| Secrets (B, C, D) | Env-var names only | The server needs stored credentials. | Store secrets encrypted (XChaCha20-Poly1305) under a key file kept beside the store. They are never returned by the API. The `Endpoint` password is carried in a redacting `Secret` type. |
| Web dashboard (C) | None | Everything | React and TypeScript app, built as static files and served by the server. A design system with themes comes first. |
| API (F) | None | Everything | `/api/v1` JSON with consistent errors, pagination and authorization, plus SSE for job events. The core is called in-process. |
| Auth (D) | None | Everything | Argon2id hashes and server-side sessions, opaque tokens stored hashed. CSRF token and lockout. Roles: admin, operator, viewer. One-time setup token and a local reset command. |
| Remote access (D) | n/a | Everything | Bind loopback by default. Refuse a non-loopback bind unless built-in TLS is configured or `behind_proxy` is declared. The settings page reports TLS as it actually is. |
| Jobs and scheduling (C) | CLI runs only | Background jobs, schedules, logs, no overlaps | One job per migration at a time (in-process mutex plus the destination's own lock). Cron schedules. Persisted job logs. |
| Reports (C) | JSON verification report | CSV and HTML exports | Rendered on the server from the persisted report. |
| GitHub (G) | Local repository | Remote, quality files, protection | Public repository `bloopdex/dataweave`, created 2026-12-26, following the lab's precedent for released tools (Vaultline and ContractLens are public). |
| CI/CD (H) | One workflow, never run on GitHub | Database matrix, web, end-to-end, release, containers | Service containers for MySQL and MariaDB on Linux. Release workflow with checksums and a GHCR image. |
| Docs (K) | 1.0 docs | 2.0 docs, status taxonomy | Every capability is labelled Implemented, Tested, Partial, Planned or Unsupported. |

## 4. Constraints found

- No Docker on the development machine. Portable MySQL 8.4.13, MariaDB 11.8.10 and PostgreSQL 18.7 servers run
  locally from `A:\BloopLab\tools`, and the testkit starts them as throwaway instances. CI uses the runners'
  PostgreSQL and service containers.
- No Python. Scripts are written in Rust, Node or shell.
- `gh` is authenticated as `bloopdex` with `repo` scope, so repository operations are possible and verified.
  Deployment to a server is not configured and is not attempted.
