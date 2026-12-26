//! The Redis and Valkey connector against real servers (CI: Redis built from the release tarball, Valkey's official
//! Linux build): every type round-trips byte for byte with its absolute expiry time, between the two engines in
//! both directions too, checked with the servers' own commands; verification finds each kind of corruption and
//! reports source drift (keys changed, added, removed or expired after the copy) as not established; existing keys
//! are never overwritten, a failed batch leaves nothing behind, unrelated keys are never touched; passwords, TLS
//! without plaintext fallback, least-privilege ACL users, engine identification; size limits and hash field expiry
//! times are refused.

use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use weftcheck_core::adapter::{Destination, Source};
use weftcheck_core::events::NullSink;
use weftcheck_core::spec::{self, Secret, Spec, TlsMode};
use weftcheck_core::verify::Status;
use weftcheck_core::{ErrorKind, plan, run, verify};
use weftcheck_redis::{RedisDestination, RedisSource};
use weftcheck_testkit::redis::{Flavor, KvServer, READER_COMMANDS, TEST_PASSWORD, TEST_USER};

type Conn = redis::Connection;

const APP: &str = "{ app = \"app:\" }";

fn endpoint(s: &KvServer, user: &str, db: u32) -> String {
    format!(
        "engine = \"{}\"\nurl = \"{}\"\ntls = \"disable\"\nkeyspaces = {APP}\n",
        s.flavor.engine(),
        s.url(user, db)
    )
}

const TARGET: &str = "[[target]]\ntable = \"app\"\nfrom = \"app\"\n[target.columns]\nkey = \"key\"\ntype = \"type\"\n\
                      value = \"value\"\nexpires_at = \"expires_at\"\n";

fn load(text: &str) -> Spec {
    let mut s = spec::parse(text, None).unwrap_or_else(|e| panic!("{e:?}\n{text}"));
    for ep in [&mut s.source, &mut s.destination] {
        ep.password = Some(Secret::new(TEST_PASSWORD));
    }
    s
}

fn spec_between(a: (&KvServer, u32), b: (&KvServer, u32), run: &str) -> Spec {
    load(&format!(
        "version = 1\n[source]\n{}[destination]\n{}{run}{TARGET}",
        endpoint(a.0, TEST_USER, a.1),
        endpoint(b.0, TEST_USER, b.1)
    ))
}

struct Opened {
    src: RedisSource,
    dst: RedisDestination,
    plan: plan::Plan,
}

fn open(spec: &Spec) -> weftcheck_core::Result<Opened> {
    let mut src = RedisSource::connect(&spec.source)?;
    let mut dst = RedisDestination::connect(&spec.destination)?;
    let (s, d) = (src.discover()?, dst.discover()?);
    let plan = plan::compile(spec, &s, &d)?;
    Ok(Opened { src, dst, plan })
}

fn copy(spec: &Spec) -> (Opened, run::RunReport) {
    let mut o = open(spec).unwrap_or_else(|e| panic!("open: {e:?}"));
    let r = run::run(spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_or_else(|e| panic!("run: {e:?}"));
    (o, r)
}

fn check(spec: &Spec, o: &mut Opened, r: &run::RunReport) -> verify::Verification {
    verify::verify(spec, &o.plan, Some(&r.run_id), &mut o.src, &mut o.dst, &mut NullSink)
        .unwrap_or_else(|e| panic!("verify: {e:?}"))
}

/// The keys of the `app` keyspace (the ledger's `weftcheck:` keys left out).
fn app_keys(c: &mut Conn) -> Vec<Vec<u8>> {
    keys(c).into_iter().filter(|k| k.starts_with(b"app:")).collect()
}

/// Every key (SCAN, never KEYS), sorted.
fn keys(c: &mut Conn) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut cursor = 0u64;
    loop {
        let (next, page): (u64, Vec<Vec<u8>>) = redis::cmd("SCAN").arg(cursor).arg("COUNT").arg(1000).query(c).unwrap();
        out.extend(page);
        if next == 0 {
            break;
        }
        cursor = next;
    }
    out.sort();
    out.dedup();
    out
}

fn pairs(flat: Vec<redis::Value>) -> Vec<(String, redis::Value)> {
    flat.chunks(2)
        .map(|c| (redis::from_redis_value_ref::<String>(&c[0]).unwrap(), c[1].clone()))
        .collect()
}

