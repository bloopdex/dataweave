# DataWeave — Final Project Completion Report

Project name after Phase 0: **Weftcheck** (ADR-001). Date: 2026-12-26.

Every statement here comes from the repository at the commits listed in §14, or from test and benchmark runs that
were executed and observed. Nothing is claimed as published.

## 1. Final project status

**COMPLETE — v1.0.0, MAINTENANCE.** All lifecycle phases 0–10 are done.

The release is **local only**: an annotated tag `v1.0.0` in `A:\BloopLab\DataWeave`. There is no remote, no pushed
branch, no GitHub release and no published package. Publishing needs a hosting decision and authorization.

## 2. Released version

`1.0.0` (workspace `Cargo.toml`; `weftcheck --version` prints `weftcheck 1.0.0`). Tag `v1.0.0` → commit `ef8835b`.
The maintenance-handoff commit follows the tag and contains documentation only.

## 3. Product capabilities

- `check`: type-checks a TOML mapping against both live schemas and reports every problem at once, located.
  This covers:
  - lossy implicit conversions;
  - nullable values into NOT NULL columns;
  - uncovered source columns;
  - uncarried relationships;
  - key traceability;
  - cycles.
- `plan`: shows the execution order, each column's type flow and runtime checks, relationships and unassigned
  columns (`weftcheck.plan/v1`).
- `run`: copies resumably, then verifies. It refuses a non-empty destination or a changed spec (showing the changed
  lines). Rows are rejected or the run fails, by policy, and rejects are recorded by key and reason.
- `verify`: an independent check that destination = mapping(source). It classifies missing, extra, duplicate and
  changed rows by key and column, detects source drift, and checks relationships and invariants
  (`weftcheck.verification/v1`).
- `discover`, `history`, `abandon`.

## 4. Supported source and destination systems

Source: PostgreSQL. Destinations: PostgreSQL, and SQLite with STRICT tables (non-STRICT is refused, E119).
Tested with PostgreSQL 18.7 and the bundled SQLite, on Windows 11.

## 5. Architecture summary

A Rust workspace of five crates, about 12,000 lines including tests:
- `weftcheck-core`: canonical model, spec parser, expression language, compiler, executor, verifier and adapter
  traits;
- `weftcheck-postgres`: catalog discovery, text-cast keyset paging, guarded batch writes with the ledger, advisory
  lock, snapshots and TLS;
- `weftcheck-sqlite`;
- `weftcheck-cli`;
- `weftcheck-testkit`.

The data flow is spec → compile against both catalogs → plan → run (batches + ledger) → verify (both snapshots →
buckets → drill-down). The ledger lives in the destination. Details: docs/architecture.md, ADR-001…008.

## 6. Transformation model

A TOML spec with targets, where one destination table is fed by one source table. Each destination column gets an
expression in a total, typed language: 33 functions, three-valued logic, checked Int arithmetic, exact decimals,
and no division. Implicit conversions are allowed only when total, deterministic and lossless. Value-dependent
conversions are checked before writing and become row errors; nothing is truncated or rounded. `ref()` remaps
foreign keys through the parent's key expression. Details: docs/spec-language.md.

## 7. Execution and recovery guarantees

- Each batch is committed in **one destination transaction together with its ledger record**. A batch is therefore
  applied at most once at any time, and exactly once after a completed run.
- Resume continues after the last committed batch. It is refused if the spec or the plan changed.
- One run at a time, enforced by an advisory lock on PostgreSQL or a file lock on SQLite.
- Transient errors are retried 5 times with backoff, then the run fails with exit code 3 and resumes on the next
  `run`.
- **Demonstrated:** a process abort at every failpoint (`before_write_batch`, `after_write_batch`) and a server
  kill mid-run both resume to a destination that verifies, with no duplicates or gaps.
- **Not guaranteed:** consistency across batches when the source is being written during the run. Verification
  reports this as drift (`not_established`).

## 8. Integrity verification capabilities

- Consistent snapshots on both sides.
- A keyed BLAKE3 additive multiset hash in 4,096 buckets per target, with a fresh key per verification.
- Drill-down classifies missing, extra, duplicate and changed rows, and names the differing columns. It is capped
  at 10,000 rows per target and lists at most 100 entries of each kind.
