# YugabyteDB in 3.1: evaluation and registration evidence

- Decision record: [ADR-013](../adr/013-yugabytedb.md) (amendment "3.1, registration"); identity:
  [ADR-015](../adr/015-postgresql-family-server-identity.md). User documentation:
  [connectors/yugabytedb.md](../connectors/yugabytedb.md).
- Server: `yugabytedb/yugabyte:2026.1.3.3-b3`, pinned by digest, one node, `yugabyted`, on GitHub's ubuntu-24.04
  runners. `version()`: `PostgreSQL 15.12-YB-2026.1.3.3-b0 on x86_64-pc-linux-gnu, compiled by clang version 21.1.1`.
- Kinds of evidence, as used below:
  - **CI test**: a test in `cargo test --workspace` with `WEFTCHECK_REQUIRE_YB=1`; a missing server fails it.
  - **Lab**: a throwaway workflow on the `lab/yb-3.1` branch (never merged) that prints raw observations. Runs
    52020034188 (identity, flags, plans, snapshot latency), 52020558753 (privileges, read restarts, secure mode),
    52031408224 and 52032121047 (snapshot modes against a writer, key-range pages, benchmarks), 52035146797 (a
    server started with advisory locks off, without yugabyted, which forces them on).
  - **Docs**: YugabyteDB's documentation, cited.

## ADR-013 requirements

| Requirement (ADR-013 point 3) | Implementation | Evidence | Status |
|---|---|---|---|
| Identity: `yugabytedb` refuses a server that is not YugabyteDB | `identity.rs`: `-YB-` in `version()` and `yb_servers()` | unit tests; CI: PostgreSQL and CockroachDB refused under other names (`tests/identity.rs`) | done, CI test |
| Identity: `postgres` refuses YugabyteDB, hint `yugabytedb` | same | CI: `a_hash_sharded_source_is_refused_and_postgres_is_not_yugabytedb` (nothing written to the destination) | done, CI test |
| Snapshots: read-only, deferrable | `SERIALIZABLE, READ ONLY, DEFERRABLE` (below) | lab 52031408224; CI suite runs every verification in it | done, CI test + lab |
| Minimum version 2025.1 | refused at connect, with the reason | unit tests (2.20, 2024.1, 2024.2 refused; 2025.1, 2025.2, 2026.1 accepted) | done, unit test; only 2026.1.3.3 run for real |
| Advisory-lock flag | a destination where an advisory lock is refused is itself refused (the connector tries one; the setting `yb_enable_advisory_locks` does not follow the flag) | lab: a server started with `ysql_yb_enable_advisory_locks=false` (the flag cannot be changed per database: "cannot be changed now"); CI: `only_one_run_holds_the_lock` shows the lock excludes | done; refusal lab-tested (run 52035146797: "advisory locks are disabled", exit 2), exclusion CI-tested |
| Hash-key decision | source: E122; destination: accepted | lab EXPLAIN and page timings (below); CI: E122 refusal, range source into hash destination | done, CI test + lab |
| CLI suite like CockroachDB's | `crates/weftcheck-cli/tests/yugabyte.rs` | types, TLS `disable`/`verify-full` without CA/`require`, wrong password never shown, SELECT-only source role, lock, a crash at every failpoint with an exact resume, tamper | done, CI test |
| Matrix: every listed path | 17 paths in `compat::MATRIX` | `tests/matrix.rs` runs each against the secure server | done, CI test |
| Docs | connector page, compatibility table, descriptor limitations | this page, connectors/yugabytedb.md, compatibility.md, limitations.md | done |

## Hash-sharded keys

YSQL shards a primary key by hash unless a column is declared `ASC` or `DESC`
(`yb_table_properties(oid).num_hash_key_columns` > 0). Weftcheck reads a source by key range, to copy
(`WHERE key > $last ORDER BY key LIMIT n`) and to verify (one range per batch).

Measured in lab run 52031408224, 200,000 rows, `SELECT id FROM t WHERE id > $k ORDER BY id LIMIT 1000`:

| Key | One page (EXPLAIN ANALYZE, k = 100,000) | 20 consecutive pages |
|---|---|---|
| `PRIMARY KEY (id ASC)` (range) | Index Scan, 1,000 rows read, 1.6 ms | 135 ms |
| `PRIMARY KEY (id)` (hash) | Seq Scan with a storage filter, 100,000 rows read, then a top-N sort, 98 ms | 1,925 ms |

A hash page reads every row above the key, so a full copy reads about n²/2 rows. Rounds 1 and 2 showed the same
plans at 300,000 rows (about 1 ms against 163–289 ms per page).

