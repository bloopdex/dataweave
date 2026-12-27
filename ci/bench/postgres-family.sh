#!/usr/bin/env bash
# Copy and verification time between PostgreSQL and YugabyteDB, with YugabyteDB keys range- or hash-sharded, through
# the release `weftcheck` binary (docs/3.1/benchmarks.md). Also times key-range pages on a hash and a range key: the
# measurement behind E122. Linux only: needs Docker, cargo, and the runner's PostgreSQL service (GitHub's
# ubuntu-24.04 image has one). Every server is local and throwaway; the passwords are fixed bench-only values.
#
# It sets the PostgreSQL service's postgres password to a public value, so it runs only on a throwaway CI machine
# (CI=true), unless WEFTCHECK_BENCH_THROWAWAY_HOST=1 says this machine is one.
#
# Usage: ci/bench/postgres-family.sh [ROWS] [REPEATS]
set -euo pipefail
if [ "${CI:-}" != true ] && [ "${WEFTCHECK_BENCH_THROWAWAY_HOST:-}" != 1 ]; then
  echo "refusing: this changes the local PostgreSQL superuser password; run it in CI, or set WEFTCHECK_BENCH_THROWAWAY_HOST=1 on a throwaway machine" >&2
  exit 64
fi
ROWS=${1:-200000}
REPEATS=${2:-3}
IMG=yugabytedb/yugabyte:2026.1.3.3-b3@sha256:5a7ac6780b76cc4953b5d1eabf9112c77d551a3eaf1af08742181c2e40919383
PW=bench-only-pw
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
work="$(mktemp -d)"
trap 'docker rm -f ybbench >/dev/null 2>&1 || true; rm -rf "$work"' EXIT
export BENCH_PW=$PW

echo "## build"
cargo build --release -q -p weftcheck-cli --manifest-path "$root/Cargo.toml"
W="${CARGO_TARGET_DIR:-$root/target}/release/weftcheck"
"$W" --version

echo "## PostgreSQL (the runner's service)"
sudo systemctl start postgresql.service
sudo -u postgres psql -qc "ALTER USER postgres PASSWORD '$PW'"
pg() { PGPASSWORD=$PW psql -h 127.0.0.1 -U postgres -v ON_ERROR_STOP=1 -qAt "$@"; }
pg -d postgres -c 'SELECT version()'

echo "## YugabyteDB (one node, secure mode)"
docker run -d --name ybbench --network host "$IMG" \
  bin/yugabyted start --secure --background=false --advertise_address=127.0.0.1 >/dev/null
# Statements on stdin, as the superuser, inside the container (its generated password stays there).
yb() {
  docker exec -i ybbench sh -c 'PGPASSWORD="$(sed -n "s/^Password: //p" /home/yugabyte/var/data/yugabyted_credentials.txt | head -1)" \
    exec bin/ysqlsh "host=127.0.0.1 port=5433 user=yugabyte sslmode=require dbname=$1" -v ON_ERROR_STOP=1 -qAt -f -' sh "$1"
}
for i in $(seq 1 120); do
  echo 'SELECT 1' | yb yugabyte >/dev/null 2>&1 && break
  [ "$i" = 120 ] && { docker logs ybbench 2>&1 | tail -40; exit 1; }
  sleep 2
done
echo "CREATE ROLE bench LOGIN SUPERUSER PASSWORD '$PW'" | yb yugabyte
docker cp ybbench:/home/yugabyte/var/certs/ca.crt "$work/ca.crt" >/dev/null
echo 'SELECT version()' | yb yugabyte

echo "## machine"
uname -sr
echo "cpus: $(nproc); $(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2-)"
free -g | awk '/^Mem/ {print "memory: " $2 " GiB"}'
echo "rows: $ROWS; repeats: $REPEATS; batch_size: 1000"