- Source drift is detected per batch range against copy-time fingerprints.
- Relationship integrity is checked by anti-joins in the destination.
- Declared scalar invariants are compared.
- Results are appended to the ledger.

## 9. Security implementation

- Passwords come only from environment variables. A URL with a password is refused (E013) without echoing it.
- Source sessions run with `default_transaction_read_only`.
- A statement guard checks every destination statement and allows SELECT, INSERT and the ledger's
  `CREATE … IF NOT EXISTS` only.
- No DDL on user tables, and no destructive statements at all.
- TLS options: `verify-full` (system roots plus `ca_file`), `require`, or `disable`.
- Reports carry keys, not values. The stated exceptions (keys, invariant scalars, server error messages) are in
  docs/security.md.
- **Tested** with a real SCRAM password on a SELECT-only role: neither the right nor a wrong password appears in
  any output, report, ledger row, or the server log.
- `cargo deny`: advisories, bans, licenses and sources are all ok.

## 10. Testing results

All 82 tests pass. They were executed and observed on 2026-12-26 with `WEFTCHECK_REQUIRE_PG=1` against real
PostgreSQL 18.7:

| Suite | Tests |
|---|---|
| core unit | 58 |
| postgres unit | 4 |
| e2e | 8 |
| fault corpus | 1 |
| differential | 1 |
| TLS | 1 |
| SQLite | 2 |
| CLI | 6 |
| testkit | 1 |

The benchmark is ignored by design. There are no mocks. Evidence:
- **E1:** 20/20 seeded faults detected with the expected evidence; 6/6 negative controls pass.
- **E2:** every compiler code is triggered and located.
- **E3:** see §7.
- **E4:** one mapping into PostgreSQL and SQLite.
- **Differential:** 4,000 cases against PostgreSQL, 0 mismatches.
- **Robustness:**
  - property tests over the expression pipeline, which found and fixed one panic;
  - 20,000 expression mutations and 5,000 spec mutations.

Not covered: Linux and macOS (CI configured, never run), other PostgreSQL versions, crashes at random instants.

## 11. Performance measurements

1M rows PG→PG on an i5-14400F with fsync off, client and server on one host:

| Step | Time | Rows/s |
|---|---|---|
| `weftcheck run` | 18.2 s | 55k |
| `weftcheck verify` | 12.6 s | 79k |
| raw COPY floor | 4.9 s | 206k |

**E5 holds:** verification is 0.69× the copy, against a bound of ≤ 2×. COPY-based writes were evaluated
(−17%) and rejected for semantic reasons. Details: docs/performance.md.

## 12. Build and release verification

On the release commit:
- `cargo fmt --check`: clean;
- `cargo clippy --workspace --all-targets --all-features -D warnings`: clean;
- the full tests: pass;
- `cargo deny check`: clean;
- `cargo build --release`: succeeds (7.0 MB `weftcheck.exe`).

`Cargo.lock` is committed. No release binaries were attached or published.

## 13. Repository structure

```
Cargo.toml  Cargo.lock  deny.toml  rust-toolchain.toml  rustfmt.toml  LICENSE  README.md  CHANGELOG.md
.github/workflows/ci.yml
crates/weftcheck-core      src/{adapter,error,events,run,spec,verify}.rs, src/expr/, src/model/, src/plan/
crates/weftcheck-postgres  src/{catalog,destination,source,tls,lib}.rs; tests/{e2e,faults,differential,tls,bench}.rs
crates/weftcheck-sqlite    src/lib.rs
crates/weftcheck-cli       src/{main,log}.rs; tests/cli.rs
crates/weftcheck-testkit   src/lib.rs
docs/  index, product, spec-language, architecture, verification, cli, diagnostics, security, limitations,
       testing, performance, maintenance; adr/001–008; research/phase-0-research.md; project/
```

## 14. Git commits and tags

Branch `master`, no remote:

