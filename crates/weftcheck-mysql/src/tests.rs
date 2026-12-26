use super::*;
use weftcheck_core::model::CanonicalType as C;

#[test]
fn server_messages_lose_row_values_but_keep_object_names() {
    assert_eq!(
        redact("Duplicate entry 'alice@example.com' for key 'users.email'"),
        "Duplicate entry '…' for key 'users.email'"
    );
    assert_eq!(
        redact("Incorrect integer value: 'abc' for column 'age' at row 1"),
        "Incorrect integer value: '…' for column 'age' at row 1"
    );
    assert_eq!(
        redact("Out of range value for column 'n' at row 3"),
        "Out of range value for column 'n' at row 3"
    );
    assert_eq!(redact("unterminated 'quote"), "unterminated 'quote");
}

#[test]
fn values_round_trip_through_the_binary_protocol() {
    let what = || "t.c".to_string();
    let ts = calendar::compose(calendar::days_from_civil(2024, 2, 29), 13 * 3_600_000_000 + 5_000_001);
    for (v, ty) in [
        (Value::Int(-128), C::Int { bits: 8 }),
        (Value::Float(0.1), C::Float { bits: 64 }),
        (Value::Text("é ".into()), C::text()),
        (Value::Bytes(vec![0, 255]), C::Bytes),
        (
            Value::Decimal(Dec::parse("-12.340").unwrap()),
            C::Decimal {
                precision: Some(10),
                scale: Some(3),
            },
        ),
        (
            Value::Date(Bounded::Finite(calendar::days_from_civil(1000, 1, 1))),
            C::Date,
        ),
        (Value::Timestamp(Bounded::Finite(ts)), C::Timestamp),
        (Value::TimestampTz(Bounded::Finite(ts)), C::TimestampTz),
        (Value::Time(86_400_000_000), C::Time),
        (Value::Time(1), C::Time),
        (
            Value::Json(serde_json::json!({"a": [1, "x"]})),
            C::Json { binary: true },
        ),
    ] {
        let back = from_mysql(to_param(&v), &ty, &what).unwrap();
        assert_eq!(back, v, "{ty}");
    }
}

#[test]
fn values_without_a_canonical_meaning_are_errors_that_do_not_show_the_value() {
    let what = || "t.c".to_string();
    let zero = from_mysql(mysql::Value::Date(0, 0, 0, 0, 0, 0, 0), &C::Date, &what).unwrap_err();
    assert!(zero.message.contains("zero date"), "{}", zero.message);
    let duration = from_mysql(mysql::Value::Time(false, 1, 1, 0, 0, 0), &C::Time, &what).unwrap_err();
    assert!(duration.message.contains("duration"), "{}", duration.message);
    let neg = from_mysql(mysql::Value::Time(true, 0, 1, 0, 0, 0), &C::Time, &what).unwrap_err();
    assert!(neg.message.contains("duration"));
    let big = from_mysql(mysql::Value::UInt(u64::MAX), &C::Int { bits: 64 }, &what).unwrap_err();
    assert!(!big.message.contains("18446744073709551615"), "{}", big.message);
    assert_eq!(
        from_mysql(
            mysql::Value::UInt(u64::MAX),
            &C::Decimal {
                precision: Some(20),
                scale: Some(0)
            },
            &what
        )
        .unwrap(),
        Value::Decimal(Dec::parse("18446744073709551615").unwrap())
    );
}
