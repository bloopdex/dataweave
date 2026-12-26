# Redis

| | |
|---|---|
| Spec engine | `redis` (Valkey is a separate engine, `valkey`: docs/connectors/valkey.md) |
| Connector | `weftcheck-redis`: the `redis` crate (sync API, RESP2), TLS with rustls; shared with Valkey |
| Tested against | Redis Open Source 8.12.2, standalone, built by CI from the release tarball (SHA-256 checked against redis/redis-hashes) with TLS and without the bundled modules |
| Source | limited: see below |
| Destination | limited: see below |
| Paths | Redis → Redis, Redis → Valkey, Valkey → Redis (docs/compatibility.md). Key-value engines exchange data only with each other. |

A Redis database has no tables and no schema. Weftcheck maps it to its tabular model through **keyspaces** that you
declare: a keyspace is a key prefix, and every key under it is one row (ADR-012). Nothing is inferred from sample
keys.

To run the tests, point `WEFTCHECK_REDIS_BIN` at the directory holding `redis-server` (built with `BUILD_TLS=yes`)
and set `WEFTCHECK_REQUIRE_REDIS=1`. The test kit starts its own server in a temporary directory. There is no
Windows build of Redis, so the Windows CI job and a Windows workstation print `SKIPPED`.

## Connecting

```toml
[source]
engine = "redis"
url = "redis://reader@cache.internal:6379/0"       # the path is the database number; default port 6379
password_env = "WEFT_SOURCE_PASSWORD"
tls = "verify-full"                                # default for non-loopback hosts
ca_file = "certs/ca.pem"                           # optional: the CA to trust instead of the public roots
keyspaces = { sessions = "session:", users = "user:" }
```

- **Server:** Redis 7.0 or later, standalone. A server in cluster mode is refused when connecting (a batch's keys
  are written by one script on one server). Sentinel is not supported.
- **Engine check:** the server is identified from `INFO server` (`server_name:valkey` marks Valkey). A Valkey server
  named as `redis` is refused with the hint `use engine = "valkey"`, and the other way round.
- **Authentication:** an ACL user name and password (`AUTH user password`). With no user in the URL, the `default`
  user. Client certificates are not implemented.
- **TLS:**
  - `verify-full` verifies the chain and the host name, against `ca_file` when given, otherwise against the
    Mozilla root set.
  - `require` encrypts without verifying the certificate.
  - `disable` connects in plaintext.
  - Neither `require` nor `verify-full` falls back to plaintext.
- **Secrets:** the password comes from `password_env` or the credential store, never from the URL (E013). It is
  held only in the client's connection settings and is never formatted or logged. Server error messages are cut at
  the first quote, because ACL errors quote key names, which can be data (a session token in a key).
- The client does not send `CLIENT SETINFO`, so the ACL user needs no `client` permission.

### Keyspaces

`keyspaces` names each keyspace and gives its key prefix. It is required for `redis` and `valkey`, and refused for
other engines (E012). The spec is refused with **E015** when:
- `keyspaces` is missing or empty;
- a name is not 1 to 63 characters;
- two prefixes overlap (one starts with the other), so no key can belong to two keyspaces. An empty prefix is the
  whole database and must then be the only keyspace;
- a prefix starts with `weftcheck:`, which is reserved for the ledger.

`schema` is not used (E012). The ledger's keys (`weftcheck:*`) are never part of a keyspace, even with an empty
prefix. A destination key that would start with `weftcheck:` (a short prefix such as `w` with a source key
`eftcheck:…`) stops the run before its batch is written.

## Least privileges

ACL rules, with one key pattern per keyspace:

- **Source:** `on >password ~session:* ~user:* +@read +info +select`. Reading uses `SCAN`, `TYPE`, `PEXPIRETIME`,
  `STRLEN`/`HLEN`/`LLEN`/`SCARD`/`ZCARD`/`XLEN`, `GET`, `HGETALL`, `LRANGE`, `SMEMBERS`, `ZRANGE … WITHSCORES`,
  `XRANGE`, `XINFO STREAM` and, on servers with hash field expiry, `HPEXPIRETIME`. All are in `@read`.