/// A key as the server itself reports it, independent of the connector: type, absolute expiry time, and contents
/// (hash fields and set members sorted, list and sorted-set order kept, scores as doubles, stream entries with
/// their IDs and the stream's ID counters).
fn describe(c: &mut Conn, key: &[u8]) -> String {
    let ty: String = redis::cmd("TYPE").arg(key).query(c).unwrap();
    let exp: i64 = redis::cmd("PEXPIRETIME").arg(key).query(c).unwrap();
    let flat = |c: &mut Conn, cmd: &mut redis::Cmd| -> Vec<Vec<u8>> { cmd.query(c).unwrap() };
    let body = match ty.as_str() {
        "string" => format!("{:?}", redis::cmd("GET").arg(key).query::<Vec<u8>>(c).unwrap()),
        "hash" => {
            let f = flat(c, redis::cmd("HGETALL").arg(key));
            let mut p: Vec<&[Vec<u8>]> = f.chunks(2).collect();
            p.sort();
            format!("{p:?}")
        }
        "list" => format!("{:?}", flat(c, redis::cmd("LRANGE").arg(key).arg(0).arg(-1))),
        "set" => {
            let mut m = flat(c, redis::cmd("SMEMBERS").arg(key));
            m.sort();
            format!("{m:?}")
        }
        "zset" => {
            let f = flat(c, redis::cmd("ZRANGE").arg(key).arg(0).arg(-1).arg("WITHSCORES"));
            let p: Vec<(&Vec<u8>, u64)> = f
                .chunks(2)
                .map(|p| (&p[0], String::from_utf8_lossy(&p[1]).parse::<f64>().unwrap().to_bits()))
                .collect();
            format!("{p:?}")
        }
        "stream" => {
            let entries: redis::Value = redis::cmd("XRANGE").arg(key).arg("-").arg("+").query(c).unwrap();
            let info = pairs(redis::cmd("XINFO").arg("STREAM").arg(key).query(c).unwrap());
            let keep = ["length", "last-generated-id", "entries-added", "max-deleted-entry-id"];
            let info: Vec<_> = info.into_iter().filter(|(k, _)| keep.contains(&k.as_str())).collect();
            format!("{entries:?} {info:?}")
        }
        other => panic!("unexpected type {other}"),
    };
    format!("{ty} expires {exp} {body}")
}

/// Every key under `prefix`, described.
fn contents(c: &mut Conn, prefix: &[u8]) -> BTreeMap<Vec<u8>, String> {
    keys(c)
        .into_iter()
        .filter(|k| k.starts_with(prefix))
        .map(|k| {
            let d = describe(c, &k);
            (k, d)
        })
        .collect()
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
}

/// One key of every type and the edge cases of each: empty, binary and Unicode values, numeric-looking text,
/// a 1 MiB binary string, a 20,000-element list, duplicates in lists and stream entries, infinite and tied
/// scores, a stream with deleted entries, an empty stream that remembers its last ID, keys with expiry times, and
/// a key outside the keyspace.
fn fixture(c: &mut Conn) {
    let big: Vec<u8> = (0..1u32 << 20).map(|i| (i % 251) as u8).collect();
    let long: Vec<String> = (0..20_000).map(|i| i.to_string()).collect();
    redis::pipe()
        .cmd("SET")
        .arg("app:s:empty")
        .arg("")
        .cmd("SET")
        .arg("app:s:bin")
        .arg(&[0u8, 255, 254, 10][..])
        .cmd("SET")
        .arg("app:s:uni")
        .arg("zoë 🌍 \"q\" 'x' \\")
        .cmd("SET")
        .arg("app:s:num")
        .arg("007")
        .cmd("SET")
        .arg("app:s:big")
        .arg(big)
        .cmd("SET")
        .arg(&b"app:\xff\x00key"[..])
        .arg("binary key")
        .cmd("HSET")
        .arg("app:h")
        .arg("f1")
        .arg("v1")
        .arg("")
        .arg("empty field name")
        .arg("n")
        .arg("")
        .arg(&[0xffu8][..])
        .arg(&[0xfeu8][..])
        .cmd("RPUSH")
        .arg("app:l")
        .arg("b")
        .arg("a")
        .arg("b")
        .arg("")
        .cmd("RPUSH")
        .arg("app:l:big")
        .arg(long)
        .cmd("SADD")
        .arg("app:set")
        .arg("x")
        .arg("y")
        .arg(&[0xfeu8][..])
        .arg("")
        .cmd("ZADD")
        .arg("app:z")
        .arg("1.5")
        .arg("a")
        .arg("-inf")
        .arg("b")
        .arg("+inf")
        .arg("c")
        .arg("0.1")
        .arg("d")
        .arg("1.5")
        .arg("e")
        .arg("-0")
        .arg("f")
        .arg("1e300")
        .arg("g")
        .arg("5e-324")
        .arg("h")
        .cmd("XADD")
        .arg("app:x")
        .arg("1-1")
        .arg("f")
        .arg("v")
        .cmd("XADD")
        .arg("app:x")
        .arg("1-2")
        .arg("a")
        .arg("1")
        .arg("b")
        .arg(&[0xffu8][..])
        .cmd("XADD")
        .arg("app:x")
        .arg("2-0")
        .arg("a")
        .arg("1")
        .arg("a")
        .arg("2")
        .cmd("XDEL")
        .arg("app:x")
        .arg("1-2")
        .cmd("XADD")
        .arg("app:x:empty")
        .arg("5-0")
        .arg("f")
        .arg("v")
        .cmd("XDEL")
        .arg("app:x:empty")
        .arg("5-0")
        // Empty streams whose max deleted ID is 0-0: never written to (MKSTREAM), and trimmed to nothing.
        .cmd("XGROUP")
        .arg("CREATE")
        .arg("app:x:mk")
        .arg("g")
        .arg("$")
        .arg("MKSTREAM")
        .cmd("XADD")
        .arg("app:x:trim")
        .arg("3-0")
        .arg("f")
        .arg("v")
        .cmd("XTRIM")
        .arg("app:x:trim")
        .arg("MAXLEN")
        .arg(0)
        .cmd("SET")
        .arg("app:ttl")
        .arg("soon")
        .arg("PX")
        .arg(3_600_000)
        .cmd("HSET")
        .arg("app:ttl:h")
        .arg("f")
        .arg("v")
        .cmd("PEXPIREAT")
        .arg("app:ttl:h")
        .arg(4_102_444_800_123i64)
        .cmd("SET")
        .arg("out:scope")
        .arg("not copied")
        .query::<()>(c)
        .unwrap();
}

