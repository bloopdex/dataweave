# Proposed changes to the BloopLab Source of Truth — Weftcheck

**Status: APPLIED on 2026-12-27, in Source of Truth version 1.0.45**, after the owner authorized it in the
close-out brief. It was applied with the current facts, not the 1.0 text below: §6.12 and the §8 row describe
3.1.0, MAINTENANCE and the 2.0.1 security release. The Logseq copy of the Source of Truth (1.0.37) was not changed;
§21 item 9 records the two copies. This file is kept as the record of what was proposed.

**Target file:** `A:\BloopLab\BloopLab-SOURCE-OF-TRUTH.md`, version 1.0.44 (2026-12-25).

**Discrepancy found:** the copy at `S:\Logseq\BloopLab-SOURCE-OF-TRUTH.md` is version **1.0.37** (2026-11-30)
and differs from the A: copy. This proposal is written against 1.0.44. Which copy is canonical, and whether the
Logseq copy should be refreshed, is the owner's decision. See the proposed §21 item.

## §0 How to use this file — item 1

Add after the PaperFlow sentence:

> **Weftcheck (v1.0.0, 2026-12-26 — Section 6.12) is also implemented**, tagged locally only (no remote, not
> published).

## §6 Projects — new entry 6.12

The heading "The Ten Projects" already lists eleven; consider "The Projects". Proposed entry:

> ### 6.12 Weftcheck — verifiable data migrations
>
> - **Purpose:** a data migration engine whose typed mapping specification is also its verification oracle. The
>   mapping that moves the data proves afterwards that the destination equals the mapping applied to the source,
>   and refuses beforehand mappings that would lose information silently. The intake working name was
>   *DataWeave*; it was renamed because DataWeave is MuleSoft's transformation language (ADR-001). Evaluated by
>   Section 18: average 6.6, Usefulness 7, Feasibility 7 → BUILD (narrowed; thin margin recorded).
>   `[IMPLEMENTED — v1.0.0]`
> - **Problem:** migrations can move every row and still be wrong (rounding, truncation, time-zone
>   re-interpretation, broken relationships, skipped pages). Movers trust their write path; verifiers compare
>   same-shaped tables. `[FACT from repo docs/research]`
> - **Design philosophy:** the spec is the oracle (translation validation); one canonical model; implicit
>   conversions only when total, deterministic and lossless; insert-only, no DDL, no destructive statements;
>   crash-only recovery; no ML. `[FACT]`
> - **Non-goals:** an ETL platform or connector catalogue, DDL or schema management (Migrail and schema tools),
>   CDC (v1), upserts, backup and restore (Vaultline). `[FACT]`
> - **Stack & why:** Rust (sum types for the IR and checker, static binary); `postgres`, `rusqlite` (bundled),
>   rustls (ring), BLAKE3, bigdecimal; PostgreSQL 18 test clusters started by the test kit (no Docker). `[FACT]`
> - **Architecture:**
>   - a TOML spec is compiled against both live catalogs into a plan;
>   - the executor uses keyset batches, each committed with its ledger record;
>   - resume is crash-only, with an advisory lock;
>   - the verifier hashes both sides in snapshots into keyed multiset-hash buckets, drills down to keys, and
>     detects source drift by fingerprint;
>   - the ledger lives in the destination. `[FACT]`
> - **Phases (11):** 0 Research & Verification Model → 1 Product Design & Mapping Language → 2 Architecture &
>   Technical Decisions → 3 Foundation → 4 Migration MVP → 5 SQLite Destination & Type Heterogeneity →
>   6 Hardening & Security → 7 Testing & Fault Injection → 8 Performance → 9 Release → 10 Maintenance Handoff — all
>   DONE. `[FACT]`
> - **Testing strategy:**
>   - no mocks: everything runs on real PostgreSQL 18.7 and real SQLite;
>   - a fault corpus (20/20 detected, 0 false alarms);
>   - a diagnostics corpus covering every code;
>   - crash injection at named failpoints and on a server kill;
>   - differential tests against PostgreSQL (4,000 cases, 0 mismatches);
>   - property and mutation tests;
>   - a real SCRAM password-leak test;
>   - a 1M-row benchmark (verify 0.69× the copy). `[FACT]`
> - **Relationships:** sequential with Migrail. Migrail checks the schema change, a schema tool applies it, then
>   Weftcheck moves and verifies the data. There is no shared code. A possible future verification signal into
>   DeployScore is not activated (Section 7 rule).

