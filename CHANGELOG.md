# Changelog

All notable changes are recorded here. Versions follow semantic versioning. The public surface:
- the CLI commands, options and exit codes;
- the spec format version;
- the ledger format version;
- the JSON formats (`weftcheck.plan/v1`, `weftcheck.verification/v1`, event lines).

## Unreleased

### Changed

- Tests: schema and ledger schema names holding quotes, semicolons and comment markers stay one identifier against a
  real PostgreSQL (`schema_names_cannot_end_a_statement`, the same test as in 2.0.1).

## 3.1.0 — 2026-12-27

Weftcheck 3.1 makes the PostgreSQL connector identify every server before using it (ADR-015), and adds YugabyteDB
as an eleventh engine (ADR-013) on 17 more tested paths, 85 in all. YugabyteDB is tested on one node in Linux CI;
docs/3.1/yugabytedb.md gives the evidence requirement by requirement, and docs/3.1/benchmarks.md the measurements.

**Upgrading from 3.0.**
- Specs, ledgers and the JSON formats are unchanged (spec `version = 1`, ledger format 1, `weftcheck.*/v1`).
- A spec or saved connection whose `engine` does not match its server now fails at connect, with the right engine
  in the hint. YugabyteDB used as `engine = "postgres"` must become `engine = "yugabytedb"`, and its source tables
  need range-sharded primary keys (E122).
- A run whose destination reconnects now takes its run lock again, and stops if another process took it meanwhile
  (see Fixed).

### Added

- **YugabyteDB (YSQL) as an engine**, `engine = "yugabytedb"`, source and destination, through the PostgreSQL
  connector (ADR-013, docs/connectors/yugabytedb.md). 17 new paths: to and from every engine except Redis and
  Valkey, itself included (MongoDB with limitations); 85 in all. Tested in Linux CI against 2026.1.3.3, one node, in
  secure mode.
  - The connector checks that the server is YugabyteDB 2025.1 or later, and that advisory locks (the run lock) are
    enabled.
  - Source snapshots are read-only and deferrable, so long reads do not hit read restarts.
  - **E122:** a YugabyteDB source table must have a range-sharded primary key (`PRIMARY KEY (id ASC)`) and be read
    by it. On a hash-sharded key every key-range read is a full scan, which makes a migration quadratic
    (docs/3.1/benchmarks.md). Hash-sharded destinations are accepted.
- `ci/bench/postgres-family.sh`: copy and verification times between PostgreSQL and YugabyteDB.

### Changed

- **The PostgreSQL connector identifies every server before using it** (ADR-015). A connection is refused, with
  the engine to use, unless the server is the configured engine: `engine = "postgres"` on CockroachDB, or
  `engine = "cockroachdb"` on PostgreSQL, now fails at connect. CockroachDB's advisory locks do not exclude, so
  before this, two runs against a CockroachDB destination configured as `postgres` could both take the run lock.
  YugabyteDB under `engine = "postgres"` is refused with `engine = "yugabytedb"` in the hint. Aurora PostgreSQL
  and forks whose banner names them (Redshift, Greenplum, Materialize, RisingWave, QuestDB, CrateDB) are named and
  refused. A server whose identity signals contradict each other is refused as
  ambiguous.
  - **Upgrading:** a spec or saved connection that named the wrong engine stops working, with the right engine in
    the hint. Nothing else changes.

### Fixed

- **A run that lost its lock while reconnecting now stops.** After a dropped connection the destination reconnects,
  and a new session does not hold the old one's run lock. Before, the run went on writing without it, so a second
  process could write to the same tables at the same time. Now the run takes the lock again and stops with the
  "another Weftcheck process" error if it cannot. The bug dates from 1.0 and affects every engine whose lock belongs
  to the session (PostgreSQL, MySQL, MariaDB, SQL Server).
