# Type mapping

Every adapter maps native column types into the canonical model (docs/architecture.md). The plan shows both the
native and the canonical type. A value moves between engines only through the conversion rules of
[spec-language.md §4](spec-language.md) and ADR-007.

**Policy.** No silent change of data. Every value is handled in exactly one of these ways:

1. **Stored exactly.**
2. **Refused at plan time**, for a type mismatch with no lossless implicit conversion (E106 names the function to
   write).
3. **A row error before writing**, for a value the column cannot hold: length, precision, scale, range, unsigned,
   fractional seconds, enum labels. A row error fails the run, or rejects the row with `on_row_error = "reject"`;
   either way it is recorded.
4. **Refused by the server** in strict mode (MySQL, MariaDB). The batch fails, nothing of it is committed, and the run
   is resumable.
5. **Reported by verification**, for the rare server-side changes the model cannot predict (`BINARY(n)` padding).

## Canonical integer widths and precision (new in 2.0)

| Type | Range |
|---|---|
| `Int8` | −2⁷ to 2⁷−1 |
| `Int16` | −2¹⁵ to 2¹⁵−1 |
| `Int24` | −2²³ to 2²³−1 |
| `Int32` | −2³¹ to 2³¹−1 |
| `Int64` | −2⁶³ to 2⁶³−1 |

A column marked **unsigned** holds 0 to 2^bits − 1.

A time, timestamp or timestamptz column may keep fewer than 6 fractional-second digits: PostgreSQL `timestamp(p)`,
MySQL `DATETIME(fsp)`. A value with more digits is a row error ("storing it would round"), never rounded. This
replaces the 1.x limitation, where PostgreSQL `timestamp(p)` rounded on write and only verification noticed.

## PostgreSQL

Unchanged from 1.x (docs/spec-language.md §5), plus `time(p)`, `timestamp(p)` and `timestamptz(p)` precision.

## MySQL and MariaDB

| Native | Canonical | Notes |
|---|---|---|
| `TINYINT` (including `TINYINT(1)`/`BOOLEAN`) | Int8 | MySQL has no boolean. PG `boolean` → `TINYINT(1)` is implicit (0/1); the reverse needs `x = 1`. |
| `SMALLINT`, `MEDIUMINT`, `INT`, `BIGINT` | Int16, Int24, Int32, Int64 | |
| `… UNSIGNED` | same width, unsigned | Negative values and values ≥ 2^bits are row errors. |
| `BIGINT UNSIGNED` | Decimal(20,0), unsigned | Exceeds Int64. Values above 18446744073709551615 are row errors. |
| `DECIMAL(p,s)` / `NUMERIC` | Decimal(p,s) | NaN and ±Infinity cannot be stored (row error). |
| `FLOAT`, `DOUBLE` | Float32, Float64 | NaN and ±Infinity are row errors. |
| `FLOAT(M,D)`, `DOUBLE(M,D)` | Opaque | Deprecated; they round to D digits on write, so only `text()` may assign them. |
| `CHAR(n)`, `VARCHAR(n)` | Text(n, fixed), Text(n) | Lengths are characters. |
| `TINYTEXT` … `LONGTEXT` | Text | Limits are bytes; the server refuses an overlong value. |
| `BINARY(n)`, `VARBINARY(n)`, `BLOB`s | Bytes | `BINARY(n)` pads with zero bytes; verification reports padded rows. |
| `DATE` | Date | Supported range 1000-01-01 to 9999-12-31, enforced. |
| `DATETIME(fsp)` | Timestamp | Range 1000-01-01 to 9999-12-31 23:59:59.999999; fsp enforced. |
| `TIMESTAMP(fsp)` | TimestampTz | 1970-01-01 00:00:01 to 2038-01-19 03:14:07 UTC, enforced for both servers (MariaDB 11.5+ allows more; the safe rule is used). Sessions run at UTC. |
| `TIME(fsp)` | Time | Only 00:00:00 to 24:00:00. A TIME outside that range (a duration, or negative) cannot be read: it is an error naming the column. |
| `YEAR` | Int16 | The server refuses values outside 1901–2155. |
| `JSON` (MySQL) | Json(binary) | Normalized by the server. |
| `JSON` (MariaDB) | Json | MariaDB JSON is LONGTEXT with a `json_valid` check; text is preserved. |
| `UUID` (MariaDB 10.7+) | Uuid | MySQL has no UUID type: a Uuid goes to `BINARY(16)` (16 bytes, implicit) or to text. |
| `ENUM(…)` | Enum(labels) | Labels are compared exactly. |
| `SET`, `BIT`, spatial, `INET4/6`, `VECTOR` | Opaque | Through `text()` only. |

**Zero dates.** `0000-00-00` has no calendar value. Reading one is an error. Destination sessions run with
`NO_ZERO_DATE`.

**Sessions** set `time_zone = '+00:00'`, `NAMES utf8mb4`, and
`sql_mode = STRICT_ALL_TABLES,NO_ZERO_DATE,NO_ZERO_IN_DATE,ERROR_FOR_DIVISION_BY_ZERO,NO_ENGINE_SUBSTITUTION,ONLY_FULL_GROUP_BY`.

**Destination tables must be InnoDB** (E120): a batch and its ledger record must commit together.

## SQLite

| As destination (STRICT tables only, E119) | As source (any table) |
|---|---|
| `INTEGER` Int64, `REAL` Float64, `TEXT` Text, `BLOB` Bytes, `ANY` Opaque. Other canonical types arrive as their canonical text in a `TEXT` column (implicit `→ Text`). | Declared types map by SQLite affinity: `…INT…` Int64, `…CHAR…`/`…TEXT…`/`CLOB` Text, `REAL`/`FLOA`/`DOUB` Float64, `BLOB` Bytes. NUMERIC-affinity declarations (`DECIMAL`, `DATE`, `DATETIME`, `BOOLEAN`, …) are Opaque, so convert them in the mapping: `decimal(text(x))`, `timestamp(text(x))`. A value stored in another class than its column's type (text in an INTEGER column) is an error, never reinterpreted. Opaque columns cannot be source keys (E107). |
