# ADR-015: The PostgreSQL connector identifies every server before using it

- Status: accepted (2026-12-26)
- Closes the gap recorded in docs/limitations.md ("Server identity is checked only for some engines") and meets
  ADR-013's first registration requirement. Implementation: `crates/weftcheck-postgres/src/identity.rs`.

**Context.**
- **The connector serves engines that differ.** It serves PostgreSQL and CockroachDB, and the behaviour it relies on
  differs between them:
  - the run lock: CockroachDB's advisory-lock functions succeed without excluding anyone, so it gets a row lock;
  - catalog discovery: CockroachDB lists hidden columns;
  - type text forms.
- **The configured engine was trusted.** Every branch in the connector read the spec's engine, and nothing compared
  it with the server. So `engine = "postgres"` against CockroachDB took the PostgreSQL advisory lock, which does
  not exclude, and two runs could write one destination at once. The same configuration against YugabyteDB applied
  PostgreSQL's snapshot and paging assumptions to an engine whose behaviour differs (ADR-013).
- **The PostgreSQL version number is not an identity.** CockroachDB 26.4 reports `server_version_num` 180000 and
  `server_version` 18.0.0 (observed locally). YugabyteDB reports PostgreSQL 15.12 with a `-YB-` suffix. Managed
  services and forks (Aurora, Redshift, Greenplum and others) answer the PostgreSQL protocol too.
- **What a server can be asked**, without extra privileges, on all three engines:

  | Signal | PostgreSQL 18.7 | CockroachDB 26.4.3 | YugabyteDB 2026.1.3.3 |
  |---|---|---|---|
  | `version()` | `PostgreSQL 18.7 on x86_64-windows, …` | `CockroachDB CCL v26.4.3 (…)` | `PostgreSQL 15.12-YB-2026.1.3.3-b0 on …` |
  | `current_setting('crdb_version', true)` | NULL | the banner | NULL |
  | built-in `yb_servers()` | absent | absent | present |

  The PostgreSQL and CockroachDB values were read locally. The YugabyteDB banner is from CI
  (docs/3.0/yugabytedb-evaluation.md), and its `yb_servers()` row is asserted by the CI test.

**Decision.**
1. **Identify at connect, refuse a mismatch.** Every connection the connector opens is identified before anything
   else is sent: source, destination, the CockroachDB lock connection, and reconnects. It is refused unless the
   server is the configured engine. A refusal is a precondition error naming:
   - the server and its version;
   - the configured engine;
   - the engine to use instead, in the hint, when the connector serves it.

   Nothing is reinterpreted silently.
2. **Two signals per product, and they must agree.**
   - CockroachDB needs its banner **and** `crdb_version`.
   - YugabyteDB needs `-YB-` in the banner **and** `yb_servers()`.
   - One without the other is **ambiguous** and refused: that is a proxy or a rewritten banner, and a guess would
     defeat the check.
3. **PostgreSQL is a banner of the form `PostgreSQL <digits.digits> …`** with none of the other products' signals.
   - Aurora PostgreSQL (`aurora_version()`), and forks whose banners name them (Redshift, Greenplum, Materialize,
     RisingWave, QuestDB, CrateDB), are named and refused.
   - Anything else that does not parse is ambiguous and refused.
   - Aurora is an "evaluated, deferred" candidate (3.0 research): refusing it is the candidate status applied to a
     connection, not a judgement about its compatibility.
4. **No minimum PostgreSQL version is introduced.** None was ever declared, and the tested versions are recorded in
   docs/compatibility.md. A minimum version is part of an engine's registration when there is evidence for it
   (YugabyteDB: ADR-013).
5. **One query, in the connector.** The three signals are read in one statement. `version()`, `current_setting` and
   `pg_catalog.pg_proc` are readable by any role, so least-privilege roles still connect. No new dependency is
   needed.

**Alternatives considered.**
- **Detect the engine and use it whatever the spec says.** Rejected. The spec is the user's statement of what they
  migrate. A silent reinterpretation would also change the type rules and the ledger without the user seeing it.
- **Check the version string only, as the MySQL connector does.** Rejected for this connector. CockroachDB's and
  YugabyteDB's banners are distinctive, but a second signal per product makes a rewritten banner (proxies,
  poolers) visible instead of trusted. The MySQL connector is left as it is: it is out of this decision's scope, and
  its fallback, where anything unrecognised is MySQL, is recorded in docs/limitations.md.
- **Protocol-level identification (ParameterStatus `crdb_version`, `is_superuser`, …).** The synchronous `postgres`
  client does not expose parameter statuses. The same value is available through `current_setting`.

**Consequences.**
- Every `ep.engine` branch in the connector (lock, catalog) now describes the server, not just the configuration.
- **A deliberate imitation is not detected.** A server or proxy that answers all three signals as PostgreSQL would
  do is accepted as PostgreSQL. TLS `verify-full` authenticates the host, not the product. Identity protects against
  misconfiguration, not against a hostile server.
- **Some configurations that worked are now refused.** `engine = "postgres"` against Aurora or YugabyteDB, and any
  server with a non-standard banner, now fail at connect with the reason. CHANGELOG and the upgrade notes say so.
- One more round trip per connection.

**Revisit when** a new product answers the PostgreSQL protocol with a banner this does not classify, or when a
registered engine needs a version floor.
