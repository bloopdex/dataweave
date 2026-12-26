# Mapping specification language (format version 1)

A Weftcheck specification is a TOML file. It names a source and a destination, lists **targets** (one
destination table fed by one source table), and gives each destination column an **expression** over the
source row. The specification is compiled against the live schemas of both databases before anything runs.

## 1. File structure

```toml
version = 1                                   # required; other values are refused

[source]
engine = "postgres"                           # v1: postgres
url = "postgres://reader@db.internal:5432/shop"
password_env = "WEFT_SOURCE_PASSWORD"         # optional; the password is read from this variable
schema = "public"                             # default "public"
tls = "verify-full"                           # disable | require | verify-full; default: verify-full,
                                              # or disable when the host is loopback
ca_file = "certs/ca.pem"                     # optional, verify-full only: trusted in addition to the
                                              # system roots (relative to the spec file)

[destination]
engine = "postgres"                           # postgres | sqlite
url = "postgres://writer@db.internal:5432/shop_v2"   # postgres only
path = "shop.db"                              # sqlite only (relative to the spec file)
password_env = "WEFT_DEST_PASSWORD"
schema = "public"                             # postgres only
ledger_schema = "weftcheck"                   # postgres only; sqlite uses tables named weftcheck_*

[run]
batch_size = 5000                             # 1 … 100000
on_row_error = "fail"                         # fail | reject
max_rejected_rows = 100                       # with reject: exceeding it fails the run
allow_nonempty_destination = false

[[target]]
table = "customers"                           # destination table
from = "users"                                # source table
source_key = ["id"]                           # optional; default: the source primary key
filter = "deleted_at is null"                 # optional Bool expression; NULL excludes the row
ignore = ["password_hash"]                    # source columns deliberately not migrated
drop_relationships = []                       # source foreign-key constraint names deliberately not preserved

[target.columns]                              # destination column = expression
id = "'cust-' || text(id)"
email = "lower(trim(email))"
full_name = "coalesce(display_name, first_name || ' ' || last_name)"
created_at = "created_at"

[[invariant]]                                 # optional aggregate checks run by verify
name = "revenue preserved"
source = "SELECT sum(amount) FROM orders"
destination = "SELECT sum(amount_cents) / 100.0 FROM orders"
```

Unknown keys anywhere are errors. A URL containing a password is refused. All errors in a file are reported
together, each with `line:column` (inside an expression, the column points into the expression).

## 2. Targets

- A target's **destination key** is the destination table's primary key (or, if it has none, a unique
  constraint whose columns are all mapped). Its expressions may reference **only source key columns**. This is what
  makes a destination row traceable to exactly one source row and lets `ref()` work.
- **Keys must stay distinct.** Two source rows must not compute the same destination key. The planner proves the
  key mapping one-to-one when each destination key column is a source key column, possibly through `text()` of a
  type with one text form (integers, decimals, text, UUIDs, dates, times, booleans), constant `||` prefixes and
  suffixes, `required()` and the implicit conversions, when together they determine every source key column, and
  when the destination compares such keys exactly. Anything else (`lower()`, `substr()`, a key that leaves out a
  source key column, a float, JSON or fixed-width `char(n)` key, a text or binary key on MySQL, MariaDB, TiDB or SQL
  Server, whose collations and `BINARY(n)` padding can make distinct values equal) is reported as **W103** in the
  plan. The proof assumes the destination column's default comparison (PostgreSQL deterministic collations, SQLite
  `BINARY`); a column declared with a case-insensitive collation is not detected. Whatever the proof, the run
  enforces it: the destination's key constraint (relational, MongoDB `_id`) or the Redis/Valkey batch script refuses
  a second row with an existing key, nothing of that batch is written, nothing is overwritten, and the run stops.
- The **source key** is the source primary key, or `source_key` if the table has none. A declared `source_key`
  must name non-null columns and is checked for uniqueness before a run starts.
- Several targets may read the same source table (a split). Targets are executed parents-first by their
  relationships; a cycle, including a table referencing itself, is refused.
- **Coverage rule:** for each source table, every column must be referenced by some target reading it, or appear
  in `ignore` of some target reading it.
- **Destination columns:** each must be assigned, or have a default, an identity, or be nullable. Generated
  columns cannot be assigned. Unassigned columns are listed in the plan.
- **Relationships:** for each source foreign key whose child and parent tables are both mapped, the child target
  must either carry the reference — through `ref()`, or by copying the raw key columns when the parent target's key
  is an identity copy — or list the constraint in `drop_relationships`. A foreign key into an unmapped table is
  reported as a warning (references may dangle).

## 3. Expressions

### 3.1 Lexical

