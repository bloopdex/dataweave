# Maintenance

Handover for Weftcheck 2.0.0 (2026-12-26). The 1.0 handover text below is kept where it still applies.

## Status

`[FACT]`
- **MAINTENANCE.** The repository is https://github.com/bloopdex/dataweave (public), default branch `main`.
  Releases are tags `vX.Y.Z`, built and published by `.github/workflows/release.yml`.
- The crates are not published to crates.io (`publish = false`). The container image is `ghcr.io/bloopdex/weftcheck`.
- The feature status is in [2.0/status.md](2.0/status.md), and the security review is in
  [2.0/security-review.md](2.0/security-review.md).

## Supported

- PostgreSQL, MySQL 8.4, MariaDB 11.8 and SQLite: the 16 paths in [compatibility.md](compatibility.md).
- The CLI commands. Capabilities are in CHANGELOG.md; the contract is in cli.md and spec-language.md.
- `weftcheck-server` and the dashboard ([server.md](server.md), [api.md](api.md)).
- Tested on Linux CI (all engines as service containers) and Windows (locally with all engines; on CI, PostgreSQL
  and SQLite).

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

1. Branch from `main` (see CONTRIBUTING.md). Make small commits, each with its tests. Update the docs in the same commit as the
   behaviour.
2. Before committing: inspect the diff, check for stray files and secrets, then run fmt, clippy, the full tests
   with `WEFTCHECK_REQUIRE_PG=1`, and `cargo deny`.
3. Release:
   - bump `version` in the workspace `Cargo.toml` and in `web/package.json`;
   - move the CHANGELOG "Unreleased" entries under `## X.Y.Z — date`;
   - re-run the benchmarks if performance-relevant code changed, and update performance.md;
   - merge through a pull request with all checks passing;
   - tag `main` with `vX.Y.Z` and push the tag. The release workflow checks the versions and the changelog, runs
     every CI gate, and publishes archives, `SHA256SUMS`, the GitHub release and the GHCR image. Check the
     workflow's result before announcing anything.

## Evolution candidates

Ordered by value to the core claim, verified migrations. Each needs the evaluation in the BloopLab lifecycle before
work starts.

Done in 2.0: CI on hosted runners, `timestamp(p)` precision, MySQL, MariaDB and SQLite sources.

1. A PostgreSQL version matrix in CI (13 to 18).
2. Cancelling a running job between batches (server and CLI).
3. Plan description in the ledger, for schema-change diffs on resume.
4. Overlapped read and write (performance).
5. `verify` for copies made by other tools (no ledger): a verification mode without drift checks. Phase 0 counted
   it towards usefulness.
6. Cyclic and self-referencing relationships via deferred constraints (lifts E113).
7. Server: a backup restore endpoint, schedule interval editing in the dashboard, notifications (webhook), and
   ownership per team.
8. Further engines and CDC are only worth adding if real migrations need them. The anti-clone
   rule applies: Weftcheck must not become a connector catalogue.
