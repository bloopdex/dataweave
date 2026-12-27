# Testing

Tests are part of the implementation. A feature is done when its tests exist and pass.

Run everything: set the server variables below, then `cargo test --workspace --all-features`.
The benchmark is ignored by default; see [performance.md](performance.md).

## What exists

There are **no mocks or in-memory adapters**: every test of the executor, verifier and adapters runs against a real
PostgreSQL cluster or a real SQLite file. One test wrapper exists, `CrashBefore` in `e2e.rs`. It delegates to the real
destination and kills the real server before a chosen write.

| Layer | Where | Real or simulated |
|---|---|---|
| Unit: lexer, parser, checker, evaluator, canonical text and encoding, calendar, conversion rules, compiler, buckets | `weftcheck-core` unit tests | pure functions |
| Property | `expr::robustness` runs 3,000 grammar-generated expressions per run through parse, check and eval: no panic, and a non-nullable type never evaluates to NULL. Further properties: canonical encoding, calendar round trips | proptest |
| Mutation | expression parser (20,000 edits) and spec parser (5,000 character edits including multi-byte): no panic, every location inside the input | seeded, deterministic |
| PostgreSQL integration and end to end | `weftcheck-postgres/tests/e2e.rs`: copy and verify, defect classification, drift, server crash mid-run then resume, lock, changed spec refused with a diff, NULL paging, timestamp(p) rounding caught by verification | real PostgreSQL |
| TLS | `tests/tls.rs`: `disable`, `require`, `verify-full` with and without the CA, wrong host name | real PostgreSQL with a generated CA |
| SQLite | adapter unit tests; PG→SQLite through the CLI; non-STRICT refused | real SQLite (bundled) |
| CockroachDB | `weftcheck-cli/tests/cockroach.rs` (see below) | real secure-mode CockroachDB |
| Compatibility matrix | `weftcheck-connectors/tests/matrix.rs`: every listed path, migrate + verify + tamper detection | real servers of every engine |
| CLI | `weftcheck-cli/tests/cli.rs`: every command, exit codes, JSON events and reports, spec errors with locations | real binary |
| Security | password via SCRAM on a SELECT-only role, absent from every output, report, ledger row and the server log; URL passwords refused unechoed; statement guard; row errors never carry values | real binary and PostgreSQL |
| **E1** fault corpus | `tests/faults.rs` | real PostgreSQL, faults injected with SQL |
| **E2** diagnostics corpus | `plan::tests::diagnostics_corpus_covers_every_code` | synthetic catalogs |
| **E3** crash injection | `cli.rs` `a_process_crash_at_every_failpoint_resumes_exactly` (process abort at `before_write_batch` and `after_write_batch`, feature `failpoints`); `e2e.rs` server kill mid-run | real binary, real PostgreSQL |
| **E4** two destinations, one mapping | `cli.rs`: the same `TARGETS` into PostgreSQL and into SQLite STRICT | real databases |
| Differential | `tests/differential.rs` | real PostgreSQL 18 |
| **E5** performance | `tests/bench.rs` (ignored; release mode) | real PostgreSQL |

## Evidence (2026-12-26, PostgreSQL 18.7, Windows 11)

- **E1:** 20 of 20 seeded faults detected, each with the expected evidence (missing, extra, duplicate, changed or
  dangling). The faults include:
  - a value swap that preserves counts and sums;
  - a trailing space;
  - an NFC→NFD change;
  - a 1 µs timestamp shift;
  - a one-part-in-10¹² float change;
  - a duplicate row (after dropping the primary key);
  - a key change.

  6 negative controls pass: baseline, no-op UPDATE, CLUSTER and VACUUM FULL, jsonb rebuilt with keys in another
  order, delete and re-insert, unrelated table.
- **E2:** every compiler code (E101–E119, W101, W102) is triggered by a realistic mistake and located inside its
  target. Completeness is checked against the compiler source.
- **E3:** a process abort at every failpoint, and a server crash mid-run, both resume to a verified destination with
  no duplicates or gaps.
- **E4:** one mapping, two destinations with different type systems, both verified.
- **E5:** at 1M rows, verification takes 0.69× the copy (bound: ≤ 2×). See [performance.md](performance.md).
- **Differential:** 4,000 seeded cases across 17 function families:
  - substr, replace, split_part and trim;
  - length, ASCII lower/upper;
  - round, trunc and abs;
  - numeric and checked-int arithmetic, including overflow;
  - numeric and text comparisons;
  - int() from text and from integral decimals;
  - epoch_ms, from_epoch_ms and date().

  0 mismatches against PostgreSQL. Errors must match errors; values must be canonically equal; text must match
  character for character; no decimal result differs in scale. A deliberately wrong oracle (ltrim for trim) is
  caught.

