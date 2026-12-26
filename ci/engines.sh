#!/usr/bin/env bash
# Engine test runner: which database engines this checkout can test, and running their real-server tests.
#
# The tests themselves decide nothing here: each finds its server through the WEFTCHECK_* variables
# (docs/testing.md), prints "SKIPPED: ..." when it has none, and fails instead when WEFTCHECK_REQUIRE_<X>=1.
# This script sets the REQUIRE variable for every engine it runs, so an engine it reports as covered cannot have
# been skipped. Engines it does not run are listed as not covered, never counted.
#
# Usage: ci/engines.sh list [--porcelain]      engines, whether this machine is configured for each, how to configure
#        ci/engines.sh ci                       the engines each CI job requires (read from .github/workflows/ci.yml)
#        ci/engines.sh run ENGINE...            run these engines' tests; a missing one fails (exit 2) before cargo
#        ci/engines.sh available [--require ENGINE]...
#                                               run every configured engine's tests; the others are listed as not
#                                               covered, and a --require'd one that is missing fails (exit 2)
# Exit: 0 every test that ran passed; 1 a test failed; 2 a required engine is not configured; 64 usage.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
log="" # the test output of a run, removed on exit

# name|display|kind|require variable|detection|cargo test targets (;-separated)|platforms
# detection: "always", "bin:VAR:exe" (VAR is a directory holding exe), "path:exe" (exe on PATH),
# "url:VAR" or "url:VAR+SECRET_VAR"; alternatives are ,-separated. Kept in step with Engine::ALL by
# crates/weftcheck-connectors/tests/engines_script.rs.
ENGINES='sqlite|SQLite|engine||always|-p weftcheck-sqlite;-p weftcheck-connectors --test keys|linux,windows
postgres|PostgreSQL|engine|WEFTCHECK_REQUIRE_PG|bin:WEFTCHECK_PG_BIN:initdb,path:initdb|-p weftcheck-postgres;-p weftcheck-cli --test cli|linux,windows
cockroachdb|CockroachDB|engine|WEFTCHECK_REQUIRE_CRDB|bin:WEFTCHECK_CRDB_BIN:cockroach|-p weftcheck-cli --test cockroach|linux,windows
mysql|MySQL|engine|WEFTCHECK_REQUIRE_MYSQL|bin:WEFTCHECK_MYSQL_BIN:mysqld,url:WEFTCHECK_MYSQL_URL|-p weftcheck-mysql|linux,windows
mariadb|MariaDB|engine|WEFTCHECK_REQUIRE_MYSQL|bin:WEFTCHECK_MARIADB_BIN:mariadbd,url:WEFTCHECK_MARIADB_URL|-p weftcheck-mysql|linux,windows
tidb|TiDB|engine|WEFTCHECK_REQUIRE_TIDB|url:WEFTCHECK_TIDB_URL|-p weftcheck-mysql|linux
sqlserver|SQL Server|engine|WEFTCHECK_REQUIRE_MSSQL|url:WEFTCHECK_MSSQL_URL+WEFTCHECK_MSSQL_SA_PASSWORD|-p weftcheck-mssql|linux
mongodb|MongoDB|engine|WEFTCHECK_REQUIRE_MONGODB|bin:WEFTCHECK_MONGOD_BIN:mongod|-p weftcheck-mongodb|linux,windows
redis|Redis|engine|WEFTCHECK_REQUIRE_REDIS|bin:WEFTCHECK_REDIS_BIN:redis-server|-p weftcheck-redis|linux
valkey|Valkey|engine|WEFTCHECK_REQUIRE_VALKEY|bin:WEFTCHECK_VALKEY_BIN:valkey-server|-p weftcheck-redis|linux
yugabytedb|YugabyteDB|evaluation|WEFTCHECK_REQUIRE_YB|url:WEFTCHECK_YB_URL|-p weftcheck-connectors --test yugabyte|linux'

# The cross-engine matrix runs after the engines' own tests: it tests every path between configured engines.
MATRIX='-p weftcheck-connectors --test matrix'

usage() {
  sed -n '2,15p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2
  exit 64
}

field() { # field LINE N
  printf '%s\n' "$1" | cut -d'|' -f"$2"
}