- Column references: `email`, or `` `Column With Spaces` `` (backticks). Case-sensitive.
- String literals: `'text'`, a quote is written `''`.
- Numbers: `42` is an **Int**, `1.50` is a **Decimal** (exact). There are no float literals; write `float('1e3')`.
- `true`, `false`, `null`. Keywords are lowercase: `and or not is null true false`.

### 3.2 Operators, by increasing precedence

| Level | Operators | Notes |
|---|---|---|
| 1 | `or` | three-valued |
| 2 | `and` | three-valued |
| 3 | `not` | |
| 4 | `= != <> < <= > >=` · `is null` · `is not null` | non-associative |
| 5 | `\|\|` | Text concatenation |
| 6 | `+ -` | Int, Decimal, Float |
| 7 | `*` | Int, Decimal, Float |
| 8 | unary `-` | |

There is no division operator: decimal division has no exact result. Int arithmetic is checked: overflow is a row
error. Int with Decimal promotes to Decimal; Float does not mix with the others without an explicit conversion.
Text comparison orders by Unicode scalar values, **not** by the database collation.

### 3.3 Types

Expression types: `Bool, Int, Decimal, Float, Text, Bytes, Date, Time, Timestamp, TimestampTz, Uuid, Json`, plus
`Opaque` for source columns whose type Weftcheck does not model (arrays, ranges, intervals, network, geometric,
composite, …). An `Opaque` value can only be passed to `text()`.

The checker also tracks:
- **nullability** — a column is nullable if its catalog says so; functions and operators are null-strict
  (NULL in → NULL out) except `coalesce`, `if`, `is [not] null`, `required`, and three-valued `and`/`or`;
- **Int width** (16/32/64) of columns, **Decimal scale** where known, **Text maximum length** where known.

### 3.4 Functions

| Function | Result | Semantics |
|---|---|---|
| `lower(t)`, `upper(t)` | Text | Unicode full case mapping, independent of any collation (`upper('ß')` is `'SS'`, so the result can be longer than the input) |
| `trim(t)`, `ltrim(t)`, `rtrim(t)` | Text | removes spaces (U+0020) |
| `length(t)` | Int | Unicode scalar values |
| `substr(t, start, len)` | Text | 1-based, counted in Unicode scalar values; as in PostgreSQL, positions before 1 count towards `len`; a negative `len` is a row error |
| `replace(t, from, to)` | Text | every occurrence; an empty `from` leaves the text unchanged (as in PostgreSQL) |
| `split_part(t, delim, n)` | Text | n-th field, 1-based; negative `n` counts from the end; `''` if absent; an empty `delim` makes the whole text one field; `n = 0` is a row error |
| `abs(x)` | same | Int, Decimal, Float |
| `round(d, s)`, `trunc(d, s)` | Decimal (scale `s`) | `s` an Int literal ≥ 0; `round` is half away from zero |
| `text(x)` | Text | canonical text form (§5) of any type, including Opaque |
| `int(x)` | Int | from Text (ASCII digits with an optional sign; no spaces or `_`), Decimal (must be integral), Bool (0/1), Float (must be integral) |
| `decimal(x)` | Decimal | from Int, Text, Float (shortest round-trip digits) |
| `float(x)` | Float | from Int, Decimal, Text — may round; explicit by design |
| `bool(x)` | Bool | from Text (`true`/`false`) or Int (0/1) |
| `uuid(t)` | Uuid | from Text, any case, hyphenated |
| `date(x)` | Date | from Text (`YYYY-MM-DD`, `infinity`, `-infinity`), Timestamp, TimestampTz (UTC date) |
| `timestamp(x)` | Timestamp | from Text (also `infinity`, `-infinity`), Date (midnight) |
| `timestamptz(t)` | TimestampTz | from Text with an explicit offset or `Z` |
| `assume_utc(ts)` | TimestampTz | reads a Timestamp as UTC |
| `to_utc(tz)` | Timestamp | the UTC wall-clock time of a TimestampTz |
| `epoch_ms(tz)` | Int | milliseconds since 1970-01-01T00:00:00Z, rounded down (an instant before 1970 maps to the millisecond containing it); infinite is a row error |
| `from_epoch_ms(i)` | TimestampTz | inverse of `epoch_ms` |
| `json(t)` | Json | parses Text |
| `json_get(j, 'key')` | Json | member of an object; **NULL if the key is missing**, JSON `null` if the member is null |
| `json_text(j, 'key')` | Text | member as text: strings unquoted, other values as canonical JSON; NULL if missing or JSON null |
| `if(c, a, b)` | type of a/b | `b` when `c` is false or NULL |
| `coalesce(a, b, …)` | common type | first non-NULL |
| `nullif(a, b)` | type of a | NULL when `a = b` |
| `required(x)` | type of x, non-null | NULL is a row error |
| `ref('target', k1, …)` | destination key type | evaluates the named target's destination-key expression with its source key columns bound to `k1, …`; the named target's destination key must be a single column |

