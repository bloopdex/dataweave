# Phase 0 — Research and Project Validation

Project working name at intake: **DataWeave**. Name after this phase: **Weftcheck** (§1.2).
Date: 2026-12-26. Author: the BloopLab engineering agent, for the owner.

Status markers follow the BloopLab legend:
`[FACT]` verified in a source or on this machine · `[INFERRED]` derived from facts ·
`[DESIGNED]` a decision made here · `[PLANNED]` intended, not built · `[EXPERIMENTAL]` a probe result.

Nothing in this document describes implemented behaviour. Phase 0 produced no product code.
The only code written was a throwaway feasibility probe in a scratch directory (§8.1), which is not part of the repository.

---

## 1. Project identity and problem statement

### 1.1 Problem

Moving data between two systems is not copying records. The two systems differ in types, constraints,
relationship models, null semantics, identity mechanisms and transaction guarantees. A migration can
transfer every record and still be wrong: a value rounded on insert, a text truncated by a cast, a
timestamp re-interpreted in another time zone, a foreign key that no longer resolves because the parent's
key was transformed, a row silently skipped by a paging bug.

Most tools treat the move as the product and correctness as the user's problem. Verification, where it
exists, is a separate tool that does not know what transformation was applied, so it either compares
same-shaped tables or asks the user to restate the transformation a second time in SQL.

### 1.2 Name

