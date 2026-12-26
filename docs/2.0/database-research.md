# Database research for Weftcheck 2.0

## What a connector must provide

Weftcheck's guarantee rests on three properties of the destination:
- (a) each batch's rows and its ledger record commit atomically in one transaction;
- (b) a session can be refused every statement except reads, inserts and ledger creation;
- (c) a consistent snapshot exists, so verification reads one point in time.

A source needs two things: (d) a read-only consistent snapshot, and (e) stable key order for keyset paging.

A candidate that cannot meet these properties is not "unsupported for now". It cannot keep the product's
promise, so it is classified as such. Facts below come from each vendor's documentation as of 2026-12. Where a
point was not re-verified for this document, it says so.

## Candidates

### Relational

| | PostgreSQL | MySQL (8.4 LTS) | MariaDB (11.8 LTS) | SQLite | SQL Server | Oracle |
|---|---|---|---|---|---|---|
| Protocol | PG wire v3 | MySQL client/server protocol | Same protocol, diverging extensions | In-process library | TDS | Oracle Net (TNS) |
| Rust client | `postgres` (MIT/Apache) | `mysql` 28 (MIT/Apache), pure Rust, rustls with ring | Same crate; `client_ed25519` for MariaDB's ed25519 auth | `rusqlite` (MIT), bundled | `tiberius` (MIT/Apache), async | `oracle` crate needs proprietary Oracle Instant Client libraries |
| Authentication | SCRAM-SHA-256, cert, trust | `caching_sha2_password` (default); `mysql_native_password` disabled by default in 8.4 | `mysql_native_password`, ed25519, unix_socket, PARSEC (11.6+) | File permissions | SQL logins, Windows/Kerberos, Entra ID | Password, Kerberos, wallets |
| Schema discovery | `pg_catalog` | `information_schema` | `information_schema` | `pragma_table_xinfo`, `pragma_foreign_key_list` | `sys.*`, `INFORMATION_SCHEMA` | `ALL_TAB_COLUMNS` etc. |
| Type-system notes | Rich; `numeric` unconstrained; `timestamp(p)` | Unsigned ints; `DATETIME(fsp)` defaults to 0 digits; TIMESTAMP 1970–2038; JSON is binary-normalized; no UUID type | Unsigned ints; `UUID` (10.7+), `INET4/6`; JSON is an alias of LONGTEXT plus `json_valid` check | Dynamic typing unless STRICT | `datetime2(p)`, `datetimeoffset`, `uniqueidentifier`, `money` | `NUMBER`; `DATE` contains a time; empty string is NULL |
| Transactions and snapshot | REPEATABLE READ snapshots | InnoDB: `START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY` | Same | `BEGIN`; WAL readers | SNAPSHOT isolation must be enabled per database | Statement-level read consistency; flashback |
| Pagination | Row-value keyset | Row-value comparison `(a,b) > (?,?)` is supported | Same | Row values (3.15+) | No row-value comparison: expanded OR form | Expanded OR form |
| Bulk writes | `INSERT … SELECT unnest`, COPY | Multi-row `INSERT … VALUES`; at most 65,535 placeholders per statement; `LOAD DATA` (local infile off by default) | Same | Prepared inserts in one transaction | TDS bulk load (`tiberius` supports it) | Array binds |
| Change capture | Logical decoding | Row-based binlog | Binlog | None (triggers only) | CDC or Change Tracking | LogMiner/GoldenGate (licensed) |
| Licence (server) | PostgreSQL licence | GPLv2 (Community) | GPLv2 | Public domain | Proprietary (free Developer and Express editions) | Proprietary (Free edition exists) |
| CI service container | `postgres` | `mysql:8.4` | `mariadb:11.8` | n/a | `mcr.microsoft.com/mssql/server` (Linux only) | `gvenzl/oracle-free` |
| Meets (a)–(e) | yes | yes (InnoDB; MyISAM has no transactions and is refused) | yes (InnoDB) | yes | yes with SNAPSHOT enabled | yes |
| **2.0 decision** | **Kept** | **Implemented** | **Implemented** | **Source added** (it was a destination in 1.0) | **Planned**: async driver, a different paging form, and no local server to test against on this machine | **Unsupported**: needs proprietary client libraries |

### Document and others

| Candidate | Why it does or does not fit | 2.0 decision |
|---|---|---|
| MongoDB | Schemaless, so the canonical model needs a declared projection per collection. Multi-document transactions require a replica set. The driver (Apache-2.0) is async. The server is under SSPL. | **Planned**: a "declared schema" design is needed first. |
| Couchbase | No maintained official Rust SDK was found when this was written (not re-verified). | **Unsupported** |
| Redis | Key-value store, no tabular schema, and transactions are not snapshot reads. | **Unsupported** |
| Elasticsearch / OpenSearch | Search indexes, not systems of record: no multi-document transactions, so (a) fails. | **Unsupported** as destination |
| Cassandra | No multi-partition transactions, so the batch and its ledger record cannot commit together. | **Unsupported** |
| DynamoDB | `TransactWriteItems` caps each transaction at 100 items, so batches would have to be tiny, and it needs AWS credentials. | **Planned (research)** |
| JDBC | A Java API; Weftcheck is a native Rust binary. | **Unsupported** |
| CSV / JSON files | Can be a read-only source with declared types, but files have no snapshot or transaction semantics. | **Planned** as a source |
| Parquet | Typed columns via `arrow`/`parquet`; read-only source. | **Planned** as a source |

## Consequence for the architecture

The connectors added in 2.0 all speak SQL with transactions, so they fit the existing `Source` and `Destination`
traits unchanged. No second migration engine is needed. Engine differences stay in each adapter's catalog mapping
and in `plan::convert`'s range rules, keyed by `Engine`.
