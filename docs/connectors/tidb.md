# TiDB

| | |
|---|---|
| Spec engine | `tidb` |
| Connector | `weftcheck-mysql`, which speaks the MySQL protocol; the server is recognised from `VERSION()` |
| Tested against | 8.5.8 (`pingcap/tidb` container pinned by digest, single `tidb-server` on its embedded storage), in CI on Linux |
| Source | supported |
| Destination | supported |
| Paths | to and from every engine in docs/compatibility.md, itself included (MongoDB with limitations) |

TiDB publishes no Windows build, so the TiDB suites run only on Linux. On another machine, start the same container
(the command is in `.github/workflows/ci.yml`, job `test-linux`, with `ci/tidb.toml`) and set
`WEFTCHECK_TIDB_URL=root@127.0.0.1:4000` and `WEFTCHECK_REQUIRE_TIDB=1`.

## Connecting

```toml
[source]
engine = "tidb"
url = "tidb://reader@tidb.internal:4000/shop"   # mysql:// is accepted too; default port 4000
password_env = "WEFT_SOURCE_PASSWORD"
tls = "verify-full"                             # default for non-loopback hosts
ca_file = "certs/ca.pem"
```

- **Authentication:** user and password (`mysql_native_password` or `caching_sha2_password`). Nothing else is
  implemented.
- **TLS:** the same as MySQL. `verify-full` checks the chain and the host name, `require` encrypts without verifying,
  and neither falls back to plaintext. The CI server uses TiDB's self-signed `auto-tls` certificate. `require`
  connects to it, and `verify-full` refuses it.
- A spec that says `mysql` or `mariadb` for a TiDB server is refused with the actual engine named. The type and
  transaction rules differ.

## Least privileges

- **Source:** `SELECT` on the mapped tables, and nothing else (see below).
- **Destination:**
  - `SELECT` and `INSERT` on the mapped tables;
  - `CREATE`, `INSERT` and `SELECT` for the `weftcheck_*` ledger tables in the same database.

## How it differs from MySQL

| Topic | Behavior |
|---|---|
| Read-only source | TiDB rejects `READ ONLY` sessions and transactions: they are "noop functions" there. The source session is not marked read-only. Weftcheck sends it only the SELECT statements it builds and invariant queries, which are checked to be one SELECT. Give the source user only `SELECT`. |
| Snapshot | `START TRANSACTION WITH CONSISTENT SNAPSHOT`, a snapshot-isolation read. Garbage collection does not pass an open transaction's start, for up to `tidb_gc_max_wait_time` (24 hours by default). A verification that outlives that fails with the server's error. |
| Run lock | `GET_LOCK`, as on MySQL, exercised by the lock test against TiDB. |
| Storage engines | Every table is transactional. TiDB accepts `ENGINE=MyISAM` and ignores it, so the MySQL refusal of non-InnoDB tables never applies. |
| CHECK constraints | Enforced only when `tidb_enable_check_constraint` is `ON` (off by default). |
| Types | The same canonical mapping as MySQL 8.4: `JSON` is binary JSON, there is no `UUID` type, spatial and `SET` columns are Opaque. |