## Not covered

- **Intentional divergences** are excluded from the differential test:
  - `int()` of a non-integral decimal is an error in Weftcheck, while PostgreSQL rounds;
  - `int()` text with spaces or `_` is an error;
  - `lower`/`upper` beyond ASCII follow Unicode, not a collation;
  - `text()` of timestamps uses the ISO `T` form.
- The differential test does not generate NULL operands. Null propagation is covered by the property test.
- Crash injection is at named points, not at random instants.
- macOS is built in the release workflow but no test runs on it.

## Database servers in tests

Every connector is tested against real servers. `weftcheck-testkit` starts throwaway servers from the binaries,
or uses servers given by URL (CI service containers). It removes what it created afterwards.

A test whose server is not configured prints a loud `SKIPPED` notice. With the `REQUIRE` variable set, it fails
instead, and CI sets every one, so a missing database never passes silently.

| Engine | Variables | How the server is provided |
|---|---|---|
| PostgreSQL | `WEFTCHECK_PG_BIN` (or `PATH`), `WEFTCHECK_REQUIRE_PG=1` | `initdb`/`pg_ctl` on a free port |
| MySQL, MariaDB | `WEFTCHECK_MYSQL_BIN`/`WEFTCHECK_MARIADB_BIN`, or `WEFTCHECK_MYSQL_URL`/`WEFTCHECK_MARIADB_URL` (`root@host:port`); `WEFTCHECK_REQUIRE_MYSQL=1` | binaries locally; service containers in CI |
| TiDB | `WEFTCHECK_TIDB_URL` (`root@host:port`), `WEFTCHECK_REQUIRE_TIDB=1` | an existing server only (no Windows build): CI starts `pingcap/tidb:v8.5.8`, pinned by digest, with `ci/tidb.toml` (self-signed TLS), on Linux. The testkit turns on `tidb_enable_check_constraint`. |
| SQL Server | `WEFTCHECK_MSSQL_URL` (`sa@host:port`), `WEFTCHECK_MSSQL_SA_PASSWORD`, `WEFTCHECK_REQUIRE_MSSQL=1` | an existing server only: CI starts SQL Server 2022 CU27 (Developer edition), pinned by digest, with a password generated and masked for the job. The testkit creates each database with a UTF-8 collation and snapshot isolation, and a least-privilege login. |
| CockroachDB | `WEFTCHECK_CRDB_BIN` (the directory holding `cockroach`), `WEFTCHECK_REQUIRE_CRDB=1` | a secure-mode single node with its own CA; root works through `cockroach sql` with a client certificate, and tests connect as a password user over TLS. CI downloads the official binary and checks a pinned SHA-256. |
| MongoDB | `WEFTCHECK_MONGOD_BIN` (the directory holding `mongod`), `WEFTCHECK_REQUIRE_MONGODB=1` | a single-node replica set (`rs0`) with a key file, authentication and TLS from its own RSA CA, started in a temporary directory. The root user is created through the localhost exception, and tests connect as a least-privilege user. CI downloads the official build (Linux and Windows) and checks a pinned SHA-256. |
| Redis, Valkey | `WEFTCHECK_REDIS_BIN` / `WEFTCHECK_VALKEY_BIN` (the directory holding `redis-server` / `valkey-server`), `WEFTCHECK_REQUIRE_REDIS=1` / `WEFTCHECK_REQUIRE_VALKEY=1` | a standalone server per test in a temporary directory, without persistence, on two loopback ports: plaintext, and TLS with a certificate from its own CA. The `default` user has a fixed throwaway test password (as in the other test kits) and does setup; tests connect as `weft`, an ACL user with only the destination rules of docs/connectors/redis.md. The start waits at most 30 s for `PING`, fails with the log tail if the server exits, and shuts it down with `SHUTDOWN NOSAVE` (then kills it) afterwards. CI builds Redis 8.12.2 from the release tarball (SHA-256 checked against redis/redis-hashes, `make -C src BUILD_TLS=yes`: the server only, without the bundled modules) and downloads the official Valkey 9.2.2 build (SHA-256 checked); neither has a Windows build. |
| YugabyteDB | `WEFTCHECK_YB_CONTAINER` (the name of a running container), `WEFTCHECK_REQUIRE_YB=1` | an existing server only (no Windows build; about a minute to start, so the tests share it): CI starts `yugabytedb/yugabyte:2026.1.3.3-b3`, pinned by digest, one node with `yugabyted start --secure` on the host network, so its generated certificate names 127.0.0.1. Setup runs as the `yugabyte` superuser through `ysqlsh` inside the container, which reads the generated password there; the CA is copied out with `docker cp`. Tests connect as a password user over TLS, each in its own databases. The testkit waits at most 240 s for a YSQL session. |

