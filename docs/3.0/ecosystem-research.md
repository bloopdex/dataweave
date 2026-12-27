# Database ecosystem research (Weftcheck 3.0)

- Date: 2026-12-26
- Extends: docs/3.0/database-research.md (criteria (a)–(e) unchanged), docs/3.0/yugabytedb-evaluation.md,
  docs/adr/013-yugabytedb.md.
- Legend: `[FACT]` verified in the cited source on 2026-12-26; `[INFERRED]` reasoned from cited facts, not
  tested; `[DESIGNED]` a decision proposed here. "unverified" marks a claim that could not be confirmed.

## 1. Method and criteria

**Criteria.** These are the criteria of docs/3.0/database-research.md, unchanged.

A destination needs:
- (a) each batch's rows and its ledger record committing atomically;
- (b) a session restricted to reads, inserts and ledger creation;
- (c) a consistent snapshot, so verification reads one point in time.

A source needs:
- (d) a read-only consistent snapshot;
- (e) a stable key order for keyset paging.

The contract behind them is set out in ADR-005, ADR-009, ADR-011 and ADR-012:
- one `Source`/`Destination` contract;
- a run lock;
- a path is listed only with its workflow test;
- non-relational engines need an explicit mapping;
- an engine that cannot meet a criterion may still ship with a declared limitation, as Redis and Valkey do for
  (c), (d) and (e). That limitation needs a test showing the consequence is reported.

**Sources.**
- **Engine facts:** vendor documentation and official repositories. Each URL was opened on 2026-12-26 and
  checked for the quoted claim.
- **Driver facts:** the crates.io API (`/api/v1/crates/<name>`, queried 2026-12-26), giving version, licence,
  last update, downloads and repository. Each driver's GitHub README was read where a claim depends on it.
- **Not used:** secondary sources, such as blogs and third-party summaries. A fact found only there is marked
  unverified.

**Test environments** (from docs/3.0/database-research.md):
- **Local:** Windows, with no Docker, no WSL and no administrator rights. Only engines with portable Windows
  builds, or embedded libraries, can run here.
- **CI:** GitHub Actions Linux with Docker. This is the authoritative evidence.
- **Cloud services:** these need accounts that the project does not have.

**Classification.** Each engine gets exactly one of these `[DESIGNED]`:

| Class | Meaning | Status in `engines.rs` (and in `weftcheck connectors`) |
|---|---|---|
| Supported | Registered, with matrix tests | (registered engine) |
| Planned | Meets the criteria, or fits an accepted limitation pattern, and is testable here. The next step is implementation. | `Planned` ("planned") |
| Evaluated and deferred | Assessed against the criteria. A named blocker defers it: a missing contract design, an owner decision, or missing evidence. | `Deferred` ("evaluated, deferred") |
| Requires further research | A fact the decision depends on is unverified, or cannot be tested without an account. | `Research` ("needs research") |
| Rejected | Will not be pursued in 3.x, for the stated reason | `Unsupported` ("unsupported") |

None of the engines below is Supported today.

## 2. Summary table

Abbreviations:
- In the *Atomic batch + ledger* column, "batchlog" means atomic but not isolated; "single partition" means the
  rows and the ledger record would have to share one partition key.
- In the *Snapshot* column, the value is whether a read-only consistent snapshot over many keys is available.

