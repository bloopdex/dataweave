# YugabyteDB evaluation (3.0)

**Question.** Can Weftcheck support YugabyteDB YSQL, and with what architecture: the existing PostgreSQL connector
as it is, the PostgreSQL connector with a YugabyteDB engine of its own (as for CockroachDB), or a new connector?
The decision is [ADR-013](../adr/013-yugabytedb.md).

**Method.**
- **Documentation:** the vendor documentation, read 2026-12 (sources at the end).
- **Test:** the existing PostgreSQL connector, unchanged, against a real YugabyteDB server in Linux CI. The test
  is `crates/weftcheck-connectors/tests/yugabyte.rs`.
  - **Server:** the official image `yugabytedb/yugabyte:2026.1.3.3-b3`, pinned by digest, one node, started
    with `yugabyted`.
  - **Fail-closed:** `WEFTCHECK_REQUIRE_YB=1` makes a missing server a failure.
  - **Output:** each check prints a `finding:` line, and the test fails if any check fails. A last line,
    `observation:`, records query plans without judging them.
- **Server reported:** `PostgreSQL 15.12-YB-2026.1.3.3-b0 on x86_64-pc-linux-gnu`.

## Results

Linux CI, PR #31, all checks green:

| Check | Result |
|---|---|
| Identity | `version()` contains `-YB-`; the PostgreSQL connector itself does not look. |
| Wire protocol and authentication | The `postgres` client connects and runs simple and extended queries. Only the server's default (no authentication, no TLS) was exercised. |
| Catalog discovery | The connector's pg_catalog queries ran unchanged. Every type mapped to the same canonical type as on PostgreSQL: `int`, `bigint`, `numeric(12,2)`, `varchar(n)`, `text`, `timestamp`, `timestamptz`, `boolean`, `bytea`, `uuid`, `jsonb`, `double precision`, `date`. The primary key and the foreign key were found. |
| YugabyteDB → YugabyteDB | Copied (3 + 3 rows in batches of 2) and verified: passed. A value changed afterwards was found. |
| PostgreSQL 18 → YugabyteDB | The same. |
| YugabyteDB → PostgreSQL 18 | The same. |
| Run lock | The session advisory lock (`pg_try_advisory_lock`) excludes a second process, and is released when its session ends. |
| Snapshot reads | `REPEATABLE READ, READ ONLY`: a row inserted by another session during the snapshot is not seen. |
| Values covered | Unicode beyond the BMP, a tab and a newline, empty and non-empty `bytea`, the `bigint` extremes, `NaN` and `-1e308`, dates from year 1000 to 9999, and microsecond timestamps with an offset. |

The CI log of the `test-linux` job has the `finding:` lines verbatim.

## Findings by area

- **Wire and SQL.** YSQL reuses PostgreSQL's query layer (15.12 in this version). The connector worked unchanged:
  - its `INSERT … SELECT FROM unnest(…)` batch writes;
  - its row-value keyset predicates;
  - `CREATE SCHEMA/TABLE IF NOT EXISTS` for the ledger, with identity columns, foreign keys and `jsonb`.
- **Identity.** YugabyteDB answers `SELECT version()` with a PostgreSQL version followed by `-YB-<release>`. A
  PostgreSQL connection cannot tell the difference unless it looks, and today the connector does not.
- **Transactions and isolation.**
  - YSQL has Serializable, Snapshot (= `REPEATABLE READ`) and Read Committed.
  - Read Committed maps to Snapshot unless `yb_enable_read_committed_isolation` is set. yugabyted sets it by
    default for new universes from 2025.2.
  - The connector names `REPEATABLE READ` explicitly, so this flag does not change its snapshots.
  - Each batch's rows and its ledger record commit in one distributed transaction (criterion (a)). That held in
    the copy above. A crash between write and commit was **not** exercised; the CockroachDB suite does that
    exercise at every failpoint.
- **Read restarts.**
  - A YugabyteDB read can fail with `Restart read required` (SQLSTATE 40001) when concurrent writes land within the
    clock-skew window (default 500 ms).
  - Inside a `REPEATABLE READ` transaction, only the first statement is retried by the server. A long source
    snapshot under concurrent writes can therefore fail partway.
  - The failure is safe: a run stops and resumes from its ledger, and a verification errors instead of passing.
    But it is avoidable: `READ ONLY, DEFERRABLE` waits out the skew once and does not restart.
  - The connector does not use `DEFERRABLE`. Not exercised: the test has no concurrent write load.
