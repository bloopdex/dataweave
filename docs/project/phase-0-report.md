# DataWeave — Phase 0 Research Report

The intake prompt asked for this report in 22 sections. The full research record, with sources, is
[docs/research/phase-0-research.md](../research/phase-0-research.md), cited below as "R§n".

The research was done on 2026-12-26, before any product code. Later outcomes are marked **Outcome**. They are
facts from the implemented 1.0.0, added afterwards so that this report does not go stale.

## 1. Executive Summary

DataWeave was researched as a data migration and transformation engine. It was renamed **Weftcheck** because
"DataWeave" is MuleSoft's data-transformation language (R§1.2). The defensible project is narrower than a migration
engine: **a migration whose typed mapping specification is also its verification oracle**. The verdict was
**BUILD — narrowed** with an average of 6.6. **Outcome:** built and tagged locally as v1.0.0; all five evidence
items E1–E5 were met (§7).

## 2. Problem Definition

A migration can move every record and still be wrong. Values are rounded or truncated on insert, timestamps are
re-interpreted, transformed keys break relationships, and paging bugs skip rows. Movers trust their own write path.
Verifiers compare same-shaped tables, or need the transformation restated by hand (R§1.1).

## 3. Why This Problem Matters

`[FACT]` The Phase 0 probe reproduced the failure mode on this machine: a keyset copy loop silently skipped 99,497
of 200,000 rows while every batch committed (R§8). PostgreSQL rounds `numeric(10,2)` and truncates through
`::varchar(n)` casts without error, and SQLite's affinity converts values silently (R§8, P3).

## 4. Existing Solutions

12 movers were surveyed from primary sources: AWS DMS, Google DMS, pgloader, pgcopydb, MongoDB Relational Migrator,
Debezium, Airbyte, dlt, Singer, Fivetran/HVR, SeaTunnel and Estuary. 7 verifiers were surveyed: Google DVT,
data-diff (archived 2024), reladiff, pt-table-checksum, pg_comparator, Soda reconciliation and dbt/Great
Expectations (R§3).

## 5. Existing-Tool Gap

No surveyed tool verifies the destination against the transformation it applied when the shapes differ. None
type-checks a transformation spec against both discovered schemas before running. The second claim rests on an
absence of evidence, and is stated as such (R§4).

## 6. Migrail Boundary Analysis

Migrail analyzes schema migrations statically and never connects to a database. Weftcheck moves and verifies data
and never applies DDL. No responsibility is duplicated. The natural sequence is: Migrail checks the schema change,
a schema tool applies it, then Weftcheck moves and verifies the data. The full matrix is in R§5. **Outcome:** the
boundary held. Weftcheck issues no DDL except its ledger, enforced by the statement guard (ADR-008).

## 7. Core Engineering Hypothesis

**H** (R§6): a typed mapping compiled against both schemas can be both the resumable execution plan and the
verification oracle. It detects lossy conversions before execution and row-level defects after, for more than one
destination type system, at a verification cost within a small constant of the copy.

**Outcome:** the evidence is in [testing.md](../testing.md) and [performance.md](../performance.md).

| Evidence | Outcome |
|---|---|
| E1 fault corpus, 100% detection with no false failures | 20/20 faults detected with the expected evidence; 6/6 controls pass |
| E2 static refusals | every compiler code triggered by a realistic mistake and located |
| E3 crash at any point, then resume with no duplicates or gaps | at every named failpoint and on a server kill; not at random instants |
| E4 one spec language, two type systems | the same mapping into PostgreSQL and SQLite STRICT |
| E5 verification ≤ ~2× the copy at 1M rows | 0.69× |

## 8. Technical Research Findings

The foundations, with sources, are in R§7:
- translation validation (Pnueli et al. 1998; Necula 2000);
- incremental multiset hashing (Clarke et al. 2003);
- data exchange (Fagin et al. 2003);
- exactly-once as an effect, not a delivery property;
- PostgreSQL facts on snapshots, float output, numeric rounding, jsonb normalization and read-only sessions.

## 9. Proposed Domain Model

Specification → Target (one destination table fed by one source table) → column expressions, plus a source key,
destination key, filter, ignore list and relationships. A Plan is the compiled form. Each Run is recorded in the
Ledger as batches, rejects and verifications (R§9). **Outcome:** implemented as `weftcheck-core::plan`, `run`,
`verify` and the ledger tables.

## 10. Canonical Representation

One schema IR and one value IR are shared by the checker, executor and verifier. Each value has a canonical text
form and a canonical binary encoding that defines equality (R§10). **Outcome:** `CanonicalType` and `Value`; see
spec-language.md §5–6.