| Engine | Family | Protocol | Rust driver | Atomic batch + ledger | Snapshot | Classification |
|---|---|---|---|---|---|---|
| IBM Db2 | Relational | DRDA; IBM CLI/ODBC | none native; `odbc-api` + IBM driver | yes (SQL transactions) | no snapshot isolation; RR/RS are lock-based | Rejected |
| Oracle Database | Relational | Oracle Net (OCI) | `oracle` (needs Oracle client libs) | yes | yes (`SET TRANSACTION READ ONLY`) | Evaluated and deferred |
| Firebird | Relational | Firebird wire | `rsfbclient-rust`, `firebirust` (pure Rust) | yes | yes (`SNAPSHOT`, `READ ONLY`) | Planned |
| H2 | Relational (Java) | PostgreSQL wire (experimental) | `postgres` via PG mode | unverified via PG mode | unverified | Rejected |
| HSQLDB | Relational (Java) | HSQL/HTTP listeners | none | yes (in-engine) | MVCC mode exists | Rejected |
| YugabyteDB | Distributed SQL | PostgreSQL wire | `postgres` (existing) | yes (CI) | yes (CI); `DEFERRABLE` needed | Evaluated and deferred in 3.0; registered in 3.1 |
| SingleStore | Distributed SQL | MySQL wire | `mysql` (existing), untested | yes (transactions) | no: READ COMMITTED only | Evaluated and deferred |
| Vitess | Sharded MySQL | MySQL wire (vtgate) | `mysql` (existing), untested | only with TwoPC; no isolation | unverified across shards | Requires further research |
| PlanetScale | Managed Vitess / Postgres | MySQL or PostgreSQL wire | existing clients | as Vitess / PostgreSQL | as Vitess / PostgreSQL | Requires further research |
| Amazon Aurora | Managed PG/MySQL | PostgreSQL or MySQL wire | existing clients | yes (as engine) | yes (as engine) | Evaluated and deferred |
| Google AlloyDB | Managed PG | PostgreSQL wire | `postgres` (existing) | yes (as PostgreSQL) | yes (as PostgreSQL) | Requires further research |
| Couchbase | Document | Couchbase KV/Query | `couchbase` 1.1.2 (official) | no: Rust SDK has no transactions | no | Evaluated and deferred |
| RavenDB | Document | HTTP | `ravendb-client` (unofficial alpha) | — | — | Rejected |
| Amazon DocumentDB | Document (Mongo API) | MongoDB wire | `mongodb` (existing) | yes (4.0+) | yes (`snapshot` read concern) | Requires further research |
| Azure Cosmos DB | Document | HTTPS (NoSQL API) | `azure_data_cosmos` 1.1.2 (official) | single partition only, ≤100 ops | no | Evaluated and deferred |
| Google Firestore | Document | gRPC | `firestore` (community) | yes (transactions) | yes (`readTime`, ≤1 h) | Requires further research |
| Aerospike | Key-value | Aerospike wire | `aerospike` 3.1.0 (official) | Enterprise Edition only (8.0+) | no | Evaluated and deferred |
| Amazon DynamoDB | Key-value | HTTPS | `aws-sdk-dynamodb` (official) | yes, ≤100 actions, 4 MB | no | Planned |
| Apache Cassandra | Wide-column | CQL | `scylla` (Cassandra-compatible) | batchlog (atomic, not isolated) | no | Evaluated and deferred |
| ScyllaDB | Wide-column | CQL | `scylla` 1.10.0 (official) | batchlog (atomic, not isolated) | no | Evaluated and deferred |
| Apache HBase | Wide-column | HBase RPC; Thrift/REST | `hbase-thrift` (community, 2024) | no: single-row only | no | Rejected |
| Google Bigtable | Wide-column | gRPC | `bigtable_rs` (community) | no: single-row only | no | Rejected |
| ClickHouse | Analytical | HTTP / native TCP | `clickhouse` 0.15.3 (official) | per block only; transactions experimental | no | Evaluated and deferred |
| Snowflake | Warehouse | HTTPS | `snowflake-api` (community, undocumented API) | yes (transactions) | READ COMMITTED; Time Travel `AT` | Requires further research |
| Google BigQuery | Warehouse | HTTPS/gRPC | `google-cloud-bigquery` 0.21 (official, pre-1.0) | yes (multi-statement) | yes (snapshot isolation) | Requires further research |
| Amazon Redshift | Warehouse | PostgreSQL-derived | `postgres` untested; `aws-sdk-redshiftdata` | yes | yes (SNAPSHOT isolation) | Requires further research |
| DuckDB | Embedded analytical | in-process | `duckdb` (official) | yes | yes (snapshot isolation) | Planned |
| Databricks SQL | Lakehouse | HTTPS (Statement Execution API), Thrift | none official | yes (UC managed tables) | unverified across statements | Requires further research |

## 3. Relational and distributed SQL

### IBM Db2 — Rejected

**Model and drivers.**
- [FACT] No Rust Db2 driver was found on crates.io. The general ODBC crate `odbc-api` 30.1.0 (MIT, community,
  maintained) exists [6].
- [INFERRED] Reaching Db2 from Rust means `odbc-api` over IBM's own CLI/ODBC driver, a native IBM library. Its
  licence and redistribution terms are unverified (IBM documentation pages refused automated fetches).

**Transactions and snapshots.**
- [FACT] Db2 for Linux, UNIX and Windows supports four isolation levels: Repeatable read, Read stability, Cursor
  stability and Uncommitted read [5]. None is snapshot isolation.
- [FACT] Under Cursor stability, "currently committed" lets readers return the last committed version instead of
  waiting for writers [5].
- [INFERRED] A source snapshot (d) over many rows would need RR or RS. Those hold locks for the whole read and
  block the application's writers. Verification would have the same cost, so (c) and (d) are not met without
  blocking production writes.
- (a), (b) and (e) are met by ordinary SQL [INFERRED].

**Testing.** A Db2 Community Edition container exists, but its image name and limits are unverified here (IBM
pages were not readable by automated fetch).

**Licence.** Proprietary.

**Overlap.** None.

**Decision.** `[DESIGNED]` Rejected for 3.x. It needs a proprietary native driver, and a snapshot is available
only by blocking writers. This matches its current `Unsupported` status. Revisit only if the project accepts an
ODBC-based connector, which is the same decision Oracle needs.

### Oracle Database — Evaluated and deferred

**Drivers.**
- [FACT] `oracle` 0.6.3 (UPL-1.0/Apache-2.0; community, kubo/rust-oracle) needs "Oracle client 11.2 or later" at
  run time, installed per ODPI-C [1][4].
- [FACT] `sibyl` 0.7.1 (MIT) is also OCI-based.
- No pure-Rust Oracle Net driver was found [INFERRED from the crates.io search].

