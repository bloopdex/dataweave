# Weftcheck server

`weftcheck-server` serves the dashboard and its API ([api.md](api.md)). It runs the same core engine and
connectors as the `weftcheck` CLI. On top of them it adds accounts, an encrypted credential store, jobs, schedules
and an audit log.

The server is one process with one state database. There are no other services.

## Start

```sh
weftcheck-server serve --data-dir /var/lib/weftcheck --web-dir /usr/share/weftcheck/web
```

On first start, with no accounts yet, the server prints a one-time **setup token** on stderr. Open the dashboard,
enter the token, and create the first administrator. The token is stored only as a hash. It stops working once
the administrator exists. While the server has no accounts, every restart prints a new token.

## Settings

Every setting is a flag or an environment variable. To change one, restart the server. The dashboard's
*Settings* page shows the values in effect.

| Flag | Environment | Default | Meaning |
|---|---|---|---|
| `--bind` | `WEFTCHECK_BIND` | `127.0.0.1:8080` | Address to listen on |
| `--data-dir` | `WEFTCHECK_DATA_DIR` | `weftcheck-data` | State database, `secret.key`, `sqlite/` |
| `--web-dir` | `WEFTCHECK_WEB_DIR` | none (API only) | Built dashboard (`web/dist`) |
| `--tls-cert`, `--tls-key` | `WEFTCHECK_TLS_CERT`, `WEFTCHECK_TLS_KEY` | none | Serve HTTPS directly (PEM files) |
| `--behind-proxy` | `WEFTCHECK_BEHIND_PROXY` | off | A reverse proxy terminates HTTPS |
| `--public-url` | `WEFTCHECK_PUBLIC_URL` | none | The URL users open; its host is accepted |
| `--allowed-hosts` | `WEFTCHECK_ALLOWED_HOSTS` | none | More accepted Host names, comma separated |
| `--max-jobs` | `WEFTCHECK_MAX_JOBS` | 2 | Jobs that run at the same time |
| `--session-idle-minutes` | `WEFTCHECK_SESSION_IDLE_MINUTES` | 30 | A session ends after this much inactivity |
| `--session-max-hours` | `WEFTCHECK_SESSION_MAX_HOURS` | 12 | A session ends this long after sign-in |
| | `WEFTCHECK_SECRET_KEY` | `data-dir/secret.key` | 64 hex digits: the key for stored passwords |

## Remote access

The server will not start with a configuration that would expose plain HTTP beyond the machine. It accepts
exactly three setups:

1. **Loopback, plain HTTP** (the default). Only this machine can connect. Cookies are not marked `Secure`, and the
   Settings page says *HTTPS disabled*.
2. **HTTPS here.** Pass `--tls-cert` and `--tls-key`. The server speaks only TLS on its port: a plain-HTTP request
   gets no answer, which is tested. Off loopback it also needs `--public-url` or `--allowed-hosts`, so it knows
   which names to answer to.
3. **Behind a reverse proxy.** Pass `--behind-proxy` together with an `https://` `--public-url`. The proxy
   (Caddy, nginx, Traefik) terminates HTTPS and forwards to the server. In this setup:
   - the client address comes from the last entry the proxy appended to `X-Forwarded-For`;
   - cookies are marked `Secure`;
   - HSTS is sent;
   - make sure only the proxy can reach the server's port.

   The Settings page reports this setup as *declared*. It also shows whether the current request arrived with
   `X-Forwarded-Proto: https`. The server does not see the proxy's certificate and does not claim to.

Any other combination is refused at start with an explanation. That includes plain HTTP on `0.0.0.0` and a proxy
without an https URL.

The `Host` header must name an accepted host. These are:
- the `--public-url` host;
- the `--allowed-hosts` entries;
- `localhost`, `127.0.0.1` and `[::1]`, on loopback or behind a proxy.

Any other host gets 421. This blocks DNS rebinding. `/healthz` and `/readyz` are exempt so container probes work.

Example Caddy site, with the server started as
`--bind 127.0.0.1:8080 --behind-proxy --public-url https://weftcheck.example.com`:

```
weftcheck.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

## Accounts and roles

| Role | Can |
|---|---|
| Viewer | See everything except users, settings and the audit log |
| Operator | Also manage connections, migrations and schedules; plan, preview, run and verify |
| Admin | Also manage users; see settings and the audit log; download the configuration backup |

- **Passwords:** 12–256 characters, never equal to the username. They are stored as Argon2id hashes (m = 19 MiB,
  t = 2, p = 1).
- **Sign-in protection:** five wrong passwords lock the account for 15 minutes. Each client address gets 10
  sign-in attempts per 5 minutes. Every failure gives the same answer, and an unknown username is checked against
  a dummy hash, so neither the answer nor its timing reveals which names exist.
- **Sessions:** each is a random 256-bit token in an `HttpOnly`, `SameSite=Strict` cookie, stored only as a hash.
  A sign-in always creates a new token. A session ends after the idle timeout, after the maximum age, or at
  sign-out. A password change ends every other session of that user. Disabling a user or changing their role ends
  all of their sessions.
- **CSRF:** every state-changing request must carry the session's `X-CSRF-Token` header. Requests whose `Origin`
  is a foreign host are refused.
- **New users** and users whose password an administrator reset must choose a new password before doing anything
  else.
- The server refuses to disable or demote the last active administrator.

### Recovery

Whoever can write the data directory controls the server. The local recovery command works even while the
server is running:

```sh
echo 'a new long password' | weftcheck-server reset-password --data-dir /var/lib/weftcheck --user admin
# no administrator left?
echo 'a new long password' | weftcheck-server reset-password --data-dir /var/lib/weftcheck --user admin --create-admin
```

It sets the password, unlocks and enables the account, ends its sessions, and writes an audit record.

## Connections and secrets

- A connection's password is encrypted with XChaCha20-Poly1305 under the 256-bit server key, either
  `data-dir/secret.key` (created on first start, mode 0600 on Unix) or `WEFTCHECK_SECRET_KEY`. The key is bound to
  the connection's row: a sealed value copied to another row does not decrypt.
- Passwords are write-only. No response, log line, audit record or backup contains one: responses report only
  `has_password`.
- **If the key is lost, stored passwords cannot be recovered;** re-enter them. Back up the key separately from
  the state database.
- A SQLite connection names a file inside `data-dir/sqlite/`. Other paths are refused, `..` among them.
- Connections reach whatever host an operator enters. That is the product's purpose, so only Operator and Admin
  can create or test connections.

## Jobs and schedules

- **Kinds:** a *run* copies and then verifies; a *verify* verifies the latest completed run. A run writes to the
  destination, so starting one requires typing the migration's name. The same applies to creating a schedule
  that runs.
- **No overlap:** a migration has at most one queued or running job. Another start is refused with 409. A due
  schedule whose migration is busy is *skipped* and records why. Missed slots are not replayed. Two migrations
  that share a destination are also kept apart by that destination's migration lock.
- **Progress** is the engine's own events, persisted as they happen: committed batches with their row counts,
  retries, the verification result. Nothing is estimated.
- **Outcomes:**
  - `succeeded` only when verification completed and passed;
  - `verification_failed` when it found differences;
  - `failed` on an error;
  - `interrupted` when the server stopped mid-job. A new run then resumes from the last committed batch.
- **Reports** download as JSON (the `weftcheck.verification/v1` document), CSV (cells that would start a
  spreadsheet formula are neutralised) or HTML (self-contained and escaped). Reports name keys and columns, never
  row values.

## Dry run, preview, templates, backup

- **Plan** (the dry run) opens both databases through read-only sessions and compiles the plan. It writes nothing,
  not even the ledger (tested).
- **Preview** transforms up to 20 source rows with the core engine, exactly as a run would, and stores nothing.
  It shows `masked` instead of the value for columns whose names contain password, secret, token, card, ssn, iban,
  key, salt or hash. Previews are limited to 30 per user per minute and recorded in the audit log, without values.
- **Export** downloads the mapping body as a template. It contains no connection details or credentials.
- **Backup** (Admin) is JSON with connections (without passwords), migrations and schedules. Restoring it is
  manual: recreate the items through the dashboard or the API. To back up everything, copy the data directory
  while the server is stopped, and keep `secret.key` apart.

## Schema explorer and column mapper

- **Schema explorer** (connection page, Operator): reads the tables through a read-only session and shows each
  one's columns. For every column it shows the Weftcheck type, the native type, nullability, the default, and
  whether it is a key, identity or generated column. It also shows unique constraints, foreign keys and the
  estimated row count. It shows metadata only and never reads a value. Search and paging run on the server, 25
  tables a page. For MongoDB, Redis and Valkey, the engine's own description of how it is read as tables
  (collections and validators, keyspaces) appears above the list.
  - Discovery reads the whole catalog for each page, so a very large schema is slow to page but never sent whole.
  - A refused read shows the database's error and the privileges the engine needs.
- **Column mapper** (Studio, Operator): choose a destination table and a source table. For each destination
  column, choose a source column, optionally through a one-argument function (the list comes from
  `GET /functions`), or write an expression.
  - Columns that must get a value (NOT NULL, without a default, identity or generation) are marked.
  - The server writes the `[[target]]` block, replaces that table's block in the mapping, and the dry run
    follows at once.
  - The planner judges the result: missing values, type conversions (each shown in the plan), lossy changes,
    unread source columns (E109) and keys that are not provably one-to-one (W103). Nothing is saved until you save
    the mapping.

## Ecosystem and compatibility advisor

- **Ecosystem** lists the engines this server can read and write: family, source and destination support,
  connector version, tested versions and limitations. It also shows the tested path matrix and the engines that are
  not available, with the server's reason. Search and the family filter apply to both lists. Every count is taken
  from `GET /connectors`; the page holds no engine list of its own. Selecting an engine opens its capabilities,
  privileges, mapping, limitations and paths.
- **Compatibility advisor**: choose a source and a destination engine to see what the path keeps and loses
  (`GET /connectors/{source}/{destination}`). Select the guarantees you require to see which of them this path does
  not keep. A refused pair shows the planner's own refusal (E003) and the tested alternatives.
- **Check with saved connections** (Operator) reads both schemas through read-only sessions and drafts a mapping of
  same-name tables and columns. The draft maps a single-column key across a rename, such as MongoDB `_id` to `id`,
  and lists source columns it does not read in `ignore`. The real planner then compiles the draft. The page shows the
  planner's diagnostics or its warnings, such as W103 for keys that are not provably one-to-one, and every lossy
  conversion. **Create migration from this draft** saves it as a new migration for the Studio. Nothing is written
  to either database (tested).

## Health

- `GET /healthz`: the process answers.
- `GET /readyz`: the state database answers (503 if it does not).

## Building the dashboard

```
cd web
npm ci
npm run build          # writes web/dist; serve it with --web-dir web/dist
npm test               # unit tests (vitest)
npx playwright test    # browser tests against target/{release,debug}/weftcheck-server and real SQLite files
```

`npm run dev` serves the dashboard with hot reload and proxies `/api` to `WEFTCHECK_API` (default
`http://127.0.0.1:8080`). Point it at a server started on loopback.

## Container

The image (`Dockerfile`; published as `ghcr.io/bloopdex/weftcheck` by the release workflow) contains the server,
the dashboard and the CLI:
- the runtime is distroless and runs as the non-root `nonroot` user;
- `/data` is the data directory, a volume;
- the health check is `weftcheck-server health`.

Like the binary, the image refuses plain HTTP on a non-loopback address. Either:
- run it behind an HTTPS reverse proxy with `WEFTCHECK_BEHIND_PROXY=true` and `WEFTCHECK_PUBLIC_URL=https://…`;
- or mount a certificate and set `WEFTCHECK_TLS_CERT` and `WEFTCHECK_TLS_KEY`.

`compose.yaml` runs it behind Caddy, which obtains the certificate:

```
WEFTCHECK_DOMAIN=weftcheck.example.org docker compose up -d
docker compose logs weftcheck       # the one-time setup token
```

The Compose file holds no password. Database passwords are entered in the dashboard and sealed in the volume
(`/data/secret.key`, or `WEFTCHECK_SECRET_KEY`). Back the volume up: without the key, the stored connection
passwords cannot be decrypted.