## 11. Transformation Model

A TOML specification with a total, typed expression language: no loops, no user functions, no I/O. Implicit
conversions are allowed only when total, deterministic and lossless; everything else must be written (R§11,
ADR-004, ADR-007). **Outcome:** 33 functions; the checker reports every problem at once.

## 12. Execution and Recovery Model

Keyset-paged batches. Each batch is committed in one transaction with its ledger record. Recovery is crash-only:
resume continues after the last committed batch. Writes are insert-only, a lock allows one run at a time, and
transient errors are retried (R§12). **Outcome:** implemented as designed, and demonstrated by E3.

## 13. Integrity Verification Model

Each side is read in its own consistent snapshot. Rows are hashed with a keyed BLAKE3 multiset hash into buckets,
and mismatched buckets are drilled down to missing, extra, duplicate and changed keys. Source drift is detected
against copy-time fingerprints. Relationships and declared invariants are also checked (R§13, ADR-006).
**Outcome:** see [verification.md](../verification.md).

## 14. Technology Evaluation

Rust was chosen for sum types in the IR and checker and for a static binary. The recorded cost was losing JDBC's
connector breadth. The libraries are `postgres`, `rusqlite` (bundled), `toml`, `blake3`, `bigdecimal` and rustls
(R§14, ADR-002).

## 15. Security and Privacy

Passwords come only from environment variables. The source is read read-only, and only guarded, non-destructive
statements reach the destination. Reports never contain row values (R§15). **Outcome:** see
[security.md](../security.md). This was tested with real SCRAM authentication, and the stated exceptions (keys,
invariant scalars, server error messages) are documented.

## 16. Proposed MVP

PostgreSQL → PostgreSQL first, with SQLite (STRICT) as the second destination within v1. The first workflow is
`check → plan → run → verify → history` (R§17). **Outcome:** delivered as proposed, plus `discover` and `abandon`.

## 17. Non-Goals

- an ETL/ELT platform or connector catalogue;
- DDL or schema management;
- CDC or replication (v1);
- upserts;
- automatic schema matching;
- a GUI or service;
- backup and restore, which is Vaultline's domain.

See product.md, Non-goals.

## 18. Risks and Unresolved Questions

The risks are in R§18. **Outcome:**
- The shared-evaluator risk is mitigated by the differential tests (4,000 cases, 0 mismatches).
- The scope-drift risk did not materialize.
- "Verify copies made by other tools", counted towards usefulness, is **not** in 1.0 (limitations.md). The
  usefulness score of 7 therefore still rests on Weftcheck's own migrations.
- The unresolved design questions were settled in Phases 1–2, except `scaffold`, which was not built.

## 19. BloopLab Evaluation Scorecard

| Dimension | Score |
|---|---|
| Novelty | 6 |
| Usefulness | 7 |
| Engineering depth | 8 |
| Learning value | 8 |
| Reusability | 6 |
| Difficulty | 7 |
| Feasibility | 7 |
| Long-term potential | 7 |
| Open-source potential | 6 |
| Ecosystem value | 4 |

**Average 6.6.** Gates: average ≥ 6.5 ✔ · Usefulness ≥ 7 ✔ · Feasibility ≥ 6 ✔ · no anti-clone violation ✔. The
margin is thin and was recorded as such (R§19).

## 20. Final Recommendation

**BUILD — narrowed.** The conditions: the spec-verified migration, not an ETL platform; v1 is PostgreSQL →
PostgreSQL and PostgreSQL → SQLite; never apply DDL; test H with E1–E5 (R§20). **Outcome:** the conditions held.

## 21. Phase 1 Prerequisites

- the expression language's function set and null rules;
- the conversion rules per destination;
- the CLI contract and exit codes;
- the ledger layout and the verification algorithm parameters (Phase 2).

**Outcome:** recorded in product.md, spec-language.md, architecture.md and ADR-001…008 (commit `7cf9add`).

## 22. Documentation and Repository Status

**At Phase 0:**
- the repository `A:\BloopLab\DataWeave` held only the research document;
- the Logseq pages `Weftcheck` and `Weftcheck / Phase 0 - Research & Verification Model` existed.

**Now:**
- v1.0.0 is tagged locally; the repository has no remote and nothing is published;
- the documentation index is docs/index.md;
- the Logseq pages cover phases 0–10;
- the canonical Source of Truth is **not** modified; the proposed change is in
  [sot-change-proposal.md](sot-change-proposal.md).
