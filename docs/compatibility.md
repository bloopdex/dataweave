# Compatibility matrix

A path is **supported** only when a complete migrate-and-verify workflow for it is tested against real servers. Two
connectors existing is not enough. The matrix is code (`weftcheck_core::compat::MATRIX`). A spec naming any other
pair is refused with E003, with the reason and the destinations the source can reach. `weftcheck connectors` prints
the matrix, `weftcheck connectors SOURCE DESTINATION` checks one pair, and `--json` gives the whole document as JSON.

A path's status is **supported**, or **supported with limitations** when its notes say what it does not preserve.
Nothing else is listed: an engine pair without an end-to-end test is refused, not offered as experimental
(ADR-011). Engines that were evaluated but are not implemented are listed with their reason in `weftcheck
connectors`, docs/3.0/database-research.md and docs/3.0/ecosystem-research.md (see "Not supported" below).

| from \ to | PostgreSQL | MySQL | MariaDB | SQLite | CockroachDB | YugabyteDB | TiDB | SQL Server | MongoDB | Redis | Valkey |
|---|---|---|---|---|---|---|---|---|---|---|---|
| **PostgreSQL** | tested | tested | tested | tested | tested | tested (Linux) | tested (Linux) | tested (Linux) | limited | — | — |
| **MySQL** | tested | tested | tested | tested | tested | tested (Linux) | tested (Linux) | tested (Linux) | limited | — | — |
| **MariaDB** | tested | tested | tested | tested | tested | tested (Linux) | tested (Linux) | tested (Linux) | limited | — | — |
| **SQLite** | tested | tested | tested | tested | tested | tested (Linux) | tested (Linux) | tested (Linux) | limited | — | — |
| **CockroachDB** | tested | tested | tested | tested | tested | tested (Linux) | tested (Linux) | tested (Linux) | limited | — | — |
| **YugabyteDB** | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | limited (Linux) | — | — |
| **TiDB** | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | limited (Linux) | — | — |
| **SQL Server** | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | limited (Linux) | — | — |
| **MongoDB** | limited | limited | limited | limited | limited | limited (Linux) | limited (Linux) | limited (Linux) | limited | — | — |
| **Redis** | — | — | — | — | — | — | — | — | — | limited (Linux) | limited (Linux) |
| **Valkey** | — | — | — | — | — | — | — | — | — | limited (Linux) | limited (Linux) |

"Linux" marks the paths whose server runs only in the Linux CI job: TiDB has no Windows build, and SQL Server runs
as a Linux container. The Windows job and a Windows workstation skip them with a `SKIPPED` notice.

"limited" marks the paths to and from MongoDB, which are supported with limitations. A document is not a row:
the mapping goes through the collection's `$jsonSchema` validator and one Json column for every other field (ADR-012,
docs/connectors/mongodb.md). `weftcheck connectors mongodb postgres` prints each path's notes.

Redis and Valkey paths run only among themselves ("—": refused with E003). A keyspace is a table of key, type,
value and absolute expiry time, with no relational shape (ADR-012, docs/connectors/redis.md). The four paths are
"limited": there are no snapshot reads, so writes to the source during a run make verification not established,
and stream consumer groups are not copied. Neither server has a Windows build, so they run in the Linux CI job only.

Versions tested:

| Engine | Locally (Windows 11) | CI (ubuntu-24.04) |
|---|---|---|
| PostgreSQL | 18.7 | the runner's PostgreSQL |
| MySQL | 8.4.13 | `mysql:8.4` service container |
| MariaDB | 11.8.10 | `mariadb:11.8` service container |
| SQLite | bundled with `rusqlite` | bundled with `rusqlite` |
| CockroachDB | 26.4.3 (official Windows binary, secure mode) | 26.4.3 (official Linux binary, secure mode; also on windows-2025) |
| YugabyteDB | not available (no Windows build) | 2026.1.3.3 (`yugabytedb/yugabyte` pinned by digest, one node, secure mode) |
| SQL Server | not available (container only) | 2022 CU27 (`mcr.microsoft.com/mssql/server` pinned by digest, Developer edition) |
| TiDB | not available (no Windows build) | 8.5.8 (`pingcap/tidb` pinned by digest, `auto-tls`) |
| MongoDB | 8.0.40 (official Windows build, single-node replica set) | 8.0.40 (official Linux build, pinned by SHA-256, single-node replica set; also on windows-2025) |
| Redis | not available (no Windows build) | 8.12.2 (built from the release tarball with TLS, SHA-256 checked against redis/redis-hashes, standalone) |
| Valkey | not available (no Windows build) | 9.2.2 (official `noble` build, SHA-256 checked against the published checksum, standalone) |

## What "tested" means

The evidence is `crates/weftcheck-connectors/tests/matrix.rs::every_listed_path_migrates_and_verifies`. For every
path in the matrix it:

1. creates the fixture schema on both engines. The fixture has two tables and a foreign key, and covers:
   - decimals at the scale limit;
   - microsecond timestamps;
   - dates down to 1000-01-01;
   - booleans;
   - bytes including `00`, `ff` and the empty value;
   - Unicode and emoji;
   - tabs, newlines and trailing spaces;
   - NULLs.
2. discovers both schemas and compiles the mapping.
3. copies the data in batches of 2, so keyset paging crosses pages.
4. verifies; this must **pass**.
5. changes one destination value behind Weftcheck's back.
6. verifies again; this must **fail** and report exactly that row's `email` as changed.

