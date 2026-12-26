use crate::*;
use serde_json::json;

#[test]
fn elements_have_one_binary_safe_form() {
    for b in [
        &b""[..],
        b"plain",
        "Zoë 🌍".as_bytes(),
        b"007",
        b"\x00\xff\xfe",
        b"tab\there",
    ] {
        let j = element(b);
        assert_eq!(element_bytes(&j).unwrap(), b, "{j}");
    }
    assert_eq!(element(b"\xff"), json!({ "$base64": "/w==" }));
    assert_eq!(element(b"007"), json!("007"), "numeric-looking strings stay strings");
    // UTF-8 written as base64 would read back as a plain string: refused, as are other shapes.
    assert!(element_bytes(&json!({ "$base64": "YWJj" })).is_err());
    for bad in [
        json!(7),
        json!(null),
        json!(["a"]),
        json!({ "$base64": "!!" }),
        json!({ "x": "a" }),
    ] {
        assert!(element_bytes(&bad).is_err(), "{bad}");
    }
}

#[test]
fn scores_cross_exactly_or_are_refused() {
    for s in ["0", "1.5", "-0.25", "0.1", "1e300", "3.0000000000000004"] {
        let j = score(s).unwrap();
        let back: f64 = score_arg(&j).unwrap().parse().unwrap();
        assert_eq!(back, s.parse::<f64>().unwrap(), "{s}");
    }
    assert_eq!(score("inf").unwrap(), json!("inf"));
    assert_eq!(score("-inf").unwrap(), json!("-inf"));
    assert_eq!(score_arg(&json!("-inf")).unwrap(), "-inf");
    // Redis prints 0.1 as 0.10000000000000001: the same double.
    assert_eq!(score("0.10000000000000001").unwrap(), score("0.1").unwrap());
    let precise: serde_json::Value = serde_json::from_str("0.12345678901234567890123").unwrap();
    assert!(score_arg(&precise).is_err(), "no double holds it");
    assert!(score_arg(&json!("nan")).is_err());
}

#[test]
fn values_are_checked_against_their_type() {
    let ok = |t: &str, v: serde_json::Value| value_args(t, &v).unwrap();
    assert_eq!(ok("string", json!("")), vec![b"".to_vec()]);
    assert_eq!(ok("hash", json!([["f", "1"], ["g", ""]])).len(), 4);
    assert_eq!(
        ok("list", json!(["b", "a", "b"])).len(),
        3,
        "lists keep duplicates and order"
    );
    assert_eq!(ok("zset", json!([["m", 2], ["n", "inf"]]))[0], b"2");
    let stream = json!({
        "entries": [["1-0", [["f", "v"], ["f", "w"]]], ["5-1", [["x", { "$base64": "/w==" }]]]],
        "last_id": "9-0", "entries_added": 7, "max_deleted_id": "3-0",
    });
    let args = ok("stream", stream);
    assert_eq!(args[0], b"2");
    assert_eq!(args.last().unwrap(), b"3-0");
    let empty = json!({ "entries": [], "last_id": "0-0", "entries_added": 0, "max_deleted_id": "0-0" });
    assert_eq!(ok("stream", empty)[0], b"0", "an empty stream exists in Redis");

    for (t, v) in [
        ("hash", json!([])),
        ("list", json!([])),
        ("set", json!([])),
        ("zset", json!([])),
        ("hash", json!([["f", "1"], ["f", "2"]])),
        ("set", json!(["a", "a"])),
        ("zset", json!([["m", 1], ["m", 2]])),
        ("string", json!(["a"])),
        ("list", json!("a")),
        (
            "stream",
            json!({ "entries": [["2-0", [["f", "v"]]], ["1-0", [["f", "v"]]]], "last_id": "2-0", "entries_added": 2, "max_deleted_id": "0-0" }),
        ),
        (
            "stream",
            json!({ "entries": [["1-0", []]], "last_id": "1-0", "entries_added": 1, "max_deleted_id": "0-0" }),
        ),
        (
            "stream",
            json!({ "entries": [["5-0", [["f", "v"]]]], "last_id": "4-0", "entries_added": 1, "max_deleted_id": "0-0" }),
        ),
        ("stream", json!({ "entries": [], "last_id": "0-0", "entries_added": 0 })),
        ("vectorset", json!([])),
    ] {
        assert!(value_args(t, &v).is_err(), "{t} {v}");
    }
}

