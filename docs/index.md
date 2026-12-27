# Weftcheck documentation

**Using Weftcheck**
- [cli.md](cli.md): commands, options, exit codes, output formats
- [spec-language.md](spec-language.md): the specification file (§1 is the configuration reference), expressions,
  conversion rules, canonical forms
- [diagnostics.md](diagnostics.md): every error and warning code
- [verification.md](verification.md): what verification proves and how
- [security.md](security.md): credentials, what is executed, least privilege, data in outputs
- [server.md](server.md): running the dashboard and API server, remote access, containers
- [api.md](api.md): the HTTP API v1
- [compatibility.md](compatibility.md) and [type-mapping.md](type-mapping.md): engines, tested paths, type mapping
- [connectors/](connectors/): one page per engine added since 2.0 (CockroachDB, YugabyteDB, TiDB, SQL Server, MongoDB, Redis, Valkey)
- [limitations.md](limitations.md): what Weftcheck does not do

**Design and evidence**
- [product.md](product.md): principles, commands, outputs, non-goals
- [architecture.md](architecture.md): crates, data flow, the ledger
- [adr/INDEX.md](adr/INDEX.md): architecture decisions
- [testing.md](testing.md): test layers and the E1–E5 evidence
- [performance.md](performance.md): benchmark and baseline
- [maintenance.md](maintenance.md): handover, procedures, outstanding issues, evolution candidates
- [3.0/](3.0/): the database and ecosystem research, and the YugabyteDB evaluation
- [3.1/](3.1/): YugabyteDB registration evidence (ADR-013 compliance) and the PostgreSQL/YugabyteDB benchmarks
- [2.0/](2.0/): the 2.0 audit, database research, feature evaluation, security review, status and completion report
- [security/](security/): security investigations ([2.0 body composition](security/2.0-body-composition.md), fixed in 2.0.1 and 3.0.0)
- [project/](project/): the 1.0 completion report, Phase 0 report (22 sections), Source of Truth change proposal (applied)
- [research/phase-0-research.md](research/phase-0-research.md): the research behind the design