line_of() { # the table line of an engine, or nothing
  printf '%s\n' "$ENGINES" | awk -F'|' -v n="$1" '$1 == n'
}

has_exe() { # has_exe DIR NAME
  [ -n "$1" ] && { [ -x "$1/$2" ] || [ -x "$1/$2.exe" ]; }
}

# Prints how the engine is configured on this machine ("" if it is not).
configured() {
  local detect alt kind var exe
  detect="$(field "$(line_of "$1")" 5)"
  IFS=',' read -r -a alts <<<"$detect"
  for alt in "${alts[@]}"; do
    kind="${alt%%:*}"
    case "$kind" in
      always) echo "bundled"; return ;;
      bin)
        var="$(printf '%s' "$alt" | cut -d: -f2)"
        exe="$(printf '%s' "$alt" | cut -d: -f3)"
        if has_exe "${!var:-}" "$exe"; then echo "$var"; return; fi ;;
      path)
        exe="${alt#path:}"
        if command -v "$exe" >/dev/null 2>&1; then echo "PATH ($exe)"; return; fi ;;
      url)
        var="${alt#url:}"
        local ok=1 v
        IFS='+' read -r -a vars <<<"$var"
        for v in "${vars[@]}"; do [ -n "${!v:-}" ] || ok=0; done
        if [ "$ok" = 1 ]; then echo "${var//+/ and }"; return; fi ;;
    esac
  done
  echo ""
}

how_to() { # the variables that configure an engine
  field "$(line_of "$1")" 5 | tr ',' '\n' | sed -E 's/^bin:([A-Z_]+):(.*)$/\1 (directory with \2)/; s/^path:(.*)$/\1 on PATH/; s/^url:(.*)$/\1/; s/\+/ and /g; s/^always$/nothing (bundled)/' | paste -sd'|' - | sed 's/|/ or /g'
}

names() { printf '%s\n' "$ENGINES" | cut -d'|' -f1; }

cmd_list() {
  local porcelain="${1:-}" n line conf
  [ "$porcelain" = "--porcelain" ] || [ -z "$porcelain" ] || usage
  [ -n "$porcelain" ] || printf '%-12s %-11s %-15s %-30s %s\n' engine kind platforms configured "how to configure"
  for n in $(names); do
    line="$(line_of "$n")"
    conf="$(configured "$n")"
    if [ -n "$porcelain" ]; then
      printf '%s\t%s\t%s\t%s\t%s\n' "$n" "$(field "$line" 3)" "$( [ -n "$conf" ] && echo configured || echo missing )" "$(field "$line" 7)" "$(field "$line" 4)"
    else
      printf '%-12s %-11s %-15s %-30s %s\n' "$n" "$(field "$line" 3)" "$(field "$line" 7)" "${conf:-no}" "$(how_to "$n")"
    fi
  done
}

cmd_ci() {
  local wf="$root/.github/workflows/ci.yml"
  [ -f "$wf" ] || { echo "no $wf" >&2; exit 1; }
  # Jobs are the two-space-indented keys under "jobs:"; each lists WEFTCHECK_REQUIRE_* in its env.
  awk '/^jobs:/ {in_jobs=1; next}
       in_jobs && /^  [a-z][a-z0-9-]*:[[:space:]]*$/ {job=$1; sub(":", "", job)}
       in_jobs && job != "" && match($0, /WEFTCHECK_REQUIRE_[A-Z]+/) {print job "\t" substr($0, RSTART, RLENGTH)}' "$wf" |
    while IFS=$'\t' read -r job var; do
      for n in $(printf '%s\n' "$ENGINES" | awk -F'|' -v v="$var" '$4 == v {print $1}'); do
        printf '%s\t%s\t%s\n' "$job" "$n" "$var"
      done
    done | sort -u | awk -F'\t' '{a[$1] = a[$1] " " $2} END {for (j in a) print j ":" a[j]}' | sort
  echo "SQLite is bundled and runs in every job. Missing a required engine fails the job; it is never skipped."
}