#[test]
fn listed_keys_are_sorted_unique_and_in_scope() {
    let mut k = Keys::new("user:");
    k.add(vec![b"user:2".to_vec(), b"user:1".to_vec(), b"other".to_vec()])
        .unwrap();
    // SCAN may return a key twice, across pages.
    k.add(vec![b"user:1".to_vec(), b"user:10".to_vec()]).unwrap();
    assert_eq!(
        k.finish(),
        vec![b"user:1".to_vec(), b"user:10".to_vec(), b"user:2".to_vec()]
    );
    let mut all = Keys::new("");
    all.add(vec![b"weftcheck:runs".to_vec(), b"a".to_vec()]).unwrap();
    assert_eq!(
        all.finish(),
        vec![b"a".to_vec()],
        "the ledger is never part of a keyspace"
    );
    assert_eq!(pattern("a*b?[c]\\"), "a\\*b\\?\\[c\\]\\\\*");
    assert_eq!(pattern(""), "*");
}

#[test]
fn servers_are_identified_and_checked() {
    let redis = "# Server\r\nredis_version:8.12.2\r\nredis_mode:standalone\r\n# Cluster\r\ncluster_enabled:0\r\n";
    let valkey = "# Server\r\nredis_version:7.2.4\r\nserver_name:valkey\r\nvalkey_version:9.2.2\r\n";
    let s = check_server(Engine::Redis, redis, "x").unwrap();
    assert_eq!((s.engine, s.version), (Engine::Redis, (8, 12, 2)));
    assert!(s.has_field_ttl());
    let v = check_server(Engine::Valkey, valkey, "x").unwrap();
    assert_eq!((v.engine, v.version), (Engine::Valkey, (9, 2, 2)));
    let e = check_server(Engine::Redis, valkey, "x").unwrap_err();
    assert!(
        e.message.contains("Valkey 9.2.2") && e.hint.as_deref() == Some("use engine = \"valkey\""),
        "{e:?}"
    );
    assert!(check_server(Engine::Valkey, redis, "x").is_err());
    assert!(
        check_server(Engine::Redis, "redis_version:6.2.14\r\n", "x").is_err(),
        "no PEXPIRETIME"
    );
    assert!(
        check_server(Engine::Redis, "redis_version:8.0.0\r\ncluster_enabled:1\r\n", "x").is_err(),
        "cluster mode"
    );
    let old_valkey = check_server(Engine::Valkey, "server_name:valkey\r\nvalkey_version:8.1.4\r\n", "x").unwrap();
    assert!(!old_valkey.has_field_ttl());
}

#[test]
fn server_messages_lose_quoted_names() {
    let m = redact("NOPERM User weft has no permissions to access the 'session:abc' key");
    assert_eq!(m, "NOPERM User weft has no permissions to access the…");
    assert_eq!(redact("OOM command not allowed"), "OOM command not allowed");
}

#[test]
fn acl_and_memory_refusals_get_a_hint() {
    for acl in [
        "WEFTCHECK write failed: NOPERM User w has no permissions to run the…",
        "WEFTCHECK write failed: ERR ACL failure in script: User w has no permissions to run the…",
        "NOPERM this user has no permissions to access one of the keys used as arguments",
    ] {
        assert!(hint(acl).unwrap().contains("ACL"), "{acl}");
    }
    assert!(
        hint("WEFTCHECK write failed: OOM command not allowed")
            .unwrap()
            .contains("maxmemory")
    );
    assert_eq!(hint("ERR wrong number of arguments"), None);
    assert_eq!(hint("ERR unknown NOPERMISSION thing"), None);
}

#[test]
fn keyspaces_have_the_fixed_shape() {
    let t = table("sessions");
    let names: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["key", "type", "value", "expires_at"]);
    assert_eq!(t.primary_key, ["key"]);
    assert!(t.columns[3].nullable && !t.columns[2].nullable);
    assert_eq!(
        t.columns[3].fraction_digits,
        Some(3),
        "Redis expiry times are milliseconds"
    );
}