Reading in hash order (`yb_hash_code`) could be linear, but it is not key order, which the copy's resume point and
the verification merge both need. Decision: a source table must have a range-sharded primary key and be read by it
(E122). A destination is scanned once, in key order, so a hash-sharded destination costs one sort per verification
(lab round 1: a full ordered scan of 300,000 rows took 364 ms on a hash key, 177 ms on a range key).

## Snapshots and read restarts

YugabyteDB's documentation recommends `SERIALIZABLE READ ONLY DEFERRABLE` for long reads: the statement waits out the
maximum clock skew (`max_clock_skew_usec`, 500 ms by default), and "using DEFERRABLE will avoid a read restart error
altogether" (https://docs.yugabyte.com/stable/architecture/transactions/read-restart-error/). The page does not say
the same of `REPEATABLE READ`.

Lab runs 52031408224 and 52032121047: 40 full scans over about 8 s in one transaction, one node, while a writer ran
6,000 autocommit updates and inserts on the same table:

| Mode | Effective isolation | Scans | Writer errors |
|---|---|---|---|
| `REPEATABLE READ, READ ONLY` | repeatable read | 40 identical, both runs | 0 |
| `REPEATABLE READ, READ ONLY, DEFERRABLE` | repeatable read | 40 identical, both runs | 0 |
| `SERIALIZABLE, READ ONLY, DEFERRABLE` | serializable | 40 identical, both runs | 0 |
| `SERIALIZABLE, READ ONLY` | serializable | first run aborted ("Restart read required"); second run 40 identical | 0 |

Read restarts are a matter of timing: two runs are not enough to show that a mode never hits one, only that one
non-deferrable mode did. Decision: `SERIALIZABLE, READ ONLY, DEFERRABLE`, the mode the documentation says avoids
them, which in the lab neither restarted nor disturbed the writer. Round 1 measured the deferral at about 0.5 s on the first statement (599 ms against 85 ms for a
`count(*)` of 300,000 rows), once per snapshot.

A snapshot is valid while the server keeps its history: `timestamp_history_retention_interval_sec`, 15 minutes by
default. An older read fails with "snapshot too old" (not reproduced here; documented by YugabyteDB). Weftcheck
then fails the verification with the server's error; it never reports a partial result as a pass.

## Least privilege, TLS, passwords

- Lab round 2: a role with only `SELECT` on the tables reads `version()`, `yb_servers()`,
  `yb_enable_advisory_locks`, `yb_table_properties()` and `pg_index`, and takes an advisory lock. CI runs a whole
  migration with such a role as the source.
- Secure mode (`yugabyted start --secure`): `hostssl all all all md5` only; plaintext is refused ("no pg_hba.conf
  entry … no encryption"). The node certificate names 127.0.0.1 when started with `--advertise_address=127.0.0.1`,
  so `verify-full` works in CI.

## Not tested

- More than one node: leader moves, tablet splits, clock skew between nodes, a node lost during a run.
- A server killed during a run (the CLI suite kills the Weftcheck process, not the server; the PostgreSQL suites
  cover server loss for the shared connector code).
- Snapshot expiry (the 15-minute bound) under a real long verification.
- Colocated databases, tablegroups, YugabyteDB Aeon (managed), YCQL.
- Versions other than 2026.1.3.3; the 2025.1 floor is the advisory-lock release, not a tested version.
- `yb_silence_advisory_locks_not_supported_error`: the connector switches it off at connect, but no server with it on was tested.

## Concurrent DDL

YugabyteDB aborts DDL that races with DDL elsewhere on the cluster, even in another database, with SQLSTATE 40001,
and retries only single statements itself ("query layer retries aren't supported for multi-statement queries issued
via the simple query protocol"). CI met it in two forms: a Weftcheck run creating its ledger while another test created a
database (40001), and `CREATE DATABASE` failing with "Keyspace … already exists" for a new, unique name, after
which the keyspace existed but `pg_database` did not list the database.

- Weftcheck creates its ledger on YugabyteDB one statement at a time, each idempotent (`IF NOT EXISTS`), retrying a
  statement up to 20 times (about 21 s in all) on SQLSTATE 40001. Other engines keep the single multi-statement
  batch.
- Batches and verification issue no DDL. A batch that fails with 40001 fails the run as on any engine; the run
  resumes from the ledger.
- The tests use the shared server one test at a time, so none of their DDL races. Weftcheck runs started
  concurrently against one YugabyteDB cluster are therefore not covered by CI beyond the ledger retry above.
- Running other DDL on the cluster while Weftcheck creates its ledger can still fail the run after the retries; the
  run can be started again.