**Transactions and snapshots.**
- [FACT] `SET TRANSACTION READ ONLY` gives transaction-level read consistency: later queries see only data
  committed before the transaction began [2]. This meets (c) and (d).
- (a), (b) and (e) are standard SQL [INFERRED].
- [INFERRED] Long read-only transactions can fail with ORA-01555 when undo is overwritten. That is a declared
  risk, safe under resume.

**Testing.** [FACT] The community `gvenzl/oracle-free` images (Oracle Database Free) document their use as GitHub
Actions service containers [3]. Locally, Instant Client is a Windows zip [INFERRED], not tested here.

**Licence.**
- The server is proprietary; Oracle Database Free is free under Oracle's terms.
- Instant Client is proprietary. Whether it may be redistributed is the owner's question.

**Decision.** `[DESIGNED]` Evaluated and deferred. Technically it fits (a)–(e). The blocker is the owner decision
to depend on a proprietary native client (the current `engines.rs` reason). Once that decision is made, CI
evidence is feasible.

### Firebird — Planned

**Drivers.**
- [FACT] `rsfbclient` 0.31.0 (MIT, community) offers a native backend (fbclient) and a pure-Rust wire backend,
  `rsfbclient-rust` [11].
- [FACT] `firebirust` 0.7.1 (MIT, community) is a Rust driver for Firebird 3.0+ with a rusqlite-like API [12].
- Both were updated in 2026-12 (crates.io). Their maturity against the full type system is unverified.

**Transactions and snapshots.**
- [FACT] Firebird 5 transactions take an access mode (`READ ONLY`/`READ WRITE`) and an isolation level: `SNAPSHOT`
  (the default), `SNAPSHOT TABLE STABILITY` or `READ COMMITTED`.
- [FACT] A `SNAPSHOT` transaction does not see changes committed by concurrent transactions [7].
- [INFERRED] So (c) and (d) are met with `SNAPSHOT READ ONLY`, and (a) by a normal read-write transaction.

**Metadata.** System tables (`RDB$RELATIONS`, `RDB$RELATION_FIELDS`) [INFERRED]; mapping them is still to be
written.

**Authentication and TLS.** Firebird uses its own wire encryption, not TLS. That is unverified here and must be
assessed against the project's TLS rules.

**Testing.**
- [FACT] An official Docker image is maintained at FirebirdSQL/firebird-docker [9].
- [FACT] Windows zip kits are published for Firebird 5.0 [10].
- So it can run locally without installation, like PostgreSQL and MongoDB here.

**Licence.** [FACT] Initial Developer's Public License and InterBase Public License, both MPL 1.1 variants [8].

**Overlap.** None.

**Decision.** `[DESIGNED]` Planned. Firebird meets (a)–(e) on paper, is testable locally and in CI, and is open
source. The first risk is driver maturity, which is roadmap item 2.

### H2 — Rejected

- **Engine.** H2 is an embedded Java database.
- **Protocol.** [FACT] It "supports the PostgreSQL network protocol". Its own documentation calls that support
  experimental: it "should not be used for production applications" [13].
- **Licence.** [FACT] Dual MPL 2.0 / EPL 1.0 [14].
- **Fit.** [INFERRED] The only route from Rust is the experimental PostgreSQL mode. The `pg_catalog` coverage the
  PostgreSQL connector needs is unverified. H2 is mostly an embedded test database inside Java applications, so
  migration demand is low.
- **Decision.** `[DESIGNED]` Rejected: no supported network protocol for a non-JVM client.

### HSQLDB — Rejected

- **Concurrency.** [FACT] HyperSQL 2 supports 2PL (the default), MVCC and MVLOCKS concurrency models [16].
- **Licence.** [FACT] Based on the new BSD licence [15].
- **Drivers.** [FACT] There is no `hsqldb` crate on crates.io. [INFERRED] The network listeners serve HyperSQL's
  JDBC driver; no non-JVM client was found.
- **Decision.** `[DESIGNED]` Rejected, for the same reason as H2.

### YugabyteDB — Evaluated and deferred

- **Update (3.1).** Registered as the engine `yugabytedb` once the section 7 requirements were met: see
  docs/3.1/yugabytedb.md. The 3.0 text below is kept as written.
- **Evidence.** Unchanged from docs/3.0/yugabytedb-evaluation.md and ADR-013. In CI, the existing PostgreSQL
  connector passed discovery, copy, verification, tamper detection, the advisory lock and snapshot reads against
  2026.1.3.3.
- **Read restarts.** [FACT] `READ ONLY, DEFERRABLE` avoids read restarts [17].
- **Licence.** [FACT] The core database is Apache-2.0 [77].
- **What registration needs:** section 7.

### SingleStore — Evaluated and deferred

- **Snapshots.** [FACT] SingleStore provides only the READ COMMITTED isolation level [18]. There is therefore no
  multi-statement consistent snapshot, and (c) and (d) fail.
- **Fit as a destination.** [INFERRED] (a) is plausible through ordinary transactions, but whether a batch and the
  ledger record commit atomically on a distributed cluster is unverified.
