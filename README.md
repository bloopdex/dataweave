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

## Engines

Eleven engines, each a source and a destination: PostgreSQL, MySQL, MariaDB, SQLite, CockroachDB, YugabyteDB, TiDB,
SQL Server, MongoDB, Redis and Valkey. A source and destination pair is accepted only when it is one of the 85 paths in
[docs/compatibility.md](docs/compatibility.md), and every one of them has a migrate-and-verify test against real
servers. Paths to and from MongoDB, Redis and Valkey are supported with limitations, which each path lists. Any
other pair is refused before anything runs (E003).

`weftcheck connectors` prints the engines, their capabilities and the matrix. It also lists 30 engines that were
evaluated and are not available, each with its status (planned, evaluated and deferred, needs research, or
unsupported) and the reason. [docs/3.0/ecosystem-research.md](docs/3.0/ecosystem-research.md) gives the evidence.

Linux CI runs every engine, with each server required. Windows CI requires PostgreSQL, SQLite, CockroachDB and
MongoDB; a Windows workstation can add MySQL and MariaDB. Engines without a Windows build (YugabyteDB, TiDB,
SQL Server, Redis, Valkey) are reported there as `SKIPPED`, never as passed ([docs/testing.md](docs/testing.md)).

## Dashboard

`weftcheck-server` serves a web dashboard and an HTTP API (`/api/v1`) on the same core engine as the CLI:
- the **ecosystem**: engines, capabilities, the tested matrix and the candidates, from the same document as
  `weftcheck connectors`, with a compatibility advisor for a source and destination pair;
- **connections**, with sealed passwords and a read-only schema explorer: tables, columns, types, keys and
  foreign keys, searched and paged on the server;
- **migrations**, edited in a Transformation Studio that validates, plans and previews on the server, with a
  column mapper that writes the `[[target]]` block for you;
- confirmed runs, verification reports (JSON, CSV, HTML), history, schedules that never overlap, and monitoring;
- accounts with viewer, operator and admin roles, and an audit log.

```sh
weftcheck-server serve --data-dir ./weftcheck-data --web-dir web/dist     # http://127.0.0.1:8080, loopback only
```

Off loopback it requires HTTPS: its own certificate, or a reverse proxy ([docs/server.md](docs/server.md);
`compose.yaml` runs it behind Caddy). The container image is `ghcr.io/bloopdex/weftcheck`.

What it is not: an ETL platform, a replication tool, or a schema migrator. See
[docs/limitations.md](docs/limitations.md).

## Build

```sh
cargo build --release                 # target/release/weftcheck and weftcheck-server
(cd web && npm ci && npm run build)   # the dashboard, web/dist
bash ci/engines.sh list               # which engines this machine can test
bash ci/engines.sh available          # run every configured engine's suite, each one required
```

Rust 1.89 or later. The tests start their own throwaway servers from local binaries (`WEFTCHECK_PG_BIN`,
`WEFTCHECK_MYSQL_BIN`, `WEFTCHECK_MARIADB_BIN`, `WEFTCHECK_CRDB_BIN`, `WEFTCHECK_MONGOD_BIN`) or use existing
servers by URL, as CI does. An engine that is not configured is skipped with a notice, unless its
`WEFTCHECK_REQUIRE_*` variable is set, which makes it fail. [docs/testing.md](docs/testing.md) lists every variable.

## Documentation

[docs/index.md](docs/index.md). Contributing: [CONTRIBUTING.md](CONTRIBUTING.md). Security reports:
[SECURITY.md](SECURITY.md). The license is MIT ([LICENSE](LICENSE)).
