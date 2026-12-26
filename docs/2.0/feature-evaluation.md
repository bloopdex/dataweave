# 2.0 Phase E: advanced feature evaluation

Each candidate was weighed against the product's purpose: moving data so the move can be proven. A feature was
built only when it serves that purpose and can keep the brief's safety rule. Status uses the documentation's
scale: Implemented, Tested, Partially supported, Planned, Unsupported.

| Feature | Decision | Status | Safety rule and how it holds |
|---|---|---|---|
| **Dry run** | Built: `POST /migrations/{id}/plan`, and `weftcheck plan` in the CLI | Implemented, Tested | *Must not silently perform writes.* Both sides are opened through read-only sessions and the plan is compiled; a test checks that no ledger table appears afterwards |
| **Sampling and preview** | Built: up to 20 rows transformed by the core (`TargetPlan::transform`), never stored | Implemented, Tested | *Protect sensitive values.* Columns named like password, secret, token, card, ssn, iban, key, salt or hash are masked on the server; values are capped at 200 characters; Operator role only; 30 per minute; audited without values |
| **Templates** | Built: export a mapping body; a new migration starts from the built-in template | Implemented, Tested | *Secrets must not be embedded.* An export contains only the body; connections and credentials are not part of it by construction |
| **Configuration backup** | Built: JSON export (Admin) | Partially supported: there is no restore endpoint, so restoring is manual | *Exclude credentials by default.* Passwords are never exported; `had_password` says which ones to re-enter. A full backup is a copy of the data directory, with the key kept apart |
| **Comparison** | Exists: verification is the comparison of the destination with the mapping applied to the source, with key-level discrepancies. Schema comparison is the schema view of each connection | Implemented, Tested | Nothing is reported as matching unless the check ran and passed |
| **Schema evolution** | Detected, never applied. The plan hash changes when either schema changes, and a resume against a changed plan is refused. No DDL beyond the ledger (ADR-008) | Implemented (detection) | *Do not automatically apply destructive schema changes.* Weftcheck applies none |
| **Incremental sync / CDC** | Not built | Planned | Needs a change source per engine (logical replication, binlog) and a different verification model. Out of scope for 2.0 rather than half-built |
| **Notifications** | Not built. The dashboard, job status and the API carry the outcome; `GET /jobs?status=` can be polled by any external system | Planned | *External services must not be mandatory.* Nothing depends on one |
| **Scheduling** | Built: interval schedules | Implemented, Tested | Never overlaps: a busy migration skips the slot and records why |
| **Cancel a running job** | Not built | Unsupported | The core has no cancellation point between batches yet. Stopping the server interrupts the job safely, and the run resumes |

Not added: retries beyond the core's own, multi-tenant workspaces, single sign-on. None of them was needed for
the 2.0 workflows, and "Do not add features simply to increase the feature count" applies.