fn same_contents(src: &KvServer, sdb: u32, dst: &KvServer, ddb: u32) {
    let (a, b) = (
        contents(&mut src.conn(sdb), b"app:"),
        contents(&mut dst.conn(ddb), b"app:"),
    );
    assert_eq!(a.len(), 17, "the fixture");
    assert_eq!(
        a.keys().collect::<Vec<_>>(),
        b.keys().collect::<Vec<_>>(),
        "the same keys"
    );
    for (k, v) in &a {
        assert_eq!(Some(v), b.get(k), "key {:?}", String::from_utf8_lossy(k));
    }
}

/// The fixture copied from `a` to `b`, checked by Weftcheck and by the servers' own commands.
fn round_trip(a: &KvServer, b: &KvServer) {
    let (sdb, ddb) = (a.create_database(), b.create_database());
    fixture(&mut a.conn(sdb));
    let mut dc = b.conn(ddb);
    // Unrelated keys in the destination are neither read nor touched.
    let _: () = redis::cmd("SET").arg("other:keep").arg("mine").query(&mut dc).unwrap();
    let spec = spec_between(
        (a, sdb),
        (b, ddb),
        "[run]\nbatch_size = 4\nallow_nonempty_destination = true\n",
    );
    let (mut o, r) = copy(&spec);
    assert_eq!(r.targets[0].written, 17);
    let v = check(&spec, &mut o, &r);
    assert_eq!(v.status, Status::Passed, "{:#}", v.report);
    same_contents(a, sdb, b, ddb);

    let all = keys(&mut dc);
    let left: Vec<String> = all
        .iter()
        .filter(|k| !k.starts_with(b"app:") && !k.starts_with(b"weftcheck:"))
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .collect();
    assert_eq!(left, ["other:keep"], "nothing outside the keyspace is written");
    let kept: String = redis::cmd("GET").arg("other:keep").query(&mut dc).unwrap();
    assert_eq!(kept, "mine");
    // The run lock is released when the destination is closed.
    drop(o);
    let lock: Option<String> = redis::cmd("GET").arg("weftcheck:lock").query(&mut dc).unwrap();
    assert_eq!(lock, None);
}

#[test]
fn every_type_round_trips_within_and_between_redis_and_valkey() {
    let Some(redis) = KvServer::start(Flavor::Redis) else {
        return;
    };
    round_trip(&redis, &redis);
    let Some(valkey) = KvServer::start(Flavor::Valkey) else {
        return;
    };
    round_trip(&valkey, &valkey);
    round_trip(&redis, &valkey);
    round_trip(&valkey, &redis);
    eprintln!("ok: redis→redis, valkey→valkey, redis→valkey, valkey→redis: 17 keys of every type, byte for byte");
}

fn each_flavor(test: impl Fn(&KvServer)) {
    for f in [Flavor::Redis, Flavor::Valkey] {
        if let Some(s) = KvServer::start(f) {
            test(&s);
            eprintln!("ok: {}", f.engine());
        }
    }
}

/// A small copy, verified, ready to be damaged.
fn small(s: &KvServer) -> (Spec, Opened, run::RunReport, u32) {
    let (sdb, ddb) = (s.create_database(), s.create_database());
    redis::pipe()
        .cmd("SET")
        .arg("app:s")
        .arg("v")
        .arg("PX")
        .arg(3_600_000)
        .cmd("SET")
        .arg("app:p")
        .arg("persistent")
        .cmd("HSET")
        .arg("app:h")
        .arg("f1")
        .arg("v1")
        .arg("f2")
        .arg("v2")
        .cmd("RPUSH")
        .arg("app:l")
        .arg("a")
        .arg("b")
        .arg("c")
        .cmd("SADD")
        .arg("app:set")
        .arg("x")
        .arg("y")
        .cmd("ZADD")
        .arg("app:z")
        .arg("1")
        .arg("a")
        .arg("2")
        .arg("b")
        .cmd("XADD")
        .arg("app:x")
        .arg("1-1")
        .arg("f")
        .arg("v")
        .query::<()>(&mut s.conn(sdb))
        .unwrap();
    let spec = spec_between((s, sdb), (s, ddb), "");
    let (mut o, r) = copy(&spec);
    let v = check(&spec, &mut o, &r);
    assert_eq!(v.status, Status::Passed, "{:#}", v.report);
    (spec, o, r, ddb)
}

