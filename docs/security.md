# Security

Weftcheck connects to two databases with credentials, reads every row of the mapped tables, and writes into the
destination. This page states what it does with that access, what it never does, and how to give it the least
access that works.

## Credentials

- **Passwords are never in the specification.** A URL with a password is refused (E013) without echoing it. The
  password is read from the environment variable named by `password_env`, at connect time, into the driver's
  connection configuration only.
- `[FACT]` Tested with a real password on a role that must authenticate with SCRAM. The test is
  `weftcheck-cli/tests/cli.rs`, `password_authentication_with_a_select_only_source_role_never_leaks_the_password`.
  Neither the right password nor a wrong one appears in:
  - stdout, stderr, or the JSON events;
  - the verification report or `history`;
  - any ledger table;
  - the PostgreSQL server log.
- The ledger stores the specification text, which therefore contains host names, user names, database names and the
  *name* of the password variable. Treat the ledger like the specification file.

## What Weftcheck executes

- **Source:** every session sets `default_transaction_read_only = on`, and every read runs in a read-only
  transaction. Invariant queries must be a single `SELECT`/`WITH` statement and also run read-only.
- **Destination:** every statement passes a statement guard before it is sent (`weftcheck_core::adapter::statement_guard`;
  ADR-008). The guard allows only:
  - `SELECT` and `INSERT INTO`;
  - `CREATE SCHEMA IF NOT EXISTS` and `CREATE TABLE IF NOT EXISTS`, for the ledger only;
  - `SET`;
  - transaction control.

  `UPDATE`, `DELETE`, `TRUNCATE`, `DROP` and `ALTER` cannot be issued. There is no option to enable them.
- **No destructive default:**
  - a new run refuses a non-empty destination table unless `allow_nonempty_destination = true`, and even then it
    only inserts;
  - `abandon` marks a run in the ledger and deletes nothing;
  - verification writes only its own ledger record.
- Identifiers are always quoted. Values never become SQL text: they travel as bound parameters.

## Least privilege

PostgreSQL source role: `CONNECT` on the database, `USAGE` on the schema, `SELECT` on the mapped tables. Nothing
else; the test above runs a full migration with exactly this role.

PostgreSQL destination role:
- `CONNECT` on the database and `USAGE` on the target schema;
- `SELECT, INSERT` on the target tables;
- for the ledger, either `CREATE` on the database (Weftcheck creates schema `weftcheck`), or a pre-created ledger
  schema the role owns;
- `USAGE` on sequences only if identity values are written and you later run `setval` (W102).

SQLite destination: the database file must already exist and be writable. Weftcheck creates a lock file next to it
(`<db>.weftcheck-lock`).

## Transport

`tls = "verify-full"` is the default for non-loopback hosts. It verifies the server certificate chain and host name
against the system roots plus an optional `ca_file`. `require` encrypts without verifying who the server is: use it
only on networks you trust. `disable` is the default only for loopback hosts.

## Data in outputs

Reports, logs and the ledger contain keys, column names, counts and hashes. They do not contain column values,
with three exceptions:
1. **Keys are values.** A report names the keys of missing, extra, duplicate and changed rows.
2. **Invariant results** show the scalar each invariant query returned (for example a sum).
3. **Database errors** are relayed with the server's message. The DETAIL field, which usually quotes the row, is
   dropped. The main message can still quote the value the server refused, for example
   `invalid input syntax for type uuid: "…"`.

Row errors raised by Weftcheck itself never contain the value. A unit test checks this.

## Reporting a vulnerability

Report it privately through GitHub's private vulnerability reporting, as [SECURITY.md](../SECURITY.md) describes.
Do not open a public issue for a vulnerability. Published advisories are listed in SECURITY.md.
