# DataWeave 2.0: Evolution Completion Report

Product name: **Weftcheck** (ADR-001). BloopLab project: DataWeave. Date: 2026-12-26.

Every result below was observed. Anything not done, or not tested, says so. Completed, partial and unimplemented
work are kept apart in §22 and in the Definition-of-Done checklists at the end.

## 1. Version

**2.0.0**: the workspace crates, the CLI, `weftcheck-server` and the dashboard (`web/package.json`). The tag is
`v2.0.0` on `main`, at commit `41663ce`. The previous version is 1.0.0 (`ef8835b`).

## 2. Databases

PostgreSQL (18.7 tested; 13 or later by design), MySQL 8.4, MariaDB 11.8 and SQLite (bundled). Each is supported as
both source and destination:
- a SQLite source opens read-only;
- a SQLite destination needs STRICT tables.

The research behind the choice, and the engines left out, is in
[database-research.md](database-research.md).

## 3. Compatibility matrix

All 16 pairs among the four engines are tested end to end by
`weftcheck-connectors/tests/matrix.rs::every_listed_path_migrates_and_verifies`: copy, verify, then a tampered
destination detected. The test runs against real servers:
- Linux CI, with MySQL and MariaDB as service containers and every server required;
- Windows locally, with all four engines.

Windows CI covers PostgreSQL and SQLite only. Any pair outside the matrix is refused with E003, so no path is
advertised just because both connectors exist ([compatibility.md](../compatibility.md)).

## 4. Connector architecture

There is one engine. The core defines the `Source` and `Destination` traits over the canonical model, and each
adapter maps its native types into that model:
- `weftcheck-postgres`;
- `weftcheck-mysql`, which serves both MySQL and MariaDB;
- `weftcheck-sqlite`.

`weftcheck-connectors` is the single registry (`open_source`, `open_destination`, `probe`) used by both the CLI and
the server. `compat::MATRIX` lists the tested pairs (ADR-009). Two rules hold for every adapter:
- all destination SQL passes the statement guard (ADR-008);
- each adapter keeps its ledger in the destination, so a batch commits atomically with its ledger record.

## 5. Type mapping

The rules are in [type-mapping.md](../type-mapping.md). Every value is handled in exactly one way:
- stored exactly;
- refused at plan time;
- a recorded row error before writing;
- refused by a strict server, with the batch rolled back;
- reported by verification.

Nothing is truncated, and no precision changes silently. 2.0 added to the canonical model:
- `Int8` and `Int24`;
- unsigned integers;
- fractional-second precision.

## 6. Dashboard architecture

A React 19 and TypeScript single-page app (Vite, Tailwind 4, TanStack Query). `weftcheck-server --web-dir` serves it
from the same origin as `/api/v1`.

The browser computes nothing:
- every metric and status comes from the API;
- validation, plan and preview run on the server, through the core that the CLI uses (ADR-010).

The server is a single process: axum, SQLite state, a job queue, and a scheduler.

## 7. Dashboard features

Pages:
- overview, from recorded jobs;
- connections, with a connection test and a schema browser;
- migrations;
- the Transformation Studio: validation as you type, a dry-run plan, a masked preview;
- job pages with live SSE progress, events and report downloads (JSON, CSV, HTML);
- history and the Verification Center;
- schedules, which never overlap;
- monitoring and the event log;
- users, audit log, settings (with the real HTTPS state), backup, and account.

Runs, scheduled runs and deletions need the item's name typed in. The UI has light and dark themes and a phone
layout, and passes WCAG 2.1 AA in axe on every page.

## 8. Authentication and authorization

- **Accounts.**
  - Passwords are hashed with Argon2id; the policy is 12 to 256 characters.
  - The first administrator is created with a one-time setup token. `weftcheck-server reset-password` recovers
    access locally.
  - A password set by an administrator must be changed at first sign-in.
- **Sessions.**
  - Opaque 256-bit tokens, of which only the BLAKE3 hash is stored.
  - Cookies are `HttpOnly` and `SameSite=Strict`, and `Secure` under HTTPS.
  - Sessions have an idle timeout (30 min) and a maximum age (12 h), and a CSRF token.
  - Changing a password, a role or the disabled state ends sessions.