#[test]
fn verification_finds_every_kind_of_corruption() {
    each_flavor(|s| {
        // (what is damaged, the commands that damage it, the discrepancy kind, the changed columns)
        type Case<'a> = (&'a str, &'a [&'a [&'a str]], &'a str, &'a [&'a str]);
        let cases: &[Case] = &[
            (
                "string value",
                &[&["SET", "app:s", "w", "KEEPTTL"]],
                "changed",
                &["value"],
            ),
            (
                "hash field",
                &[&["HSET", "app:h", "f2", "tampered"]],
                "changed",
                &["value"],
            ),
            (
                "extra hash field",
                &[&["HSET", "app:h", "f3", "v3"]],
                "changed",
                &["value"],
            ),
            (
                "list order",
                &[&["LSET", "app:l", "0", "b"], &["LSET", "app:l", "1", "a"]],
                "changed",
                &["value"],
            ),
            ("set membership", &[&["SREM", "app:set", "y"]], "changed", &["value"]),
            ("zset score", &[&["ZADD", "app:z", "1.5", "a"]], "changed", &["value"]),
            ("zset member", &[&["ZADD", "app:z", "3", "c"]], "changed", &["value"]),
            (
                "stream entry",
                &[&["XADD", "app:x", "2-0", "f", "v"]],
                "changed",
                &["value"],
            ),
            (
                "stream ID counter",
                &[&["XSETID", "app:x", "9-0"]],
                "changed",
                &["value"],
            ),
            (
                "expiry time",
                &[&["PEXPIRE", "app:s", "7200000"]],
                "changed",
                &["expires_at"],
            ),
            (
                "persistent key given a TTL",
                &[&["PEXPIRE", "app:p", "7200000"]],
                "changed",
                &["expires_at"],
            ),
            ("expiry removed", &[&["PERSIST", "app:s"]], "changed", &["expires_at"]),
            (
                "type",
                &[&["DEL", "app:p"], &["RPUSH", "app:p", "persistent"]],
                "changed",
                &["type", "value"],
            ),
            ("missing key", &[&["DEL", "app:h"]], "missing", &[]),
            ("unexpected key", &[&["SET", "app:new", "x"]], "extra", &[]),
        ];
        for (what, cmds, kind, cols) in cases {
            let (spec, mut o, r, ddb) = small(s);
            let mut c = s.conn(ddb);
            for args in *cmds {
                let mut cmd = redis::cmd(args[0]);
                for a in &args[1..] {
                    cmd.arg(*a);
                }
                let _: redis::Value = cmd.query(&mut c).unwrap_or_else(|e| panic!("{what}: {e}"));
            }
            let v = check(&spec, &mut o, &r);
            assert_eq!(v.status, Status::Failed, "{what}: {:#}", v.report);
            let d = &v.report["targets"][0]["discrepancies"];
            let found = d[kind].as_array().unwrap();
            assert_eq!(found.len(), 1, "{what}: {d:#}");
            if *kind == "changed" {
                let got: Vec<&str> = found[0]["columns"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|c| c.as_str().unwrap())
                    .collect();
                assert_eq!(got, *cols, "{what}: {d:#}");
            }
            for other in ["missing", "extra", "changed", "duplicate"]
                .iter()
                .filter(|k| *k != kind)
            {
                assert!(d[other].as_array().unwrap().is_empty(), "{what}: {d:#}");
            }
            // The report names keys, never values.
            assert!(!v.report.to_string().contains("tampered"), "{what}");
        }
        // Keys outside the keyspace are not Weftcheck's: changing them changes nothing.
        let (spec, mut o, r, ddb) = small(s);
        let _: () = redis::cmd("SET")
            .arg("other:k")
            .arg("x")
            .query(&mut s.conn(ddb))
            .unwrap();
        assert_eq!(check(&spec, &mut o, &r).status, Status::Passed);
    });
}