- **Fit as a source.** As a source it would follow the Redis pattern (verification "not established" under
  concurrent change).
- **Testing.** [FACT] The official dev image runs with only `ROOT_PASSWORD` set, with no licence key [19], so CI
  is feasible.
- **Licence.** Proprietary: free tier terms.
- **Overlap.** MySQL wire; the `mysql` crate is untested against it.
- **Decision.** `[DESIGNED]` Evaluated and deferred. The blocker is (c)/(d). A declared-limitation design would be
  needed first, and it is weaker than what the MySQL connector offers.

### Vitess — Requires further research

- **Distributed commits.** [FACT] `transaction_mode` is `multi` by default, which is best-effort across shards. The
  options are `single` and `twopc`. TwoPC "guarantees atomicity" but "does not provide isolation": a cross-shard
  read can see partial commits [20].
- **Fit as a destination.** [INFERRED] (a) needs TwoPC configured on the server, or the ledger record in the same
  shard as the batch.
- **Snapshots.** A consistent snapshot across shards (c)/(d) is unverified.
- **Testing.** [FACT] `vitess/vttestserver` runs a sharded test cluster in one container [21].
- **Licence.** [FACT] Apache-2.0 [22].
- **Overlap.** MySQL wire through vtgate.
- **Decision.** `[DESIGNED]` Requires further research: whether vtgate gives any multi-shard snapshot read is the
  deciding fact.

### PlanetScale — Requires further research

- **Products.** [FACT] PlanetScale offers Vitess (MySQL) databases and Postgres databases [23].
- **Overlap.** [INFERRED] The Postgres product overlaps the PostgreSQL connector, and the Vitess product inherits
  the Vitess findings above.
- **Testing.** A managed service; no account is available.
- **Decision.** `[DESIGNED]` Requires further research. It follows Vitess, then needs an account for evidence.

### Amazon Aurora — Evaluated and deferred

- **Compatibility.** [FACT] AWS states existing MySQL and PostgreSQL code, drivers and tools work with Aurora "with
  little or no change" [24].
- **Fit.** [INFERRED] The criteria are those of PostgreSQL and MySQL.
- **Blocker.** Evidence: no test can run against Aurora without an AWS account. This matches the current
  `engines.rs` reason.
- **Decision.** `[DESIGNED]` Evaluated and deferred: register only with a test against Aurora itself.

### Google AlloyDB — Requires further research

- **Testing.** [FACT] AlloyDB Omni, the downloadable edition, is offered at no charge for evaluation and
  development. Production use needs a subscription [25][26].
- **Fit.** [INFERRED] A CI test of Omni with the PostgreSQL connector is feasible, as for YugabyteDB. Two things
  are unverified:
  - whether evidence on Omni stands for the managed AlloyDB service;
  - whether running Omni in public CI is within the licence's "evaluation" use.
- **Decision.** `[DESIGNED]` Requires further research. Answer both before any CI test.

## 4. Document

### Couchbase — Evaluated and deferred

- **Driver.** [FACT] `couchbase` 1.1.2 (Apache-2.0) is "the official Couchbase Rust SDK". Release notes run from
  1.0 to 1.1.2 (2026-12-03) [28][78]. The 3.0 statement "no GA Rust SDK" is out of date.
- **Transactions.** [FACT] The Rust SDK's transactions page says distributed ACID transactions are not currently
  available for this SDK [27].
- **Fit.** [INFERRED]
  - Without them (a) fails across documents.
  - No point-in-time snapshot read was found, so (c) and (d) fail.
  - (e) would need a N1QL `ORDER BY META().id` scan over an index (unverified).
- **Licence.** [FACT] Server source is under BSL 1.1 [29]. The Community Edition binary licence terms were
  unverified (the page refused automated fetch).
- **Testing.** A container image is likely, but unverified here.
- **Decision.** `[DESIGNED]` Evaluated and deferred. Reconsider when the Rust SDK ships transactions; until then it
  needs the idempotent-batch ADR.

### RavenDB — Rejected

- **Licences.** [FACT] The RavenDB FAQ says the server is AGPLv3 and the client APIs are MIT [30]. Binaries are
  distributed under the RavenDB EULA (repository `LICENSE.txt`).
- **Driver.** [FACT] The only Rust client is `ravendb-client` 7.2.0-alpha.3. It is described as "Unofficial" and
  has 65 downloads [31]. An older `ravendb` 0.2.16 crate was last updated in 2023.
- **Decision.** `[DESIGNED]` Rejected: no maintained client. Writing one against the HTTP API is out of scope.

### Amazon DocumentDB — Requires further research

- **Transactions and snapshots.** [FACT] Transactions need DocumentDB 4.0 or later. DocumentDB supports snapshot
  isolation for `readConcern` by default, upgrades `local`/`majority` to `snapshot`, and rejects `linearizable`
  [32].
- **Fit.** [INFERRED] The MongoDB connector's transaction and snapshot model may carry over. DocumentDB is not
  MongoDB, though, and the differences would need tests.
