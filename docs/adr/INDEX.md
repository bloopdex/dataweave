# Architecture decision records

| ADR | Decision | Status |
|---|---|---|
| [001](001-name-weftcheck.md) | Rename DataWeave to Weftcheck | accepted |
| [002](002-rust.md) | Rust, CLI over an embeddable library | accepted |
| [003](003-spec-as-oracle.md) | The specification is the verification oracle; one canonical model | accepted |
| [004](004-toml-and-expression-language.md) | TOML specifications with a total expression language | accepted |
| [005](005-ledger-in-destination.md) | Append-only ledger in the destination; effectively-once batches | accepted |
| [006](006-verification-algorithm.md) | Keyed bucketed multiset hashing with drill-down | accepted |
| [007](007-conversion-rules.md) | Implicit conversions only when total, deterministic and lossless | accepted |
| [008](008-no-ddl-no-destructive-statements.md) | No DDL, no destructive statements | accepted |
| [009](009-connector-registry-and-tested-matrix.md) | One connector contract, a registry, a tested compatibility matrix | accepted |
| [010](010-one-server-process-same-core.md) | One server process on the same core; state in SQLite; sealed credentials | accepted |
| [011](011-engine-descriptors-and-capabilities.md) | Engine descriptors and declared capabilities | accepted |
| [012](012-explicit-mapping-for-non-relational-engines.md) | Explicit mappings for document and key-value engines | accepted |
| [013](013-yugabytedb.md) | YugabyteDB through the PostgreSQL connector, registered when its evidence is complete | accepted; registered in 3.1 |
| [014](014-destination-key-collisions.md) | Destination keys are proven one-to-one, or warned and enforced at write time | accepted |
| [015](015-postgresql-family-server-identity.md) | The PostgreSQL connector identifies every server before using it | accepted |