- **SQLite keeps its run lock across a reconnect.** The lock is a file lock, not part of the connection, so taking it
  again (as the fix above now does) succeeds for the run that already holds it.
- **YugabyteDB lock checks are stricter.** At connect, a destination switches off
  `yb_silence_advisory_locks_not_supported_error`, so a server without advisory locks errors instead of returning
  success. The lock probe treats only the "advisory locks are disabled" error as that refusal; every other error is
  reported as itself.
- `ci/bench/postgres-family.sh` refuses to run unless `CI=true` or `WEFTCHECK_BENCH_THROWAWAY_HOST=1` is set, because
  it sets the local `postgres` password to a public value. It also removes its container and work directory on exit.

## 3.0.0 — 2026-12-27

Weftcheck 3.0 grows from four engines to ten: CockroachDB, TiDB, SQL Server, MongoDB, Redis and Valkey join
PostgreSQL, MySQL, MariaDB and SQLite, on 68 tested source → destination paths (docs/compatibility.md). Engines
declare their capabilities (ADR-011), and the CLI, the API and the dashboard read them. The dashboard adds the
ecosystem overview, a compatibility advisor, a schema explorer and a column mapper. 31 more engines were
evaluated and are refused with the reason (docs/3.0/ecosystem-research.md).

**Upgrading from 2.0.**
- Specs, ledgers and the JSON formats are unchanged (spec `version = 1`, ledger format 1, `weftcheck.*/v1`).
  The server's state database is migrated on start (keyspaces for Redis and Valkey connections).
- `GET /api/v1/connections/{id}/schema` now returns at most 50 tables per call by default (at most 200 with
  `limit`); page with `offset`. A client that expected every table in one response must page.
- A migration body that is not valid TOML on its own is refused (security fix, below).
- See docs/limitations.md, "Engines (3.0)", for what is tested where and what each engine does not preserve.

### Added
- Engine descriptors (ADR-011): each engine declares its family, roles, addressing, authentication, capabilities,
  value rules, least privileges, mapping and limitations. The spec loader, the planner, the CLI and the API read
  them instead of matching on engine names.
- `weftcheck connectors ENGINE` describes one engine; `weftcheck connectors SOURCE DESTINATION` checks a path and
  exits 1 with the reason if it is refused.
- `GET /api/v1/connectors` and `weftcheck connectors --json` add `engines` (with capabilities), `candidates`
  (evaluated engines that are not implemented, with the reason) and a `status` and `notes` on each path. The
  change is additive.
- E009: an invariant on an engine that cannot run invariant queries is refused when the spec loads.
- **CockroachDB 26.4** as a source and a destination (engine `cockroachdb`, through the PostgreSQL connector):
  - 9 new tested paths, to and from every other engine, and CockroachDB to CockroachDB (25 in all);
  - run exclusion by a row lock held in an open transaction, because CockroachDB's advisory locks do not exclude;
  - hidden columns (`rowid`) are not migrated; snapshots are bounded by the garbage-collection window;
  - see docs/connectors/cockroachdb.md.
- CI downloads CockroachDB with a pinned SHA-256 and runs its suite on Linux and Windows.
- **TiDB 8.5** as a source and a destination (engine `tidb`, through the MySQL connector):
  - 11 new paths, to and from every other engine and TiDB to TiDB (36 in all), tested in the Linux CI job; TiDB has no
    Windows build;
  - snapshot reads without `READ ONLY`, which TiDB rejects; the source user should hold only `SELECT`;
  - see docs/connectors/tidb.md.
- **Microsoft SQL Server 2022** as a source and a destination (engine `sqlserver`, new crate `weftcheck-mssql`):
  - 13 new paths, to and from every other engine and SQL Server to SQL Server (49 in all), tested in the Linux CI
    job against the official container;
  - exact reads of `numeric`, `money` and `datetime2`; sub-microsecond values stop the run instead of rounding;
  - values SQL Server would silently change are rejected per row: UTF-16 length, non-ASCII in a non-UTF-8
    `varchar`, `datetime` ticks, `smalldatetime` minutes, `binary(n)` padding;
  - identity columns through `SET IDENTITY_INSERT`, the run lock through `sp_getapplock`, and verification in
    SNAPSHOT isolation;
  - see docs/connectors/sqlserver.md.