- **Testing.** A managed service; no account is available.
- **Overlap.** The MongoDB connector.
- **Decision.** `[DESIGNED]` Requires further research: evidence needs an AWS account.

### Azure Cosmos DB — Evaluated and deferred

- **Transactions.** [FACT] A transactional batch covers items with the same logical partition key. It is limited
  to 100 operations, a 2 MB payload and 5 seconds [33].
- **Consistency.** [FACT] Consistency levels are Strong, Bounded staleness, Session, Consistent prefix and Eventual
  [34]. No multi-partition snapshot read was found.
- **Fit.** [INFERRED]
  - (a) holds only if a batch's rows and its ledger record share one partition key. That forces the user's data
    model.
  - (c) and (d) fail.
- **Driver.** [FACT] `azure_data_cosmos` 1.1.2 (MIT, Azure SDK) [36].
- **Testing.** [FACT] The Linux vNext emulator (`mcr.microsoft.com/cosmosdb/linux/azure-cosmos-emulator`) is GA
  and supports only the NoSQL API, in gateway mode [35].
- **Other APIs.** The MongoDB API variants are separate products, not assessed.
- **Decision.** `[DESIGNED]` Evaluated and deferred: needs the idempotent-batch ADR.

### Google Firestore — Requires further research

- **Transactions.** [FACT] Firestore supports transactions (reads and writes on one or more documents) and batched
  writes [37].
- **Snapshots.** [FACT] A read-only transaction can read at a `readTime`: a microsecond timestamp within the past
  hour, or within 7 days at whole minutes with point-in-time recovery [38].
- **Fit.** [INFERRED] (d) is met for runs shorter than one hour. (a) is plausible, but the per-transaction write
  limits are unverified.
- **Driver.** [FACT] `firestore` 0.70.1 (Apache-2.0, community, abdolence) [40].
- **Testing.** [FACT] An emulator exists (`gcloud emulators firestore`) [39]; it needs a JVM [INFERRED].
- **Decision.** `[DESIGNED]` Requires further research. The write limits and the emulator's fidelity are
  unverified, and the driver is not official.

## 5. Key-value and wide-column

### Aerospike — Evaluated and deferred

- **Transactions.** [FACT] Distributed ACID transactions arrived in Aerospike Database 8.0.0. They are "available
  only in Aerospike Database Enterprise Edition, in namespaces configured for strong consistency" [41].
- **Driver.** [FACT] The official Rust client added `aerospike::txn` multi-record transactions in 3.0.0 [42]. The
  current crate is 3.1.0 (Apache-2.0).
- **Licence.** [FACT] Community Edition server is AGPLv3 [43].
- **Fit.** [INFERRED]
  - (a) is available only on a proprietary edition, so CI cannot test it with the Community image.
  - There is no snapshot, so (c) and (d) fail.
  - Scans are unordered, so the Redis list-then-sort pattern would be needed.
- **Decision.** `[DESIGNED]` Evaluated and deferred: the transactional path cannot be tested without Enterprise
  Edition.

### Amazon DynamoDB — Planned

- **Transactions.** [FACT] `TransactWriteItems` groups up to 100 actions, across one or more tables in one account
  and region, in an all-or-nothing operation. The aggregate size limit is 4 MB [44].
- **Fit as a destination.** [INFERRED] A batch of at most 99 items plus a ledger item commits atomically, which
  meets (a).
- **Reads.** [FACT] A Scan is eventually consistent by default. Partition keys come back in an arbitrary order;
  within a partition, items are ordered by sort key [45].
- **Fit as a source.** [INFERRED] There is no snapshot, so (c) and (d) become declared limitations, and (e) uses
  the Redis list-then-sort pattern.
- **Driver.** [FACT] `aws-sdk-dynamodb` 1.145.0 (Apache-2.0, AWS official) [47].
- **Testing.** [FACT] DynamoDB Local documents its differences from the web service [46]. [INFERRED] It runs as a
  Docker image in CI.
- **Decision.** `[DESIGNED]` Planned. It meets (a) directly, which Redis needed a script for. The limitation
  pattern is already accepted (ADR-012), and it is testable in CI.

### Apache Cassandra — Evaluated and deferred

- **Batches.** [FACT] A logged batch uses a batch log, so that all its operations eventually complete or none
  will. Updates are applied atomically and in isolation only within the same partition key [48].
- **Transactions.** [FACT] General-purpose transactions (Accord, CEP-15) are a proposal on the Cassandra wiki [49].
  That they shipped only in a 6.0 alpha is unverified (secondary sources only).
- **Fit.** [INFERRED]
  - (a) gives atomicity without isolation, so readers can see a partly applied batch.
  - (c) and (d) fail.
  - (e) has no global key order (token order only).
- **Driver.** [FACT] The `scylla` crate is "fully compatible with Apache Cassandra" [50]; `cdrs-tokio` 10.0.0 also
  exists.
- **Licence.** [FACT] Apache-2.0 [76].
- **Decision.** `[DESIGNED]` Evaluated and deferred: needs the idempotent-batch ADR. Revisit when Accord is GA.

### ScyllaDB — Evaluated and deferred

