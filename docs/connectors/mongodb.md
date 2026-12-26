# MongoDB

| | |
|---|---|
| Spec engine | `mongodb` |
| Connector | `weftcheck-mongodb`: the official Rust driver (sync API), TLS with rustls |
| Tested against | MongoDB 8.0.40 Community, single-node replica set, started by the test kit from the official build (Linux and Windows, pinned by SHA-256) |
| Source | limited: see below |
| Destination | limited: see below |
| Paths | to and from PostgreSQL, MySQL, MariaDB, SQLite, CockroachDB, TiDB, SQL Server and MongoDB (docs/compatibility.md) |

A MongoDB document is not a relational row. Weftcheck maps between them only through rules you can read, never by
guessing from sample documents (ADR-012). Anything outside the declared mapping is carried losslessly in one JSON
column, or refused.

To run the tests, point `WEFTCHECK_MONGOD_BIN` at the `bin` directory of a MongoDB 8.0 build and set
`WEFTCHECK_REQUIRE_MONGODB=1`. The test kit starts its own replica set with TLS and authentication in a temporary
directory.

## Connecting

```toml
[destination]
engine = "mongodb"
url = "mongodb://weft@db.internal:27017/shop"   # the database is the schema; default port 27017
password_env = "WEFT_DESTINATION_PASSWORD"
tls = "verify-full"                              # default for non-loopback hosts
ca_file = "certs/ca.pem"                         # optional: the CA to trust instead of the public roots
```

- **Server:** a replica set or a sharded cluster (`mongos`). Transactions and snapshot reads need one, so a
  standalone server is refused when connecting, as a source and as a destination.
- **Authentication:** SCRAM with a user name and password. The user authenticates against the database in the URL.
  X.509, LDAP, Kerberos and AWS authentication are not implemented.
- **URLs:** one host. `mongodb+srv://`, several hosts and URL options are not supported.
- **TLS:**
  - `verify-full` verifies the chain and the host name, against `ca_file` when given, otherwise against the
    Mozilla root set bundled with the driver.
  - `require` encrypts without verifying the certificate.
  - `disable` connects in plaintext.
  - Neither `require` nor `verify-full` falls back to plaintext.
- **Secrets:** the password comes from `password_env` or the credential store, never from the URL. Server error
  messages are cut before they quote a document (`dup key:`, `errInfo`, `failingDocumentId`), so values never reach
  logs or reports.

## Least privileges

- **Source:** the built-in `read` role on the database.
- **Destination:** a custom role in the destination database:

  ```javascript
  db.createRole({
    role: "weftcheck_writer",
    privileges: [
      { resource: { db: "shop", collection: "" },
        actions: ["find", "insert", "createCollection", "listCollections"] },
      { resource: { db: "shop", collection: "weftcheck_lock" }, actions: ["update", "remove"] },
    ],
    roles: [],
  })
  db.createUser({ user: "weft", pwd: passwordPrompt(), roles: ["weftcheck_writer"] })
  ```

  Weftcheck never updates or deletes your documents. `update` and `remove` are needed only on its own lock
  collection. `createCollection` is used once, for the ledger collections.

## Collections, columns and keys

- A database is a schema, and a collection is a table. Views, `system.*` collections and Weftcheck's own
  `weftcheck_*` collections are not listed.
- **Columns come from the `$jsonSchema` validator.** Each top-level property with one `bsonType` (optionally with
  `"null"`) is a typed column. It is nullable unless it is `required`.
- **`_id`** is the key. Its type is the validator's. Without a validator, it is the type of the first `_id` in
  `_id` order. Before reading a collection, a source checks that every `_id` has that type, and refuses the
  collection if they mix types, because key order would not be well defined.
- **`document`** is a Json column holding every field that is neither `_id` nor a typed column. It is named
  `weftcheck_document` when a property is already called `document`. It is not offered when the validator sets
  `additionalProperties: false`.
  - A source collection without a validator has the columns `_id` and `document`, which is lossless.
  - Writing a `document` value that is not a non-empty JSON object is a row error. A field in it that is also a
    typed column or `_id` stops the run.
