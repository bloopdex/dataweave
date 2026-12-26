# Database research for Weftcheck 3.0

This extends docs/2.0/database-research.md. The criteria are unchanged. docs/3.0/ecosystem-research.md classifies 28 more engines
against the same criteria, with references; the statuses below follow it.

A destination needs:
- (a) each batch's rows and its ledger record committing atomically;
- (b) a session restricted to reads, inserts and ledger creation;
- (c) a consistent snapshot, so verification reads one point in time.

A source needs:
- (d) a read-only consistent snapshot;
- (e) a stable key order for keyset paging.

An engine is implemented only when its connector meets the criteria for the roles it takes, and when an automated
test against a real server proves each path it is listed for. A property that cannot be met becomes a declared
limitation, with a test showing the consequence is reported. It is never silently approximated.

Facts below come from vendor documentation as of 2026-12. The engine-specific behaviors a connector relies on
(advisory locks, catalog coverage, snapshot reads) are confirmed by that connector's tests, not by this table.
Where a test changes a conclusion, the per-engine page in docs/connectors/ records it.

## How each engine can be tested here

The development machine has no Docker, no WSL and no administrator rights. Locally it runs only engines with
portable Windows binaries:
- PostgreSQL, MySQL, MariaDB and SQLite, as in 2.0;
- CockroachDB, which has a Windows binary;
- MongoDB, which has a Windows zip.

Every other engine is tested only in CI, on Linux runners with the vendor's official container images. CI is the
authoritative evidence for all of them. To reproduce a run locally, start a server with the image and digest that
`.github/workflows/ci.yml` pins, set its variables, and run `ci/engines.sh run ENGINE` (docs/testing.md). The script
does not start servers. In CI the tests run with `WEFTCHECK_REQUIRE_*` set, so a missing server fails the job
instead of skipping.

## Relational

| Engine | Client (licence) | Fit | 3.0 decision |
|---|---|---|---|
| SQL Server | `tiberius` 0.13 (MIT/Apache), async TDS, rustls | Meets (a) to (e):<br>• (c) and (d) need `ALLOW_SNAPSHOT_ISOLATION ON`, otherwise verification is refused;<br>• `sp_getapplock` gives a session lock;<br>• there is no row-value comparison, so keyset paging uses the expanded OR form;<br>• `varchar` stores a code page, and `nvarchar(n)` counts UTF-16 units, so both need per-column value checks. | **Implement** (CI: `mcr.microsoft.com/mssql/server:2022-latest`) |
| CockroachDB | PostgreSQL wire: the existing `postgres` client | SERIALIZABLE transactions; follower/historical reads with `AS OF SYSTEM TIME`; the pg_catalog/information_schema coverage the connector needs, and its lock primitive, must be confirmed by tests | **Implement** as a PostgreSQL-protocol engine (local Windows binary; CI container) |
| TiDB | MySQL protocol: the existing `mysql` client | Optimistic/pessimistic transactions; `START TRANSACTION WITH CONSISTENT SNAPSHOT`; `GET_LOCK` exists in recent versions; to be confirmed by tests | **Implement** as a MySQL-protocol engine (CI container `pingcap/tidb`) |
| YugabyteDB | PostgreSQL wire (YSQL): the existing `postgres` client | PostgreSQL 15.12-based (2026.1). In CI the PostgreSQL connector, unchanged, passed discovery, copy, verification, tamper detection, the advisory lock and snapshot reads. Advisory locks need v2025.1+. Primary keys are hash-sharded by default, which defeats key-range reads. Long `REPEATABLE READ` reads can hit read restarts (40001) | **Evaluated, not registered in 3.0** (ADR-013): docs/3.0/yugabytedb-evaluation.md lists what registration needs |
| Amazon Aurora | PostgreSQL or MySQL wire | Same protocol as those engines, but no test can run against Aurora without an AWS account | **Evaluated, deferred**: no evidence is possible here, so nothing is claimed |
| Oracle | `oracle` crate needs Oracle Instant Client (proprietary) | Meets (a) to (e) in principle | **Evaluated, deferred**: needs a decision to depend on a proprietary native library |
| IBM Db2 | none in Rust; IBM CLI/ODBC only (proprietary) | — | **Unsupported** |
| Firebird | `rsfbclient` (pure-Rust wire option) | Snapshot transactions exist; driver maturity not yet evaluated | **Planned** |

