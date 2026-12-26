# Maintenance

Handover for Weftcheck 1.0.0 (2026-12-26).

## Status

`[FACT]`
- **MAINTENANCE.** Version 1.0.0 is tagged locally (`v1.0.0`) on branch `master` of `A:\BloopLab\DataWeave`.
- The repository has **no remote**. Nothing is pushed or published: there is no GitHub repository, no release
  artifact and no crates.io package (all crates are `publish = false`).
- Hosting and publication need the owner's decision. See "Publishing" below.

## Supported

- PostgreSQL source.
- PostgreSQL and SQLite (STRICT) destinations.
- All seven commands. Capabilities are in CHANGELOG.md; the contract is in cli.md and spec-language.md.
- Tested on Windows 11 with PostgreSQL 18.7 and the bundled SQLite.

## Known limitations and outstanding issues

All limitations are in [limitations.md](limitations.md). These need a decision or work:

| Issue | Impact | Next step |
|---|---|---|
| CI has never run on a hosted runner | Linux and macOS untested | push to a host, run `.github/workflows/ci.yml`, fix what fails |
| Only PostgreSQL 18.7 tested | the catalog queries may differ on older versions | add a version matrix (e.g. 14–18) to CI |
| `timestamp(p)`/`time(p)` precision not modelled | rounding is caught by verification, not refused before writing | model the precision in `CanonicalType` and add a runtime check |
| A schema change refusing a resume is named, not diffed | the user must find the change | store `Plan::describe()` in the ledger (ledger format 2) and diff it |
| RLS on the destination is untested | verification could report hidden rows as missing | add an e2e test with a policy |
| Single-threaded executor | 55k rows/s on the benchmark | overlap reading and writing; see [performance.md](performance.md) |

## Reproducing

```sh
# PostgreSQL binaries: any 18.x; the tests run initdb/pg_ctl themselves (no Docker, no service).
export WEFTCHECK_PG_BIN=/path/to/postgresql/bin
export WEFTCHECK_REQUIRE_PG=1          # fail, never skip, when PostgreSQL is missing
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features  # 82 tests; the benchmark is ignored
cargo test --release -p weftcheck-postgres --test bench -- --ignored --nocapture   # E5 benchmark
cargo deny check                       # advisories, bans, licenses, sources
```

`rust-toolchain.toml` selects the stable channel (1.0.0 was built and tested with 1.99.1). The minimum is
`rust-version = "1.89"`; it is declared but has not been tested. Dependencies are pinned in `Cargo.lock`, which is committed.

## Regression and compatibility strategy

- **Every defect becomes a failing test first** (testing.md, Regression policy). The proptest regression file
  `crates/weftcheck-core/proptest-regressions/expr/mod.txt` is committed, and its cases are replayed on every run.
- **Compatibility surface.** It changes only with a major version, or a format version bump with a reader for the
  old one:
  - CLI commands, options and exit codes;
  - spec `version = 1`;
  - ledger format 1 (`ledger_meta`);
  - `weftcheck.plan/v1`, `weftcheck.verification/v1` and the event names.
- **The canonical encoding is part of the verification contract.** Changing `Value::encode` changes fingerprints, so
  a run copied by one version could not be drift-checked by another. Treat it as a ledger format change.
- **Evidence tests guard the claims.** If `faults.rs`, `differential.rs`, the diagnostics corpus or the crash test
  fails, the README and CHANGELOG claims are no longer true. Do not weaken those tests: fix the code or correct the
  claim.

## Dependency maintenance

- Run `cargo deny check` and `cargo update` monthly, and on every RustSec advisory. Run the full suite after
  updates.
- TLS uses rustls with the `ring` provider (no aws-lc). `rustls::crypto::ring::default_provider` is used under
  `#[allow(deprecated)]`, with a shortcut comment about post-quantum key exchange. Revisit when rustls changes its
  provider API.
- `rusqlite` is bundled, so the SQLite version moves with the crate. Re-run the SQLite tests after bumping it.
- `serde_json` needs `arbitrary_precision`: JSON numbers must keep their digits for exact comparison.

## Development and release procedure

1. Branch from `master`. Make small commits, each with its tests. Update the docs in the same commit as the
   behaviour.
2. Before committing: inspect the diff, check for stray files and secrets, then run fmt, clippy, the full tests
   with `WEFTCHECK_REQUIRE_PG=1`, and `cargo deny`.
3. Release:
   - bump `version` in the workspace `Cargo.toml`;
   - move the CHANGELOG entries under the new version and date;
   - re-run the benchmark if performance-relevant code changed, and update performance.md;
   - commit, then create an annotated tag `vX.Y.Z`.
4. Publishing (not done for 1.0.0; needs authorization): create the remote repository, push `master` and the tag,
   let CI pass on Linux and Windows, and attach release binaries with checksums.

## Evolution candidates

Ordered by value to the core claim, verified migrations. Each needs the evaluation in the BloopLab lifecycle before
work starts.

1. CI on hosted runners and a PostgreSQL version matrix. This is maintenance, not evolution, and comes first.
2. `timestamp(p)`/`time(p)` precision in the canonical model.
3. Plan description in the ledger, for schema-change diffs on resume.
4. Overlapped read and write (performance).
5. `verify` for copies made by other tools (no ledger): a verification mode without drift checks. Phase 0 counted
   it towards usefulness.
6. Cyclic and self-referencing relationships via deferred constraints (lifts E113).
7. Further destinations, a MySQL source, and CDC are only worth adding if real migrations need them. The anti-clone
   rule applies: Weftcheck must not become a connector catalogue.
