# YugabyteDB

| | |
|---|---|
| Spec engine | `yugabytedb` |
| Connector | `weftcheck-postgres`, which speaks the PostgreSQL protocol and reads the pg_catalog (YSQL) |
| Versions | 2025.1 or later; tested against 2026.1.3.3, one node, secure mode (TLS, password authentication), in Linux CI |
| Source | supported; each mapped table needs a range-sharded primary key (E122) |
| Destination | supported; hash- or range-sharded |
| Paths | to and from every engine in docs/compatibility.md except Redis and Valkey, itself included (MongoDB with limitations) |

YugabyteDB has no Windows build: its tests run on Linux only. Evidence, decisions and measurements are in
[docs/3.1/yugabytedb.md](../3.1/yugabytedb.md); the decision record is ADR-013.

## Connecting

```toml
[source]
engine = "yugabytedb"
url = "postgresql://reader@yb.internal:5433/shop"   # default port 5433
password_env = "WEFT_SOURCE_PASSWORD"
schema = "public"                                  # default
tls = "verify-full"                                # default for non-loopback hosts
ca_file = "certs/ca.crt"                           # the cluster CA, if it is not in the system store
```

- **Authentication:** user and password (YSQL `md5` or `scram-sha-256`). The password comes from the variable
  `password_env` names, or from the server's encrypted store. Client-certificate authentication is not
  implemented.
- **TLS:**
  - a secure cluster (`yugabyted start --secure`) refuses `tls = "disable"`;
  - `verify-full` checks the certificate chain and the host name;
  - `require` encrypts without verifying.
- **Identity:** the connector checks that the server is YugabyteDB (`-YB-` in `version()` and the `yb_servers()`
  function) and at least 2025.1 before it sends anything else. `engine = "postgres"` on a YugabyteDB server is
  refused, with `engine = "yugabytedb"` in the hint, and so is `engine = "yugabytedb"` on any other server
  (ADR-015).
- **YCQL** (the Cassandra-compatible API) is not supported.

## Least privileges

- **Source:** `CONNECT` on the database, `USAGE` on the schema, `SELECT` on the mapped tables. A SELECT-only role
  can read every catalog value the connector needs (`version()`, `yb_servers()`, `yb_table_properties()`,
  `pg_index`) and take the advisory lock; CI runs a migration with such a role as the source.
- **Destination:**
  - `INSERT` and `SELECT` on the mapped tables;
  - `CREATE` on the database, once, so that Weftcheck can create its ledger schema (`weftcheck` by default). The
    alternative is a pre-created ledger schema on which the user has `CREATE`, `INSERT` and `SELECT`.

No superuser or `yb_db_admin` role is needed.

## How it differs from PostgreSQL

| Topic | Behavior |
|---|---|
| Hash-sharded keys | YSQL shards a primary key by hash unless a column is declared `ASC` or `DESC`. Weftcheck reads a source by key range (`WHERE key > … ORDER BY key LIMIT n`); on a hash key each such read is a full scan and a sort, so a migration would be quadratic. A source table whose primary key is hash-sharded, or that has no primary key, or whose `source_key` is not its primary key, is refused before anything runs (E122). Fix: `PRIMARY KEY (id ASC)`. Destinations may be hash-sharded: verification reads them once, sorted. |
| Snapshot | `SERIALIZABLE, READ ONLY, DEFERRABLE`, the mode YugabyteDB documents for long reads: it waits out the clock-skew bound once (about 0.5 s measured on one node) and then does not hit read restarts (SQLSTATE 40001). In the lab a non-deferrable serializable read hit one under a concurrent writer; the deferrable modes did not, and the writer saw no errors. It stays valid while the server keeps its history (`timestamp_history_retention_interval_sec`, 15 minutes by default). A verification that outlives it fails with the server's "snapshot too old" error, never with a partial result. |
| Run lock | A PostgreSQL advisory lock, as for PostgreSQL. YugabyteDB has them from 2025.1, behind the flag `ysql_yb_enable_advisory_locks` (on by default in 2026.1). Weftcheck tries a lock when it connects to a destination; a server that refuses it is refused, with the flag in the hint. (The setting `yb_enable_advisory_locks` does not show the flag: it stayed `on` on a server started with the flag off.) The session sets `yb_silence_advisory_locks_not_supported_error` to `off` where the server has it, so a lock call cannot report success without taking the lock. |
| Hidden columns | The implicit `ybrowid` of a table without a primary key is not a column. |
| Unmodelled types | As for PostgreSQL: arrays, ranges, geometric and network types are Opaque, usable only through `text()`. |

## Limitations

- Evidence is from one node. Multi-node clusters, tablet splits and leader moves during a run were not tested.
- One snapshot per verification: a verification that takes longer than the history retention fails (see above).
- Colocated tables and tablegroups were not tested.
- DDL elsewhere on the cluster, even in another database, can abort the creation of Weftcheck's ledger (SQLSTATE
  40001). Weftcheck retries each ledger statement up to 20 times; if the race persists, the run fails before copying
  anything and can be started again.

## Tests

`weftcheck-cli/tests/yugabyte.rs` and the compatibility matrix (docs/testing.md).
