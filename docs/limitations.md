# Limitations

What Weftcheck does not do, or does with a stated limit. Each item says what happens if you hit it.

## Scope

- **Engines:** PostgreSQL, MySQL, MariaDB, SQLite, CockroachDB, YugabyteDB, TiDB, SQL Server, MongoDB, Redis and
  Valkey, as sources and as destinations, on the 85 paths in [compatibility.md](compatibility.md) (SQLite destinations:
  STRICT tables, E119; MySQL/MariaDB destinations: InnoDB, E120; YugabyteDB sources: range-sharded primary keys,
  E122). YugabyteDB evidence is from one node; a YugabyteDB snapshot lasts as long as the server keeps its history
  (15 minutes by default), so a longer verification fails ([connectors/yugabytedb.md](connectors/yugabytedb.md)). Every listed pair is tested end to end; the page gives
  the versions and each path's limits. Engines that were evaluated but not implemented are refused with the reason
  (E010).
- **One source table per target.** No joins, no merging several tables into one, no nesting of child rows.
- **Insert only.** No upserts, updates or deletes, ever (ADR-008). A new run needs empty destination tables unless
  `allow_nonempty_destination = true`.
- **No DDL.** Destination tables must exist. Weftcheck creates only its ledger.
- **No CDC or incremental sync.** A run copies a table once. Rows a writer adds to the source during or after the copy
  are not copied. Verification then reports the target as `not_established` (source drift).
- **No parallelism.** One connection per side, one batch at a time. Throughput figures: [performance.md](performance.md).
- **Cycles are refused** (E113), including a table referencing itself. Breaking a cycle needs deferred constraints or
  two passes, which are not in 1.0.

## Mapping language

- **`ref()` needs a single-column destination key** on the referenced target.
- **A filtered-out or rejected parent:**
  - children that `ref()` it make the destination's foreign key fail the batch (SQLSTATE 23503, with a hint);
  - without a destination foreign key, verification reports the reference as dangling.

  Filter the children consistently, or set the reference to NULL with `if()`.
- **Opaque types** (arrays, ranges, intervals, network, geometric and composite types) can be copied only through
  `text()`, and compared as text.
- **Text comparison and ordering** use Unicode code points, which equals PostgreSQL only under the `C` collation.
  A `filter` with `<` on text can select different rows than the same SQL under another collation.
- **`lower`/`upper`** use Unicode's full case mapping (`upper('ß')` is `SS`), not the database collation's.
- **`int()` from text** accepts only ASCII digits with an optional sign. PostgreSQL also accepts surrounding spaces
  and `_` separators.
- **No division**, no regular expressions, no date arithmetic beyond `epoch_ms`/`from_epoch_ms`.

## Types and writes

- **Identity columns:** assigning one is allowed with warning W102, but the sequence is not advanced. Set it after
  the run: `SELECT setval(pg_get_serial_sequence('t', 'id'), max(id)) FROM t`.
- **Row-level security on the destination** (`[INFERRED]`, not tested): inserts work, but verification reads the destination with the same
  role. Rows hidden from that role by a policy are reported as missing.
- **SQLite** has no decimal, boolean, timestamp or UUID types. They are stored in the forms the conversion rules
  give (spec-language.md §4).

## Runs

- **Resume** needs the same specification and a schema that compiles to the same plan:
  - a changed spec is refused, and the refusal shows the changed lines;
  - a schema change is refused and named, but not diffed.

  `weftcheck abandon` gives up the run; nothing is deleted.
- **Exactly once:** every batch is committed together with its ledger record, so each batch is applied at most once
  at any time, and exactly once after a completed run. This is demonstrated by the crash-injection tests (E3) at
  named failpoints and on a server kill. Cross-batch consistency of the copy requires a source that nobody writes
  to during the run; verification detects any violation.
- **Retries:** transient errors are retried 5 times with backoff, then the run fails with exit code 3 and resumes
  on the next `run`. Transient means connection loss, serialization failure, deadlock or server shutdown.

## Verification

- **Verification needs a Weftcheck run in the ledger.** It uses the ledger for the batch boundaries, copy-time
  fingerprints and rejected keys, so a copy made by another tool cannot be verified in 1.0. Phase 0 named this use
  as a way to widen usefulness; it remains an evolution candidate.
- **Drill-down is capped** at 10,000 rows per target, and lists at most 100 entries of each kind. Beyond the cap
  the report says so and gives the number of mismatched buckets as a lower bound.
- **Drift is located per batch range**, not per row. A target with drift is `not_established`, not `failed`.
- **The evaluator is shared** by the run and the verification. A wrong meaning of a function would affect both.
  This is mitigated by the differential tests against PostgreSQL, not by verification itself.
- **Concurrent writers** on either database during verification can cause reported discrepancies. They cannot
  produce a false pass within the snapshots.

## Outputs

- Reports name the **keys** of discrepant rows.
- Invariant results show the scalar each query returned.
- Errors relayed from the database can quote the value the server refused. See [security.md](security.md).
- There is no option to include row values in reports.

## Engines (3.0)

- **Server identity.** The connectors that serve several products over one protocol check which server answered:
  - PostgreSQL and CockroachDB: two signals per product (ADR-015);
  - MySQL, MariaDB and TiDB: the version string. A server whose version names neither MariaDB nor TiDB is taken
    as MySQL;
  - Redis and Valkey: `server_name`.

  A server or proxy that deliberately imitates another product is not detected. TLS `verify-full` authenticates
  the host, not the product.
- **Paths tested only on Linux.** YugabyteDB, TiDB, SQL Server, Redis and Valkey have no Windows build or run as
  Linux containers. Their paths are tested in Linux CI only; on Windows they are skipped with a notice.
- **YugabyteDB evidence is narrow.** It comes from one single-node server, version 2026.1.3.3, on Linux. Multi-node
  clusters, colocated databases, YugabyteDB Aeon and a server with
  `yb_silence_advisory_locks_not_supported_error` on were not tested
  ([3.1/yugabytedb.md](3.1/yugabytedb.md#not-tested)).
- **macOS is built, not tested.** The release builds an `aarch64-apple-darwin` archive, but no test suite runs on
  macOS. The test suites run on Linux and Windows.
- **Limited paths.** Paths to and from MongoDB go through the collection's validator and one Json column for
  other fields (ADR-012). Redis and Valkey have no snapshot reads, so a change after the copy makes verification
  not established. Each path's notes say what it does not preserve.
- **MongoDB** needs a replica set, a validator on each destination collection (E121) and one scalar BSON type
  for `_id`. A snapshot is consistent only within the server's snapshot history window (5 minutes by default).

## Server and dashboard (2.0)

- **One shared workspace.** Connections, migrations and jobs belong to the installation, not to a user or team.
  Roles decide what a user may do, not which objects they see.
- **No job cancellation.** A running job cannot be stopped from the dashboard. Stopping the server interrupts it
  safely, and the next run resumes.
- **No restore endpoint.** A configuration backup restores by hand, through the dashboard or the API. To restore
  everything, copy the data directory back.
- **SQLite connections** are files in `data_dir/sqlite`. The server never opens an arbitrary path.
- **Previews mask by column name.** A secret held in a column with an innocent name is shown.
- **Network reach.** An operator can make the server connect to any host and port named in a connection, and the
  connection test reports whether it was reachable. Restrict the server's egress to the database networks (see
  [2.0/security-review.md](2.0/security-review.md)).
- **One process.** State lives in SQLite with a single connection. The server is not meant to run as several
  replicas behind a load balancer.
- **Live progress polls.** The event stream (SSE) checks the state database every second.