The test refuses to run if a listed path names any other evidence. On Linux, CI sets `WEFTCHECK_REQUIRE_PG=1`,
`WEFTCHECK_REQUIRE_MYSQL=1`, `WEFTCHECK_REQUIRE_CRDB=1`, `WEFTCHECK_REQUIRE_TIDB=1`, `WEFTCHECK_REQUIRE_MSSQL=1`, `WEFTCHECK_REQUIRE_MONGODB=1`, `WEFTCHECK_REQUIRE_REDIS=1` and
`WEFTCHECK_REQUIRE_VALKEY=1`, so a missing server fails the build instead of skipping. On MongoDB, the fixture is two collections with validators, with timestamps and
dates as strings and NULLs as absent fields. On Redis and Valkey, it is two keyspaces (`c:` for customers as hashes, one with an
expiry time; `o:` for orders as a string, a list with a duplicate and a sorted set), over TLS with `verify-full`; the
tampered value is a hash field, reported as a changed `value`.

The engine-specific behaviour is tested per connector:

| Connector | Tests |
|---|---|
| MySQL, MariaDB and TiDB | `crates/weftcheck-mysql/tests/mysql.rs`, run against each configured server (TiDB skips the checks that do not apply: read-only session flag, non-InnoDB refusal):<ul><li>every supported type round-trips exactly;</li><li>authentication failures never show the password;</li><li>read-only sources;</li><li>engine mismatch;</li><li>values refused before writing (range, precision);</li><li>non-InnoDB tables refused;</li><li>the destination lock;</li><li>a failed batch commits nothing and the run resumes;</li><li>TLS without plaintext fallback.</li></ul> |
| SQL Server | `crates/weftcheck-mssql/tests/mssql.rs`:<ul><li>every supported type discovered and round-tripped exactly, including a 100,000-character value, computed and rowversion columns;</li><li>values SQL Server would alter refused per row (UTF-16 length, non-ASCII in a Latin-1 varchar, datetime ticks, binary padding);</li><li>sub-microsecond values stop the run;</li><li>identity values kept with IDENTITY_INSERT switched off afterwards;</li><li>wrong password never shown;</li><li>TLS without plaintext fallback;</li><li>the run lock;</li><li>a failed batch commits nothing and the run resumes;</li><li>snapshot isolation required, with the fix in the error.</li></ul> |
| MongoDB | `crates/weftcheck-mongodb/tests/mongodb.rs`:<ul><li>every BSON type discovered from the validator and round-tripped exactly, other fields through `document`;</li><li>relational values BSON cannot hold rejected per row;</li><li>standalone servers, unvalidated destinations (E121), mixed `_id` types and invariants (E009) refused;</li><li>wrong password never shown;</li><li>TLS without plaintext fallback;</li><li>a source needs only `read`;</li><li>the lease lock;</li><li>a failed batch leaves nothing and the run resumes;</li><li>reads see one snapshot, and dangling references are found.</li></ul> |
| Redis and Valkey | `crates/weftcheck-redis/tests/redis.rs`, on each server and across them:<ul><li>every type and its edge cases round-trip byte for byte with their absolute expiry times, Redis → Redis, Valkey → Valkey, Redis → Valkey and Valkey → Redis, checked with the servers' own commands;</li><li>15 kinds of corruption each reported as exactly one missing, unexpected or changed key, with the changed column;</li><li>source keys changed, added, removed or expired after the copy make verification not established;</li><li>20,000 keys paged through SCAN beside out-of-scope keys, and an empty keyspace;</li><li>existing keys never overwritten, a failed batch removes its own keys, the run resumes;</li><li>the run lock;</li><li>wrong or missing password never shown, TLS `require`/`verify-full` without plaintext fallback, engine identification, a read-only ACL user as source and refused as destination;</li><li>oversized values and hash field expiry times refused; consumer groups not copied.</li></ul> |
| PostgreSQL | `crates/weftcheck-postgres/tests/` (1.0 suite) |
| SQLite | the source unit tests plus the matrix |

## Not supported

Naming one of these engines in a spec is refused with its status and reason (E010). `weftcheck connectors` and the
dashboard's Ecosystem page list each with its reason. [docs/3.0/ecosystem-research.md](3.0/ecosystem-research.md)
gives the evidence and references.

| Status | Engines |
|---|---|
| Planned | Firebird, Amazon DynamoDB, DuckDB |
| Evaluated, deferred | Amazon Aurora, Oracle Database, SingleStore, Couchbase, Azure Cosmos DB, Aerospike, Apache Cassandra, ScyllaDB, Elasticsearch, OpenSearch, ClickHouse |
| Needs research | Google AlloyDB, Vitess, PlanetScale, Amazon DocumentDB, Google Firestore, Snowflake, Google BigQuery, Amazon Redshift, Databricks SQL |
| Unsupported | IBM Db2, H2, HSQLDB, RavenDB, Apache HBase, Google Bigtable, Apache Druid |

Outside the engine list, CSV, JSON and Parquet files are planned as sources, and JDBC is unsupported.

## Known limits of supported paths

- **MariaDB ed25519 authentication** is not supported: the driver feature pulls a crate under advisory
  RUSTSEC-2026-0620. MariaDB accounts must use `mysql_native_password`, the MariaDB default.
- **MySQL and MariaDB TLS** (`verify-full`) trusts the Mozilla root store (`webpki-roots`) plus `ca_file`, not the
  operating system's store.
- **TEXT and BLOB byte limits.** MySQL `TEXT`/`BLOB` limits are bytes, not characters. A value that is too long is
  refused by the server (strict mode), which fails the batch. It is not truncated.
- **`BINARY(n)` padding.** `BINARY(n)` pads shorter values with zero bytes. Verification reports such rows as
  changed.
