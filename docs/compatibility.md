# Compatibility matrix

A path is **supported** only when a complete migrate-and-verify workflow for it is tested against real servers. Two
connectors existing is not enough. The matrix is code (`weftcheck_core::compat::MATRIX`). A spec naming any other
pair is refused with E003, with the reason and the destinations the source can reach. `weftcheck connectors` prints
the matrix, `weftcheck connectors SOURCE DESTINATION` checks one pair, and `--json` gives the whole document as JSON.

A path's status is **supported**, or **supported with limitations** when its notes say what it does not preserve.
Nothing else is listed: an engine pair without an end-to-end test is refused, not offered as experimental
(ADR-011). Engines that were evaluated but are not implemented are listed with their reason in `weftcheck
connectors` and docs/3.0/database-research.md.

| from \ to | PostgreSQL | MySQL | MariaDB | SQLite | CockroachDB | TiDB | SQL Server |
|---|---|---|---|---|---|---|---|
| **PostgreSQL** | tested | tested | tested | tested | tested | tested (Linux) | tested (Linux) |
| **MySQL** | tested | tested | tested | tested | tested | tested (Linux) | tested (Linux) |
| **MariaDB** | tested | tested | tested | tested | tested | tested (Linux) | tested (Linux) |
| **SQLite** | tested | tested | tested | tested | tested | tested (Linux) | tested (Linux) |
| **CockroachDB** | tested | tested | tested | tested | tested | tested (Linux) | tested (Linux) |
| **TiDB** | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) |
| **SQL Server** | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) | tested (Linux) |

"Linux" marks the paths whose server runs only in the Linux CI job: TiDB has no Windows build, and SQL Server runs
as a Linux container. The Windows job and a Windows workstation skip them with a `SKIPPED` notice.

Versions tested:

| Engine | Locally (Windows 11) | CI (ubuntu-24.04) |
|---|---|---|
| PostgreSQL | 18.7 | the runner's PostgreSQL |
| MySQL | 8.4.13 | `mysql:8.4` service container |
| MariaDB | 11.8.10 | `mariadb:11.8` service container |
| SQLite | bundled with `rusqlite` | bundled with `rusqlite` |
| CockroachDB | 26.4.3 (official Windows binary, secure mode) | 26.4.3 (official Linux binary, secure mode; also on windows-2025) |
| SQL Server | not available (container only) | 2022 CU27 (`mcr.microsoft.com/mssql/server` pinned by digest, Developer edition) |
| TiDB | not available (no Windows build) | 8.5.8 (`pingcap/tidb` pinned by digest, `auto-tls`) |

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
`WEFTCHECK_REQUIRE_MYSQL=1`, `WEFTCHECK_REQUIRE_CRDB=1`, `WEFTCHECK_REQUIRE_TIDB=1` and `WEFTCHECK_REQUIRE_MSSQL=1`, so a missing server fails
the build instead of skipping.

The engine-specific behaviour is tested per connector:

| Connector | Tests |
|---|---|
| MySQL, MariaDB and TiDB | `crates/weftcheck-mysql/tests/mysql.rs`, run against each configured server (TiDB skips the checks that do not apply: read-only session flag, non-InnoDB refusal):<ul><li>every supported type round-trips exactly;</li><li>authentication failures never show the password;</li><li>read-only sources;</li><li>engine mismatch;</li><li>values refused before writing (range, precision);</li><li>non-InnoDB tables refused;</li><li>the destination lock;</li><li>a failed batch commits nothing and the run resumes;</li><li>TLS without plaintext fallback.</li></ul> |
| SQL Server | `crates/weftcheck-mssql/tests/mssql.rs`:<ul><li>every supported type discovered and round-tripped exactly, including a 100,000-character value, computed and rowversion columns;</li><li>values SQL Server would alter refused per row (UTF-16 length, non-ASCII in a Latin-1 varchar, datetime ticks, binary padding);</li><li>sub-microsecond values stop the run;</li><li>identity values kept with IDENTITY_INSERT switched off afterwards;</li><li>wrong password never shown;</li><li>TLS without plaintext fallback;</li><li>the run lock;</li><li>a failed batch commits nothing and the run resumes;</li><li>snapshot isolation required, with the fix in the error.</li></ul> |
| PostgreSQL | `crates/weftcheck-postgres/tests/` (1.0 suite) |
| SQLite | the source unit tests plus the matrix |

## Not supported

See [docs/2.0/database-research.md](2.0/database-research.md) for why.

| Engine | Status |
|---|---|
| SQL Server, MongoDB, DynamoDB | Planned |
| CSV/JSON files, Parquet | Planned, as sources |
| Oracle, Couchbase, Redis, Elasticsearch/OpenSearch, Cassandra, JDBC | Unsupported |

## Known limits of supported paths

- **MariaDB ed25519 authentication** is not supported: the driver feature pulls a crate under advisory
  RUSTSEC-2026-0620. MariaDB accounts must use `mysql_native_password`, the MariaDB default.
- **MySQL and MariaDB TLS** (`verify-full`) trusts the Mozilla root store (`webpki-roots`) plus `ca_file`, not the
  operating system's store.
- **TEXT and BLOB byte limits.** MySQL `TEXT`/`BLOB` limits are bytes, not characters. A value that is too long is
  refused by the server (strict mode), which fails the batch. It is not truncated.
- **`BINARY(n)` padding.** `BINARY(n)` pads shorter values with zero bytes. Verification reports such rows as
  changed.