Conversions that can fail on a value (`int('abc')`, a non-integral `int(1.5)`, an invalid UUID) are **row errors**,
handled by `on_row_error`. Row error messages never contain the value.

The functions marked "as in PostgreSQL" and the numeric operators, comparisons, `trim`, `length`, `round`, `trunc`,
`abs`, `int`, `epoch_ms`, `from_epoch_ms` and `date` are checked against PostgreSQL 18 by a differential test
(docs/testing.md). Text comparison uses code-point order, which equals PostgreSQL only under the `C` collation.

## 4. Assignment and conversion rules

When an expression is assigned to a destination column, its type must convert to the column's type. The rule:

> **A conversion is implicit only if it is total, deterministic and lossless. Everything else must be written.**

Every implicit conversion is listed in the plan. Some conversions are lossless in type but can fail for a value
(a longer text into `varchar(n)`, a large Int into `int2`, a Text into an enum); they are **runtime-checked**: the
check happens in Weftcheck before writing, and a failing value is a row error — never truncation or rounding.

PostgreSQL destination (selected rules):

| From → To | Rule |
|---|---|
| same type | exact (runtime-checked against length, width, scale and precision where not statically proven) |
| Int → Decimal | implicit, runtime-checked precision |
| Int16/32 → Float | implicit; Int64 → Float needs `float()` |
| Decimal → Float, Float → Decimal | explicit |
| Decimal with more fractional digits than the column's scale | **refused** if known statically (write `round(x, s)`); runtime-checked if the scale is unknown |
| Timestamp ↔ TimestampTz | explicit (`assume_utc`, `to_utc`) — a time-zone decision |
| Date → Timestamp | implicit (midnight) |
| any → Text | implicit (canonical text form) |
| Text → anything else | explicit (parsing can fail and may normalize) |
| Text → enum | runtime-checked against the enum labels |
| json → jsonb | implicit; the plan notes that key order, whitespace and duplicate keys are normalized |
| Bool → Int | implicit (0/1) |
| Opaque → anything | only through `text()` |
| Text → Opaque column | implicit: PostgreSQL parses it, and verification compares the stored value |

Runtime checks also cover: `char(n)` (trailing spaces are removed before the length check, as PostgreSQL
compares them), NUL characters (refused: PostgreSQL text cannot hold them), and the PostgreSQL date and timestamp
ranges. Assigning an identity column is allowed with warning W102: Weftcheck writes the values but does not advance
the sequence, so set it afterwards (`SELECT setval(…)`). A `timestamp(p)` column with `p < 6` rounds fractional
seconds on write; that is not checked before writing, and verification reports it as a changed value.

SQLite destination (STRICT tables only — non-STRICT affinity silently converts values):

| SQLite column | Accepts implicitly | Needs an explicit conversion |
|---|---|---|
| INTEGER | Int, Bool (0/1) | Decimal, Float, Text, … |
| REAL | Float, Int16/32 | Int64, Decimal (`float()`) |
| TEXT | anything (canonical text form) | — |
| BLOB | Bytes, Uuid (16 bytes) | — |

## 5. Canonical text form

`text(x)` and implicit `→ Text` conversions produce:

| Type | Form |
|---|---|
| Bool | `true`, `false` |
| Int | decimal digits |
| Decimal | plain notation keeping the value's scale (`1.50`); `NaN`, `Infinity`, `-Infinity` |
| Float | shortest round-trip digits; exponent form `1e21` when |x| ≥ 1e16 or < 1e-5; `NaN`, `Infinity`, `-Infinity` |
| Bytes | `\x` followed by lowercase hex |
| Date | `YYYY-MM-DD`, astronomical years (`-0043-03-15` is 44 BC); `infinity`, `-infinity` |
| Time | `HH:MM:SS[.ffffff]`, fractional zeros trimmed |
| Timestamp | `YYYY-MM-DDTHH:MM:SS[.ffffff]` |
| TimestampTz | `YYYY-MM-DDTHH:MM:SS[.ffffff]Z` (UTC) |
| Uuid | lowercase, hyphenated |
| Json | compact, object keys sorted, number literals as written |

## 6. Equality used by verification

Two values are equal when they have the same type and: decimals are numerically equal (`1.10 = 1.1`); floats are
IEEE-equal, except that `NaN = NaN` (PostgreSQL's rule) and `-0 = 0`; JSON values are structurally equal with
numbers compared as decimals and object keys unordered; all other types compare exactly.
