# Contributing

Thank you for helping. This page covers how to build, test and propose a change.
[docs/maintenance.md](docs/maintenance.md) covers the architecture and the release procedure.

## Build and test

You need:
- Rust (stable; the minimum is in `Cargo.toml`, `rust-version`);
- Node 24 or newer, for the dashboard;
- for the integration tests, local database binaries. Nothing is mocked: the tests start real servers in
  temporary directories.

```
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

| Variable | Meaning |
|---|---|
| `WEFTCHECK_PG_BIN` | PostgreSQL `bin` directory (`initdb`, `pg_ctl`) |
| `WEFTCHECK_MYSQL_BIN`, `WEFTCHECK_MARIADB_BIN` | MySQL 8.4 and MariaDB 11.8 `bin` directories |
| `WEFTCHECK_MYSQL_URL`, `WEFTCHECK_MARIADB_URL` | Use a running server instead, e.g. a CI service container |
| `WEFTCHECK_REQUIRE_PG=1`, `WEFTCHECK_REQUIRE_MYSQL=1` | A missing server fails the test instead of skipping it |

Without the `REQUIRE` variables, tests whose database is missing print a skip notice and pass. CI sets the
variables, so nothing is skipped there.

The dashboard, from `web/`:

```
npm ci
npm run lint && npm run typecheck && npm test && npm run build
cargo build -p weftcheck-server && npx playwright test
```

## Proposing a change

1. **Branch.**
   - Branch from `main`: `feat/…`, `fix/…`, `docs/…` or `chore/…`.
   - `main` is protected: changes land only through a pull request whose required checks pass.
2. **Commits.** Use [Conventional Commits](https://www.conventionalcommits.org/): `feat(scope): …`, `fix(scope): …`,
   `docs: …`, `test: …`, `chore: …`, `ci: …`. A breaking change says `BREAKING CHANGE:` in the body.
3. **Tests.** New behaviour comes with a test against a real database where a database is involved. A bug fix comes
   with a test that failed before the fix. Do not skip, weaken or delete a failing test to get a green build.
4. **Changelog.** Add a line under "Unreleased" in `CHANGELOG.md`, in the section that fits: Added, Changed, Fixed,
   Security.
5. **Pull request.** Fill in the template. Pull requests are squash-merged, so the PR title becomes the commit
   message.

Rules that a review will hold you to:
- **Secrets.** Never put credentials or real data in code, tests, fixtures, logs or issues.
- **Destination writes.** Destination SQL goes through the statement guard. No destructive statement is added.
- **Errors and verification.**
  - Never drop a row or an error silently.
  - Never report verification as passed when a check did not pass.
- **Compatibility matrix.** A pair is added to the compatibility matrix only together with a passing
  end-to-end test of that path.

## Versioning

Weftcheck follows [Semantic Versioning](https://semver.org/). These are the public surface:
- the CLI commands, options and exit codes;
- the spec format version;
- the ledger format version;
- the JSON formats (`weftcheck.plan/v1`, `weftcheck.verification/v1`, `weftcheck.connectors/v1`, event lines);
- the HTTP API `/api/v1`.

| Change | Version |
|---|---|
| Incompatible change to the public surface | major |
| New, compatible functionality | minor |
| Fixes | patch |

The workspace crates and the dashboard share one version. A release is a tag `vX.Y.Z` on `main`. The release
workflow refuses a tag that does not match the version in `Cargo.toml` and `web/package.json`, or whose
`CHANGELOG.md` section is missing.

## Conduct

Taking part means following the [code of conduct](CODE_OF_CONDUCT.md). Report vulnerabilities as described in
[SECURITY.md](SECURITY.md).