#[test]
fn a_source_changed_after_the_copy_is_not_verified() {
    each_flavor(|s| {
        let cases: &[(&str, &[&str])] = &[
            ("value changed", &["SET", "app:s", "w", "KEEPTTL"]),
            ("key added", &["SET", "app:zz", "new"]),
            ("key added inside the range", &["SET", "app:i", "new"]),
            ("key removed", &["DEL", "app:l"]),
            ("expiry changed", &["PEXPIRE", "app:p", "7200000"]),
        ];
        for (what, args) in cases {
            let (spec, mut o, r, _) = small(s);
            let sdb = match &spec.source.location {
                spec::Location::Server(u) => u.database.parse::<u32>().unwrap(),
                _ => unreachable!(),
            };
            let mut cmd = redis::cmd(args[0]);
            for a in &args[1..] {
                cmd.arg(*a);
            }
            let _: redis::Value = cmd.query(&mut s.conn(sdb)).unwrap();
            let v = check(&spec, &mut o, &r);
            assert_eq!(v.status, Status::NotEstablished, "{what}: {:#}", v.report);
        }
    });
}

#[test]
fn keys_keep_their_absolute_expiry_and_expire_on_both_sides() {
    each_flavor(|s| {
        let (sdb, ddb) = (s.create_database(), s.create_database());
        let ttl = 3_000;
        let start = Instant::now();
        let at = now_ms() + ttl;
        redis::pipe()
            .cmd("SET")
            .arg("app:brief")
            .arg("v")
            .arg("PXAT")
            .arg(at)
            .cmd("SET")
            .arg("app:stays")
            .arg("v")
            .query::<()>(&mut s.conn(sdb))
            .unwrap();
        let spec = spec_between((s, sdb), (s, ddb), "");
        let (mut o, r) = copy(&spec);
        assert!(
            start.elapsed() < Duration::from_millis(ttl as u64 - 500),
            "the copy was too slow for this test"
        );
        let mut dc = s.conn(ddb);
        // Copied as the same instant: the tolerance is zero, however long the copy took.
        let exp: i64 = redis::cmd("PEXPIRETIME").arg("app:brief").query(&mut dc).unwrap();
        assert_eq!(exp, at);
        let persistent: i64 = redis::cmd("PEXPIRETIME").arg("app:stays").query(&mut dc).unwrap();
        assert_eq!(persistent, -1, "a key without an expiry time stays without one");
        assert_eq!(check(&spec, &mut o, &r).status, Status::Passed);

        // Once it expires it is gone from both: the source changed after the copy, so nothing is claimed.
        std::thread::sleep(Duration::from_millis(ttl as u64 + 300).saturating_sub(start.elapsed()));
        let gone: i64 = redis::cmd("EXISTS").arg("app:brief").query(&mut dc).unwrap();
        assert_eq!(gone, 0);
        let v = check(&spec, &mut o, &r);
        assert_eq!(v.status, Status::NotEstablished, "{:#}", v.report);
    });
}

#[test]
fn many_keys_are_paged_through_scan() {
    each_flavor(|s| {
        let (sdb, ddb) = (s.create_database(), s.create_database());
        let mut p = redis::pipe();
        for i in 0..20_000 {
            p.cmd("SET").arg(format!("app:{i:05}")).arg(i).ignore();
        }
        for i in 0..5_000 {
            p.cmd("SET").arg(format!("noise:{i}")).arg(i).ignore();
        }
        p.query::<()>(&mut s.conn(sdb)).unwrap();
        let spec = spec_between((s, sdb), (s, ddb), "[run]\nbatch_size = 997\n");
        let (mut o, r) = copy(&spec);
        assert_eq!(r.targets[0].written, 20_000);
        let v = check(&spec, &mut o, &r);
        assert_eq!(v.status, Status::Passed, "{:#}", v.report);
        assert_eq!(v.report["targets"][0]["actual_rows"], 20_000);

        // An empty keyspace copies nothing and verifies.
        let (e1, e2) = (s.create_database(), s.create_database());
        let spec = spec_between((s, e1), (s, e2), "");
        let (mut o, r) = copy(&spec);
        assert_eq!(r.targets[0].written, 0);
        assert_eq!(check(&spec, &mut o, &r).status, Status::Passed);
    });
}