- **Source key:** sources are read in `_id` order, so `source_key` must be `_id` (the default).
- **Destination collections must exist** with a validator that declares `_id` with one type, at
  `validationLevel: "strict"` and `validationAction: "error"` (the defaults). Otherwise the plan is refused with
  E121. Weftcheck creates no collections for your data (ADR-008).

## How values map

| BSON type | Canonical | Notes |
|---|---|---|
| `int` | Int32 | |
| `long` | Int64 | |
| `double` | Float64 | |
| `decimal` | Decimal | 34 significant digits; exponents outside Decimal128's range are row errors |
| `string` | Text | `maxLength` gives a length; a string `enum` gives an Enum |
| `bool` | Bool | |
| `date` | TimestampTz, milliseconds | finer fractions and infinities are row errors |
| `objectId` | Text, 24 characters | writing anything but 24 lowercase hex digits is a row error |
| `binData` | Bytes | subtype 0 only; other subtypes stop the run when read |
| `object`, `array` | Json | see below |
| several types, or anything else | Opaque | only through `text()` |

- **NULL** is written as an absent field, and an absent field reads as NULL. A field stored as BSON `null` also
  reads as NULL.
- **No date-only or time type:** map dates and times to strings with `text()`, or to a `date` field when
  millisecond timestamps are what you want.
- **UUIDs** are written as Bytes (binData subtype 0). Use `text()` to store them as strings.
- A value whose BSON type does not match its column stops the run and names the column, never the value.

### The JSON form

Json values (`object` and `array` fields, and `document`) use MongoDB's canonical Extended JSON v2, with one
exception: numbers JSON carries without ambiguity are plain. These are `int`, `long` outside the `int` range, and
finite non-integral `double`.

| BSON | JSON |
|---|---|
| `int` 7 | `7` |
| `long` 7 | `{"$numberLong": "7"}` |
| `long` 10000000000 | `10000000000` |
| `double` 1.5 | `1.5` |
| `double` 2.0 | `{"$numberDouble": "2.0"}` |
| `decimal` 1.10 | `{"$numberDecimal": "1.10"}` |
| `date` | `{"$date": {"$numberLong": "…"}}` |
| `objectId` | `{"$oid": "…"}` |

The mapping is one-to-one, so a document read from MongoDB and written back keeps every BSON type. A number no BSON
type holds exactly is a row error with a hint. An Extended JSON wrapper not in canonical form, which would not read
back as written, stops the run. The order of fields inside nested objects is not kept: Weftcheck's JSON objects are
unordered, and verification compares them that way.

## Writes, the ledger and the lock

- **Writes:** each batch is one transaction (read concern `snapshot`, write concern `majority`). It inserts the
  documents, the batch record and the rejected keys. Inserts never replace: a document whose `_id` exists fails
  the batch, and nothing of it is written.
- **Validator rules** other than `bsonType`, `required`, `enum` and `maxLength` (for example `minimum` or
  `pattern`) are checked by the server when the batch commits. A violating document stops the run with nothing of
  its batch written, and the error says which rule failed but not the value.
- **Ledger:** the collections `weftcheck_meta`, `weftcheck_runs`, `weftcheck_events`, `weftcheck_batches`,
  `weftcheck_rejects`, `weftcheck_verifications` and `weftcheck_lock` in the destination database. Their timestamps
  come from the server's clock.
- **Run lock:** a lease document in `weftcheck_lock`, taken only when no lease exists or the last one has expired
  by the server's clock. The holder renews it every 15 seconds, and it expires 60 seconds after the last renewal.
  Every batch transaction checks that this process still holds the lease, so a process that lost it cannot write.
  The lease is deleted when the run ends.
- **Relationships:** MongoDB has no foreign keys. `ref()` relationships are verified with a `$lookup` that counts
  documents whose reference matches nothing.
- **Invariant queries** (`[[invariant]]`) cannot run on MongoDB (E009).

## Snapshots

Sources and verification read through snapshot sessions. A snapshot is consistent only within the server's
snapshot history window (`minSnapshotHistoryWindowInSeconds`, 300 seconds by default). A read that outlives it fails
with the server's error, never with a partial result. Raise the window, or verify smaller tables, when verification
of one table takes longer than that.
