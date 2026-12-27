# ADR-013: YugabyteDB through the PostgreSQL connector, registered when its evidence is complete

- Status: accepted (2026-12-26)
- Applies ADR-011 (descriptors; a path is listed only with its test). Evidence:
  [docs/3.0/yugabytedb-evaluation.md](../3.0/yugabytedb-evaluation.md).

**Context.**
- **The question.** YugabyteDB YSQL speaks the PostgreSQL protocol and reuses PostgreSQL's query layer (15.12 in
  2026.1.3.3). The 3.0 research listed it as "evaluate in CI".
- **What CI showed.** The existing PostgreSQL connector was run, unchanged, against a real single-node YugabyteDB
  2026.1.3.3. Every check passed:
  - catalog discovery of every type the PostgreSQL connector maps;
  - copy, verification and tamper detection YugabyteDB → YugabyteDB, PostgreSQL → YugabyteDB and
    YugabyteDB → PostgreSQL;
  - the advisory run lock;
  - snapshot reads.
- **What the evaluation found that PostgreSQL does not have.**
  - **Hash-sharded primary keys by default.** Verification reads key ranges. On a hash key, CI showed each range
    read is a full scan and a sort, so verification would be quadratic in the table size.
  - **Read restarts (SQLSTATE 40001) in long `REPEATABLE READ` reads under concurrent writes.** `READ ONLY,
    DEFERRABLE` avoids them.
  - **Advisory locks only from v2025.1, behind a flag.**
  - **Nothing in the connector tells YugabyteDB from PostgreSQL.**
- **What it did not exercise.**
  - crash and resume;
  - TLS and passwords;
  - least privilege;
  - the matrix paths to the other engines;
  - volume;
  - multi-node clusters.

**Decision.**
1. **No new connector and no new canonical types.** YugabyteDB will be an engine of the PostgreSQL connector, as
   CockroachDB is (ADR-011 §5). The work is:
   - an `Engine` variant `yugabytedb` and its own descriptor;
   - a registry arm to `weftcheck-postgres`;
   - its matrix rows.
2. **It is not registered in 3.0.**
   - It stays a `planned` candidate, so naming it in a spec is refused with the reason (E010).
   - The evaluation test stays in CI as a regression signal. It is evidence for this decision, not for a
     supported path.
3. **Registration needs, in the same change:**
   - **Identity.** The connector reads `version()`.
     - `yugabytedb` refuses a server that is not YugabyteDB.
     - `postgres` refuses a YugabyteDB server, with a hint to use `yugabytedb`.
     - The same both ways as Redis and Valkey.
   - **Snapshots.** Source snapshots use `READ ONLY, DEFERRABLE` on YugabyteDB.
   - **Version check.** The minimum version is 2025.1. A server where `pg_try_advisory_lock` is refused fails
     at connect with the flag in the hint.
   - **Hash-key decision.** Tables whose first key column is hash-sharded (`yb_table_properties`) are either
     refused with a diagnostic code and the fix (`PRIMARY KEY (… ASC)`), or read by a plan the volume test shows
     to be linear. The choice is made on the CI evidence for each.
   - **Tests.** In Linux CI, against a secure-mode server:
     - a CLI suite like `crates/weftcheck-cli/tests/cockroach.rs`: types, TLS `require`/`verify-full`, password
       never shown, least privilege, the lock, a crash at every failpoint with an exact resume, tamper;
     - YugabyteDB in `tests/matrix.rs` for every listed path.
   - **Docs.** docs/connectors/yugabytedb.md, the compatibility table and the descriptor's limitations (single-node
     evidence, clock-skew wait, no YCQL).

**Alternatives considered.**
- **Register now on this evidence.** Rejected. ADR-011 lists a path only with its test, and the evaluation did not
  exercise the things an effectively-once, verified migration rests on: crash and resume, TLS and authentication.
  It also found two behaviours (hash paging, read restarts) that registration must handle, not inherit.
- **Document `engine = "postgres"` for YugabyteDB.** Rejected.
  - It would advertise every PostgreSQL path for a different engine with no identity check.
  - The differences above would stay silent.
  - Users may already point the PostgreSQL connector at YugabyteDB. Point 3 makes that an explicit refusal, not a
    quiet assumption.
- **A separate `weftcheck-yugabytedb` crate.** Rejected. The protocol, catalog, type mapping and batch writes are
  the PostgreSQL connector's, unchanged. A copy would diverge without a reason.
- **YCQL (the Cassandra-compatible API).** Out of scope: it is a different data model, and would be a separate
  candidate.

**Consequences.**
- 3.0 ships without YugabyteDB, and says so with the reason. Nothing unproven is claimed.
- The CI job runs one more container (about 15 s of test time, plus the image pull).
- The registration work is bounded and listed above. It reuses the CockroachDB pattern.

**Revisit when** the registration evidence above is in CI (target: 3.1), or when a user needs YugabyteDB before then.

**Amendment (3.0, ecosystem research).** Its candidate status is now `evaluated, deferred` (ADR-011 amendment)
instead of `planned`. The registration requirements above are unchanged.

**Amendment (3.1, identity).** The identity requirement of point 3 is met by ADR-015. The PostgreSQL connector
identifies YugabyteDB (`-YB-` in `version()` together with `yb_servers()`), and refuses `engine = "postgres"` on it.
Until YugabyteDB is registered, the refusal names it and points to the candidate list. The 3.0 evaluation test,
which ran the connector unchanged against YugabyteDB, now checks that refusal.

**Amendment (3.1, registration).** Registered as the engine `yugabytedb`. Each requirement of point 3, with its
evidence, is in [docs/3.1/yugabytedb.md](../3.1/yugabytedb.md). The decisions:
- **Hash-sharded keys: refused on sources (E122), accepted on destinations.** A source is read by key range, both to
  copy and to verify. On a hash key, each range read is a full scan and a sort: in the lab, 20 pages of 1,000 rows
  from 200,000 took 1,925 ms on a hash key and 135 ms on a range key, and each hash page scanned half the table. A read in
  hash order (`yb_hash_code`) could be linear, but it is not key order, which the resume point and the verification
  merge both need; so the first option of point 3 applies: refuse, with `PRIMARY KEY (… ASC)` as the fix.
  A source table without a primary key, or read by a `source_key` other than its primary key, is refused for the same reason. A destination is scanned once, sorted, so its sharding costs one
  sort per verification.
- **Snapshots: `SERIALIZABLE, READ ONLY, DEFERRABLE`**, the mode YugabyteDB documents for long reads, rather than
  `REPEATABLE READ` with `DEFERRABLE`, which the documentation does not cover. In the lab, a non-deferrable
  serializable read hit a read restart under a concurrent writer, the deferrable modes did not, and the writer saw
  no errors in any mode. The cost is one clock-skew wait (about 0.5 s) per snapshot.
- **Minimum version 2025.1**, from the version in `version()`. The run lock is an advisory lock; a destination that refuses an advisory lock is
  refused at connect, with the flag in the hint. The connector tries a lock rather than reading the setting
  `yb_enable_advisory_locks`, which in the lab stayed `on` on a server started with the flag off.
- **Evidence is one node.** Multi-node behaviour (leader moves, tablet splits, clock skew between nodes) is not
  tested and is listed as a limitation.
