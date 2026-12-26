//! Destination keys that two source rows could share (docs/spec-language.md, "Keys"): the planner warns (W103)
//! when it cannot prove the key mapping one-to-one, and at run time the destination's key constraint refuses the
//! second row without overwriting the first, in a batch that commits nothing. SQLite on both sides, so this runs
//! everywhere; the Redis and Valkey runtime check is in crates/weftcheck-redis/tests/redis.rs.

use weftcheck_core::events::NullSink;
use weftcheck_core::plan::{self, KeyMapping};
use weftcheck_core::{run, spec};

fn db(dir: &std::path::Path, name: &str, sql: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    rusqlite::Connection::open(&p).unwrap().execute_batch(sql).unwrap();
    p
}

fn spec_text(src: &std::path::Path, dst: &std::path::Path, key: &str) -> String {
    format!(
        "version = 1\n[source]\nengine = \"sqlite\"\npath = '{}'\n[destination]\nengine = \"sqlite\"\npath = '{}'\n\
         [run]\nbatch_size = 1\n[[target]]\ntable = \"people\"\nfrom = \"people\"\n[target.columns]\ncode = \"{key}\"\nn = \"n\"\n",
        src.display(),
        dst.display()
    )
}

#[test]
fn a_key_two_source_rows_share_is_warned_and_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let table = "CREATE TABLE people (code TEXT PRIMARY KEY, n INTEGER NOT NULL) STRICT;";
    // Byte order: 'A' < 'a' < 'b'. lower() maps 'A' and 'a' to one key.
    let src = db(
        dir.path(),
        "src.db",
        &format!("{table} INSERT INTO people VALUES ('A', 1), ('a', 2), ('b', 3);"),
    );
    let dst = db(dir.path(), "dst.db", table);

    let s = spec::parse(&spec_text(&src, &dst, "lower(code)"), None).unwrap();
    let mut source = weftcheck_connectors::open_source(&s.source).unwrap();
    let mut dest = weftcheck_connectors::open_destination(&s.destination).unwrap();
    let (sd, dd) = (source.discover().unwrap(), dest.discover().unwrap());
    let p = plan::compile(&s, &sd, &dd).unwrap();
    assert!(matches!(&p.targets[0].key_mapping, KeyMapping::Unproven(w) if w.contains("lower(code)")));
    let w = p
        .warnings
        .iter()
        .find(|w| w.code == "W103")
        .expect("W103 before running");
    assert!(w.message.contains("no overwrite"), "{}", w.message);

    let e = run::run(&s, &p, source.as_mut(), dest.as_mut(), &mut NullSink).unwrap_err();
    assert!(e.message.to_lowercase().contains("unique"), "{}", e.message);
    drop((source, dest));
    let c = rusqlite::Connection::open(&dst).unwrap();
    let rows: Vec<(String, i64)> = c
        .prepare("SELECT code, n FROM people ORDER BY code")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        [("a".to_string(), 1)],
        "the first row stays; the second overwrote nothing"
    );
    let batches: i64 = c
        .query_row("SELECT count(*) FROM weftcheck_batches", [], |r| r.get(0))
        .unwrap();
    assert_eq!(batches, 1, "the refused batch recorded nothing");

    // The unchanged key is proven one-to-one: no warning, and the copy completes.
    let dst2 = db(dir.path(), "dst2.db", table);
    let s = spec::parse(&spec_text(&src, &dst2, "code"), None).unwrap();
    let mut source = weftcheck_connectors::open_source(&s.source).unwrap();
    let mut dest = weftcheck_connectors::open_destination(&s.destination).unwrap();
    let (sd, dd) = (source.discover().unwrap(), dest.discover().unwrap());
    let p = plan::compile(&s, &sd, &dd).unwrap();
    assert_eq!(p.targets[0].key_mapping, KeyMapping::OneToOne);
    assert!(p.warnings.iter().all(|w| w.code != "W103"));
    let r = run::run(&s, &p, source.as_mut(), dest.as_mut(), &mut NullSink).unwrap();
    assert_eq!(r.targets[0].written, 3);
}