- **Locks.**
  - Advisory locks exist from v2025.1, enabled by default (`ysql_yb_enable_advisory_locks`). Before that,
    YugabyteDB refused them.
  - They work on 2026.1.3.3 (above). A server with the flag off, or an older release, would refuse
    `pg_try_advisory_lock`. The run would then fail with that error before writing anything.
- **Sharding and paging.**
  - YSQL shards the first primary-key column by hash unless the key is declared `ASC`/`DESC`, or a compatibility
    flag makes range the default.
  - On a hash-sharded key, rows are stored in hash order, so `ORDER BY key` and key ranges cannot be served in
    key order from the primary index (confirmed below).
  - Verification reads the source once per batch range (`verify.rs`). A plan that scans the whole table for each
    range makes verification quadratic: about N²/B rows read for N rows in batches of B. The copy reads the table
    once, but must sort it.
  - The plans observed in CI:
    - `PRIMARY KEY (id)`: `Sort ← Seq Scan, Storage Filter: ((id > 10) AND (id <= 20))`. Every page scans the
      whole table, filtered in storage, then sorts. This is the quadratic case.
    - `PRIMARY KEY (id ASC)`: `Index Scan using paged_range_pkey, Index Cond: ((id > 10) AND (id <= 20))`. A range
      read, as on PostgreSQL.
  - The plans come from `EXPLAIN` on 1,000 rows. The volume itself was not measured.
- **Catalog.** pg_catalog and information_schema answered every query the connector makes. YugabyteDB-only
  properties (sharding, tablets, colocation) are in `yb_table_properties()`, which the connector does not read.
- **Errors.** SQLSTATEs are PostgreSQL's, so the connector's error mapping applies. The YugabyteDB-specific ones
  that matter are 40001 (read restart, transaction conflict), which needs a retry.
- **Unsupported or different.** None of these are used by the connector:
  - DDL isolation is weaker than PostgreSQL's while object locks are being completed. The connector's only DDL is
    the `IF NOT EXISTS` ledger, created before any batch.
  - Some PostgreSQL features differ (for example tablespaces, some index methods).

## Not covered by this evaluation

| Area | Why it matters before registering |
|---|---|
| A crash at every failpoint, then resume | The effectively-once claim (ADR-005) on a distributed commit |
| TLS (`require`, `verify-full`) and password authentication, wrong password never shown | The CI server runs without either; a secure-mode server is needed |
| Least-privilege source and destination roles | The descriptor states privileges, so they must be tested |
| Every matrix path to and from YugabyteDB (MySQL, MariaDB, TiDB, SQL Server, SQLite, CockroachDB, MongoDB) | ADR-011: a path is listed only with its test |
| Volume (≥ 100k rows) on hash and range keys | The paging finding above |
| Read restarts under concurrent writes | The snapshot finding above |
| Multi-node clusters | One node does not exercise distributed transactions across tablets |

## Conclusion

The existing PostgreSQL connector works against YugabyteDB YSQL without code changes, for the workflow
measured here. A new connector is not justified. YugabyteDB is not registered in 3.0: ADR-013 lists what
registration needs.

## Sources

- Explicit locking (advisory locks, v2025.1+, on by default): https://docs.yugabyte.com/stable/explore/transactions/explicit-locking/
- Isolation levels (Read Committed mapping, 2025.2 yugabyted default): https://docs.yugabyte.com/stable/explore/transactions/isolation-levels/
- Read restart errors (`DEFERRABLE`, first-statement retries): https://docs.yugabyte.com/stable/architecture/transactions/read-restart-error/
- Primary keys and sharding (hash first column by default): https://docs.yugabyte.com/stable/explore/ysql-language-features/indexes-constraints/primary-key-ysql/
- Configurable data sharding: https://docs.yugabyte.com/stable/explore/going-beyond-sql/data-sharding/
- yugabyted reference (`--secure`, credentials file): https://docs.yugabyte.com/stable/reference/configuration/yugabyted/
