# ADR-012: Explicit mappings for document and key-value engines

- Status: accepted (2026-12-26); MongoDB and Redis/Valkey sections amended when the connectors were built (2026-12-26)

**Context.** The planner, executor and verifier work on a tabular canonical model (ADR-003). MongoDB documents
have no fixed shape, nest objects and arrays, and carry BSON types JSON lacks. Redis keys each hold one of six
types (strings, hashes, lists, sets, sorted sets, streams), with an expiry time and no schema at all. Pretending these are tables would silently drop fields or change types. Inventing
a schema by sampling would be a guess that the next document can contradict.

**Decision.** A non-relational engine is mapped to the canonical model by rules the user can read and declare,
never by inference. Anything outside the declared mapping is carried losslessly or refused.

### MongoDB (document)

- A database is a schema, and a collection is a table. The shape comes from the collection's `$jsonSchema`
  validator, which is MongoDB's own declaration:
  - each top-level property whose `bsonType` is one scalar type (optionally with `"null"`) becomes a typed column,
    nullable unless the property is `required`;
  - the type mapping is:

    | BSON type | Canonical type |
    |---|---|
    | `int` | Int32 |
    | `long` | Int64 |
    | `double` | Float64 |
    | `decimal` | Decimal (34 significant digits) |
    | `string` | Text |
    | `bool` | Bool |
    | `date` | TimestampTz (milliseconds) |
    | `objectId` | Text of 24 lowercase hex digits |
    | `binData` | Bytes |
    | `object`, `array` | Json (the JSON form below) |
    | anything else | Opaque |
- **`_id`** is the key. Its type is the validator's, or else the type of the first `_id` in `_id` order. A source
  checks that every `_id` has that type before reading, and refuses a collection whose `_id` values mix types,
  because key order would not be well defined.
- **`document`** is a Json column holding every field that is neither `_id` nor a typed column (`weftcheck_document`
  when a property is called `document`). When there are no such fields, the value is NULL. A source collection
  without a validator therefore has the columns `_id` and `document`, which is lossless. Extracting a field is an
  explicit expression (`json_get`, `json_text`).
  - The `document` column is not offered on a destination collection whose validator sets
    `additionalProperties: false`.
  - A `document` value that is not a JSON object is a row error. So is an empty object, which reads back as NULL.
    A `document` that names a typed column or `_id` stops the run.
- **Destination collections must exist and have an enforced validator** (`validationLevel: "strict"`,
  `validationAction: "error"`) that declares `_id` with one type; otherwise the plan is refused (E121). Weftcheck
  creates no collections (ADR-008). Without a declared, enforced shape, there is nothing to plan or verify against.
- **NULL** is an absent field. BSON `null` also reads as NULL.
- **The JSON form** is canonical Extended JSON v2, except that numbers JSON carries without ambiguity are plain:
  `int`, `long` outside the `int` range, and finite non-integral `double`. Fully canonical JSON was the first
  choice, but it wraps every `int` (`{"$numberInt": "7"}`), so a relational number written into an object could not
  be plain JSON. Relaxed JSON was rejected because it turns a small `long` into an `int`. The chosen form is
  one-to-one, so a document read and written back keeps every BSON type.
  - Writing is the inverse. A value that would not read back as written is refused: a number no BSON type holds
    exactly is a row error (hint: `$numberDecimal`), and a wrapper not in canonical form stops the run.
- **Transactions:** a destination must be a replica set or a sharded cluster, because multi-document transactions
  need one, and snapshot reads need one too. A standalone server is refused when connecting, as a source and as a
  destination. A batch's documents and its ledger records (collections `weftcheck_*`) commit in one transaction.
- **Snapshot:** sources and verification use snapshot sessions. They are consistent only within the server's
  snapshot history window (`minSnapshotHistoryWindowInSeconds`, 300 s by default). A verification or a page read
  that outlives it fails with the server's error, never with a partial result.
- **Run lock:** a lease document in `weftcheck_lock`, taken by an upsert that matches only an expired lease (by the
  server's clock), renewed every 15 s, expiring after 60 s. Each batch transaction checks that the lease is still
  held, so a process that lost it cannot write. MongoDB has no session-scoped lock to use instead.

### Redis and Valkey (key-value) — amended when the connector was built (2026-12-26)

The first draft declared typed columns per key prefix, stored as hash fields or one string, with values as canonical
text. Building it showed that this covers only hashes and strings, loses the value's type, and cannot carry lists,
sets, sorted sets, streams or expiry times. The implemented design maps the value whole instead:

- A **keyspace** is a key prefix declared in the endpoint (`keyspaces = { sessions = "session:" }`; E015 for
  missing, overlapping or reserved prefixes). Each keyspace is a table with four fixed columns:
  - `key`, the key's bytes after the prefix (the primary key);
  - `type` (string, hash, list, set, zset, stream);
  - `value`, the whole value as binary-safe JSON (each Redis string is a JSON string, or `{"$base64": …}` when it
    is not UTF-8);
  - `expires_at`, the absolute expiry time, NULL for a persistent key.

  The value form keeps what Redis defines (list order, score order, stream IDs and counters) and sorts what it
  does not (hash fields, set members), so equal values have one form (docs/connectors/redis.md).
- **Paths only between Redis and Valkey.** A keyspace has no relational shape. A relational table could be written as
  `type = 'hash'` rows with a JSON value, but no tested workflow does it, so the matrix does not list it.
- **Expiry times are absolute** (`PEXPIRETIME` → `PEXPIREAT`): the time a copy takes does not change any TTL, and
  verification compares them exactly.
- **Writes never overwrite.** One Lua script per batch checks the run lock and that none of the batch's keys exist,
  writes the keys and the ledger records (`weftcheck:*` keys), and, if a write fails part-way, deletes the keys it
  created before returning the error. Redis does not roll back a script, so the script undoes its own writes; it
  never touches a key that existed before it.
- **No snapshot.** Source keys are listed with `SCAN` (never `KEYS`), sorted, and read once. A key changed, added,
  removed or expired after the copy is reported as source drift, and verification is then not established. The
  descriptor declares `snapshot: none`.
- **Refused rather than lost:** hash fields with their own expiry times, other types (modules, vector sets),
  collections over 100,000 elements, strings over 64 MiB, cluster mode. Stream consumer groups are not copied, and
  the descriptor's limitations say so.

**Consequences.**
- The planner, executor and verifier are unchanged. Every non-relational value they see is an ordinary canonical
  value, with the usual row errors for anything that does not fit.
- Mappings across data models are explicit in the spec. A relational row becomes a document through the
  destination's validated fields, and nested objects are built with JSON. A document becomes a row through typed
  columns or JSON extraction. Nothing is flattened, guessed or dropped without a written `ignore`.
- MongoDB servers without validators can be a source (losslessly, through `document`), but not a destination.
