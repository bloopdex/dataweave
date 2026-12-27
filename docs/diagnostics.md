# Diagnostics

`weftcheck check`, `plan`, `run` and `verify` refuse an invalid specification before touching any data. Every problem
in the file is reported in one pass, each as `spec.toml:LINE:COL: CODE message`, followed by a hint where one exists.
Inside an expression, the column points into the expression. Codes are stable: a code keeps its meaning across
versions.

The corpus test `plan::tests::diagnostics_corpus_covers_every_code` triggers every compiler code (E1xx, W1xx) from a
realistic mistake. It checks that each code carries its location and the expected wording, and it fails when the
compiler gains a code without a corpus case.

## Specification file (E0xx)

| Code | Meaning | Typical fix |
|---|---|---|
| E001 | TOML syntax error, or an unknown key | the message names the key or token |
| E002 | `version` is not 1 | this Weftcheck reads `version = 1` |
| E003 | the source → destination pair is not in the tested compatibility matrix | see `weftcheck connectors` and docs/compatibility.md |
| E004 | `batch_size` outside 1…100000, or negative `max_rejected_rows` | |
| E005 | `on_row_error` is not `fail` or `reject` | |
| E006 | no `[[target]]`, or a target without `[target.columns]` | |
| E007 | two targets write the same destination table | one target per destination table |
| E008 | an invariant has neither `source` nor `expect` | |
| E009 | an invariant names an engine that cannot run invariant queries (its descriptor's `invariant_queries` is false) | |
| E010 | unknown engine, or an evaluated engine that is not implemented (the message gives its status and why) | `weftcheck connectors` lists the available engines |
| E011 | `password_env` is not a valid environment variable name | |
| E012 | wrong keys for the engine (`url` for server engines, `path` for file engines; `ledger_schema` for engines whose ledger lives in the destination schema; `schema` for Redis and Valkey; `keyspaces` for any other engine) | `weftcheck connectors ENGINE` shows how the engine is addressed |
| E013 | malformed URL, **or a URL containing a password** | put the password in the variable named by `password_env`; the password is never echoed |
| E014 | `tls` is not `disable`, `require` or `verify-full`; `ca_file` without `verify-full` | |
| E015 | `keyspaces` (Redis, Valkey) missing or empty, a name not 1–63 characters, two prefixes that overlap, or a prefix starting with the reserved `weftcheck:` | one prefix per keyspace, none a prefix of another: `keyspaces = { sessions = "session:", users = "user:" }` |

## Mapping against the schemas (E1xx)

| Code | Meaning | Typical fix |
|---|---|---|
| E101 | source table does not exist | the hint suggests the closest name |
| E102 | destination table does not exist | create it first: Weftcheck does not create tables (ADR-008) |
| E103 | destination column does not exist | the hint suggests the closest name |
| E104 | expression syntax error | the column points at the token |
| E105 | expression type error, unknown column or function, or a destination-key expression that uses a non-key source column | |
| E106 | the expression's type cannot be assigned to the column: nullable into NOT NULL, too many decimal places, a time-zone decision, Opaque without `text()` | the hint names the function to write: `required()`, `coalesce()`, `round(x, s)`, `assume_utc()`, `text()` |
| E107 | source table has no primary key and no `source_key`, or `source_key` names unknown or nullable columns | declare `source_key` |
| E108 | destination table has no primary key or fully assigned unique constraint, or a key column is not assigned | |
| E109 | coverage: a source column is neither used nor listed in `ignore` | use it, or `ignore` it deliberately |
| E110 | a NOT NULL destination column without a default or identity is not assigned | |
| E111 | a generated column is assigned | remove it; the database computes it |
| E112 | a source foreign key between two mapped tables is not carried | carry it with `ref()` (the hint shows the call) or list it in `drop_relationships` |
| E113 | the targets' relationships form a cycle (including a self-reference) | v1 limitation: see [limitations.md](limitations.md) |
| E114 | `ignore` names a column that does not exist | |
| E115 | `drop_relationships` names a foreign key that does not exist | |
| E116 | `filter` is not a Bool expression | |
| E119 | SQLite destination table is not STRICT | recreate it with `STRICT`: non-STRICT affinity silently converts values |
| E120 | MySQL or MariaDB destination table is not InnoDB | each batch and its ledger record must commit together: `ALTER TABLE … ENGINE=InnoDB` |
| E121 | MongoDB destination collection has no enforced validator that declares `_id` | add a `$jsonSchema` validator with `_id` among its properties, `validationLevel: "strict"`, `validationAction: "error"` (ADR-012) |
| E122 | YugabyteDB source table cannot be read by key range: its primary key is hash-sharded, it has none, or `source_key` is not its primary key | declare a range-sharded primary key, for example `PRIMARY KEY (id ASC)`, and read by it (docs/3.1/yugabytedb.md) |

## Warnings (W1xx)

Warnings do not stop a run. They are printed by `check`, `plan` and `run` and appear in `plan --json`.

| Code | Meaning |
|---|---|
| W101 | a source foreign key points to a table no target migrates: those references may dangle in the destination |
| W102 | an identity column is assigned: the values are written, but the sequence is not advanced; set it afterwards |
| W103 | a destination key is not provably a one-to-one function of the source key (a transformation such as `lower()`, a key that leaves out source key columns, or a destination that compares text keys by collation): two source rows could get one key. The destination refuses the second without overwriting, and the run stops at that batch with nothing of it written |

## Runtime errors

Errors after compilation have no code. They are classified by exit code (2 = refused, nothing done; 3 = failed
part-way, resumable) and carry a hint. Examples:
- the destination is not empty;
- another run holds the lock;
- the spec changed since an incomplete run;
- a row error under `on_row_error = "fail"`;
- a database error, with its SQLSTATE.