# run_engines ENGINE...: preflight, then cargo test for each engine's targets with its REQUIRE variable set.
run_engines() {
  local n line var others o missing=() targets=() t status=0
  local -A seen=() req=()
  for n in "$@"; do
    line="$(line_of "$n")"
    [ -n "$line" ] || { echo "unknown engine: $n (ci/engines.sh list)" >&2; exit 64; }
    [ -n "$(configured "$n")" ] || missing+=("$n")
    var="$(field "$line" 4)"
    if [ -n "$var" ]; then
      req[$var]=1
      # A REQUIRE variable shared by several engines (MySQL and MariaDB) makes the tests demand all of them.
      others="$(printf '%s\n' "$ENGINES" | awk -F'|' -v v="$var" -v n="$n" '$4 == v && $1 != n {print $1}')"
      for o in $others; do
        if [ -z "$(configured "$o")" ]; then
          echo "$n: $var also requires $o, which is not configured: $(how_to "$o")" >&2
          missing+=("$o")
        fi
      done
    fi
    IFS=';' read -r -a ts <<<"$(field "$line" 6)"
    for t in "${ts[@]}"; do
      [ -n "${seen[$t]:-}" ] || { seen[$t]=1; targets+=("$t"); }
    done
  done
  if [ "${#missing[@]}" -gt 0 ]; then
    for n in $(printf '%s\n' "${missing[@]}" | sort -u); do
      echo "MISSING (required): $n — set $(how_to "$n")" >&2
    done
    exit 2
  fi
  targets+=("$MATRIX")
  for var in "${!req[@]}"; do export "$var=1"; done
  log="$(mktemp)"
  trap 'rm -f "${log:-}"' EXIT
  for t in "${targets[@]}"; do
    echo "==> cargo test $t" >&2
    # shellcheck disable=SC2086 # targets are fixed words from the table above
    if ! (cd "$root" && cargo test $t -- --show-output) 2>&1 | tee -a "$log"; then status=1; fi
  done
  echo
  echo "Covered by this run (a missing server would have failed, not skipped):"
  for n in "$@"; do
    var="$(field "$(line_of "$n")" 4)"
    if [ -n "$var" ]; then echo "  $n ($var=1)"; else echo "  $n (bundled)"; fi
  done
  local skipped
  skipped="$(grep -E '^SKIPPED' "$log" | sort -u || true)"
  if [ -n "$skipped" ]; then
    echo "Not covered by this run (other engines' tests in the same packages, or matrix paths to them):"
    printf '%s\n' "$skipped" | sed 's/^/  /'
  fi
  if [ "$status" = 0 ]; then echo "PASSED"; else echo "FAILED"; fi
  return "$status"
}

cmd_available() {
  local required=() n ready=() missing=()
  while [ $# -gt 0 ]; do
    case "$1" in
      --require) [ $# -ge 2 ] || usage; [ -n "$(line_of "$2")" ] || { echo "unknown engine: $2" >&2; exit 64; }; required+=("$2"); shift 2 ;;
      *) usage ;;
    esac
  done
  for n in "${required[@]}"; do
    [ -n "$(configured "$n")" ] || { echo "MISSING (required): $n — set $(how_to "$n")" >&2; missing+=("$n"); }
  done
  [ "${#missing[@]}" = 0 ] || exit 2
  for n in $(names); do
    if [ -n "$(configured "$n")" ]; then ready+=("$n"); else echo "SKIP: $n is not configured (set $(how_to "$n")); it is not covered by this run"; fi
  done
  # Engines sharing a REQUIRE variable run only when all of them are configured (see run_engines).
  local runnable=() var o ok
  for n in "${ready[@]}"; do
    var="$(field "$(line_of "$n")" 4)"
    ok=1
    for o in $(printf '%s\n' "$ENGINES" | awk -F'|' -v v="$var" '$4 == v && v != "" {print $1}'); do
      [ -n "$(configured "$o")" ] || ok=0
    done
    if [ "$ok" = 1 ]; then runnable+=("$n"); else echo "SKIP: $n shares $var with an engine that is not configured; it is not covered by this run"; fi
  done
  run_engines "${runnable[@]}"
}

case "${1:-}" in
  list) shift; cmd_list "$@" ;;
  ci) cmd_ci ;;
  run) shift; [ $# -gt 0 ] || usage; run_engines "$@" ;;
  available) shift; cmd_available "$@" ;;
  *) usage ;;
esac