- **MongoDB 8.0** as a source and a destination (engine `mongodb`, new crate `weftcheck-mongodb`), supported with
  limitations:
  - 15 new paths, to and from every other engine and MongoDB to MongoDB (64 in all);
  - an explicit document mapping (ADR-012): columns come from the collection's `$jsonSchema` validator, `_id` is
    the key, and every other field travels as Json in `document`, keeping its BSON type;
  - destinations need an enforced validator that declares `_id` (new diagnostic E121); standalone servers are
    refused, because transactions and snapshot reads need a replica set;
  - relational values BSON would change (longer strings, finer timestamps, decimals beyond 34 digits) are rejected
    per row;
  - batches commit in a transaction with their ledger records, and runs exclude each other with a lease lock;
  - CI runs the official build on Linux and Windows, checked against a pinned SHA-256;
  - see docs/connectors/mongodb.md.
- **Redis 8.12 and Valkey 9.2** as sources and destinations (engines `redis` and `valkey`, one new crate
  `weftcheck-redis`), supported with limitations:
  - 4 new paths: Redis → Redis, Valkey → Valkey, Redis → Valkey and Valkey → Redis (68 in all); key-value engines
    exchange data only with each other;
  - keyspaces (key prefixes, `keyspaces = { name = "prefix" }`, new diagnostic E015) are tables of `key`, `type`,
    `value` (the whole value as binary-safe JSON) and `expires_at` (the absolute expiry time);
  - strings, hashes, lists, sets, sorted sets and streams (with their ID counters) are copied byte for byte, and
    expiry times are copied as absolute times and verified exactly;
  - keys are listed with SCAN, never KEYS; each batch is one Lua script that never overwrites a key and removes
    its own keys if a write fails; runs exclude each other with a lease lock;
  - no snapshot reads: keys changed in the source after the copy make verification not established;
  - stream consumer groups are not copied; hash field expiry times, other types and oversized values stop the run;
  - the server is identified on connect (`server_name:valkey`), and the other engine's name is refused;
  - CI builds Redis from the release tarball and downloads Valkey's official build, both checked against
    published SHA-256 sums, on Linux (neither has a Windows build);
  - see docs/connectors/redis.md and docs/connectors/valkey.md.
- The server stores keyspaces with key-value connections (state database version 2, migrated automatically from
  version 1), and the dashboard's connection form takes them and shows an engine's limitations.
- A test checks that docs/compatibility.md's matrix matches the tested paths in the code.
- **YugabyteDB evaluation** (ADR-013, docs/3.0/yugabytedb-evaluation.md): Linux CI runs the PostgreSQL connector,
  unchanged, against YugabyteDB 2026.1.3.3. Discovery, copy, verification and tamper detection to, from and within
  YugabyteDB, the advisory lock and snapshot reads all pass. YugabyteDB is not registered in 3.0: registration
  needs crash/resume, TLS, least-privilege and matrix evidence, and must handle hash-sharded keys and read restarts.
  Naming it in a spec is still refused with the reason (E010).
- W103 and `key_mapping` in `weftcheck.plan/v1` (ADR-014): the planner proves each target's destination key a
  one-to-one function of the source key, or warns before the run that two source rows could share a key (a
  transformation such as `lower()`, a key that leaves out source key columns, or a MySQL, MariaDB, TiDB or SQL
  Server text key, whose collation can equate distinct values).
