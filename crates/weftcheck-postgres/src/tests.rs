use super::*;
use crate::catalog::canonical;
use weftcheck_core::model::CanonicalType as C;

#[test]
fn guard_allows_only_reads_inserts_and_ledger_ddl() {
    for ok in [
        "SELECT 1",
        "  insert into t SELECT",
        "CREATE TABLE IF NOT EXISTS x (a int)",
        "CREATE SCHEMA IF NOT EXISTS s",
        "SET x = 1",
        "COMMIT",
    ] {
        assert!(guard(ok).is_ok(), "{ok}");
    }
    for bad in [
        "DELETE FROM t",
        "UPDATE t SET a = 1",
        "TRUNCATE t",
        "DROP TABLE t",
        "CREATE TABLE t (a int)",
        "ALTER TABLE t ADD b int",
        "WITH x AS (DELETE FROM t RETURNING *) SELECT 1",
        "INSERTINTO",
        "",
    ] {
        assert!(guard(bad).is_err(), "{bad}");
    }
}

#[test]
fn invariant_queries_must_be_single_selects() {
    assert_eq!(
        invariant_sql(" SELECT sum(a) FROM t; ").unwrap(),
        "SELECT sum(a) FROM t"
    );
    assert!(invariant_sql("with x as (select 1) select * from x").is_ok());
    assert!(invariant_sql("SELECT 1; DELETE FROM t").is_err());
    assert!(invariant_sql("DELETE FROM t").is_err());
}

#[test]
fn postgres_input_text_of_values() {
    use weftcheck_core::model::Bounded;
    let bc = calendar::days_from_civil(-43, 3, 15);
    assert_eq!(pg_text(&Value::Date(Bounded::Finite(bc))).unwrap(), "0044-03-15 BC");
    assert_eq!(
        pg_text(&Value::TimestampTz(Bounded::Finite(1_500_000))).unwrap(),
        "1970-01-01 00:00:01.5+00"
    );
    assert_eq!(pg_text(&Value::Timestamp(Bounded::Infinity)).unwrap(), "infinity");
    assert_eq!(pg_text(&Value::Bytes(vec![1, 255])).unwrap(), "\\x01ff");
    assert_eq!(pg_text(&Value::Null), None);
}

#[test]
fn type_mapping() {
    let t = |n: &str, m: i32| canonical(n, "b", "N", m, None);
    assert_eq!(
        t("numeric", 4 + (10 << 16) + 2),
        C::Decimal {
            precision: Some(10),
            scale: Some(2)
        }
    );
    // numeric(3, -2): scale -2 as 11-bit two's complement.
    assert_eq!(
        t("numeric", 4 + (3 << 16) + (0x800 - 2)),
        C::Decimal {
            precision: Some(3),
            scale: Some(-2)
        }
    );
    assert_eq!(
        t("numeric", -1),
        C::Decimal {
            precision: None,
            scale: None
        }
    );
    assert_eq!(
        t("varchar", 4 + 20),
        C::Text {
            max_chars: Some(20),
            fixed: false
        }
    );
    assert_eq!(
        t("bpchar", 4 + 3),
        C::Text {
            max_chars: Some(3),
            fixed: true
        }
    );
    assert_eq!(t("varchar", -1), C::text());
    assert_eq!(t("interval", -1), C::Opaque);
    assert_eq!(canonical("int4", "b", "A", -1, None), C::Opaque);
    assert_eq!(
        canonical("status", "e", "E", -1, Some(&vec!["a".into()])),
        C::Enum {
            labels: vec!["a".into()]
        }
    );
}

#[test]
fn identifiers_are_quoted() {
    assert_eq!(qualified("my schema", "we\"ird"), "\"my schema\".\"we\"\"ird\"");
}
