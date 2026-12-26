# Microsoft SQL Server

| | |
|---|---|
| Spec engine | `sqlserver` |
| Connector | `weftcheck-mssql`: TDS through `tiberius`, TLS with rustls |
| Tested against | SQL Server 2022 CU27, Developer edition (`mcr.microsoft.com/mssql/server`, pinned by digest), in CI on Linux |
| Source | supported |
| Destination | supported |
| Paths | to and from PostgreSQL, MySQL, MariaDB, SQLite, CockroachDB, TiDB and SQL Server (docs/compatibility.md) |

SQL Server cannot be started from a directory of binaries the way the other test servers are. The suites run
against the Linux container in CI. To run them elsewhere, start the same image (the command is in
`.github/workflows/ci.yml`, job `test-linux`), then set `WEFTCHECK_MSSQL_URL=sa@127.0.0.1:1433`,
`WEFTCHECK_MSSQL_SA_PASSWORD` and `WEFTCHECK_REQUIRE_MSSQL=1`.

## Connecting

```toml
[source]
engine = "sqlserver"
url = "sqlserver://reader@sql.internal:1433/shop"   # mssql:// is accepted too; default port 1433
password_env = "WEFT_SOURCE_PASSWORD"
schema = "dbo"                                     # default
tls = "verify-full"                                # default for non-loopback hosts
ca_file = "certs/ca.pem"                           # added to the system trust store
```

- **Authentication:** SQL Server authentication (login and password). Windows/Kerberos and Microsoft Entra
  authentication are not implemented.
- **TLS:**
  - `verify-full` requires encryption and verifies the chain and the host name.
  - `require` requires encryption without verifying the certificate.
  - `disable` asks for no encryption. A server that forces encryption still encrypts.
  - Neither `require` nor `verify-full` falls back to plaintext.

## Least privileges

- **Source:**
  - `CONNECT` and `SELECT` on the mapped tables;
  - nothing else. SQL Server has no read-only session, so Weftcheck sends the source only SELECT statements.
- **Destination:**
  - `CONNECT`, plus `SELECT` and `INSERT` on the mapped tables;
  - `CREATE SCHEMA` and `CREATE TABLE`, once, for the ledger schema (`weftcheck` by default), which the user then
    owns;
  - `ALTER` on a table only when its identity column is assigned. `SET IDENTITY_INSERT` needs it, and the plan
    says "inserts use OVERRIDING SYSTEM VALUE".
- **Both databases:** `ALTER DATABASE … SET ALLOW_SNAPSHOT_ISOLATION ON`, once, by an administrator. Verification
  reads each side in one SNAPSHOT transaction, and without it verification stops with that instruction (error 3952).

## How values map

| SQL Server | Canonical | Notes |
|---|---|---|
| `bit` | Bool | |
| `tinyint` / `smallint` / `int` / `bigint` | Int8 unsigned / Int16 / Int32 / Int64 | |
| `decimal(p,s)`, `numeric(p,s)` | Decimal(p,s) | read from the exact scaled integer |
| `money`, `smallmoney` | Decimal(19,4), Decimal(10,4) | read as decimals, never as floats |
| `real`, `float` | Float32, Float64 | NaN and infinity are refused |
| `nchar(n)`, `nvarchar(n)`, `nvarchar(max)`, `ntext` | Text | the length is checked in UTF-16 code units |
| `char(n)`, `varchar(n)`, `text` | Text | non-UTF-8 collation: ASCII only. UTF-8 collation: the length is checked in bytes |
| `binary(n)`, `varbinary(n)`, `varbinary(max)`, `image` | Bytes | `binary(n)` accepts exactly n bytes, because it would pad shorter values |
| `date` | Date | 0001-01-01 to 9999-12-31 |
| `time(p)` | Time | 24:00:00 is refused |
| `datetime2(p)` | Timestamp | |
| `datetime` | Timestamp, 3 digits | read as SQL Server shows it (.000/.003/.007). Only such values are written |
| `smalldatetime` | Timestamp, 0 digits | whole minutes only |
| `datetimeoffset(p)` | TimestampTz | the instant is kept; **the offset is not** (written back as +00:00) |
| `uniqueidentifier` | Uuid | |
| `xml`, `sql_variant`, `geography`, `geometry`, `hierarchyid` | Opaque | only through `text()` |
| computed columns, `rowversion` | (generated) | never assigned |

Values Weftcheck cannot hold exactly are errors, never rounded. A `datetime2(7)` or `time(7)` value with a digit
below the microsecond is one example: the run stops and names the column. Values SQL Server would change are
rejected per row before writing, with `on_row_error`. These include a longer string, a non-ASCII character in a
Latin-1 `varchar`, a millisecond that is not a `datetime` tick, and a short `binary(n)` value.

## Writes, the ledger and the lock

- **Writes:** each batch is one transaction. One `INSERT … SELECT … FROM OPENJSON(@batch)` inserts the rows, which
  arrive as canonical text cast to each column's exact type. The ledger records go into the same transaction.
  `XACT_ABORT` is on, so any error rolls back the whole batch.
- **Ledger:** in its own schema (`weftcheck`), created with `IF OBJECT_ID(…) IS NULL CREATE TABLE`. That
  conditional DDL is the only statement outside the shared statement guard, and it is built only from fixed text
  and quoted identifiers.
- **Run lock:** `sp_getapplock` with `@LockOwner = 'Session'`. SQL Server releases it when the session ends.
- **Invariant queries:** must be one SELECT. T-SQL needs no `;` between statements, so the text may also not contain
  comments, or keywords that write, run code or change the session (`INSERT`, `EXEC`, `INTO`, `SET`, `WAITFOR` and
  others). Those words are allowed inside string literals and `[quoted]` names.
