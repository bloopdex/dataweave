# Maintenance

Handover for Weftcheck 3.1.0. The 3.0, 2.0 and 1.0 handover text below is kept where it still applies.

## Status

`[FACT]`
- **MAINTENANCE.** The repository is https://github.com/bloopdex/dataweave (public), default branch `main`.
  Releases are tags `vX.Y.Z`, built and published by `.github/workflows/release.yml`. A manual run of that
  workflow, given a version, builds a release candidate and publishes nothing.
- The crates are not published to crates.io (`publish = false`). The container image is `ghcr.io/bloopdex/weftcheck`.
- Release lines: 3.1.0 is the latest release (from `main`). The 2.0 line gets security fixes on the protected
  branch `release/2.0` (2.0.1, 2026-12-27; see SECURITY.md). 3.0.x has no maintenance branch: 3.1 is compatible with
  it (same spec, ledger and JSON formats).
- 3.1 evidence: server identity in [adr/015-postgresql-family-server-identity.md](adr/015-postgresql-family-server-identity.md),
  YugabyteDB in [3.1/yugabytedb.md](3.1/yugabytedb.md) and [3.1/benchmarks.md](3.1/benchmarks.md).
- The 3.0 engine research is in [3.0/database-research.md](3.0/database-research.md) and
  [3.0/ecosystem-research.md](3.0/ecosystem-research.md). The 2.0 feature status and security review are in
  [2.0/status.md](2.0/status.md) and [2.0/security-review.md](2.0/security-review.md).

## Supported

- PostgreSQL, MySQL, MariaDB, SQLite, CockroachDB, YugabyteDB, TiDB, SQL Server, MongoDB, Redis and Valkey: the 85
  paths in [compatibility.md](compatibility.md).
- The CLI commands. Capabilities are in CHANGELOG.md; the contract is in cli.md and spec-language.md.
- `weftcheck-server` and the dashboard ([server.md](server.md), [api.md](api.md)).
- Tested on Linux CI with every engine required, and on Windows CI with PostgreSQL, SQLite, CockroachDB and
  MongoDB required. `bash ci/engines.sh list` shows what each job requires ([testing.md](testing.md)).

## Known limitations and outstanding issues

All limitations are in [limitations.md](limitations.md). These need a decision or work:

| Issue | Impact | Next step |
|---|---|---|
| YugabyteDB evidence is from one node | multi-node behaviour (leader moves, tablet splits, clock skew across nodes) is untested | a multi-node CI cluster ([3.1/yugabytedb.md](3.1/yugabytedb.md)) |
| Engines without a Windows build | YugabyteDB, TiDB, SQL Server, Redis and Valkey paths are tested on Linux only | none planned; Linux CI is the evidence |
| argon2 0.6 and chacha20poly1305 0.11 (PRs #12, #14) | the dependency updates stay open | known-answer vectors proving existing hashes and sealed secrets still open, then merge |
| `timestamp(p)`/`time(p)` precision not modelled | rounding is caught by verification, not refused before writing | model the precision in `CanonicalType` and add a runtime check |
| A schema change refusing a resume is named, not diffed | the user must find the change | store `Plan::describe()` in the ledger (ledger format 2) and diff it |
| RLS on the destination is untested | verification could report hidden rows as missing | add an e2e test with a policy |
| Single-threaded executor | see [performance.md](performance.md) | overlap reading and writing |

## Reproducing

```sh
bash ci/engines.sh list                # which engines this machine is configured for
bash ci/engines.sh available           # run every configured engine's suite, each one required
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --release -p weftcheck-postgres --test bench -- --ignored --nocapture   # E5 benchmark
cargo deny check                       # advisories, bans, licenses, sources
```

The engine variables are in [testing.md](testing.md).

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
   - build a release candidate: run the release workflow by hand on `main` with the version
     (`gh workflow run release.yml -f version=X.Y.Z`). It runs the same checks and builds, and uploads the
     archives, `SHA256SUMS` and the notes as the run's `release` artifact, without publishing. Download it,
     check the checksums, and run the binaries;
   - tag `main` with `vX.Y.Z` and push the tag. The release workflow checks the versions and the changelog, runs
     every CI gate, and publishes archives, `SHA256SUMS`, the GitHub release and the GHCR image. Check the
     workflow's result before announcing anything.
4. Patch release of an older line (for example 2.0.x):
   - branch `release/X.Y` from the `vX.Y.0` tag, once, and protect it with the same required checks as `main`;
   - open the fix as a pull request against `release/X.Y`. Bump the patch version and date its CHANGELOG section
     in the same pull request, then squash-merge it once every check passes;
   - tag the merge commit `vX.Y.Z`. The release workflow that runs is the one on that commit;
   - before tagging, make sure that workflow cannot take Latest from the newer line. It must pass `--latest=false`
     to `gh release create` and `flavor: latest=false` to `docker/metadata-action`, which otherwise adds `latest`
     to any semver tag. `release/2.0` has both; `main`'s workflow does not, because `main` is always the newest line;
   - copy the CHANGELOG section into `main`'s CHANGELOG, and publish any advisory once the release exists.

## Evolution candidates

Ordered by value to the core claim, verified migrations. Each needs the evaluation in the BloopLab lifecycle before
work starts.

Done in 2.0: CI on hosted runners, `timestamp(p)` precision, MySQL, MariaDB and SQLite sources.
Done in 3.0: CockroachDB, TiDB, SQL Server, MongoDB, Redis and Valkey, the ecosystem overview and compatibility
advisor, the schema explorer and column mapper. Done in 3.1: PostgreSQL-family server identity (ADR-015), YugabyteDB
(ADR-013), and taking the run lock again after a reconnect.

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