- **Destination:** the keyspaces' patterns plus `~weftcheck:*`, and
  `+@read +info +select +time +eval +set +hset +hsetnx +rpush +sadd +zadd +xadd +xdel +xsetid +xgroup|create +xgroup|destroy +pexpireat +pexpire +del`
  (`XGROUP` only creates an empty stream: a group is made and dropped at once).
  The batch script runs these commands under the user's ACL; `DEL` only removes keys the same script created in
  the same batch (see below), and the lock's own key.

A user without a needed command gets the server's ACL error (`NOPERM`; from Redis 8 inside the batch script,
`ERR ACL failure in script`), cut before any quoted name, with a hint pointing here.

## Keyspaces, columns and keys

Every keyspace is a table with four fixed columns:

| Column | Canonical type | Meaning |
|---|---|---|
| `key` | Bytes, primary key | the key's bytes after the prefix |
| `type` | Enum: `string`, `hash`, `list`, `set`, `zset`, `stream` | the key's type |
| `value` | Json (binary-safe) | the whole value, in the form below |
| `expires_at` | TimestampTz, millisecond precision, nullable | the key's absolute expiry time (`PEXPIRETIME`); NULL for a persistent key |

A target maps the four columns one to one:

```toml
[[target]]
table = "sessions"     # the destination keyspace
from = "sessions"      # the source keyspace
[target.columns]
key = "key"
type = "type"
value = "value"
expires_at = "expires_at"
```

Keys are copied in byte order. The destination key is the destination keyspace's prefix followed by the same bytes,
so a keyspace can be moved to another prefix.

## How values map

Every Redis string (a value, a field, a member) is an **element**: a JSON string when its bytes are UTF-8, otherwise
`{"$base64": "…"}`. Each byte string has exactly one form: `{"$base64": …}` holding UTF-8 bytes is refused on
write, so it can never read back as something else.