## §7 Ecosystem

Add to the map as **planned** edges, not active:

```
Migrail ··► (schema tool) ··► Weftcheck   (sequence, no data flow; documented, not integrated)
Weftcheck ──► DeployScore                 (planned future edge: data-migration-verified signal)
```

## §8 Current Implementation State

New row:

| Project | Phase count | Current phase | Repo | Code | Tests | Benchmarks |
|---|---|---|---|---|---|---|
| Weftcheck | 11 | **v1.0.0 COMPLETE (2026-12-26), local tag only; MAINTENANCE.** No remote, not published. | A:\BloopLab\DataWeave (folder keeps the intake name) | yes — Rust workspace: core (canonical model, spec parser, expression language, compiler, executor, verifier), PostgreSQL adapter (TLS), SQLite adapter, CLI (7 commands), test kit | yes — 82 tests passing on Windows 11 with real PostgreSQL 18.7 and SQLite; CI configured but never run on a hosted runner | 1M rows PG→PG on one machine (fsync off): run 18.2 s (55k rows/s), verify 12.6 s (0.69× the run); raw COPY floor 4.9 s |

In the "Nothing is implemented EXCEPT …" bullet, add **Weftcheck** with a pointer to its row.

## §21 Open Decisions & Known Discrepancies

Add:

> 8. **Weftcheck hosting and publication.** The repository is local only (`v1.0.0` tag, no remote). Publishing
>    needs a hosting decision and authorization. A USPTO/EUIPO check of the name "Weftcheck" is a pre-public task
>    (Phase 0 found no conflict in registries or by web search; that is not legal clearance).
> 9. **Two Source of Truth copies differ.** `A:\BloopLab` holds 1.0.44; `S:\Logseq` holds 1.0.37.

## §22 Logseq Organization

No structural change. Weftcheck follows the convention: `pages/Weftcheck.md` plus
`pages/Weftcheck___Phase 0 … Phase 10 - <Name>.md`.

## §23 Changelog

New row:

> | 1.0.45 | 2026-12-26 | **Weftcheck v1.0.0 completed (local release).** New project from the DataWeave intake
> (renamed, ADR-001). Phase 0 BUILD-narrowed (6.6). Phases 1–10 done in commits `7cf9add` … `ef8835b` plus the
> maintenance-handoff commit, with annotated tag `v1.0.0` (local). Evidence E1–E5 met (see §6.12, §8). Not
> published; hosting pending (§21.8). |

## Supplement (3.1, 2026-12-27): status updates, also PROPOSED, not applied

The sections above describe 1.0. If the owner applies this proposal, these facts replace the status they give. The
Source of Truth has still not been modified.

- **§8 row, "Current phase":** v2.0.0 released on GitHub (2026-12-26). v3.0.0 released on GitHub (2026-12-27, tag
  on `5a9ac8b`). 3.1.0 merged into `main` for release as v3.1.0.
- **§8 row, "Repo":** https://github.com/bloopdex/dataweave (public); local `A:\BloopLab\DataWeave`.
- **§8 row, "Code":** eleven engines (PostgreSQL, MySQL, MariaDB, SQLite, CockroachDB, YugabyteDB (from 3.1),
  TiDB, SQL Server, MongoDB, Redis, Valkey), 85 tested source → destination paths; `weftcheck-server` and the
  dashboard.
- **§8 row, "Tests":** Linux CI requires every engine's real server; Windows CI requires PostgreSQL, SQLite,
  CockroachDB and MongoDB. Skips are reported, never counted as passes.
- **§21 item 8:** hosting is decided (GitHub, public). Remaining owner decision: applying this proposal.
- **§23:** one row per release (2.0.0 and 3.0.0 released; 3.1.0 when released), written when each happens.
