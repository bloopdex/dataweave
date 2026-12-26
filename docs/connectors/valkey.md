# Valkey

| | |
|---|---|
| Spec engine | `valkey` |
| Connector | `weftcheck-redis`, the same adapter as Redis (docs/connectors/redis.md) |
| Tested against | Valkey 9.2.2, standalone, from the official Linux build (`valkey-9.2.2-noble-x86_64`, SHA-256 checked against the published checksum) |
| Source | limited: as for Redis |
| Destination | limited: as for Redis |
| Paths | Valkey → Valkey, Valkey → Redis, Redis → Valkey (docs/compatibility.md) |

Valkey is a fork of Redis 7.2.4 (BSD-3-Clause), maintained by the Linux Foundation. Weftcheck treats it as its own
engine. It is identified on connect, has its own tested version, and paths to and from it are listed and tested
separately. It shares the Redis adapter, mapping, limits and documentation, because the commands Weftcheck uses
behave the same on both.

To run the tests, point `WEFTCHECK_VALKEY_BIN` at the directory holding `valkey-server` and set
`WEFTCHECK_REQUIRE_VALKEY=1`. There is no Windows build, so the Windows CI job and a Windows workstation print
`SKIPPED`.

```toml
[destination]
engine = "valkey"
url = "valkey://writer@cache.internal:6379/0"   # redis:// is accepted too
password_env = "WEFT_DESTINATION_PASSWORD"
keyspaces = { sessions = "session:" }
```

## Compatibility investigation

What was checked, and how it shows in the tests (`crates/weftcheck-redis/tests/redis.rs`, run on both servers and
across them):

| Area | Finding |
|---|---|
| Protocol | RESP2 and RESP3, as in Redis. Weftcheck uses RESP2. |
| Identification | `INFO server` reports `server_name:valkey` and `valkey_version`; it also reports `redis_version:7.2.4` for client compatibility, so the version is read from `valkey_version`. Redis reports neither `server_name` nor `valkey_version`. A server named as the wrong engine is refused with the right one in the hint (tested both ways). |
| Versions | Valkey 7.2 or later (`PEXPIRETIME`, `XSETID … ENTRIESADDED … MAXDELETEDID` exist from 7.0). Tested: 9.2.2. |
| Types | string, hash, list, set, zset and stream behave identically for every command Weftcheck uses. Redis 8 adds types Valkey lacks (vector sets; JSON, time series and probabilistic types as modules); Weftcheck refuses them on both. |
| Hash field expiry | Redis 7.4 and Valkey 9.0 both have per-field expiry (`HPEXPIRETIME`). Weftcheck refuses such hashes on both (tested). |
| Score formatting | Weftcheck reads scores as doubles and writes them back from the double, so a difference in how the two servers print a score cannot show as a data difference. Infinite, tied, negative-zero, tiny and huge scores are in the cross-engine fixture. |
| Scripting | `EVAL` with Lua 5.1 and `redis.call`, `redis.error_reply` and `pcall`, which both accept. |
| ACL | Same model and categories. The least-privilege rules in docs/connectors/redis.md are tested on both. |
| TLS | Same options (`tls-port`, `tls-cert-file`, `tls-ca-cert-file`). The official Valkey build links OpenSSL 3, and the test kit's TLS port is tested on both, including `verify-full` against the server's own CA and refusal without it. |
| Cluster | Both have cluster mode, reported by `cluster_enabled:1`. It is refused on both. |

No property was found that one engine keeps and the other loses for the six supported types. The cross-engine paths
are therefore listed with the same notes as the same-engine paths: "limited" because of what both lack (snapshot
reads, consumer groups), not because of a difference between them. Valkey and Redis may diverge further: each
release is a new tested version, not an assumption.