- Compatibility advice for a path: `weftcheck connectors SOURCE DEST --json` and
  `GET /api/v1/connectors/{source}/{destination}` (format `weftcheck.advice/v1`) give the status or the refusal,
  what the path keeps and loses, the configuration and privileges each side needs, the limitations and the tested
  alternatives, all from the engine descriptors. The text output of `weftcheck connectors SOURCE DEST` lists the
  same guarantees.
- `POST /api/v1/advisor/check` (Operator) reads two saved connections read-only, drafts a mapping of same-name
  tables and columns, and compiles it with the planner. It writes nothing.
- Dashboard: **Ecosystem** (engines, the tested matrix and the engines not available, with search and a family
  filter, all from `GET /connectors`), engine details, and the **Compatibility advisor** (advice, required
  guarantees, a check with saved connections, and "create migration from this draft").
- `ci/engines.sh` (docs/testing.md): lists the engines and whether this machine is configured for each, shows
  what each CI job requires, and runs one engine, several, or every configured one with its `REQUIRE` variable
  set. A missing required engine fails (exit 2), and skipped tests are listed as not covered, never counted.
  CI runs `shellcheck` on it and a test that keeps its table in step with `Engine::ALL`.
- Dashboard: the connection page's schema view is now a **schema explorer**. Search and paging run on the server:
  `GET /api/v1/connections/{id}/schema` takes `q`, `offset` and `limit` (default 50, at most 200) and adds
  `total`, `matched` and `engine`. The change is additive, but a schema of more than 50 tables now comes a page at
  a time. The explorer shows uniques, foreign keys, defaults, and identity and generated columns. It reads no
  values.
- Dashboard: the Studio's **column mapper** builds a `[[target]]` block from the two schemas: a source column,
  a one-argument function of one, or an expression for each destination column, with required columns marked.
  `POST /api/v1/mapping/target` writes the block into the mapping, and the dry run follows. `GET /api/v1/functions`
  lists the expression functions from the core.
- docs/3.0/ecosystem-research.md: 28 more engines classified against the connector criteria, with references,
  plus the YugabyteDB next milestone and the ranked roadmap (DuckDB, Firebird, DynamoDB, an idempotent-batch ADR
  piloted on ClickHouse, then Oracle pending a decision). Nothing new is implemented.
- Two candidate statuses (ADR-011 amendment): `evaluated, deferred` and `needs research`, beside `planned` and
  `unsupported`. 31 candidates, each with its reason in `weftcheck connectors`, the API and the dashboard.