- **Lightweight transactions.** [FACT] LWT statements use Paxos [52]. A single-partition limit is stated by
  third-party analyses; it is unverified in ScyllaDB's own docs.
- **Licence.** [FACT] ScyllaDB moved to a source-available licence from Enterprise 2025.1; 6.2 was the last AGPL
  release [51].
- **Driver.** [FACT] `scylla` 1.10.0 (MIT/Apache-2.0, official) [50].
- **Decision.** `[DESIGNED]` Evaluated and deferred, for the same reasons as Cassandra.

### Apache HBase — Rejected

- **Atomicity.** [FACT] Mutations are atomic within a row only; a multi-row put may apply some rows but not others
  [53].
- **Driver.** [FACT] The only Rust client is `hbase-thrift` 1.2.0, last updated 2024-01-21 [54].
- **Decision.** `[DESIGNED]` Rejected: no multi-row atomicity and no maintained client.

### Google Bigtable — Rejected

- **Atomicity.** [FACT] A single-row write is atomic. Batch entries are atomic individually [55].
- **Driver.** [FACT] There is a community driver, `bigtable_rs` 0.5.0 [57]. The official Google crate covers only
  the admin API.
- **Testing.** [FACT] An emulator exists [56].
- **Decision.** `[DESIGNED]` Rejected: (a) fails, and so does any snapshot. This matches its current status.

## 6. Analytical

### ClickHouse — Evaluated and deferred

- **Inserts.** [FACT] An insert into one partition of a MergeTree table, packed into one block, is atomic.
- **Transactions.** [FACT] Multi-statement transactions are experimental. They need Keeper and work only with
  non-replicated MergeTree [58].
- **Fit.** [INFERRED] (a) fails for a batch plus a ledger record, and there is no snapshot for (c) or (d).
- **Driver.** [FACT] `clickhouse` 0.15.3, "Official Rust client" (MIT/Apache-2.0) [59].
- **Licence.** [FACT] Server is Apache-2.0 [60].
- **Decision.** `[DESIGNED]` Evaluated and deferred. It is the natural pilot for the idempotent-batch ADR
  (roadmap item 4).

### Snowflake — Requires further research

- **Transactions.** [FACT] READ COMMITTED is the only isolation level supported for tables. Explicit
  `BEGIN TRANSACTION` … `COMMIT` exists [61].
- **Time Travel.** [FACT] `AT(TIMESTAMP => …)` reads a table at a point in time [62].
- **Fit.** [INFERRED] Reading every table `AT` one timestamp could give (c) and (d). That is unverified, and it is
  bounded by the retention period.
- **Driver.** [FACT] `snowflake-api` 0.14.0 (Apache-2.0, community) works against an "undocumented public API"
  [63]. `adbc_snowflake` 0.23.0 (Apache Arrow) also exists. Whether it needs a native library is unverified.
- **Testing.** No account.
- **Decision.** `[DESIGNED]` Requires further research.

### Google BigQuery — Requires further research

- **Transactions.** [FACT] Multi-statement transactions maintain ACID properties with snapshot isolation, and can
  span tables in several datasets [64].
- **Fit.** [INFERRED] (a), (c) and (d) are met on paper.
- **Driver.** [FACT] `google-cloud-bigquery` 0.21.0 (Apache-2.0, googleapis, pre-1.0) [65]; the community
  `gcp-bigquery-client` 0.28.0 also exists.
- **Testing.** No account; no official emulator was found.
- **Decision.** `[DESIGNED]` Requires further research.

### Amazon Redshift — Requires further research

- **Isolation.** [FACT] SNAPSHOT and SERIALIZABLE are the two isolation levels, and SNAPSHOT is the default for
  new clusters [66].
- **Compatibility.** [FACT] Redshift is based on PostgreSQL but differs: `psql` is not supported, and shared
  features may differ in semantics [67].
- **Fit.** [INFERRED] The PostgreSQL connector may partly work, but its `pg_catalog` queries and `unnest` batch
  writes are unverified. `aws-sdk-redshiftdata` (official) is an HTTP alternative.
- **Testing.** No account.
- **Decision.** `[DESIGNED]` Requires further research.

### DuckDB — Planned

- **Transactions.** [FACT] DuckDB guarantees snapshot isolation and supports `BEGIN TRANSACTION`, `COMMIT` and
  `ROLLBACK` [68].
- **Concurrency.** [FACT] One process may read and write, or many processes may read only [69]. `ATTACH … (READ_ONLY)`
  opens a database read-only [70].
- **Fit.** [INFERRED]
  - (a), (c), (d) and (e) are met in-process, as for SQLite.
  - (b) maps to a read-only attach for the source.
  - The single-writer rule acts as a run lock, though an explicit lock still has to be designed.
- **Driver.** [FACT] `duckdb` (MIT, official duckdb-rs). Its `bundled` feature compiles DuckDB from source;
  without it, a prebuilt library is downloaded [71].
- **Licence.** [FACT] Server is MIT [72].
- **Testing.** [INFERRED] Runs locally on Windows with no server. The C++ build time and toolchain on the dev
  machine are unverified.