- **Brute force.** An account locks after 5 failures for 15 minutes. Sign-in is limited to 10 attempts per 5
  minutes per IP, and all requests to 1,200 per minute per IP.
- **Roles.** Viewer, Operator and Admin, enforced on every endpoint by the server.

## 9. Remote access

- Plain HTTP is served on loopback only.
- Anywhere else the server needs either its own TLS certificate, or `--behind-proxy` with an `https://` public URL.
  Otherwise it refuses to start.
- A Host allow-list blocks DNS rebinding, and a foreign Origin is refused.
- HSTS is sent under secure cookies.
- The settings page reports HTTPS as "enabled" only with a certificate loaded, or when the proxy reports
  `X-Forwarded-Proto: https`.

`compose.yaml` puts the server behind Caddy, which obtains the certificate ([server.md](../server.md)).

## 10. API

`/api/v1` ([api.md](../api.md)):
- a consistent error envelope (`code`, `message`, `details`, with diagnostics);
- cursor pagination;
- role checks on every route;
- SSE for job events;
- `/healthz` and `/readyz`.

The CLI is unchanged and keeps working; both share `weftcheck_core::json` for their JSON documents.

## 11. Advanced features

[feature-evaluation.md](feature-evaluation.md) has the full evaluation.

| Status | Features |
|---|---|
| Built | Dry run (provably writes nothing); masked preview; template export (no secrets); configuration backup (credentials excluded); comparison (verification); schema-change detection (never applied); interval scheduling |
| Not built | CDC, notifications, job cancellation |

Each feature left out has its reason recorded, under the rule "do not add features simply to increase the feature
count".

## 12. Performance

[performance.md](../performance.md) has all figures. At 1M rows on one machine:

| Engine | Run | Verify |
|---|---|---|
| PostgreSQL 18.7 | 18.2 s | 0.69× the run |
| MySQL 8.4 | 13.6 s | 0.47× the run |
| MariaDB 11.8 | 7.0 s | 0.86× the run |

E5 (verification ≤ 2× the copy) holds on all three. A server job costs what a CLI run costs, because it calls the
same functions.

## 13. Security review

[security-review.md](security-review.md) covers each threat in the brief: its control, the test that proves it, and
an outcome.

| Outcome | Threats |
|---|---|
| Mitigated | SQL injection, XSS, CSRF, authentication bypass, session fixation, credential exposure, unauthorized execution, unsafe exports, path traversal, log leakage, transport |
| By design | IDOR (a single shared workspace) |
| Accepted, documented | SSRF: an operator chooses database hosts; restrict the server's network egress |

Defects found and fixed during 2.0:
- an open redirect on sign-in (`/\host`);
- refusal responses that lacked the security headers;
- leaked MySQL processes in the test kit, on Windows.

## 14. Test results

Observed on the release commit:

| Suite | Result |
|---|---|
| Rust, local Windows 11: `cargo test --workspace --all-features`, PostgreSQL 18.7, MySQL 8.4 and MariaDB 11.8 all required | **113 passed, 0 failed**, no database process left |
| Dashboard unit tests (vitest) | 17 passed |
| Browser tests (Playwright with axe, against the real server binary and real SQLite) | 2 passed. The 16-step workflow, both themes, 390 px, and the viewer role |
| `cargo fmt`, `clippy -D warnings`, `cargo deny` (advisories, bans, licenses, sources), `npm audit` | Clean; 0 vulnerabilities |
| CI on PR #19 and inside the release run | lint, test-linux, test-windows, supply-chain, web and docker all passed |

All the tests above that touch a database use a real one. No database is mocked. Unit tests in the
`crypto`, `config`, `reports` and `web` modules test pure functions.

## 15. GitHub URL

https://github.com/bloopdex/dataweave (public).

## 16. Commits

On `main` since v1.0.0, each a pull request squash-merged after all required checks passed:

