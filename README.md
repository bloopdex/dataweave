# Weftcheck

Verifiable data migrations. Weftcheck copies data from one database into another under a typed mapping
specification. It then proves that the destination equals the mapping applied to the source, or says exactly which
keys and columns differ.

```toml
# migrate.toml
version = 1
[source]
engine = "postgres"
url = "postgres://reader@db.internal:5432/shop"
password_env = "WEFT_SOURCE_PASSWORD"
[destination]
engine = "postgres"
url = "postgres://writer@db.internal:5432/shop_v2"
password_env = "WEFT_DEST_PASSWORD"

[[target]]
table = "customers"
from = "users"
filter = "deleted_at is null"
ignore = ["password_hash"]
[target.columns]
id = "id"
email = "lower(trim(email))"
name = "name"
```

```sh
weftcheck check migrate.toml    # every type, key, coverage and relationship problem, located, before any data moves
weftcheck run migrate.toml      # batched, resumable copy; then verification
weftcheck verify migrate.toml   # independent proof: missing, extra, duplicate and changed rows, by key
```

What it guarantees:
- No lossy conversion happens unless you write it.
- Every source column is either migrated or deliberately ignored.
- Every relationship is either carried or deliberately dropped.
- Each batch commits together with its ledger record, so a crash or a lost connection resumes without duplicates
  or gaps.
- Nothing destructive is ever executed.

## Dashboard

`weftcheck-server` serves a web dashboard and an HTTP API (`/api/v1`) on the same core engine as the CLI:
- connections, with sealed passwords;
- migrations, edited in a Transformation Studio that validates, plans and previews on the server;
- confirmed runs, verification reports (JSON, CSV, HTML), history, schedules that never overlap, and monitoring;
- accounts with viewer, operator and admin roles, and an audit log.

```sh
weftcheck-server serve --data-dir ./weftcheck-data --web-dir web/dist     # http://127.0.0.1:8080, loopback only
```

Off loopback it requires HTTPS: its own certificate, or a reverse proxy ([docs/server.md](docs/server.md);
`compose.yaml` runs it behind Caddy). The container image is `ghcr.io/bloopdex/weftcheck`.

What it is not: an ETL platform, a replication tool, or a schema migrator. See
[docs/limitations.md](docs/limitations.md).

**Status:** 2.0.0. Engines: PostgreSQL, MySQL, MariaDB, SQLite. Each
source and destination pair is accepted only when listed in [docs/compatibility.md](docs/compatibility.md). Every listed pair
has an end-to-end test against real servers (PostgreSQL 18.7, MySQL 8.4, MariaDB 11.8): on Linux CI, with all
servers required, and locally on Windows. Windows CI runs the PostgreSQL and SQLite paths only.

## Build

```sh
cargo build --release          # target/release/weftcheck and weftcheck-server
(cd web && npm ci && npm run build)   # the dashboard, web/dist
WEFTCHECK_PG_BIN=/path/to/postgres/bin WEFTCHECK_REQUIRE_PG=1 cargo test --workspace --all-features
```

Rust 1.89 or later. The tests start their own throwaway PostgreSQL clusters from `WEFTCHECK_PG_BIN`.
MySQL and MariaDB tests use `WEFTCHECK_MYSQL_BIN` and `WEFTCHECK_MARIADB_BIN`, which start local servers. Alternatively
they use `WEFTCHECK_MYSQL_URL` and `WEFTCHECK_MARIADB_URL`, which point at existing servers, as CI does. Set
`WEFTCHECK_REQUIRE_MYSQL=1` to fail rather than skip when a server is missing.

## Documentation

[docs/index.md](docs/index.md). Contributing: [CONTRIBUTING.md](CONTRIBUTING.md). Security reports:
[SECURITY.md](SECURITY.md). The license is MIT ([LICENSE](LICENSE)).