| Type | `value` | What is preserved |
|---|---|---|
| string | an element | the exact bytes: empty, binary, Unicode, numeric-looking text such as `007`, up to 64 MiB |
| hash | `[[field, value], …]` sorted by field bytes | every field and value, empty fields and values included; field order is not a Redis property |
| list | `[element, …]` | order and duplicates |
| set | `[member, …]` sorted by bytes | membership |
| zset | `[[member, score], …]` in Redis order (score, then member) | members and scores. A score is a JSON number, or `"inf"`/`"-inf"`. It is written only when the number is exactly a double (otherwise it would read back changed); `-0` stays `-0`. |
| stream | `{"entries": [[id, [[field, value], …]], …], "last_id", "entries_added", "max_deleted_id"}` | entry IDs, field order and duplicate fields within an entry, the last generated ID, the entries-added count and the max deleted ID (so new `XADD *` IDs continue where the source's would). An empty stream keeps its last ID. |

Not preserved, and refused or documented:
- **Stream consumer groups**, their consumers and pending entries are not copied, and verification does not compare
  them.
- **Hash fields with their own expiry times** (`HEXPIRE`, Redis 7.4+, Valkey 9.0+) stop the run, with the hint to
  remove them (`HPERSIST`) or leave those keys out of the keyspace. Copying the hash without them would silently
  make them persistent.
- **Other types** (module types, vector sets) stop the run.
- **Sizes:** a collection of more than 100,000 elements or a string of more than 64 MiB stops the run: it is read
  in one command. A keyspace of more than 5,000,000 keys stops the run: the key list is held in memory, sorted.
- Object encodings (listpack, intset…) and LRU/LFU data are the server's own business and are not copied.

### Expiry times

`expires_at` is the key's **absolute** expiry time, read with `PEXPIRETIME` and written with `PEXPIREAT`, in
milliseconds. Copying the absolute time rather than the remaining TTL means time spent copying does not stretch or
shrink any TTL, so verification compares expiry times exactly: the tolerance is zero.

- A persistent key (`PEXPIRETIME` −1) is NULL and stays persistent.
- A key that no longer exists (−2) between listing and reading is not a row: an expired key is not confused with a
  persistent one.
- A key that expires during a run expires at the same instant in the destination, since the time is absolute. If
  it was copied, the destination copy disappears at that instant too. Either way the source changed after the copy:
  verification reports drift, and the result is **not established**, never passed.

## Reading

- Keys are listed with `SCAN MATCH <escaped prefix>* COUNT 1000`, never `KEYS`. Pages are filtered by prefix again,
  the ledger's keys are dropped, and the list is sorted and deduplicated, so keys `SCAN` returns twice are read once.
- A run lists each keyspace once and pages through that list; a verification lists it again when it starts.
- Values are read in chunks of 500 keys, in three pipelined round trips: `TYPE` and `PEXPIRETIME`, then the sizes,
  then the values. A key deleted meanwhile is skipped; a key whose type changed in between makes the read fail as a
  connection error, which the executor retries.
- An empty keyspace copies nothing and verifies.

## Writes, the ledger and the lock

- **One Lua script per batch** (`EVAL`). Redis runs a script without interleaving other clients' commands. The
  script:
  1. checks that this process still holds the run lock;
  2. checks that **none** of the batch's keys exists: Weftcheck never overwrites. If one does, nothing of the batch
     is written and the run stops with *a key of this batch already exists in the destination*. The key name is
     not shown;
     Before the script is sent, two rows of the batch with the same destination key are refused the same way (they
     would both pass the check, and the second write would replace or merge into the first). With the current
     expression language `key` can only be copied unchanged, so the planner proves keys one-to-one; a source key is
     unique, and keyspace prefixes cannot overlap (E015), so keys of different targets cannot meet either;
  3. writes each key (`SET`, `HSET`, `RPUSH`, `SADD`, `ZADD`, `XADD`/`XDEL`/`XSETID`, in chunks of 1,000
     arguments), then `PEXPIREAT`;
  4. appends the batch record and its rejected rows to the ledger.

  Redis does not roll back a script's earlier commands when a later one fails (out of memory, an ACL refusal). So
  if a write fails, the script deletes the keys it created in this batch (they did not exist when it started), then
  returns the error. The run stops with the error and nothing of the batch is left, and a later run resumes from
  the last recorded batch.
- **Non-empty destinations:** a run refuses a destination keyspace that already holds keys, unless
  `[run] allow_nonempty_destination = true`. Even then, existing keys are never overwritten (the check above).
  Keys outside the destination's keyspaces are never read, written or deleted.
- **Ledger:** `weftcheck:meta` (a hash with the ledger format), `weftcheck:runs`, `weftcheck:events:<run>`,
  `weftcheck:batches:<run>:<target>`, `weftcheck:rejects:<run>:<target>` and `weftcheck:verifications:<run>`: lists
  of JSON records, with times from the server's `TIME`.
- **Run lock:** `SET weftcheck:lock <holder> NX PX 60000`, renewed every 15 s by a thread on its own connection, and
  deleted (only if still held by this process) when the run ends. A process that loses the lease stops before its
  next batch, and the batch script checks the holder too. A crashed process's lock expires after a minute.

## No snapshot

Redis has no snapshot reads. A run reads each key once, and verification reads the source again. A key changed,
added, removed or expired in the source after it was copied makes verification **not established** ("the source
changed after the copy"). It never passes, and it is never reported as a destination fault. For a trustworthy result,
stop writes to the source keyspaces during the run and the verification.

## Verification

Verification reads both sides independently and compares every row: key, type, value and expiry time. It reports:

- **missing** keys and **unexpected** keys in the destination keyspace;
- **changed** keys, naming the columns that differ: `value` for a changed string, a hash field, list order, set
  membership, a zset member or score, or stream entries and IDs; `expires_at` for an expiry time that differs at all,
  was added or was removed; `type` and `value` for a key replaced by another type.

Reports name keys (as `\x…` hex), never values. `[[invariant]]` queries cannot run on Redis (E009), and there are no
references between keys to check.