#[test]
fn existing_keys_are_never_overwritten_and_a_failed_batch_leaves_nothing() {
    each_flavor(|s| {
        let (sdb, ddb) = (s.create_database(), s.create_database());
        redis::pipe()
            .cmd("SET")
            .arg("app:a")
            .arg("1")
            .cmd("SET")
            .arg("app:b")
            .arg("2")
            .cmd("SET")
            .arg("app:c")
            .arg("3")
            .cmd("SET")
            .arg("app:d")
            .arg("4")
            .cmd("XADD")
            .arg("app:e")
            .arg("1-1")
            .arg("f")
            .arg("v")
            .query::<()>(&mut s.conn(sdb))
            .unwrap();
        let mut dc = s.conn(ddb);
        let _: () = redis::cmd("SET").arg("app:c").arg("theirs").query(&mut dc).unwrap();

        // A keyspace with keys in it is refused unless the spec allows it.
        let spec = spec_between((s, sdb), (s, ddb), "[run]\nbatch_size = 2\n");
        let mut o = open(&spec).unwrap();
        let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Precondition, "{}", e.message);
        // Only Weftcheck's own ledger keys may have been created.
        assert_eq!(app_keys(&mut dc), [b"app:c".to_vec()], "nothing was written");
        drop(o);

        // Allowed: the batch holding app:c stops at the existing key and writes nothing of itself.
        let spec = spec_between(
            (s, sdb),
            (s, ddb),
            "[run]\nbatch_size = 2\nallow_nonempty_destination = true\n",
        );
        let mut o = open(&spec).unwrap();
        let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
        assert!(e.message.contains("already exists"), "{}", e.message);
        assert!(!e.message.contains("app:c"), "no key names in errors: {}", e.message);
        let theirs: String = redis::cmd("GET").arg("app:c").query(&mut dc).unwrap();
        assert_eq!(theirs, "theirs");
        let app: Vec<Vec<u8>> = keys(&mut dc).into_iter().filter(|k| k.starts_with(b"app:")).collect();
        assert_eq!(
            app,
            [b"app:a".to_vec(), b"app:b".to_vec(), b"app:c".to_vec()],
            "only the first batch"
        );
        drop(o);

        // The key moved away, the run resumes from its last batch.
        let _: () = redis::cmd("DEL").arg("app:c").query(&mut dc).unwrap();
        let (mut o, r) = copy(&spec);
        assert!(r.resumed);
        assert_eq!(check(&spec, &mut o, &r).status, Status::Passed);

        // A write that fails inside a batch (here the ACL refuses XADD after two strings were written): the batch's
        // keys are deleted again and the run fails; nothing reports success.
        let (sdb, ddb) = (s.create_database(), s.create_database());
        redis::pipe()
            .cmd("SET")
            .arg("app:a")
            .arg("1")
            .cmd("SET")
            .arg("app:b")
            .arg("2")
            .cmd("XADD")
            .arg("app:x")
            .arg("1-1")
            .arg("f")
            .arg("v")
            .query::<()>(&mut s.conn(sdb))
            .unwrap();
        let writer = weftcheck_testkit::redis::WRITER_COMMANDS;
        s.acl("noxadd", &format!("~* {writer} -xadd"));
        let text = format!(
            "version = 1\n[source]\n{}[destination]\n{}{TARGET}",
            endpoint(s, TEST_USER, sdb),
            endpoint(s, "noxadd", ddb)
        );
        let spec = load(&text);
        let mut o = open(&spec).unwrap();
        let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
        // Valkey reports `NOPERM …`, Redis 8 `ERR ACL failure in script: …`.
        assert!(
            e.message.contains("WEFTCHECK write failed: NOPERM")
                || e.message.contains("WEFTCHECK write failed: ERR ACL failure in script"),
            "{}",
            e.message
        );
        assert!(
            e.hint.as_deref().unwrap_or("").contains("ACL"),
            "the refusal inside the script keeps its hint: {e:?}"
        );
        let app: Vec<Vec<u8>> = keys(&mut s.conn(ddb))
            .into_iter()
            .filter(|k| k.starts_with(b"app:"))
            .collect();
        assert!(app.is_empty(), "the failed batch's keys were removed: {app:?}");
        drop(o);
        s.acl("noxadd", &format!("~* {writer}"));
        let (mut o, r) = copy(&spec);
        assert!(r.resumed);
        assert_eq!(check(&spec, &mut o, &r).status, Status::Passed);
        drop(o);

        // A destination prefix and a source key that together spell a ledger key are refused, not written.
        let (sdb, ddb) = (s.create_database(), s.create_database());
        let _: () = redis::cmd("SET")
            .arg("xeftcheck:runs")
            .arg("not a ledger")
            .query(&mut s.conn(sdb))
            .unwrap();
        let ep = |db: u32, prefix: &str| {
            format!(
                "engine = \"{}\"\nurl = \"{}\"\ntls = \"disable\"\nkeyspaces = {{ app = \"{prefix}\" }}\n",
                s.flavor.engine(),
                s.url(TEST_USER, db)
            )
        };
        let spec = load(&format!(
            "version = 1\n[source]\n{}[destination]\n{}{TARGET}",
            ep(sdb, "x"),
            ep(ddb, "w")
        ));
        let mut o = open(&spec).unwrap();
        let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
        assert!(e.message.contains("reserved for the ledger"), "{}", e.message);
        drop(o);
        let runs: String = redis::cmd("TYPE")
            .arg("weftcheck:runs")
            .query(&mut s.conn(ddb))
            .unwrap();
        assert_eq!(runs, "list", "the ledger is intact");
    });
}

#[test]
fn one_run_at_a_time() {
    each_flavor(|s| {
        let (sdb, ddb) = (s.create_database(), s.create_database());
        let _: () = redis::cmd("SET").arg("app:a").arg("1").query(&mut s.conn(sdb)).unwrap();
        let spec = spec_between((s, sdb), (s, ddb), "");
        let mut holder = RedisDestination::connect(&spec.destination).unwrap();
        holder.lock().unwrap();
        let mut o = open(&spec).unwrap();
        let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
        assert!(e.message.contains("another Weftcheck process"), "{}", e.message);
        drop(holder);
        let (mut o, r) = copy(&spec);
        assert_eq!(check(&spec, &mut o, &r).status, Status::Passed);
    });
}