## Document

| Engine | Client | Fit | 3.0 decision |
|---|---|---|---|
| MongoDB | `mongodb` 3.x (Apache-2.0), sync API, rustls | Schemaless, so it needs an explicit mapping (ADR-012):<br>• (a) multi-document transactions need a replica set: the connector refuses a standalone server;<br>• (c) and (d) snapshot sessions are consistent only within the snapshot history window (5 minutes by default);<br>• (e) `_id` order is stable within one BSON type | **Implemented**, supported with limitations (official build locally and in CI, single-node replica set): docs/connectors/mongodb.md |
| Couchbase | official `couchbase` 1.x SDK (Apache-2.0) | No transactions in the Rust SDK, so (a) fails | **Evaluated, deferred**: needs the idempotent-batch design |
| RavenDB | no Rust client | — | **Unsupported** |

## Key-value

| Engine | Client | Fit | 3.0 decision |
|---|---|---|---|
| Redis | `redis` 1.x (BSD-3), sync, rustls | No tabular schema, so the shape is declared (ADR-012, amended): keyspaces (key prefixes) are tables of key, type, value and absolute expiry time.<br>• (a) one Lua script per batch writes the keys and the ledger record, never overwrites, and removes its own keys on failure (`MULTI/EXEC` was the first idea; a script can check before it writes);<br>• (c) and (d) there are no snapshot reads: a change after the copy makes verification not established, never hidden;<br>• (e) `SCAN` has no order, so keys are listed, then sorted | **Implemented** (limited): docs/connectors/redis.md; 8.12.2 tested in Linux CI |
| Valkey | same protocol (`redis` crate) | as Redis; identified by `server_name:valkey`; the compatibility investigation is in docs/connectors/valkey.md | **Implemented** (limited), as its own engine: 9.2.2 tested in Linux CI, and both directions with Redis |
| Aerospike | `aerospike` crate | multi-record transactions only from server 8, Enterprise Edition | **Evaluated, deferred** |
| DynamoDB | AWS SDK | `TransactWriteItems` is limited to 100 items; DynamoDB Local exists for tests | **Planned** |

## Wide-column, search and analytics

None of these can commit a batch and its ledger record together, so (a) fails:
- Cassandra and ScyllaDB (no multi-partition transactions);
- HBase;
- Elasticsearch and OpenSearch (no multi-document transactions; near-real-time reads);
- ClickHouse (atomic per insert block only);
- Druid (task-based ingestion).

They need a different protocol. Writes would be idempotent upserts by destination key, and the ledger record would
be written after the rows. ADR-009 already says that this is a new ADR, not an adapter. That design is not part of
3.0:
- Cassandra, ScyllaDB, Elasticsearch, OpenSearch and ClickHouse are **evaluated, deferred**;
- HBase (no Rust client) and Druid (no row writes) are **unsupported**.

## Cloud warehouses and managed services

Snowflake, BigQuery, Redshift, Databricks SQL, Cosmos DB and Bigtable each need an account and credentials to
test against. None are available, and an integration that cannot be tested is not shipped. Cosmos DB is
**evaluated, deferred** (single-partition batches); the warehouses **need research**; Bigtable is **unsupported**
(it has no multi-row transactions).

## Result

3.0 implements the engines whose connectors can meet the criteria, or declare honestly where they cannot, and be
tested here. Each engine's status, with the reason, is in `weftcheck connectors` and in docs/compatibility.md.
The engine pages are in docs/connectors/.
