# Command-line reference

```
weftcheck [--log human|json] [--quiet] <command> <spec.toml> [options]
```

The specification format is documented in [spec-language.md](spec-language.md). §1 is the configuration reference:
endpoints, TLS, `ca_file`, the `[run]` settings.

## Typical session

```sh
export WEFT_SOURCE_PASSWORD=…        # named by password_env in the spec
weftcheck check migrate.toml         # types, keys, coverage, relationships: all errors at once
weftcheck plan migrate.toml          # the exact plan: order, conversions, runtime checks
weftcheck run migrate.toml           # copy in batches, then verify; re-run to resume after any failure
weftcheck verify migrate.toml        # verify again later, independently of the run
weftcheck history migrate.toml       # runs, batches, rejects and verification outcomes from the ledger
```

## Commands

| Command | Does | Writes |
|---|---|---|
| `check <spec>` | Parses the spec and checks it against both live schemas. Prints warnings. | nothing |
| `plan <spec> [--json]` | Shows what a run would do: targets in execution order, each column's expression and type flow, runtime checks, relationships, unassigned columns. `--json` prints `weftcheck.plan/v1`. | nothing |
| `discover <spec> --side source\|destination [--json]` | Shows one side's schema as Weftcheck models it (canonical types, keys, foreign keys). | nothing |
| `run <spec> [--no-verify] [--report FILE] [--json]` | Starts a run, or resumes the latest incomplete run of the same spec, then verifies it. `--no-verify` copies only. `--report` writes the verification report. `--json` prints the report (or, with `--no-verify`, the run summary) on stdout. | target tables, ledger |
| `verify <spec> [--run ID] [--report FILE] [--json]` | Verifies the latest completed run of this spec, or run `ID`. | a verification record in the ledger |
| `history <spec> [--json]` | Lists runs: status (`completed`, `incomplete`, `abandoned`), last verification, batches, written rows, rejected keys. | nothing |
| `connectors [ENGINE [DESTINATION]] [--json]` | Without arguments: the engines with their source and destination support, the tested matrix, and the engines that are not available, with the reason. With one engine: its capabilities, authentication, least privileges, mapping, limitations and reachable engines. With two: whether that path is supported and what it keeps and loses (exit 1 and the reason if it is refused). `--json` prints the `weftcheck.connectors/v1` document, or for two engines the `weftcheck.advice/v1` document (`GET /api/v1/connectors/SOURCE/DEST`). | nothing |
| `abandon <spec> --run ID` | Gives up an incomplete run so that a new run can start. Rows already written stay; nothing is deleted. | a ledger event |

## Global options

- `--log human|json`: structured events on stderr. With `json`, each line is one object with an `event` field
  (`run_started`, `run_resumed`, `batch_committed`, `retry`, `target_completed`, `run_completed`, `target_verified`,
  `verification_finished`) and that event's fields.
- `--quiet`: no events on stderr. Results and errors are still printed.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | success: valid, completed, or verified |
| 1 | verification failed or could not be established |
| 2 | nothing was done: invalid spec, or a precondition failed (destination not empty, lock held, spec changed since an incomplete run, password variable not set) |
| 3 | an operation failed part-way, or a database or connection error occurred; `run` again to resume |

## Environment

- The variable named by `password_env` in each endpoint holds that endpoint's password. Weftcheck reads no other
  credential source.
- `WEFTCHECK_FAILPOINT`: crash injection, only in builds with the `failpoints` feature (test builds). Release builds
  ignore it.

## Output formats

Versioned, and part of the public interface:
- `weftcheck.plan/v1` (`plan --json`);
- `weftcheck.verification/v1` (`--report`, `verify --json`);
- the JSON event lines;
- the ledger format (version 1).

The verification report has `outcome` (`passed`, `failed` or `not_established`), `method`, the run and the spec
and plan hashes, and `verification_duration_ms`. It then has three lists.

Each entry of `targets` has:
- `status` and `reason`;
- `expected_rows` and `actual_rows`;
- `filtered_rows` and `rejected_rows_skipped`;
- `mismatched_buckets`;
- `discrepancies`: `missing`, `extra`, `duplicate` and `changed` (with column names), keys only, plus
  `discrepancies_truncated`;
- `source_drift` and `source_rows_added_after_copy`.

Each entry of `relationships` has its dangling count. Each entry of `invariants` has the expected and actual
scalar.