#[test]
fn passwords_tls_engines_and_least_privilege() {
    each_flavor(|s| {
        let db = s.create_database();
        let _: () = redis::cmd("SET").arg("app:a").arg("1").query(&mut s.conn(db)).unwrap();
        let base = spec_between((s, db), (s, db), "");

        let mut ep = base.source.clone();
        ep.password = Some(Secret::new("wrong-Secret-42"));
        let e = RedisSource::connect(&ep).err().expect("a wrong password must fail");
        assert!(e.message.contains("authentication failed"), "{}", e.message);
        assert!(!format!("{e:?}").contains("wrong-Secret-42"));
        ep.password = None;
        let e = RedisSource::connect(&ep).err().expect("no password must fail");
        assert!(!format!("{e:?}").contains(TEST_PASSWORD));

        // TLS: require encrypts without checking the certificate; verify-full needs the CA; neither falls back to
        // plaintext.
        let tls = |mode: &str, ca: bool| {
            let text = format!(
                "version = 1\n[source]\nengine = \"{}\"\nurl = \"{}\"\ntls = \"{mode}\"\n{}keyspaces = {APP}\n\
                 [destination]\n{}{TARGET}",
                s.flavor.engine(),
                s.tls_url(TEST_USER, db),
                if ca {
                    format!("ca_file = '{}'\n", s.ca_file().display())
                } else {
                    String::new()
                },
                endpoint(s, TEST_USER, db)
            );
            RedisSource::connect(&load(&text).source)
        };
        tls("require", false).unwrap_or_else(|e| panic!("require: {e:?}"));
        let mut src = tls("verify-full", true).unwrap_or_else(|e| panic!("verify-full: {e:?}"));
        assert!(src.discover().unwrap().tables.contains_key("app"));
        let e = tls("verify-full", false).err().expect("an untrusted certificate");
        assert_eq!(e.kind, ErrorKind::Connection, "{}", e.message);
        let mut plain = base.source.clone();
        plain.tls = TlsMode::Require;
        let e = RedisSource::connect(&plain)
            .err()
            .expect("TLS to the plaintext port fails, never downgrades");
        assert_eq!(e.kind, ErrorKind::Connection, "{}", e.message);

        // The other engine's name is refused with the right one in the hint.
        let other = if s.flavor == Flavor::Redis { "valkey" } else { "redis" };
        let text = format!(
            "version = 1\n[source]\nengine = \"{other}\"\nurl = \"redis://{TEST_USER}@127.0.0.1:{}/{db}\"\n\
             tls = \"disable\"\nkeyspaces = {APP}\n[destination]\n{}{TARGET}",
            s.port,
            endpoint(s, TEST_USER, db)
        );
        let e = RedisSource::connect(&load(&text).source)
            .err()
            .expect("engine mismatch");
        assert_eq!(e.kind, ErrorKind::Precondition);
        assert_eq!(
            e.hint.as_deref(),
            Some(format!("use engine = \"{}\"", s.flavor.engine()).as_str())
        );

        // A source needs only read commands on its own keys; such a user cannot be a destination.
        s.acl("reader", &format!("~app:* {READER_COMMANDS}"));
        let (sdb, ddb) = (db, s.create_database());
        let text = format!(
            "version = 1\n[source]\n{}[destination]\n{}{TARGET}",
            endpoint(s, "reader", sdb),
            endpoint(s, "reader", ddb)
        );
        let spec = load(&text);
        let mut o = open(&spec).unwrap();
        let rows = o.src.page(&o.plan.targets[0], None, 10).unwrap();
        assert_eq!(rows.len(), 1);
        let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
        assert!(e.hint.as_deref().unwrap_or("").contains("ACL"), "{e:?}");
        let n: i64 = redis::cmd("DBSIZE").query(&mut s.conn(ddb)).unwrap();
        assert_eq!(n, 0);
    });
}