### Fixed
- **Security (server):** a migration body that was not valid TOML on its own (an unterminated `'''` string) could
  swallow the connection sections appended after it. Its own `[source]` or `[destination]` then replaced the saved
  connection, so an operator could point a migration at another host, with a server environment variable as
  the password, or at any SQLite file the server can read. A body must now parse on its own before it is
  composed; otherwise it gets the located syntax error (E001). The reproduction uses a Redis keyspace prefix
  (new in 3.0). When 3.0.0 was released, whether 2.0.0 was affected had not been verified. It was later confirmed,
  with a narrower impact, and fixed in 2.0.1 (see 2.0.1 below and
  [GHSA-c3c3-hqrr-vmj5](https://github.com/bloopdex/dataweave/security/advisories/GHSA-c3c3-hqrr-vmj5)).
- MongoDB: the check that every `_id` has one BSON type was cached from the copy. A document with an `_id` of
  another type, inserted after it, was outside every range verification read, and `weftcheck run` reported
  "passed". The check now runs inside each verification snapshot.
- Redis and Valkey: two rows of one batch with the same destination key both passed the script's "key exists"
  check, so the second write replaced or merged into the first. The batch is now refused before anything is sent.
  With the 3.0 expression language a key can only be copied unchanged, so no released mapping could produce this.

### Changed
- E010 names the status and the reason when a spec names an evaluated engine that is not implemented (for example
  `oracle`), instead of reporting it as unknown.
- E003 says which destinations the source can migrate to.
- Candidate statuses follow the ecosystem research: YugabyteDB, Oracle, Aurora, Couchbase, Aerospike, Cassandra,
  ScyllaDB, Elasticsearch, OpenSearch and ClickHouse are `evaluated, deferred` (Couchbase was `unsupported`: an
  official Rust SDK exists, without transactions); the cloud warehouses `need research`.
- The server validates connections from the engine descriptors, and the dashboard reads engine names, URL
  examples and the ledger option from `/api/v1/connectors` instead of a list of its own.

## 2.0.1 — 2026-12-27

Security release for the 2.0 line, from the `release/2.0` branch.

### Security

- **weftcheck-server: a migration body cannot add keys to its source endpoint.** A body that is not valid TOML on its
  own is now refused with its located syntax error (E001) before the connection sections are appended. Before, an
  Operator could save a source connection whose `schema` or `ledger_schema` held a TOML string delimiter, together
  with a body that left a string open in its own `[source]` table. The server then used the body's `password_env`
  and sent that server environment variable's value as the password to the saved host. The host, user, database
  and engine could not be changed. Medium, CVSS 3.1 6.5:
  [GHSA-c3c3-hqrr-vmj5](https://github.com/bloopdex/dataweave/security/advisories/GHSA-c3c3-hqrr-vmj5),
  [docs/security/2.0-body-composition.md](docs/security/2.0-body-composition.md). The same fix is in 3.0.0.
- 2.0.x releases no longer take the Latest GitHub release or the `latest` image tag.

## 2.0.0 — 2026-12-26

### Added

- **MySQL 8.4 and MariaDB 11.8 connectors** (source and destination):
  - typed binary-protocol reads and writes;
  - strict `sql_mode` and UTC sessions;
  - in-schema ledger, named-lock exclusion;
  - TLS without plaintext fallback;
  - redaction of row values from server messages.
- **SQLite as a source**, read-only, with strict storage-class decoding.
- **Compatibility matrix**: 16 source → destination paths, each tested end to end against real servers
  (`weftcheck connectors`, docs/compatibility.md). Untested pairs are refused (E003).
- **Canonical model**:
  - `Int8` and `Int24`;
  - unsigned integers;
  - fractional-second precision (`timestamp(p)`, `DATETIME(fsp)`): a value that would round is a row error.
- **Diagnostics:** E120 (non-InnoDB destination table); E012 now covers `ledger_schema` on MySQL and MariaDB.
- **`weftcheck-connectors` registry**, shared by every interface.
- **`weftcheck-server`**: the dashboard's HTTP API v1 (docs/api.md, docs/server.md, ADR-010). It uses the same core and
  connectors as the CLI and adds:
  - accounts with Argon2id passwords, roles (viewer, operator, admin), session cookies with idle and maximum age,
    CSRF tokens, sign-in lockout and rate limits;
  - a one-time setup token and a local `reset-password` recovery command;
  - connection passwords encrypted with XChaCha20-Poly1305 and never returned;
  - jobs (run, verify) with persisted engine events and SSE streaming, at most one active job per migration, and
    interval schedules that skip rather than overlap;
  - reports as JSON, CSV and HTML; a dry-run plan; previews with sensitive columns masked; template export; a
    backup that leaves out credentials; an audit log;
  - plain HTTP only on loopback, otherwise TLS or a declared HTTPS proxy; a Host allow-list; security headers.
- **Dashboard** (`web/`, React and TypeScript, served by `weftcheck-server --web-dir web/dist`):
  - overview from recorded jobs; connections with a connection test and a schema browser; migrations;
  - the Transformation Studio: validation as you type, a dry-run plan, and a masked preview, all computed by the
    server's core;
  - job pages with live progress over SSE and report downloads; history; a Verification Center;
  - schedules, monitoring and an event log; users, audit log, settings with the real HTTPS state, and backup;
  - typed-name confirmation for runs, scheduled runs and deletions; light and dark themes; phone layouts.
  - Playwright tests drive the real server and SQLite databases, with axe (WCAG 2.1 AA) on every page, in both
    themes and at phone width.
- `weftcheck_core::json` (plan, schema, history documents) and `run::abandon`, shared by the CLI and the server.
- **Documentation**:
  - the 2.0 security review (docs/2.0/security-review.md);
  - the feature status, with statuses Implemented, Tested, Partially supported, Planned and Unsupported
    (docs/2.0/status.md);
  - MySQL and MariaDB copy and verification figures (docs/performance.md);
  - server limitations (docs/limitations.md).

- **Release engineering**:
  - a release workflow: version and changelog checks, all CI gates, archives for Linux, Windows and macOS with
    SHA-256 checksums, a GitHub release, and the GHCR image;
  - a non-root distroless Dockerfile with a health check (`weftcheck-server health`);
  - `compose.yaml` behind Caddy;
  - CodeQL and Dependabot;
  - contributing, security and conduct policies, and issue and PR templates.

### Changed

- E003 now means "pair not in the compatibility matrix" (it was "source is not PostgreSQL").
- PostgreSQL `timestamp(p)`/`time(p)` with p < 6: a value with more fractional digits is now a row error. It used
  to be written, rounded by PostgreSQL, and reported by verification.

### Fixed

- A run started right after a crashed run could be refused with "another Weftcheck process is running": the
  server had not yet ended the dead session that held the destination lock. PostgreSQL, MySQL and MariaDB
  destinations now wait up to 5 s for that lock.
- Test kit: local MySQL servers outlived their tests on Windows, because mysqld runs as a monitor that spawns the
  server, and only the monitor was killed. Servers now shut down cleanly, and on timeout the whole process tree is
  killed.
- The TLS test failed on Linux: PostgreSQL ignores a server key readable by others.

## 1.0.0 — 2026-12-26

First release.

- **Specification:** TOML format version 1, and a total, typed expression language with 33 functions. The checker
  reports every type, nullability, key, coverage and relationship problem at once, with its location and a hint.
  Codes are listed in docs/diagnostics.md.
- **Conversions:** implicit only when total, deterministic and lossless. Values that can fail (lengths, widths,
  scales, enum labels, ranges) are checked before writing and become row errors. They are never truncated or
  rounded.
- **Run:**
  - keyset-paged batches, each committed with its ledger record in one transaction;
  - resume after any interruption, refused if the spec (with the changed lines shown) or the referenced schema
    changed;
  - one run at a time (advisory lock or file lock);
  - transient errors retried;
  - `on_row_error = fail | reject` with a limit, rejects recorded by key and reason.
- **Verify:**
  - keyed multiset hashing in 4,096 buckets per target over consistent snapshots;
  - drill-down classifies missing, extra, duplicate and changed rows, by key and column;
  - source drift is detected against copy-time fingerprints;
  - relationship integrity is checked with destination queries;
  - declared aggregate invariants are compared;
  - results are recorded in the ledger.
- **Engines:** PostgreSQL source; PostgreSQL and SQLite (STRICT) destinations. TLS `disable`, `require` and
  `verify-full` (system roots plus optional `ca_file`) via rustls.
- **CLI:** `check`, `plan`, `discover`, `run`, `verify`, `history`, `abandon`; human or JSON events; exit codes
  0/1/2/3.
- **Safety:**
  - no DDL except the ledger;
  - a statement guard on every destination statement;
  - read-only source sessions;
  - passwords only from environment variables, refused in URLs, and absent from every output (tested with real
    SCRAM authentication).
- **Evidence:**
  - fault corpus 20/20 detected with 0 false alarms;
  - every diagnostic code covered;
  - crash and resume at every failpoint;
  - one mapping into two destinations;
  - verification at 0.69× the copy time at 1M rows;
  - 4,000 differential cases against PostgreSQL with 0 mismatches.

Known limitations: docs/limitations.md.