ddl() { # ENGINE KEY: KEY is range or hash (YugabyteDB only)
  local pk="id"
  [ "$1:$2" = "yb:range" ] && pk="id ASC"
  echo "CREATE TABLE t (id bigint, a varchar(64) NOT NULL, b numeric(12,2) NOT NULL, c timestamptz NOT NULL, d jsonb,
    PRIMARY KEY ($pk));"
}
DATA="INSERT INTO t SELECT g, md5(g::text) || '-x', g * 0.01, TIMESTAMPTZ '2024-01-01 00:00:00+00' + g * INTERVAL '1 second',
  jsonb_build_object('g', g, 'tag', 'v' || (g % 97)) FROM generate_series(1, $ROWS) AS g;"

create() { # ENGINE KEY NAME [data]
  if [ "$1" = pg ]; then
    pg -d postgres -c "CREATE DATABASE $3"
    { ddl pg "$2"; if [ -n "${4:-}" ]; then echo "$DATA"; fi; } | pg -d "$3"
  else
    echo "CREATE DATABASE $3" | yb yugabyte
    { ddl yb "$2"; if [ -n "${4:-}" ]; then echo "$DATA"; fi; } | yb "$3"
  fi
}

endpoint() { # ENGINE NAME
  if [ "$1" = pg ]; then
    printf 'engine = "postgres"\nurl = "postgresql://postgres@127.0.0.1:5432/%s"\npassword_env = "BENCH_PW"\ntls = "disable"\n' "$2"
  else
    printf 'engine = "yugabytedb"\nurl = "postgresql://bench@127.0.0.1:5433/%s"\npassword_env = "BENCH_PW"\ntls = "verify-full"\nca_file = "%s"\n' "$2" "$work/ca.crt"
  fi
}

create pg - src_pg data
create yb range src_yb data

echo "## key-range pages: 20 pages of 1000 rows by key, as a source read does"
for key in range hash; do
  create yb "$key" "pages_$key" data
  echo "DO \$\$ DECLARE t0 timestamptz := clock_timestamp(); n bigint := 0; r record; BEGIN
    FOR p IN 0..19 LOOP
      FOR r IN EXECUTE format('SELECT id FROM t WHERE id > %s ORDER BY id LIMIT 1000', p * 1000) LOOP n := n + 1; END LOOP;
    END LOOP;
    RAISE NOTICE 'page-bench key=$key rows=% ms=%', n, round(extract(epoch FROM clock_timestamp() - t0) * 1000);
  END \$\$;" | yb "pages_$key" 2>&1 | grep -o 'page-bench.*'
  echo "EXPLAIN (ANALYZE, COSTS OFF) SELECT id FROM t WHERE id > 100000 ORDER BY id LIMIT 1000" | yb "pages_$key" | sed "s/^/  $key: /"
done

echo "## copy and verify"
echo "case|repeat|rows|run_s|verify_s"
n=0
for c in "pg - pg -" "pg - yb hash" "pg - yb range" "yb range pg -" "yb range yb hash" "yb range yb range"; do
  read -r se sk de dk <<<"$c"
  src="src_$se"
  for r in $(seq 1 "$REPEATS"); do
    n=$((n + 1))
    dst="d$n"
    create "$de" "$dk" "$dst"
    spec="$work/$dst.toml"
    label="$se$([ "$sk" = - ] || echo "($sk)")→$de$([ "$dk" = - ] || echo "($dk)")"
    {
      printf 'version = 1\n[source]\n'; endpoint "$se" "$src"
      printf '[destination]\n'; endpoint "$de" "$dst"
      printf '[run]\nbatch_size = 1000\n\n[[target]]\ntable = "t"\nfrom = "t"\n[target.columns]\n'
      printf 'id = "id"\na = "a"\nb = "b"\nc = "c"\nd = "d"\n'
    } >"$spec"
    t0=$(date +%s.%N)
    "$W" run "$spec" --no-verify >"$work/$dst.run.log" 2>&1 || { echo "run failed: $label"; cat "$work/$dst.run.log"; exit 1; }
    t1=$(date +%s.%N)
    "$W" verify "$spec" >"$work/$dst.verify.log" 2>&1 || { echo "verify failed: $label"; cat "$work/$dst.verify.log"; exit 1; }
    t2=$(date +%s.%N)
    printf '%s|%s|%s|%.2f|%.2f\n' "$label" "$r" "$ROWS" "$(echo "$t1 - $t0" | bc)" "$(echo "$t2 - $t1" | bc)"
  done
done
