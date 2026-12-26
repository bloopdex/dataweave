# Product design

Weftcheck moves data from one database into another under a typed mapping specification, and then proves
that the destination equals the mapping applied to the source. This page defines who it is for, what it does,
and what it deliberately does not do. The mapping language itself is specified in [spec-language.md](spec-language.md).

## Users and situations

Weftcheck is for an engineer who owns both databases and is about to move data between them:

- **Reshaping migration.** A schema refactor needs the data moved into new tables: columns renamed and
  re-typed, keys re-formatted, one table split into two, rows filtered.
- **Engine change.** Data goes from PostgreSQL into a database with a different type system (SQLite in v1),
  and every representation decision must be explicit.
- **Copy verification.** A copy was made by another tool (`pg_dump`/`pg_restore`, a replica, a restore from
  backup). An identity mapping lets Weftcheck verify that the copy equals the source.
- **Fixture extraction.** A subset of production is moved into a local SQLite file for tests or offline use.

## The workflow

```
weftcheck check   spec.toml     # compile against both live schemas; refuse lossy or ambiguous mappings
weftcheck plan    spec.toml     # explain every target: order, key, column flows, conversions, relationships
weftcheck run     spec.toml     # move the data in checkpointed batches; resumes after any interruption
weftcheck verify  spec.toml     # independently prove destination == mapping(source); locate discrepancies
weftcheck history spec.toml     # the audit trail of runs, batches and verifications in the destination
```

`run` verifies at the end unless `--no-verify` is given; a run that was not verified is reported as
**copied, not verified** — never as verified.

## Behaviour contract

1. **Nothing is lost silently.** Every source column of a mapped table is either used or listed in `ignore`.
   Every source relationship between mapped tables is either preserved or listed in `drop_relationships`.
   Every row is either written, excluded by the filter (counted), or rejected (counted, recorded with its key
   and reason). Lossy conversions must be written explicitly.
2. **Nothing is overwritten.** Weftcheck only inserts. It refuses a new run into non-empty destination tables
   unless told otherwise, and even then a conflicting key is an error, never an update.
3. **No DDL.** Destination tables must already exist; Weftcheck reads their definitions and checks the mapping
   against them. It creates only its own ledger tables.
4. **Interruption is normal.** Stopping, crashing and losing a connection all leave the destination in the state
   of the last committed batch, and the next `run` continues from there. A changed spec or a changed referenced
   schema refuses to resume: a spec change shows the changed lines; a schema change is named (the referenced
   schema no longer compiles to the same plan) without a diff.
5. **Verification is independent of the run.** It opens its own connections, reads both databases in consistent
   snapshots, and does not trust the ledger's account of what was written; it uses the ledger only for the
   rejected keys and the copy-time source fingerprints (to tell destination errors from later source changes).
6. **Every result explains itself.** A refusal names the spec location, the columns and types involved, and a fix.
   A discrepancy names the target, the key and the differing columns. A verification report states which
   guarantees were established, which failed and which could not be established.
7. **Values stay private.** Reports, logs and the ledger contain keys, column names and counts, not row values.
   Two exceptions are stated, not hidden: invariant results show the aggregate each query returned, and an error
   relayed from the database server may quote the value it refused (for example "invalid input syntax for type
   uuid"). Keys are values too: a report names the keys of discrepant rows. Passwords never appear anywhere
   (see [security.md](security.md)).

## Commands

| Command | Reads | Writes | Exit codes |
|---|---|---|---|
| `check <spec>` | both catalogs | nothing | 0 valid · 2 invalid |
| `plan <spec> [--json]` | both catalogs, row estimates | nothing | 0 · 2 |
| `discover <spec> --side source\|destination [--json]` | one catalog | nothing | 0 · 2 · 3 |
| `run <spec> [--no-verify] [--report FILE] [--json]` | source rows, destination ledger | destination target tables + ledger | 0 done (verified, or copied with `--no-verify`) · 1 verification failed or not established · 2 refused · 3 execution failed |
| `verify <spec> [--run ID] [--report FILE] [--json]` | both databases | ledger verification record | 0 verified · 1 failed or not established · 2 · 3 |
| `history <spec> [--json]` | ledger | nothing | 0 · 2 · 3 |
| `abandon <spec> --run ID` | ledger | ledger event | 0 · 2 · 3 |

Exit code 2 means "nothing was done because the input or a precondition is wrong"; 3 means "an operation failed
part-way and can be resumed". Global options: `--log human|json` (structured events on stderr), `--quiet`.

## Outputs

- **Plan** (human or JSON): per target in execution order — source table and key, filter, each destination
  column with its expression, the type flow `source type → expression type → destination type`, the conversion
  kind (*exact*, *implicit lossless*, *runtime-checked*, *explicit*), nullability, preserved and dropped
  relationships, ignored columns, defaulted destination columns, estimated rows.
- **Run report**: per target rows read, written, filtered, rejected, batches, duration; the run outcome.
- **Verification report** (format `weftcheck.verification/v1` in JSON): per target the content check (rows on each
  side, bucket comparison, discrepancies with keys and columns), drift ranges, relationship checks, invariant
  results; the list of guarantees with status; the stated limits.
- **Ledger** (in the destination): runs, run events, batches, rejects, verifications — append-only.

## Non-goals

An ETL/ELT platform; a connector catalogue; scheduling; continuous replication or CDC (v1); schema creation,
alteration or comparison; upserts and merges; automatic schema matching; a GUI or a service; data masking
beyond what expressions allow; backup and restore (Vaultline's domain).

## v1 scope

Source: PostgreSQL. Destinations: PostgreSQL, SQLite (STRICT tables). One driving source table per target.
Exclusions and their reasons: [research §17](research/phase-0-research.md#17-mvp-recommendation) and
[limitations.md](limitations.md).
