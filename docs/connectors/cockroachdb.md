# CockroachDB

| | |
|---|---|
| Spec engine | `cockroachdb` |
| Connector | `weftcheck-postgres`, which speaks the PostgreSQL protocol and reads the pg_catalog |
| Tested against | 26.4.3, secure mode (TLS, password authentication), locally on Windows and in CI on Linux and Windows |
| Source | supported |
| Destination | supported |
| Paths | to and from every engine in docs/compatibility.md, itself included (MongoDB with limitations) |

## Connecting

```toml
[source]
engine = "cockroachdb"
url = "postgresql://reader@crdb.internal:26257/shop"   # default port 26257
password_env = "WEFT_SOURCE_PASSWORD"
schema = "public"                                     # default
tls = "verify-full"                                   # default for non-loopback hosts
ca_file = "certs/ca.crt"                              # the cluster CA, if it is not in the system store
```

- **Authentication:** user and password. The password comes from the variable `password_env` names, or from the
  server's encrypted store. Client-certificate authentication is not implemented.
- **TLS:**
  - a secure cluster refuses `tls = "disable"`;
  - `verify-full` checks the certificate chain and the host name;
  - `require` encrypts without verifying.

## Least privileges

- **Source:** `CONNECT` on the database, `USAGE` on the schema, `SELECT` on the mapped tables.
- **Destination:**
  - `INSERT` and `SELECT` on the mapped tables;
  - `CREATE` on the database, once, so that Weftcheck can create its ledger schema (`weftcheck` by default). The
    alternative is a pre-created ledger schema on which the user has `CREATE`, `INSERT` and `SELECT`.

No administrative role or `VIEWACTIVITY` privilege is needed.

## How it differs from PostgreSQL

| Topic | Behavior |
|---|---|
| Run lock | CockroachDB accepts `pg_try_advisory_lock` but does not lock: two sessions both "acquire" it, as observed in testing. Weftcheck therefore holds a row lock instead. A second connection keeps a transaction open holding `SELECT … FOR UPDATE NOWAIT` on `weftcheck.run_lock`. Another run is refused at once. When the holder's process ends, CockroachDB aborts its transaction, after up to about 10 seconds for a crash. |
| Snapshot | A serializable read-only transaction. It stays valid while the old row versions are kept (`gc.ttlseconds`, 4 hours by default). A verification that outlives it fails with the server's error, never with a partial result. |
| Hidden columns | The implicit `rowid` of a table without a primary key is not a column, and is not the key. Such a table needs `source_key`. |
| `INT` | Is 64-bit (`INT8`) by default. Writing into a 32-bit column elsewhere is checked per value. |
| `STRING(n)` | Is read as text of at most n characters. Longer values are row errors, never truncated. |
| Text | May contain NUL characters (PostgreSQL text cannot). |
| Unmodelled types | `ARRAY`, `INTERVAL`, `INET`, geospatial and similar types are Opaque, usable only through `text()`. |

## Tests

`weftcheck-cli/tests/cockroach.rs` and the compatibility matrix (docs/testing.md).