#[test]
fn what_cannot_be_copied_is_refused_or_documented() {
    each_flavor(|s| {
        // A collection larger than one read.
        let (sdb, ddb) = (s.create_database(), s.create_database());
        let many: Vec<u32> = (0..100_001).collect();
        let _: () = redis::cmd("RPUSH")
            .arg("app:huge")
            .arg(many)
            .query::<i64>(&mut s.conn(sdb))
            .map(|_| ())
            .unwrap();
        let spec = spec_between((s, sdb), (s, ddb), "");
        let mut o = open(&spec).unwrap();
        let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Precondition);
        assert!(e.message.contains("larger than"), "{}", e.message);
        drop(o);

        // Hash fields with their own expiry times (both pinned servers have them).
        let (sdb, ddb) = (s.create_database(), s.create_database());
        let mut c = s.conn(sdb);
        let _: () = redis::cmd("HSET")
            .arg("app:h")
            .arg("f")
            .arg("v")
            .arg("g")
            .arg("w")
            .query::<i64>(&mut c)
            .map(|_| ())
            .unwrap();
        let _: redis::Value = redis::cmd("HPEXPIRE")
            .arg("app:h")
            .arg(600_000)
            .arg("FIELDS")
            .arg(1)
            .arg("g")
            .query(&mut c)
            .unwrap();
        let spec = spec_between((s, sdb), (s, ddb), "");
        let mut o = open(&spec).unwrap();
        let e = run::run(&spec, &o.plan, &mut o.src, &mut o.dst, &mut NullSink).unwrap_err();
        assert!(e.message.contains("own expiry times"), "{}", e.message);
        assert!(app_keys(&mut s.conn(ddb)).is_empty(), "nothing was written");
        drop(o);

        // Consumer groups are not copied (docs/connectors/redis.md): the entries and ID counters are.
        let (sdb, ddb) = (s.create_database(), s.create_database());
        let mut c = s.conn(sdb);
        let _: redis::Value = redis::cmd("XADD")
            .arg("app:x")
            .arg("1-1")
            .arg("f")
            .arg("v")
            .query(&mut c)
            .unwrap();
        let _: redis::Value = redis::cmd("XGROUP")
            .arg("CREATE")
            .arg("app:x")
            .arg("g")
            .arg("0")
            .query(&mut c)
            .unwrap();
        let spec = spec_between((s, sdb), (s, ddb), "");
        let (mut o, r) = copy(&spec);
        assert_eq!(check(&spec, &mut o, &r).status, Status::Passed);
        let groups: Vec<redis::Value> = redis::cmd("XINFO")
            .arg("GROUPS")
            .arg("app:x")
            .query(&mut s.conn(ddb))
            .unwrap();
        assert!(groups.is_empty());
    });
}

#[test]
fn two_source_rows_with_one_destination_key_are_refused_before_anything_is_written() {
    each_flavor(|s| {
        let (sdb, ddb) = (s.create_database(), s.create_database());
        let text = format!(
            "version = 1\n[source]\n{}[destination]\n{}{TARGET}",
            endpoint(s, TEST_USER, sdb),
            endpoint(s, TEST_USER, ddb)
        );
        let spec = load(&text);
        let mut o = open(&spec).unwrap();
        // Statically, `key = "key"` is one-to-one: the planner proves it, so no W103.
        let t = o.plan.targets[0].clone();
        assert_eq!(t.key_mapping, plan::KeyMapping::OneToOne);
        assert!(
            o.plan.warnings.iter().all(|w| w.code != "W103"),
            "{:?}",
            o.plan.warnings
        );
        // At run time, the destination refuses a batch in which two rows compute one key: without the check both
        // would pass the script's EXISTS test and the second SET would replace the first.
        o.dst.lock().unwrap();
        o.dst.ensure_ledger().unwrap();
        let row = |v: &str| {
            t.columns
                .iter()
                .map(|c| match c.name.as_str() {
                    "key" => weftcheck_core::model::Value::Bytes(b"same".to_vec()),
                    "type" => weftcheck_core::model::Value::Text("string".into()),
                    "value" => weftcheck_core::model::Value::Json(serde_json::json!(v)),
                    _ => weftcheck_core::model::Value::Null,
                })
                .collect::<Vec<_>>()
        };
        let other = || {
            let mut r = row("x");
            r[t.columns.iter().position(|c| c.name == "key").unwrap()] =
                weftcheck_core::model::Value::Bytes(b"other".to_vec());
            r
        };
        let batch = weftcheck_core::adapter::BatchRecord {
            run_id: "r-dup".into(),
            target: t.name.clone(),
            seq: 1,
            low: None,
            high: vec!["same".into()],
            read: 3,
            written: 3,
            filtered: 0,
            rejected: 0,
            fingerprint: "f".into(),
        };
        let e = o
            .dst
            .write_batch(&t, &[other(), row("first"), row("second")], &[], &batch)
            .unwrap_err();
        assert!(e.message.contains("compute the same destination key"), "{}", e.message);
        assert!(
            !e.message.contains("same\""),
            "no key value in the message: {}",
            e.message
        );
        assert!(
            app_keys(&mut s.conn(ddb)).is_empty(),
            "nothing of the batch was written"
        );
        let batches: i64 = redis::cmd("EXISTS")
            .arg("weftcheck:batches:r-dup:app")
            .query(&mut s.conn(ddb))
            .unwrap();
        assert_eq!(batches, 0, "no batch record");
        // The same batch without the duplicate is written.
        o.dst.write_batch(&t, &[other(), row("first")], &[], &batch).unwrap();
        assert_eq!(app_keys(&mut s.conn(ddb)).len(), 2);
    });
}