`[FACT]` "DataWeave" is MuleSoft's (Salesforce) data-transformation language
(https://docs.mulesoft.com/dataweave/latest/, https://dataweave.mulesoft.com/), with a live US
registration for the word mark DATAWEAVE (registration 5404641, reportedly owned by DataWeave Inc., a
retail-analytics company — from search snippets, not a direct USPTO read). `dataweave` is taken on
crates.io, PyPI and npm. The collision is in the *same domain* as this project's own transformation
language. Keeping the name would guarantee confusion.

`[DESIGNED]` New name: **Weftcheck**. The weft is the thread woven across the warp; the name keeps the
"weave" lineage of the working name and puts the differentiator — checking — in the name.
`[FACT]` On 2026-12-26: free on crates.io, PyPI and npm; 0 GitHub repositories; no product found by web
search. This is not legal clearance; a USPTO/EUIPO search is a pre-public-release task.
Runner-up: *Ferrymark* (equally free). Rejected: Truecopy (npm taken, Hitachi TrueCopy), Provenant
(taken in three registries), Tallyport (close to Tally Solutions).

The repository lives in the folder the owner created, `A:\BloopLab\DataWeave`; the folder keeps the
working name so that existing references to it stay valid.

### 1.3 One-sentence identity

`[DESIGNED]` **Weftcheck is a migration engine whose transformation specification is also its
verification oracle**: the same typed mapping that moves the data proves, after the move, that the
destination equals the mapping applied to the source — and refuses, before the move, mappings that would
lose information silently.

---

## 2. Problem validation

Evidence that the problem is real, not hypothetical:

1. `[FACT]` **Silent lossy writes are default database behaviour.** PostgreSQL rounds values to the
   declared scale of `numeric(p,s)` "silently"
   (https://www.postgresql.org/docs/current/datatype-numeric.html), and an explicit cast to
   `varchar(n)` truncates. Probe P3 (§8.1) observed `'10.555'::numeric(10,2)` → `10.56` and
   `'abcdef'::varchar(3)` → `abc`, both without error.
2. `[FACT]` **Representation semantics differ between engines.** `jsonb` discards key order and duplicate
   keys and keeps trailing zeros; `json` keeps the input text
   (https://www.postgresql.org/docs/current/datatype-json.html). SQLite's non-STRICT tables convert
   values by column affinity (https://www.sqlite.org/datatype3.html), so `'1.50'` in a NUMERIC column
   becomes the REAL `1.5` — observed on SQLite 3.54.0 (2026-12-26). STRICT tables refuse `'abc'` in an
   INTEGER column but still store the text `'12'` as the integer `12` (observed), so the writer must bind
   values with their intended storage class rather than rely on the table.
3. `[FACT]` **A plausible copy loop loses data while reporting success.** The Phase 0 probe's own keyset
   copy — `SELECT id::text, … ORDER BY id` — copied 100,503 of 200,000 rows: PostgreSQL resolved
   `ORDER BY id` to the *output column* (`id::text`), paged in text order, and every batch committed
   successfully. Only a count comparison exposed it. This is the class of defect the project is about.
4. `[FACT]` **The owner's real systems need it.** BloopLab's production work runs on PostgreSQL
   (ThornWA) and MySQL (HesabPro, per the Vaultline 3.0.1 migration record in the Source of Truth);
   schema-reshaping data moves (tenant extraction, schema refactors, moving to a new instance, producing
   SQLite copies for tests and offline use) recur across these products.
5. `[INFERRED]` **Practitioners already bolt verification on afterwards.** Google's own migration docs
   tell users to run counts and samples by hand and "consider using the open-source Data Validation
   Tool" (https://docs.cloud.google.com/database-migration/docs/postgresql-to-alloydb/verify-migration);
   AWS DMS ships row validation; MongoDB added data verification to Relational Migrator in 1.18. The
   demand exists; the open question is whether a spec-aware approach adds anything (§5).

---

## 3. Existing-tool landscape

Research method: two independent research passes on 2026-12-26 reading vendor documentation and
repositories; every row below was read in the cited source unless marked `[UNVERIFIED]`.

### 3.1 Movers (migration, replication, ETL/ELT)

| Tool | What it is | Transformations | Guarantees as documented | Recovery | Verification |
|---|---|---|---|---|---|
| AWS DMS | managed full load + CDC from native logs | JSON table mapping: rename, add-column (SQLite expression), change-data-type, masking; no two tables → one | no exactly-once claim; "CDC does not provide real-time replication" | CDC checkpoints; optional `awsdms_txn_state` table on target (atomicity with data not documented) | row compare by PK/unique key; failures to `awsdms_validation_failures_v1`; transformed columns need a hand-written `override-validation-function`; ignores masked columns; unsupported for consolidations; stops after 10,000 failures |
| Google Cloud DMS | managed migration into Cloud SQL/AlloyDB | conversion workspaces (heterogeneous) | not stated | not read | none built in; docs point to manual SQL and DVT |
| pgloader | one-command load into PostgreSQL from MySQL/SQLite/MSSQL/CSV | CAST rules with guards and `using` functions | not stated; failed batches split to isolate bad rows into `reject.dat` | no resume documented; reruns truncate or drop | `--summary` report only |
| pgcopydb | parallel PG→PG copy with exported snapshot; `--follow` CDC | none | not stated | `--resume` skips finished tables and requires `--not-consistent` (the snapshot is gone); apply side uses a replication origin | `compare data`: per-table `count` + sum of `hashtext` → MD5; says *which tables* differ, not which rows; same shape only |
| MongoDB Relational Migrator | RDBMS → MongoDB with ERD mapping rules (embed, merge, calculated fields) | yes — the closest in shape-changing power | jobs "non-idempotent by default"; CDC now a paid engagement | no checkpoint/resume documented | since 1.18: counts, per-PK fetch, flatten documents, compare field values; **skips calculated fields, mapping filters and array conditions**; embedded arrays get counts plus one example; assumes a static source |
| Debezium | CDC connectors on Kafka Connect | SMTs only | "exactly one time" in normal operation, "at least once" on faults; opt-in KIP-618 EOS without internal dedup | resumes from Kafka offsets; interrupted initial snapshot restarts | none |
| Airbyte | connector protocol, ELT | paid "mappings" (rename, hash, filter) | "deliver at-least-once" | STATE emitted after records are written; resumable syncs | record counts only |
| dlt | Python extract → normalize → load | schema inference/evolution, contracts | "safe to rerun" | state table loaded with the data; partial loads visible on non-transactional destinations | none |
| Singer/Meltano | tap \| target over JSON | target-side schema validation | unspecified, per connector | target forwards STATE after preceding data processed | none |
| Fivetran (+ HVR Compare) | managed ELT | transform post-load | not stated | checkpoints; re-sync overwrites | core: none; HVR Compare: bulk checksum or row-wise diff, limited compare-time "actions" |
| Apache SeaTunnel | batch/stream engine | transform plugins | 2PC at checkpoints with transactional sinks; JDBC exactly-once needs XA | checkpoint replay | none |
| Estuary Flow | captures → collections → materializations | derivations | "exactly once" when the endpoint is transactional | some connectors write `flow_checkpoints_v1` *in the destination* | none |

### 3.2 Verifiers (reconciliation and quality)

| Tool | How it compares | Different shapes? | Status |
|---|---|---|---|
| Google DVT | column aggregates; row validation joined on shared unique columns with per-row SHA-256 of normalized concatenation; custom query per side | only by rewriting each side as SQL or Ibis "calculated fields"; join column must be common | active, Apache-2.0 |
| datafold data-diff | key-range segments, `count(*)` + sum of MD5-derived integers, bisection down to row compare | same key, comparable columns | **archived 2024-05-17** |
| reladiff | data-diff fork; hashdiff / joindiff | single key and column names; no mapping | maintained, MIT |
| pt-table-checksum | CRC32 chunks replayed through statement-based replication | identical schemas, MySQL only | maintained |
| pg_comparator | per-row checksum table folded into summary levels, drill-down | needs a key and the same logical table | dormant since 2020 |
| Soda reconciliation | `rows_diff`, `aggregate_diff`, `schema_diff` with key and column mapping | yes, but positional/declared mapping, no transformation semantics; **Enterprise license** | commercial |
| Great Expectations, dbt tests | assertions on one dataset | not a reconciliation tool | active |

Sources: §20.

---

## 4. Competitive differentiation — the gap

`[FACT]` from §3, three observations:

1. **No surveyed tool verifies the destination against the transformation it applied when shapes
   differ.** Verifiers compare same-shaped data or ask the user to restate the transformation (DVT
   custom queries, DMS `override-validation-function`). The one tool whose verifier knows the mapping,
   Relational Migrator, explicitly skips the hard cases (calculated fields, filters, array conditions).
2. **No surveyed tool type-checks a transformation spec against both discovered schemas before running.**
   DMS premigration assessments check unsupported types and PK presence, not transformation rules;
   dlt contracts are runtime and against dlt's own schema; pgloader applies CAST rules at runtime.
   This is an absence of evidence: not every engine-specific DMS assessment list was read.
3. **Checkpoint-in-destination exists but is not universal** (Estuary, dlt state, DMS's optional table).
   It is the known pattern for effectively-once effects (Flink two-phase commit, Kafka KIP-618:
   "offsets will be committed… if and only if the source records for that batch were also written").
   Weftcheck does not claim novelty here; it adopts the pattern.

`[INFERRED]` The gap is therefore not "move data" (saturated) and not "compare data" (well covered,
including the bucketed-checksum technique, which data-diff and pg_comparator already use). The gap is
the **coupling**: one typed specification that is (a) statically checked against both schemas,
(b) executed, and (c) used as the oracle that verification re-evaluates. That coupling is what lets
verification handle renamed, derived, re-typed and re-keyed columns without a second, hand-written
statement of the same transformation — which is exactly where the existing verifiers stop.

`[INFERRED]` The research framing is **translation validation** (Pnueli, Siegel, Singerman, TACAS 1998;
Necula, PLDI 2000): rather than proving the transformer correct, validate each run against its source.
Necula: "check the result of each compilation against the source program and thus to detect and
pinpoint compilation errors on-the-fly." Weftcheck applies the idea to data: each migration run is
checked against its source under the specification.

### 4.1 Anti-clone check (SOT §5)

| Rule | Assessment |
|---|---|
| "another ETL tool" / copy of an existing developer tool | No connectors marketplace, scheduler, ELT, or orchestration. The product is the spec-verified migration; movement is a means. |
| recreating an existing technology for learning | Not the justification. |
| superficial AI wrapper | No AI or ML anywhere (§14 principle). |

**Verdict: does not trip the anti-clone rules, provided scope stays on the coupling** (§16, §17).
If the project drifts toward "more connectors" it becomes an ETL clone; that is a standing scope risk (§18).

---

## 5. Migrail boundary analysis

Migrail (SOT §6.3) is in Phase 0: no repository, no code. Its design: static analysis of schema
migrations + application code + deployment strategy; "never connects to a database, needs no credentials".

### 5.1 Responsibility matrix

| Concern | Migrail | Weftcheck | Neither |
|---|---|---|---|
| Is this DDL change safe to roll out with old app versions? | **owns** | — | |
| Lock-heavy DDL, NOT NULL without default, rename hazards | **owns** | — | |
| Connecting to databases, reading rows | never | **owns** | |
| Mapping source structures to destination structures | — | **owns** | |
| Executing data movement, checkpoints, recovery | — | **owns** | |
| Verifying destination data against the mapping | — | **owns** | |
| Migration execution history (audit ledger) | — | **owns** | |
| Creating or altering destination schemas (DDL) | — (analyzes, never applies) | — (reads, never applies) | **schema tools: Atlas, Flyway, Prisma, the user's own migrations** |
| Ongoing replication / CDC for zero-downtime cutover | — | — (v1); evolution candidate | Debezium, logical replication |
| Backup and restore of the same shape | — | — | **Vaultline** |

### 5.2 Duplication found

None in responsibilities. The only shared vocabulary is the word *migration*: Migrail means a **schema
migration** (DDL change), Weftcheck means a **data migration** (moving rows between schemas or systems).
One shared concept — reading a PostgreSQL schema — is implemented in opposite ways (Migrail parses DDL
files statically; Weftcheck reads the live catalog) and would not be shared code.

### 5.3 Integration

`[PLANNED]`, only if both sides define the contract (SOT §7): the natural sequence is
*Migrail checks the destination schema change → the schema tool applies it → Weftcheck moves and verifies
the data*. Weftcheck's verification report could become a DeployScore signal ("data migration verified").
No edge is activated now.

**Recommendation: keep Weftcheck independent.** It does not need narrowing on Migrail's account.
It must keep its own non-goal "never apply DDL" so that the boundary holds.

---

## 6. Core engineering hypothesis

`[DESIGNED]`

> **H.** A typed declarative mapping specification, compiled against the discovered schemas of the source
> and the destination, can serve at once as (1) the execution plan of a resumable migration whose progress
> commits atomically with its data and (2) the oracle of an independent verification that the destination
> equals the mapping applied to the source; and in doing so it detects lossy conversions and dropped
> relationships **before** execution, and missing, extra, duplicated or altered rows **after** execution —
> for more than one destination type system, without engine-specific constructs in the specification, at a
> verification cost within a small constant factor of the copy.

### 6.1 Evidence that would support H

| # | Evidence | Measured how |
|---|---|---|
| E1 | Every seeded fault class is detected by verification and located to keys: dropped row, extra row, duplicated row, altered value, implicit rounding, truncation, time-zone shift, broken relationship, key collision, source drift after copy | fault-injection corpus; detection rate must be 100%, and fault-free migrations must pass (no false failures) |
| E2 | The checker rejects, before execution, lossy implicit conversions, NOT NULL violations provable from nullability, and source relationships that the mapping silently drops | fixture corpus of specs with expected diagnostics |
| E3 | Killing the process at any point and re-running yields a destination with no duplicates and no gaps that passes verification | crash-injection tests at named failpoints and at random times |
| E4 | The same spec language drives PostgreSQL→PostgreSQL and PostgreSQL→SQLite; the checker accepts a mapping for one destination and demands an explicit conversion for the other where the type systems differ | paired fixtures |
| E5 | Verification costs ≤ ~2× the copy on a 1M-row benchmark | committed benchmark |

### 6.2 Evidence that would disprove or weaken H

- a fault class that spec-derived verification cannot detect without engine-specific code;
- any crash point producing duplicates or gaps;
- the spec language needing per-engine constructs for the second destination;
- verification cost above ~3× the copy (then it is not usable as a default).

---

## 7. Technical research findings

### 7.1 Snapshots and isolation

`[FACT]` `pg_export_snapshot()`: "available for import only until the end of the transaction that exported
it"; importers must be REPEATABLE READ or SERIALIZABLE (https://www.postgresql.org/docs/current/functions-admin.html,
…/sql-set-transaction.html). Consequence `[INFERRED]`: a single consistent snapshot cannot survive a crash
of the process holding it — pgcopydb's `--resume` requires `--not-consistent` for this reason.
Weftcheck therefore separates the two needs `[DESIGNED]`:
- **copy** reads each batch in its own REPEATABLE READ READ ONLY transaction (resumable; consistent within
  a batch; across batches only if the source is quiescent);
- **verification** reads each side in one REPEATABLE READ READ ONLY transaction (restartable from scratch,
  so it does not need to survive a crash) and therefore compares one consistent source snapshot with one
  consistent destination snapshot. Any cross-batch inconsistency of the copy shows up as a discrepancy.

### 7.2 Lossless reading

`[FACT]` With `TimeZone=UTC`, `DateStyle=ISO` and `extra_float_digits ≥ 1` (the default since PG 12:
shortest-precise output), PostgreSQL's text output is lossless for the types in scope. Probe P1 read
`numeric` with 50 significant digits, `NaN`, `Infinity`, `infinity` timestamps, a BC timestamp, `bytea`
hex, `uuid`, and `jsonb` exactly through `col::text` over the extended protocol.
`[DESIGNED]` Reading every column as text and parsing it into canonical values is uniform across types,
version-robust, and avoids binary-format gaps in client libraries (e.g. arbitrary-precision numeric).

### 7.3 Keyset paging

`[FACT]` PostgreSQL resolves an `ORDER BY` name against output column names first (probe P2's defect).
`[DESIGNED]` Projections are aliased `c0…cn`; ordering and range predicates use table-qualified source
columns; key bounds are passed as text and cast server-side to the key column's declared type, so all key
comparisons happen in the database under its own collation, never in the client.
Tables without a primary key or a declared unique, non-null key are refused: without identity there is no
resumable position and no one-to-one correspondence to verify.

### 7.4 Effectively-once effects

`[FACT]` Flink defines exactly-once as "each incoming event affects the final results exactly once" via
two-phase commit with a transactional external system; the Confluent JDBC sink "guarantees that records are
delivered at least once" and relies on upserts for idempotent effect; KIP-618 commits offsets atomically
with records. `[DESIGNED]` Weftcheck commits each batch's rows **and its ledger entry in the same
destination transaction**. After a crash, the ledger answers the classic "did my COMMIT land?" ambiguity:
a batch is applied iff its ledger row exists. Delivery is at-least-once (a batch may be read and transformed
twice); the effect is applied once. The claim holds only for transactional destinations that host their own
ledger (PostgreSQL, SQLite). It is never stated as "exactly-once delivery".

### 7.5 Crash-only design

`[INFERRED]` Candea and Fox's *crash-only software* (HotOS 2003) argues for one recovery path: stopping is
crashing, starting is recovering. Weftcheck adopts it `[DESIGNED]`: Ctrl-C, a killed process and a lost
connection all end in the same state (the in-flight transaction rolls back) and resume through the same code.
There is no graceful-shutdown path to get wrong.

### 7.6 Multiset hashing

`[FACT]` Clarke et al., *Incremental Multiset Hash Functions* (ASIACRYPT 2003): MSet-XOR-Hash is only
set-collision resistant (a duplicated element cancels); **MSet-Add-Hash** — a keyed PRF summed mod 2^m — is
multiset-collision resistant under PRF security; unkeyed variants give guarantees only against accidental
errors. data-diff's segment checksum (`count(*)` + sum of MD5-derived integers) is in effect an unkeyed
MSet-Add-Hash. `[DESIGNED]` Weftcheck uses keyed BLAKE3 (a fresh random key per verification) summed mod
2^256 per bucket, plus a count. Duplicates cannot cancel; adversarial collisions require the unknown key.

### 7.7 Schema mapping theory

`[FACT]` citations: Fagin, Kolaitis, Miller, Popa, *Data Exchange: Semantics and Query Answering* (ICDT 2003;
TCS 2005); Haas et al., *Clio grows up* (SIGMOD 2005); Rahm & Bernstein, *A survey of approaches to automatic
schema matching* (VLDB J. 2001). `[INFERRED]` Data-exchange theory treats mappings as logical dependencies
whose solutions may contain labelled nulls; Weftcheck deliberately restricts itself to **functional** mappings
(each destination row is a total function of one source row) because only those give a unique expected
destination to verify against. Automatic schema matching is out of scope: mappings are written, not guessed
(determinism over ML).

### 7.8 Provenance

`[FACT]` citations: Buneman, Khanna, Tan, *Why and Where* (ICDT 2001); W3C PROV-DM (Recommendation,
2013-04-30). `[DESIGNED]` Weftcheck records provenance at batch granularity (run → target → source key range
→ rows written, source fingerprint), not per row: per-row lineage would double the writes, and the
functional key mapping already lets any destination key be traced to its source key by re-evaluation.

### 7.9 Change data capture

`[FACT]` Logical decoding slots replay changes in commit order and "in the case of a crash the slot might
return to an earlier LSN" (https://www.postgresql.org/docs/current/logicaldecoding-explanation.html), so CDC
consumers must be idempotent. `[INFERRED]` CDC is engine-specific (slots, binlog, oplog) and turns a bounded
batch job into a long-running service. Polling by `updated_at` misses deletes and un-bumped updates
(Airbyte documents the same caveat for cursors). **CDC is not required to test H** and is excluded from v1
(§17). It is the strongest evolution candidate: the verification model already detects drift, which is
exactly what a cutover needs.

---

## 8. Feasibility probes `[EXPERIMENTAL]`

### 8.1 PostgreSQL probe (2026-12-26)

Environment: PostgreSQL 18.7 (checksum-verified binaries from theseus-rs/postgresql-binaries, SHA-256
`64948bd8…01f7`), Windows 11, loopback, Rust `postgres` 0.19 client, release build. Scratch code, not kept.

| Probe | Question | Observation |
|---|---|---|
| P1 | is `col::text` lossless? | yes for numeric (50 digits, NaN), float8 (`0.1`, `Infinity`), timestamptz (UTC-normalised, `infinity`), BC timestamp, bytea, uuid, jsonb, bool, NULL |
| P2 | batch write through `unnest($n::text[])` with server-side casts, committed with a ledger row | 200,000 rows in 40 batches of 5,000, **1.77 s ≈ 113k rows/s**; the first attempt lost 99,497 rows to the ORDER BY alias defect (§2.3) |
| P3 | are lossy writes silent? | `numeric(10,2)` rounds `10.555` → `10.56`; `::varchar(3)` truncates; an INSERT of an over-long value into `varchar(3)` errors |

The probe establishes the design's technical base (lossless text read, one-round-trip batch writes, atomic
batch + ledger) and a throughput order of magnitude. It is not a benchmark.

---

## 9. Initial domain model proposal `[DESIGNED]`

```
Spec ──compile──► Plan ──execute──► Run ──verify──► VerificationReport
 │                  │                │
 │                  ├─ Target*       ├─ BatchRecord*  (ledger, in the destination)
 │                  │   ├─ source table + source key
 │                  │   ├─ filter (Bool expr)
 │                  │   ├─ ColumnMapping* (dest column ← typed expr, conversion kind)
 │                  │   └─ Relationship* (preserved | dropped-by-declaration)
 │                  └─ order (topological over relationships)
 └─ Endpoint{source, destination} (no secrets in the spec)

Schema IR:  Dataset → Table → Column{canonical type, native type, nullable, default, generated}
            Table → PrimaryKey, Unique*, ForeignKey*
Value IR:   canonical Value (one representation for every engine)
```

Domain vocabulary: **target** (one destination table fed by one source table), **expected row** (the mapping
applied to a source row and encoded for the destination), **discrepancy** (missing / extra / duplicate /
changed / unresolved relationship / drift), **guarantee** (a statement in the report that a check passed,
failed or could not be established).

---

## 10. Canonical representation investigation

**Is an intermediate representation useful?** `[INFERRED]` Yes, for three concrete reasons, each tied to H:
the type checker needs one type lattice to reason about conversions between any two engines; verification needs
one value encoding to hash both sides into comparable digests; and the second destination (E4) must not require
a new pipeline. Without a canonical model each engine pair needs its own comparator — the n² problem that keeps
existing verifiers same-shape.

**How it avoids erasing differences** `[DESIGNED]`:
- every column keeps its **native type** next to its canonical type, and the plan shows both;
- canonical types carry the semantic parameters that matter (`Decimal{precision, scale}`,
  `Text{max_chars, fixed}`, `Timestamp` vs `TimestampTz`, `Json{binary}`), so `jsonb` and `json`,
  or `timestamp` and `timestamptz`, are never the same type;
- types the model does not understand become `Opaque{native}`: they can be carried only through an explicit
  `text()` conversion, never implicitly;
- a destination describes its own type system (PostgreSQL: rich; SQLite STRICT: INTEGER/REAL/TEXT/BLOB),
  and conversions are judged against it.

**Records**: a record is an ordered tuple of canonical values aligned with a target's column list.
**Relationships**: foreign keys discovered in the source and destination catalogs, plus relationships the mapping
creates with `ref()` (§11). **Nested structures**: `Json` values only in v1; nested *mapping* (embedding child
rows) is an evolution item (§17). **Source identity**: every target is keyed; the destination key is a pure
function of the source key, so identity is preserved by construction and is checkable.
**Evolution**: the IR is internal; what is versioned is the spec format (`version = 1`), the ledger schema and the
JSON report format, each with an explicit version and a refusal of unknown versions.

Canonical value domain `[DESIGNED]`: `Null, Bool, Int(i64), Decimal(arbitrary precision | NaN | ±∞),
Float(f64), Text, Bytes, Date(±∞), Time, Timestamp(µs, ±∞), TimestampTz(µs UTC, ±∞), Uuid, Json`.
Equality rules worth stating: decimals compare numerically (`1.10 = 1.1`); floats follow IEEE equality except
`NaN = NaN` (PostgreSQL's own rule); JSON compares structurally with numbers compared as decimals.

---

## 11. Transformation language investigation

| Option | Safety / determinism | Typing against our types | Debuggability | Cost | Verdict |
|---|---|---|---|---|---|
| Pure configuration (field → field) | high | trivial | high | low | too weak: no derived fields, no conditionals |
| Embedded general language (Lua, Rhai, JS) | Turing-complete, I/O possible, non-determinism possible | none | low | low | **rejected**: breaks determinism and static checking |
| CEL (Common Expression Language) | non-Turing-complete, deterministic | its own type system, no decimal, no timestamp-without-zone; Rust implementations lack a checker | medium | low–medium | **rejected**: cannot express the canonical types the checker reasons about |
| Typed host-language API (Rust closures) | depends on user code | host types | medium | low | rejected for v1: specs would require compiling Rust; not declarative; not inspectable |
| SQL fragments evaluated by the source | engine-specific | engine's | low (errors arrive at runtime, per engine) | low | rejected: ties the spec to one engine, breaks E4 |
| **Small purpose-built expression language inside a TOML spec, compiled and type-checked into a plan** | total (no loops, no recursion, no I/O), deterministic | exactly the canonical types, with nullability inference | precise `file:line:col` diagnostics | medium (lexer, parser, checker, evaluator) | **chosen** |

`[DESIGNED]` Container format: **TOML** over YAML, because YAML's implicit typing (`no` → false, `010`, unquoted
dates) is a data-integrity hazard in a tool whose purpose is not changing values silently; TOML is strict, and the
`toml` crate reports spans for diagnostics. Expressions are strings inside the spec. The language has literals,
column references, `|| + - *`, comparisons, `and/or/not`, `is [not] null`, `if`, `coalesce`, string functions,
explicit conversions (`text`, `int`, `decimal`, `float`, `uuid`, `round`, `assume_utc`, …) and
**`ref(target, …)`**, which evaluates another target's destination-key expression — the mechanism by which a
mapping preserves a relationship when keys are transformed, and by which the checker knows which relationships
the destination must satisfy.

---

## 12. Execution and recovery investigation

Minimum execution model needed to test H `[DESIGNED]`:

| Concern | v1 decision | Why this is enough |
|---|---|---|
| Batching | keyset pages by source key, fixed size | bounded memory, deterministic boundaries |
| Streaming / backpressure | sequential pull loop: the next page is read after the previous commit | backpressure by construction; no queues |
| Parallelism | none in v1 | "measure before optimizing"; one connection per side |
| Dependency ordering | targets ordered topologically by relationships; cycles and self-references refused | parents exist before children; cycles need deferred constraints or two passes (evolution) |
| Transaction boundaries | one destination transaction per batch, containing the rows and the ledger entry | §7.4 |
| Checkpointing / resumability | resume point = highest committed batch per target, read from the ledger | ledger and data cannot disagree |
| Idempotency | insert-only writes; a resumed batch was by definition not committed | no upserts, so no overwrite of user data |
| Retry | transient errors (connection loss, serialization failure) retried with backoff, then fail | everything else is a deterministic error to explain |
| Dead letters | `on_row_error = "fail"` (default) or `"reject"` with a limit; rejects recorded in the ledger with key and reason, never values | nothing is silently discarded; verification accounts for rejects |
| Duplicate prevention | ledger + destination primary key | a double application is impossible, and verification would report it |
| Progress | structured events per batch | — |
| Cancellation | crash-only (§7.5) | one recovery path |
| Concurrent runs | PostgreSQL session advisory lock (auto-released when the connection dies); SQLite OS file lock | no stale locks after a crash |
| Spec or schema change mid-migration | resume refused when the spec hash or the referenced schema fingerprint differs from the run's record, with a diff | never silently continue under different semantics |

Guarantee statement for v1 `[DESIGNED]`: *for a transactional destination that hosts the ledger, every batch's
effect is applied at most once at any time and exactly once after a completed run; a resumed run continues after
the last committed batch. Cross-batch consistency of the copy requires a quiescent source; verification detects
any violation.*

---

## 13. Integrity verification investigation

| Technique | What it proves | Limitation | Role in Weftcheck |
|---|---|---|---|
| record counts | nothing alone (the probe's lost rows would pass if a duplicate offset them) | blind to substitutions | a component of each bucket |
| primary-key correspondence | every expected key exists exactly once | blind to values | implied by keyed bucket hashing + drill-down |
| uniqueness | no duplicates | — | multiset hash detects duplicates; declared invariants for others |
| referential integrity | every reference resolves in the destination | needs the relationship to be known | **destination-side anti-join per preserved relationship, independent of the ledger** |
| nullability / type validation | constraint conformance | the database enforces most of it already | static checker + content comparison |
| field-level comparison | exact values | needs both sides in one representation | the canonical encoding |
| deterministic checksums | equality at low transfer cost | needs drill-down to explain | per-row keyed BLAKE3 |
| aggregate comparison | business invariants (sums, counts by status) | coarse | user-declared SQL invariants (source vs destination) |
| transformation invariants | D = f(S) | requires f | **the core: f is the compiled spec** |

Algorithm `[DESIGNED]`:
1. Open one REPEATABLE READ READ ONLY transaction per side.
2. **Source pass**: stream source rows in key order; apply the filter (count exclusions); skip keys rejected
   by the run (count them); evaluate the mapping and encode for the destination; hash `(target, key, row)`;
   add to bucket `b = digest(key) mod B` (count + sum mod 2^256). Also recompute each ledger batch's source
   fingerprint to detect **drift** (source changed after it was copied).
3. **Destination pass**: stream the destination table in any order; decode with the destination's types; hash
   the same way into the same buckets.
4. Equal buckets ⇒ content verified. Unequal buckets ⇒ **drill-down**: rescan both sides in the same
   transactions, keep only rows of mismatched buckets (capped), classify each key as missing, extra,
   duplicate or changed (naming the differing columns).
5. **Relationship checks** and **declared invariants** on the destination.
6. Report every guarantee as passed / failed / not established, with reasons.

Memory is O(B) on success and bounded by the drill-down cap on failure. Limits stated in every report:
the per-row comparison is only as correct as the evaluator (the same evaluator computes f during copy and
verification — independence is from the **write path, the ledger and the destination's coercions**, not from the
semantics of the specification; the evaluator's correctness is established by tests, including differential tests
against the database's own functions); a concurrent writer during verification can cause false failures, never
silent passes from Weftcheck's side.

---

## 14. Technology comparison

| Criterion | Kotlin/JVM | Go | Rust |
|---|---|---|---|
| Connector breadth | **best**: JDBC drivers for every engine | good (pgx, database/sql drivers) | adequate: `postgres` (27M downloads), `rusqlite`, official MongoDB driver, `mysql` crates |
| Exact decimals | BigDecimal built in | third-party (apd, shopspring) | `bigdecimal` crate |
| Modelling an IR, AST, type checker | sealed classes + `when`, good | interfaces, no exhaustive matching | **sum types with exhaustive matching** |
| Distribution | JVM required, or GraalVM native-image friction with JDBC | static binary | static binary |
| Testing | JUnit/kotest, Testcontainers | std testing | cargo test, proptest |
| BloopLab precedent | ContractLens, Migrail (planned) | BlastRadius, ConfigLang (planned) | **Recall, Vaultline (released, with cargo-vet/cargo-deny supply-chain gates)** |
| Available on this machine | no JDK | no Go | **Rust 1.99, cargo-vet, cargo-deny installed** |

`[DESIGNED]` **Rust.** The decisive engineering reasons are the compiler-shaped core (exhaustive matching over
the value, type and AST enums is the cheapest correctness tool a type checker can have) and a single static binary
for a local-first CLI. The real cost is connector breadth: JVM's JDBC is unmatched. It does not matter for v1
(two engines) and is mitigated by the connector being a small trait. Revisit if more than three planned
connectors lack mature Rust drivers. Toolchain availability is noted but is not the reason.

Shape `[DESIGNED]`: **CLI first, over an embeddable library crate**; no service, no daemon, no broker, no
containers in the product. One process, one connection per side. Embedded state lives in the destination (ledger);
no local database is required.

---

## 15. Security and privacy considerations

| Threat | Defence `[DESIGNED]` |
|---|---|
| credentials in spec files or shell history | spec URLs may not contain passwords (validated, refused with a reason); passwords come from named environment variables |
| secrets in logs, errors, reports | one redaction boundary for connection descriptions; a test-enforced sentinel check that no password appears in any output |
| row data in logs and CI output | reports name keys and columns, never values, unless `--show-values`; logs never contain values (sentinel-tested) |
| writing to the source by accident | source sessions run `READ ONLY` transactions; least-privilege role documented (the docs note that a session can reset `default_transaction_read_only`, so a read-only role is the real boundary) |
| destructive operations on the destination | the destination adapter issues only `SELECT`, `INSERT` and ledger `CREATE … IF NOT EXISTS`; no `UPDATE/DELETE/TRUNCATE/DROP/ALTER`, enforced by a statement guard and tests; non-empty targets refused by default |
| eavesdropping | TLS via rustls; `verify-full` by default for non-loopback hosts |
| hostile spec or catalog input | size limits, aggregated diagnostics, fuzzing of the spec parser and expression parser |
| SQL injection through identifiers | identifiers quoted by one function; all values passed as parameters |
| supply chain | cargo-deny and cargo-vet gates, as in Vaultline |

---

## 16. Performance constraints

`[FACT]` probe baseline: ~113k rows/s PG→PG on loopback (9 columns, 5,000-row batches). `[DESIGNED]` constraints:
memory bounded by batch size and the verification bucket table; verification target ≤ 2× copy time (E5); the
verification transaction holds back vacuum on the source for its duration (documented operational cost).
Targets are set after the Phase 8 baseline, not before (SOT §12).

---

## 17. MVP recommendation

**First source: PostgreSQL. First destination: PostgreSQL. Second destination within v1: SQLite (STRICT tables).**

Why PostgreSQL → PostgreSQL first: it isolates the hypothesis from connector breadth. Both sides are transactional
(so §7.4 is testable), the owner's systems use it, and shape-changing mappings (renames, re-keying, type changes,
splits, filters) are fully exercisable. Choosing PostgreSQL→MongoDB first would test a non-transactional destination
and nested mapping *at the same time* as everything else, making failures uninterpretable.

Why SQLite second: E4 needs a destination with a genuinely different type system. SQLite has no decimal, no
boolean, no timestamp, no UUID, and affinity-based coercion; it is embedded (no server needed for tests) and useful
in its own right (test fixtures, offline copies). It stresses the canonical model without adding nesting.

First complete workflow: `check → plan → run (resumable) → verify → history`.

Minimum transformations: rename and reorder; expressions over one source row; filters; implicit **lossless**
conversions and explicit lossy ones; null handling with nullability inference; `ref()` key remapping; one source
table feeding several targets; constants and derived fields; explicit ignore lists; explicit relationship drops.

Minimum execution guarantees: §12 guarantee statement.

Minimum verification guarantees: content equality D = f(S) per target with located discrepancies; relationship
integrity in the destination; drift detection; declared aggregate invariants; an honest report.

Explicit exclusions: joins or merging several source tables into one target; embedding child rows (nesting);
CDC and incremental sync; DDL of any kind; upserts or overwrites; parallel execution; MongoDB and MySQL;
arrays, ranges, composites, intervals (only through `text()`); self-referencing and cyclic relationships;
service mode, GUI, scheduling.

Why this suffices: E1–E5 are all testable with exactly this scope; nothing excluded is needed to confirm or refute H.

---

## 18. Risks and unresolved questions

| Risk | Impact | Mitigation |
|---|---|---|
| Scope drift toward a connector catalogue (ETL clone) | project loses its reason to exist | connectors added only when they test a new semantic dimension |
| Type-semantics breadth (time zones, BC dates, NaN, char padding, JSON numbers) | subtle false passes/failures | canonical encoding fixtures + differential tests against PostgreSQL |
| Evaluator bug shared by copy and verification | false pass | differential tests of every function against the database's equivalent; property tests |
| Verification holding a long snapshot on a busy source | vacuum bloat | documented; verification is optional per run and can run later |
| Usefulness is occasional, not daily | the scorecard's usefulness is borderline | `weftcheck verify` also checks copies made by other tools (identity specs), widening use |
| Non-injective destination keys (e.g. `lower(email)`) | key collisions | destination PK rejects at write; verification reports duplicates; documented |

Unresolved, to be decided in Design/Architecture:
- the exact function set of the expression language and its null rules (Phase 1);
- whether `scaffold` (generating an identity spec from two schemas) is in v1 (Phase 1);
- the ledger's table layout and versioning (Phase 2);
- bucket count and drill-down caps (Phase 2, then measured in Phase 8).

---

## 19. BloopLab evaluation scorecard (SOT §18)

| Dimension | Score | Reason |
|---|---|---|
| Novelty | 6 | Components exist (bucketed checksums, transactional checkpoints, casting rules). The coupling — a statically checked spec as verification oracle — is not in any surveyed tool; the gap claim for static checking is an absence of evidence. Not a new field. |
| Usefulness | 7 | Real recurring need across the owner's PostgreSQL/MySQL products; occasional rather than daily; widened by verifying copies made by other tools. |
| Engineering depth | 8 | A compiler pipeline with nullability inference, a canonical type system, multiset hashing, a crash-safe commit protocol, snapshot semantics. |
| Learning value | 8 | Database internals (isolation, snapshots, text formats, catalogs), compilers, verification algorithms, failure injection. |
| Reusability | 6 | Reused for future BloopLab migrations and verifications; the canonical encoding and verifier are reusable crates. |
| Difficulty | 7 | Substantial, bounded by the narrow v1. |
| Feasibility | 7 | Rust toolchain present, real PostgreSQL available, SQLite embedded, scope explicitly narrowed. |
| Long-term potential | 7 | Nesting, CDC cutover, more engines, each testing a new semantic dimension. |
| Open-source potential | 6 | Crowded space; the verification angle is distinctive and data-diff's archival left a gap in open cross-database verification. |
| Ecosystem value | 4 | Clean boundary with Migrail (sequential, not overlapping); a possible DeployScore signal; no consumption of other tools. |
| **Average** | **6.6** | |

Gates: average 6.6 ≥ 6.5 ✔ · Usefulness 7 ≥ 7 ✔ · Feasibility 7 ≥ 6 ✔ · anti-clone rules not violated ✔ (§4.1).

The margin is thin: one point less on usefulness would make the verdict CONSIDER. The scores were not adjusted to
pass; the narrowness is the reason the gates hold, and it is the condition of the verdict.

## 20. Final recommendation

**BUILD — narrowed**, under the conditions: the project is the spec-verified migration (not an ETL platform);
v1 is PostgreSQL → PostgreSQL and PostgreSQL → SQLite; the never-apply-DDL boundary with Migrail and schema tools
holds; and H is tested with the evidence plan in §6.

### Sources

Tools: AWS DMS — https://docs.aws.amazon.com/dms/latest/userguide/CHAP_Validating.html,
…/CHAP_Tasks.CustomizingTasks.TableMapping.SelectionTransformation.Transformations.html, …/CHAP_Task.CDC.html,
…/CHAP_Tasks.CustomizingTasks.TaskSettings.ControlTable.html, …/CHAP_Tasks.AssessmentReport.Assessments.All.html ·
Google DMS — https://docs.cloud.google.com/database-migration/docs/overview,
https://docs.cloud.google.com/database-migration/docs/postgresql-to-alloydb/verify-migration ·
pgloader — https://pgloader.readthedocs.io/en/latest/pgloader.html, …/batches.html ·
pgcopydb — https://pgcopydb.readthedocs.io/en/latest/ref/pgcopydb_compare.html, …/pgcopydb_clone.html ·
Relational Migrator — https://www.mongodb.com/docs/relational-migrator/jobs/data-verification/,
…/jobs/sync-jobs/, …/jobs/preflight-checks/ ·
Debezium — https://debezium.io/documentation/faq/, …/reference/stable/configuration/eos.html ·
Airbyte — https://docs.airbyte.com/platform/understanding-airbyte/airbyte-protocol, …/resumability ·
dlt — https://dlthub.com/docs/general-usage/state, …/schema-contracts ·
Singer — https://hub.meltano.com/singer/spec/ · Fivetran — https://fivetran.com/docs/core-concepts,
https://fivetran.com/docs/local-data-processing/getting-started/concepts/compare ·
SeaTunnel — https://seatunnel.apache.org/docs/architecture/fault-tolerance/exactly-once ·
Estuary — https://docs.estuary.dev/concepts/materialization/ ·
DVT — https://github.com/GoogleCloudPlatform/professional-services-data-validator ·
data-diff — https://github.com/datafold/data-diff · reladiff — https://github.com/erezsh/reladiff ·
pt-table-checksum — https://docs.percona.com/percona-toolkit/pt-table-checksum.html ·
pg_comparator — https://cri.minesparis.psl.eu/people/coelho/sw/pg_comparator/ ·
Soda — https://docs.soda.io/reference/contract-language-reference/reconciliation-checks ·
dbt — https://docs.getdbt.com/docs/build/data-tests.

Research: Pnueli, Siegel, Singerman, *Translation Validation*, TACAS 1998, doi:10.1007/BFb0054170 ·
Necula, *Translation Validation for an Optimizing Compiler*, PLDI 2000, doi:10.1145/349299.349314 ·
Clarke, Devadas, van Dijk, Gassend, Suh, *Incremental Multiset Hash Functions…*, ASIACRYPT 2003,
doi:10.1007/978-3-540-40061-5_12 · Fagin, Kolaitis, Miller, Popa, *Data Exchange: Semantics and Query Answering*,
ICDT 2003, doi:10.1007/3-540-36285-1_14 · Haas et al., *Clio grows up*, SIGMOD 2005, doi:10.1145/1066157.1066252 ·
Rahm & Bernstein, VLDB J. 10(4) 2001, doi:10.1007/s007780100057 · Buneman, Khanna, Tan, *Why and Where*,
ICDT 2001, doi:10.1007/3-540-44503-X_20 · W3C PROV-Overview, https://www.w3.org/TR/prov-overview/ ·
Flink end-to-end exactly-once (2018-02-28), https://flink.apache.org/2018/02/28/an-overview-of-end-to-end-exactly-once-processing-in-apache-flink-with-apache-kafka-too/ ·
KIP-618, https://cwiki.apache.org/confluence/display/KAFKA/KIP-618%3A+Exactly-Once+Support+for+Source+Connectors ·
Confluent JDBC sink, https://docs.confluent.io/kafka-connectors/jdbc/current/sink-connector/overview.html ·
Candea & Fox, *Crash-Only Software*, HotOS IX, 2003 (cited from memory, `[INFERRED]`).

PostgreSQL: https://www.postgresql.org/docs/current/functions-admin.html, …/sql-set-transaction.html,
…/runtime-config-client.html, …/datatype-numeric.html, …/datatype-json.html, …/logicaldecoding-explanation.html,
https://www.postgresql.org/docs/release/12.0/. SQLite: https://www.sqlite.org/datatype3.html,
https://www.sqlite.org/stricttables.html.