- **Decision.** `[DESIGNED]` Planned (roadmap item 1).

### Databricks SQL — Requires further research

- **Transactions.** [FACT] Multi-statement transactions write only Unity Catalog managed Delta or Iceberg tables
  with catalog commits enabled. A commit fails on conflict [73]. Whether they are generally available or in
  preview is unverified.
- **Time travel.** [FACT] Time travel reads by version or timestamp [75].
- **Driver.** [FACT] A REST Statement Execution API exists [74]. No official Rust driver was found.
- **Testing.** No account.
- **Decision.** `[DESIGNED]` Requires further research.

## 7. YugabyteDB: next milestone

Met in 3.1 (docs/3.1/yugabytedb.md gives the requirement-by-requirement evidence).

Registration follows ADR-013 point 3, unchanged. All of it lands in the same change, with Linux CI evidence:

1. **Server identity verification.**
   - The connector reads `version()`.
   - `yugabytedb` refuses a server that is not YugabyteDB.
   - `postgres` refuses a YugabyteDB server, with a hint to use `yugabytedb`. This matches Redis and Valkey.
2. **`READ ONLY, DEFERRABLE` source snapshots.** These wait out the clock-skew window once instead of failing
   with read restarts (40001) [17].
3. **Minimum version 2025.1.** A server where `pg_try_advisory_lock` is refused fails at connect, with the flag
   in the hint.
4. **Hash-sharded key performance.** Tables whose first key column is hash-sharded (`yb_table_properties`) are
   either refused, with a diagnostic and the fix (`PRIMARY KEY (… ASC)`), or read by a plan a volume test
   (≥ 100k rows) shows to be linear.
5. **Crash and resume.** A crash at every failpoint, then an exact resume, as `crates/weftcheck-cli/tests/cockroach.rs`
   does.
6. **TLS and password authentication** against a secure-mode server:
   - `require` and `verify-full`;
   - a wrong password never shown.
7. **Least-privilege roles**, tested for both the source and the destination roles.
8. **Full matrix evidence.** YugabyteDB appears in `tests/matrix.rs` for every listed path, to and from every
   registered engine.
9. **Docs.**
   - docs/connectors/yugabytedb.md;
   - the compatibility table;
   - the descriptor's limitations: single-node evidence, clock-skew wait, no YCQL.

None of these may be relaxed by this document.

## 8. Roadmap candidates after 3.0

Ranked `[DESIGNED]`:

1. **DuckDB, as source and destination.**
   - **Why:** it is the only candidate that meets (a)–(e) in-process, can be tested locally on Windows with no
     server, and has an official MIT driver. The SQLite connector is the template.
   - **First step:** an evaluation test, like `yugabyte.rs`, that records findings:
     - build `duckdb` (bundled) on the dev machine and in CI;
     - map `information_schema` types to canonical types, and list the ones that need refusal (HUGEINT, nested
       LIST/STRUCT/MAP);
     - prove snapshot reads across two connections, and the single-writer exclusion.
2. **Firebird, as source and destination.**
   - **Why:** open source, `SNAPSHOT READ ONLY` meets (c) and (d), and it runs from a Windows zip locally and an
     official image in CI.
   - **Risk:** the community drivers.
   - **First step:** a driver spike comparing `rsfbclient-rust` and `firebirust` against Firebird 5:
     - authentication;
     - wire encryption against the TLS rules;
     - every type mapping;
     - `SNAPSHOT READ ONLY`;
     - a batch plus the ledger in one transaction.

     Pick one driver, or reject both, with evidence.
3. **Amazon DynamoDB, as destination first.**
   - **Why:** `TransactWriteItems` gives (a) natively, the AWS SDK is official, DynamoDB Local runs in CI, and the
     source limitations follow the accepted Redis pattern.
   - **First step:** an ADR-012 amendment for the mapping (partition and sort key, attribute types), plus a CI
     test proving a 99-item batch and its ledger item commit or fail together on DynamoDB Local.
4. **The idempotent-batch ADR, piloted on ClickHouse.**
   - **Why:** one design unblocks Cassandra, ScyllaDB, Cosmos DB, Couchbase and ClickHouse (all deferred on (a)).
     ADR-009 already says this needs a new ADR. ClickHouse has an official Rust client, an Apache-2.0 server and a
     CI image.
   - **First step:** write the ADR (idempotent upsert by destination key, ledger record after the rows, what
     verification can claim without a snapshot), then a CI spike on ClickHouse.
5. **Oracle, pending the owner's decision.**
   - **Why:** it meets (a)–(e) and is in high demand, and `gvenzl/oracle-free` makes CI evidence possible.
   - **First step:** not code. Get the owner's decision on depending on Oracle Instant Client, covering licence,
     CI install and the Windows dev machine, recorded as an ADR.

## 9. References