### `ci/engines.sh`

The script runs the same tests engine by engine; it does not replace `cargo test --workspace`, which CI runs. Use
it with Git Bash on Windows.

| Command | What it does |
|---|---|
| `ci/engines.sh list [--porcelain]` | Each engine, whether this machine is configured for it, the platforms it runs on, and the variables that configure it. An evaluated engine would be listed as `evaluation`; none is now. |
| `ci/engines.sh ci` | The engines each CI job requires, read from the `WEFTCHECK_REQUIRE_*` variables in `.github/workflows/ci.yml`. |
| `ci/engines.sh run ENGINE...` | Runs those engines' test targets, then the cross-engine matrix, with their `REQUIRE` variables set. A missing engine fails before cargo starts. |
| `ci/engines.sh available [--require ENGINE]...` | Runs every configured engine and prints `SKIP:` for each of the others. A `--require`d engine that is missing fails. |

- **Exit codes:** 0 when every test that ran passed; 1 when a test failed; 2 when a required engine is not
  configured; 64 for a usage error.
- **Covered:** the summary lists as covered only the engines that ran with `REQUIRE` set. A missing server would
  have failed those tests, not skipped them.
- **Not covered:** the summary lists every `SKIPPED` line separately, so skips are never counted as coverage.
  These are tests of other engines in the same packages, or matrix paths to unconfigured engines.
- **MySQL and MariaDB** share `WEFTCHECK_REQUIRE_MYSQL`, so the script runs either one only when both are
  configured.
- **Script tests:** `weftcheck-connectors/tests/engines_script.rs` checks that the script's table is
  `Engine::ALL`, plus any evaluation rows (each must be a candidate). It also checks the detection, the exit codes, and that a missing
  required engine stops the run before any test. CI runs it on Linux and Windows, and runs `shellcheck`.

Per-connector suites:
- `weftcheck-cli/tests/cockroach.rs`, through the real binary, covers:
  - discovery of CockroachDB types and hidden columns;
  - an end-to-end run with verification, and a tampered value detected;
  - TLS: `disable` refused by a secure node, `verify-full` without the CA refused, `require` accepted;
  - a wrong password refused, with neither password in any output;
  - the run lock;
  - a process abort at every failpoint, then an exact resume.
- `weftcheck-cli/tests/yugabyte.rs` covers the same for YugabyteDB, and also:
  - a range-sharded source copied into hash-sharded destination tables;
  - a hash-sharded source refused (E122), and `engine = "postgres"` on YugabyteDB refused with nothing written;
  - a SELECT-only role as the source.

  The refusal of a server without advisory locks needs a server started with the flag off (it cannot be changed per
  database), so it is lab evidence (docs/3.1/yugabytedb.md), not part of this suite.
- `weftcheck-connectors/tests/identity.rs` checks that PostgreSQL and CockroachDB servers are each refused under the
  other's engine name (ADR-015).
- `ci/bench/postgres-family.sh` (Linux, Docker) times copy and verification between PostgreSQL and YugabyteDB; it is
  a benchmark, not a test ([3.1/benchmarks.md](3.1/benchmarks.md)).
- `weftcheck-redis/tests/redis.rs` runs on both servers and across them (docs/compatibility.md lists what it
  covers), comparing every key with the servers' own commands (`TYPE`, `PEXPIRETIME`, `GET`, `HGETALL`, `LRANGE`,
  `SMEMBERS`, `ZRANGE`, `XRANGE`, `XINFO STREAM`), not through the connector.
- `weftcheck-connectors/tests/matrix.rs` runs the shared workflow for every listed path: discover, compile, copy in
  several batches, verify, tamper with one value, then verify again, which must fail.

## Regression policy

Every defect found becomes a test that fails before the fix. Tests are never weakened to pass. A test that is wrong
is fixed, and the reason is recorded in the commit.

## Critical invariants

1. A completed run applied every batch exactly once (no duplicate, no gap) — E3.
2. Verification passes on a correct migration and fails, naming the key, on every seeded fault — E1.
3. The checker refuses every lossy implicit conversion and every unacknowledged relationship drop — E2.
4. Equal canonical values have equal encodings; different values have different encodings.
5. Weftcheck never issues a destructive statement and never writes to the source.
6. No secret appears in any output; no row value appears in reports or logs, except the keys and the stated
   exceptions in [security.md](security.md).