| Commit | Change |
|---|---|
| `c6c187c` | fix(test): the TLS test on Linux (#1) |
| `8fbcf9c` | feat(connectors): MySQL, MariaDB, the SQLite source, the tested matrix (#2) |
| `50c3d5e` | feat(server): API v1, auth, sealed credentials, jobs, schedules (#3) |
| `ee293ac` | feat(web): the dashboard (#4) |
| `2844cf3` | chore: release workflow, container image, Compose, community files (#5) |
| `41663ce` | release: 2.0.0 (#19) |

## 17. Tags

- `v1.0.0` (`ef8835b`)
- `v2.0.0` (`41663ce`, annotated)

## 18. Actions results

Release run **51898943869**, on tag `v2.0.0`: **success**. Every job was observed passing:
- check: versions and changelog;
- dashboard build;
- the reusable CI: lint, test-linux, test-windows, supply-chain, web and docker;
- build on ubuntu-24.04, windows-2025 and macos-15;
- image;
- github-release.

Every merged PR (#1–#5, #19) had all its required checks passing before merge, and so did the CI on `main` after
each merge. Failures seen along the way were fixed, never bypassed:
- the TLS test on Linux;
- a lock race in the crash-and-resume test on Windows;
- an invalid container name in the docker job.

CodeQL has no open alerts.

## 19. CI/CD architecture

- **`ci.yml`** runs on PRs and on `main`, and is reusable by the release. Jobs:
  - lint: fmt and clippy;
  - test-linux: PostgreSQL from the runner, MySQL 8.4 and MariaDB 11.8 as service containers, every server
    required;
  - test-windows: PostgreSQL and SQLite;
  - supply-chain: `cargo deny`;
  - web: lint, typecheck, vitest, `npm audit`, build, Playwright with axe;
  - docker: builds the image, waits for health, and checks the user is non-root.
- **`codeql.yml`** scans actions, JavaScript/TypeScript and Rust with the security-extended suite.
- **`release.yml`** runs on a `vX.Y.Z` tag:
  1. checks that the tag matches the workspace and dashboard versions, and that the changelog has a section for it;
  2. runs the full CI;
  3. builds archives for Linux x86_64, Windows x86_64 and macOS arm64;
  4. writes `SHA256SUMS` and publishes the GitHub release, with notes from the changelog;
  5. pushes the GHCR image.
- **Dependabot** covers cargo, npm, actions and docker.
- **Branch protection on `main`:**
  - the six CI checks are required, and the branch must be up to date;
  - a PR is required, enforced for admins too;
  - history must be linear;
  - force-push and deletion are blocked;
  - conversations must be resolved.
- **Repository security:** secret scanning with push protection, private vulnerability reporting, and Dependabot
  security updates.

## 20. Artifacts

The GitHub release, **Weftcheck 2.0.0**, is at https://github.com/bloopdex/dataweave/releases/tag/v2.0.0. Each
archive holds `weftcheck`, `weftcheck-server`, the built dashboard (`web/`), LICENSE, README and CHANGELOG.

| Archive | SHA-256 |
|---|---|
| `weftcheck-2.0.0-x86_64-unknown-linux-gnu.tar.gz` | `f45650ea…eec211` |
| `weftcheck-2.0.0-x86_64-pc-windows-msvc.zip` | `8f21d251…a204556` |
| `weftcheck-2.0.0-aarch64-apple-darwin.tar.gz` | `4fac0ea1…f79c36a6` |

The release also includes `SHA256SUMS`. After download:
- the Linux and Windows archives matched `SHA256SUMS`;
- the Windows binaries ran and printed `weftcheck 2.0.0` and `weftcheck-server 2.0.0`;
- the macOS archive was built and checksummed but not run, because no Mac was available.

The container image is `ghcr.io/bloopdex/weftcheck`, tagged `2.0.0`, `2.0` and `latest` (manifest list
`sha256:316ec0c8…`). An anonymous pull request for the `2.0.0` manifest returned 200.

## 21. Deployment

The repository ships the means to deploy, and none was run against a server:
- a non-root distroless Dockerfile with a health check;
- `compose.yaml` behind Caddy, with no passwords in the file;
- the GHCR image.

**No deployment was made**: no target server, credentials or domain were provided, and the brief forbids deploying
without them. `compose.yaml` has not been run, because this machine has no Docker. The image build, health check and
non-root user are proven by the CI `docker` job.

## 22. Limitations

From [limitations.md](../limitations.md) and [status.md](status.md):

**Partially supported**
- Configuration backup exports, but cannot restore.
- Schedule interval editing exists in the API only.

**Unsupported in 2.0**
- Job cancellation.
- Several server replicas.
- Pairs outside the matrix.
- Verifying copies made by other tools.

**Accepted risks**
- Masking is by column name.
- An operator can probe the network.
- SSE polls once a second.

**Not done** (needs the owner)
- The canonical BloopLab Source of Truth edit, which is proposed only.
- A deployment.

## 23. Maintenance

[maintenance.md](../maintenance.md) covers the release procedure, dependency policy and evolution candidates.

Two dependency upgrades are deferred:
- **argon2 0.6 and chacha20poly1305 0.11** (#12, #14) change the API of the password and secret-sealing code. Take
  them with known-answer vectors that prove 2.0.0 data still verifies and opens.
- **TypeScript 7 and ESLint 10** wait for their peers (typescript-eslint, jsx-a11y). Dependabot ignores those majors
  until then.

## 24. Future work

In order:
1. A PostgreSQL version matrix in CI.
2. Job cancellation between batches.
3. The plan description in the ledger.
4. Overlapped read and write.
5. Verifying copies made by other tools.
6. Cyclic relationships.
7. Server: a restore endpoint, schedule editing in the UI, webhook notifications, per-team ownership.
8. Further engines (SQL Server first), only if real migrations need them.

---

## Definition of Done

### Database ecosystem
- [x] One connector contract on the canonical model; no engine-specific migration engine
- [x] MySQL, MariaDB and SQLite added; PostgreSQL kept
- [x] Each advertised path tested end to end against real servers; others refused (E003)
- [x] No silent truncation or precision change; the policy is documented
- [x] Real integration tests; no mocked databases

### Dashboard
- [x] Design system, light and dark themes, responsive, WCAG 2.1 AA (axe, browser-tested)
- [x] All required pages
- [x] Metrics only from persisted data; no simulated progress
- [x] The same transformation engine as the CLI (server-side)
- [x] Typed confirmation for destructive or writing actions
- [x] No secrets in responses, state or listings
- [x] An incomplete verification is never shown as passed
- [x] Schedules never overlap

### Security
- [x] Hashed passwords, expiring sessions, brute-force protection, password change, initialization, recovery
- [x] Viewer, Operator and Admin roles enforced by the backend
- [x] No unsecured public HTTP; HTTPS status reported honestly
- [x] Security review of the threats in the brief, with evidence
- [ ] Penetration test by a third party: not done

### GitHub
- [x] Public repository; README, LICENSE, CONTRIBUTING, SECURITY, CODE_OF_CONDUCT, CHANGELOG, versioning policy
- [x] Issue and PR templates; branch model; Conventional Commits
- [x] Branch protection with required checks; secret scanning and push protection; Dependabot; CodeQL

### CI/CD
- [x] Build, tests, service-container integration, database matrix, lint, security, frontend, backend, browser e2e
- [x] Release workflow: version and changelog checks, tests, artifacts, checksums, GitHub release, container image
- [x] Dockerfile: multi-stage, non-root, health check; Compose without passwords
- [x] Actions results observed (§18); no gate disabled or skipped
- [ ] Deployment: not done; no server or credentials were provided

### Product quality
- [x] 16-step workflow tested in a real browser, at desktop and phone sizes
- [x] Every visible control performs its action; defects found in review fixed (#4, #19)
- [x] Documentation with Implemented, Tested, Partially supported, Planned and Unsupported statuses
- [x] Logseq project pages updated (`Weftcheck`, `Weftcheck / 2.0 Evolution`)
- [ ] BloopLab Source of Truth: change proposed, not applied; it awaits the owner's authorization
