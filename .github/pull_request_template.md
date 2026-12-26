## What and why

<!-- The change and the reason for it. Link the issue if there is one. -->

## How it was tested

<!-- Commands run and their results. Say which tests use real databases. -->

## Checklist

- [ ] Tests cover the change (real databases where a database is involved)
- [ ] `cargo fmt`, `cargo clippy -D warnings` and `cargo test` pass; for `web/`: lint, typecheck, test, build
- [ ] `CHANGELOG.md` has a line under "Unreleased"
- [ ] Documentation is updated where behaviour changed
- [ ] No credentials, connection strings with passwords, or real data in the diff