```
7cf9add docs: Phase 0 research, Phase 1 product and mapping-language design, Phase 2 architecture
6a07559 foundation: workspace, canonical model, spec parser, error model, events, test harness, CI
eb8d597 core: mapping expression language (parser, type checker, evaluator)
2ffab4f core: compiler (assignment rules, coverage, keys, ref(), relationships, order, plan hash)
a7d951c core: adapter traits, ledger records, executor with resume and retries, verifier
c291adc postgres: adapter … and real-PostgreSQL e2e tests
4b31026 cli: check, plan, discover, run, verify, history, abandon; sqlite: STRICT destination with ledger
4cf9682 Cargo.lock: rusqlite dev-dependency of the CLI tests
882ec80 hardening: TLS (verify-full with ca_file, require), error cause chains, pipeline property test
62e2b9a calendar: explicit regression test for hostile timestamp text
2b03f07 testing: E1 fault corpus, E2 diagnostics corpus, differential evaluator tests
21494f6 performance: E5 benchmark and baseline (verify 0.69x the run at 1M rows)
a9c39d3 hardening for 1.0: resume diff, real password auth test, spec mutation test
ef8835b release 1.0.0: reference docs, limitations, security, evidence      ← tag v1.0.0 (annotated)
(next)  maintenance handoff: maintenance guide, reports, SoT proposal
```

No history was rewritten, and nothing was force-pushed or pushed at all.

## 15. Documentation delivered

**Repository:**
- README and CHANGELOG;
- docs/index.md, which links product, spec-language (including the configuration reference), cli, diagnostics,
  verification, security, limitations, architecture, ADRs 001–008, testing, performance and maintenance;
- the research record;
- docs/project/: this report, the 22-section Phase 0 report, and the Source of Truth proposal.

**Logseq:** the `Weftcheck` dashboard, updated, and the phase pages `Weftcheck / Phase 0 … Phase 10`.

**Source of Truth: not modified.** The proposed change is in docs/project/sot-change-proposal.md and awaits the
owner's authorization.

## 16. Known limitations

docs/limitations.md. The main ones:
- PostgreSQL source only;
- one source table per target, insert-only, no DDL, no CDC, no parallelism;
- cycles refused;
- `ref()` needs a single-column key;
- `timestamp(p)` precision not modelled (caught by verification);
- verification needs a Weftcheck run, so copies made by other tools cannot be verified;
- only Windows and PostgreSQL 18.7 tested.

## 17. Maintenance procedures

docs/maintenance.md covers:
- reproduction commands;
- the compatibility surface (CLI, spec v1, ledger v1, JSON formats, canonical encoding);
- the regression policy and the evidence tests that guard the claims;
- monthly dependency updates with `cargo deny`;
- the development and release steps;
- the outstanding issues table.

## 18. Future evolution recommendations

From docs/maintenance.md. Each needs the lifecycle evaluation before work starts:
1. CI on hosted runners and a PostgreSQL version matrix (maintenance, first);
2. `timestamp(p)` precision;
3. the plan description in the ledger, for schema diffs on resume;
4. overlapped read and write;
5. verification of copies made by other tools;
6. cycles via deferred constraints.

More engines or CDC only if real migrations need them (anti-clone rule).

## 19. Final BloopLab lifecycle status

| Phase | Status |
|---|---|
| 0 Research & Verification Model | DONE (BUILD — narrowed, 6.6) |
| 1 Product Design & Mapping Language | DONE |
| 2 Architecture & Technical Decisions | DONE |
| 3 Foundation | DONE |
| 4 Migration MVP | DONE |
| 5 SQLite Destination & Type Heterogeneity | DONE |
| 6 Hardening & Security | DONE |
| 7 Testing & Fault Injection | DONE |
| 8 Performance | DONE |
| 9 Release | DONE (local) |
| 10 Maintenance Handoff | DONE |

**Current: MAINTENANCE.** EVOLUTION has not started; none was justified yet.

**Pending owner decisions:**
- repository hosting and publication, and a trademark check of "Weftcheck" before going public;
- approval of the Source of Truth proposal;
- which Source of Truth copy is canonical (A: 1.0.44 vs Logseq 1.0.37).