1. https://docs.rs/crate/oracle/latest/source/README.md
2. https://docs.oracle.com/en/database/oracle/oracle-database/26/sqlrf/SET-TRANSACTION.html
3. https://github.com/gvenzl/oci-oracle-free
4. https://crates.io/crates/oracle
5. https://www.ibm.com/docs/en/db2/11.5.x?topic=issues-isolation-levels
6. https://crates.io/crates/odbc-api
7. https://firebirdsql.org/file/documentation/chunk/en/refdocs/fblangref50/fblangref50-transacs.html
8. https://www.firebirdsql.org/en/licensing/
9. https://github.com/FirebirdSQL/firebird-docker
10. https://www.firebirdsql.org/en/firebird-5-0/
11. https://github.com/fernandobatels/rsfbclient
12. https://github.com/nakagami/firebirust
13. https://www.h2database.com/html/advanced.html
14. https://www.h2database.com/html/license.html
15. https://hsqldb.org/web/hsqlFAQ.html
16. https://hsqldb.org/doc/2.0/guide/sessions-chapt.html
17. https://docs.yugabyte.com/stable/architecture/transactions/read-restart-error/
18. https://docs.singlestore.com/db/v9.1/introduction/faqs/durability/
19. https://github.com/singlestore-labs/singlestoredb-dev-image
20. https://vitess.io/docs/reference/features/distributed-transaction/
21. https://vitess.io/docs/get-started/vttestserver-docker-image/
22. https://github.com/vitessio/vitess
23. https://planetscale.com/docs/postgres-vs-vitess
24. https://aws.amazon.com/rds/aurora/faqs/
25. https://docs.cloud.google.com/alloydb/omni/containers/16.9.0/docs/run-alloydb-omni-production
26. https://cloud.google.com/terms/alloydb-omni-marketplace-terms
27. https://docs.couchbase.com/rust-sdk/current/howtos/distributed-acid-transactions-from-the-sdk.html
28. https://docs.couchbase.com/rust-sdk/current/project-docs/sdk-release-notes.html
29. https://github.com/couchbase/kv_engine/blob/master/LICENSE.txt
30. https://ravendb.net/faq
31. https://crates.io/crates/ravendb-client
32. https://docs.aws.amazon.com/documentdb/latest/developerguide/transactions.html
33. https://learn.microsoft.com/en-us/azure/cosmos-db/transactional-batch
34. https://learn.microsoft.com/en-us/azure/cosmos-db/consistency-levels
35. https://learn.microsoft.com/en-us/azure/cosmos-db/emulator-linux
36. https://crates.io/crates/azure_data_cosmos
37. https://firebase.google.com/docs/firestore/manage-data/transactions
38. https://firebase.google.com/docs/firestore/reference/rest/v1/TransactionOptions
39. https://docs.cloud.google.com/firestore/docs/emulator
40. https://github.com/abdolence/firestore-rs
41. https://aerospike.com/docs/server/architecture/transactions-arch
42. https://aerospike.com/docs/develop/client/rust/incompatible/
43. https://github.com/aerospike/aerospike-server/blob/master/LICENSE
44. https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/transaction-apis.html
45. https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/Scan.html
46. https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/DynamoDBLocal.UsageNotes.html
47. https://crates.io/crates/aws-sdk-dynamodb
48. https://cassandra.apache.org/doc/latest/cassandra/developing/cql/dml.html
49. https://cwiki.apache.org/confluence/spaces/CASSANDRA/pages/188744725/CEP-15+General+Purpose+Transactions
50. https://github.com/scylladb/scylla-rust-driver
51. https://www.scylladb.com/2024/12/18/license/
52. https://docs.scylladb.com/manual/master/features/lwt.html
53. https://hbase.apache.org/acid-semantics/
54. https://crates.io/crates/hbase-thrift
55. https://docs.cloud.google.com/bigtable/docs/writes
56. https://docs.cloud.google.com/bigtable/docs/emulator
57. https://github.com/liufuyang/bigtable_rs
58. https://clickhouse.com/docs/guides/developer/transactional
59. https://github.com/ClickHouse/clickhouse-rs
60. https://github.com/ClickHouse/ClickHouse
61. https://docs.snowflake.com/en/sql-reference/transactions
62. https://docs.snowflake.com/en/sql-reference/constructs/at-before
63. https://github.com/mycelial/snowflake-rs
64. https://cloud.google.com/bigquery/docs/transactions
65. https://crates.io/crates/google-cloud-bigquery
66. https://docs.aws.amazon.com/redshift/latest/dg/c_serial_isolation.html
67. https://docs.aws.amazon.com/redshift/latest/dg/c_redshift-and-postgres-sql.html
68. https://duckdb.org/docs/2.0/sql/statements/transactions.html
69. https://duckdb.org/docs/2.0/connect/concurrency.html
70. https://duckdb.org/docs/2.0/sql/statements/attach.html
71. https://github.com/duckdb/duckdb-rs
72. https://github.com/duckdb/duckdb
73. https://docs.databricks.com/aws/en/transactions/
74. https://docs.databricks.com/api/workspace/statementexecution
75. https://docs.databricks.com/aws/en/delta/history
76. https://github.com/apache/cassandra
77. https://github.com/yugabyte/yugabyte-db/blob/master/LICENSE.md
78. https://crates.io/crates/couchbase
