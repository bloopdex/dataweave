//! Assignment of an expression's value to a destination column (docs/spec-language.md §4, ADR-007).
//!
//! A conversion is implicit only if it is total, deterministic and lossless. Limits that depend on the value
//! (length, width, precision, scale, enum labels, ranges) are checked here before writing; a failing value is a
//! row error, never truncated or rounded.

use crate::expr::check::{Ty, TypeInfo};
use crate::expr::eval::RowError;
use crate::model::{Bounded, CanonicalType, Column, Dec, Engine, Value, calendar};
use bigdecimal::BigDecimal;

/// The value transformation an implicit conversion applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coerce {
    None,
    IntToDecimal,
    IntToFloat,
    BoolToInt,
    DateToTimestamp,
    ToText,
    UuidToBytes,
}

impl Coerce {
    /// How the plan describes it; `None` for no conversion.
    pub fn describe(self) -> Option<&'static str> {
        Some(match self {
            Coerce::None => return None,
            Coerce::IntToDecimal => "Int → Decimal",
            Coerce::IntToFloat => "Int → Float (exact for this width)",
            Coerce::BoolToInt => "Bool → Int (0/1)",
            Coerce::DateToTimestamp => "Date → Timestamp (midnight)",
            Coerce::ToText => "→ Text (canonical text form)",
            Coerce::UuidToBytes => "Uuid → 16 bytes",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub message: String,
    pub hint: Option<String>,
}

fn refuse<T>(message: impl Into<String>, hint: Option<String>) -> Result<T, Refused> {
    Err(Refused {
        message: message.into(),
        hint,
    })
}

/// Decides how an expression of type `from` is assigned to `col`.
pub fn assignment(from: &TypeInfo, col: &Column, engine: Engine) -> Result<Coerce, Refused> {
    if from.nullable && !col.nullable {
        return refuse(
            format!("the expression can be NULL but column {:?} is NOT NULL", col.name),
            Some("wrap it in required(…) to make a NULL a row error, or coalesce(…, default)".into()),
        );
    }
    let to = &col.ty;
    let hint = |f: &str| Some(format!("convert explicitly with {f}"));
    let mismatch = |h: Option<String>| {
        refuse(
            format!("cannot assign {} to column {:?} of type {to}", from.ty, col.name),
            h,
        )
    };
    use CanonicalType as C;
    Ok(match (&from.ty, to) {
        (Ty::Null, _) => Coerce::None,
        (Ty::Opaque, _) => {
            return refuse(
                "a value of an unmodelled type can only be assigned through text(…)",
                hint("text(x)"),
            );
        }
        (Ty::Bool, C::Bool) => Coerce::None,
        (Ty::Int(_), C::Int { .. }) => Coerce::None,
        (Ty::Bool, C::Int { .. }) => Coerce::BoolToInt,
        (_, C::Int { .. }) => return mismatch(hint("int(x)")),
        (Ty::Decimal(s), C::Decimal { scale: Some(cs), .. }) if s.is_some_and(|s| s > i64::from(*cs)) => {
            return refuse(
                format!(
                    "the expression has {} fractional digits but column {:?} has scale {cs}; storing it would round",
                    s.unwrap_or(0),
                    col.name
                ),
                Some(format!("write round(x, {cs}) or trunc(x, {cs}) to choose the rounding")),
            );
        }
        (Ty::Decimal(_), C::Decimal { .. }) => Coerce::None,
        (Ty::Int(_), C::Decimal { .. }) => Coerce::IntToDecimal,
        (_, C::Decimal { .. }) => return mismatch(hint("decimal(x)")),
        (Ty::Float(_), C::Float { .. }) => Coerce::None,
        (Ty::Int(b), C::Float { bits }) if (*b <= 16 && *bits >= 32) || (*b <= 32 && *bits >= 64) => Coerce::IntToFloat,
        (_, C::Float { .. }) => {
            return mismatch(Some("float(x) — it may round, which is why it must be written".into()));
        }
        (Ty::Text(_), C::Text { .. } | C::Enum { .. }) => Coerce::None,
        (_, C::Text { .. } | C::Enum { .. }) => Coerce::ToText,
        (Ty::Bytes, C::Bytes) => Coerce::None,
        (Ty::Uuid, C::Bytes) if engine == Engine::Sqlite || engine.is_mysql_family() => Coerce::UuidToBytes,
        (_, C::Bytes) => return mismatch(None),
        (Ty::Date, C::Date) | (Ty::Time, C::Time) | (Ty::Uuid, C::Uuid) => Coerce::None,
        (Ty::Timestamp, C::Timestamp) | (Ty::TimestampTz, C::TimestampTz) => Coerce::None,
        (Ty::Date, C::Timestamp) => Coerce::DateToTimestamp,
        (Ty::TimestampTz, C::Timestamp) => {
            return mismatch(Some("this is a time-zone decision: write to_utc(x)".into()));
        }
        (Ty::Timestamp, C::TimestampTz) => {
            return mismatch(Some("this is a time-zone decision: write assume_utc(x)".into()));
        }
        (Ty::Text(_), C::Date) => return mismatch(hint("date(x)")),
        (Ty::Text(_), C::Timestamp) => return mismatch(hint("timestamp(x)")),
        (Ty::Text(_), C::TimestampTz) => return mismatch(hint("timestamptz(x)")),
        (Ty::Text(_), C::Uuid) => return mismatch(hint("uuid(x)")),
        (Ty::Json, C::Json { .. }) => Coerce::None,
        (Ty::Text(_), C::Json { .. }) => return mismatch(hint("json(x)")),
        // An unmodelled destination type takes text; the database parses it and verification compares text forms.
        (Ty::Text(_), C::Opaque) => Coerce::None,
        (_, C::Opaque) => return mismatch(hint("text(x)")),
        _ => return mismatch(None),
    })
}

/// PostgreSQL's timestamp range: 4714-11-24 BC 00:00 to 294276-12-31 24:00 (exclusive), in µs since 1970.
fn pg_timestamp_range() -> (i128, i128) {
    (
        calendar::compose(calendar::days_from_civil(-4713, 11, 24), 0),
        calendar::compose(calendar::days_from_civil(294277, 1, 1), 0),
    )
}

/// PostgreSQL's date range: 4714-11-24 BC to 5874897-12-31.
fn pg_date_range() -> (i64, i64) {
    (
        calendar::days_from_civil(-4713, 11, 24),
        calendar::days_from_civil(5874897, 12, 31),
    )
}

fn int_fits(i: i64, bits: u8) -> bool {
    match bits {
        64 => true,
        b => {
            let half = 1i64 << (b - 1);
            (-half..half).contains(&i)
        }
    }
}

/// The microsecond count whose sub-second part a precision limit applies to.
fn micros_of_day(v: &Value) -> Option<i128> {
    match v {
        Value::Time(us) => Some(i128::from(*us)),
        Value::Timestamp(Bounded::Finite(us)) | Value::TimestampTz(Bounded::Finite(us)) => Some(*us),
        _ => None,
    }
}

/// MySQL's and MariaDB's documented ranges (DATE, DATETIME, TIMESTAMP), and the values they cannot store at all.
/// TIMESTAMP is checked against the 2038 limit for both, though MariaDB 11.5+ goes further: one rule, the safe one.
fn mysql_range(ty: &CanonicalType, v: &Value) -> Option<&'static str> {
    let day = |y, m, d| calendar::days_from_civil(y, m, d);
    let at = |y, m, d, s: i128| calendar::compose(day(y, m, d), 0) + s * 1_000_000;
    match (ty, v) {
        (_, Value::Float(f)) if !f.is_finite() => Some("MySQL and MariaDB cannot store NaN or infinity"),
        (_, Value::Decimal(Dec::NaN | Dec::Infinity | Dec::NegInfinity)) => {
            Some("MySQL and MariaDB cannot store a NaN or infinite decimal")
        }
        (_, Value::Date(Bounded::Infinity | Bounded::NegInfinity))
        | (_, Value::Timestamp(Bounded::Infinity | Bounded::NegInfinity))
        | (_, Value::TimestampTz(Bounded::Infinity | Bounded::NegInfinity)) => {
            Some("MySQL and MariaDB cannot store infinity")
        }
        (CanonicalType::Date, Value::Date(Bounded::Finite(d))) if *d < day(1000, 1, 1) || *d > day(9999, 12, 31) => {
            Some("date outside DATE's range 1000-01-01 to 9999-12-31")
        }
        (CanonicalType::Timestamp, Value::Timestamp(Bounded::Finite(us)))
            if *us < at(1000, 1, 1, 0) || *us >= at(10000, 1, 1, 0) =>
        {
            Some("timestamp outside DATETIME's range 1000-01-01 to 9999-12-31")
        }
        (CanonicalType::TimestampTz, Value::TimestampTz(Bounded::Finite(us)))
            if *us < at(1970, 1, 1, 1) || *us >= at(2038, 1, 19, 3 * 3600 + 14 * 60 + 8) =>
        {
            Some("timestamp outside TIMESTAMP's range 1970-01-01 00:00:01 to 2038-01-19 03:14:07 UTC")
        }
        _ => None,
    }
}

fn digits_before_point(d: &BigDecimal) -> i64 {
    let (int, scale) = d.abs().with_scale(0).into_bigint_and_exponent();
    debug_assert_eq!(scale, 0);
    if int == 0.into() {
        0
    } else {
        int.to_string().len() as i64
    }
}

/// Applies `coerce` and checks the value against the column; the result is the value the destination will hold
/// (and the value verification expects to read back).
pub fn apply(v: Value, coerce: Coerce, col: &Column, engine: Engine) -> Result<Value, RowError> {
    let fail = |m: String| {
        Err(RowError {
            message: format!("column {:?}: {m}", col.name),
        })
    };
    let v = match (coerce, v) {
        (_, Value::Null) => {
            return if col.nullable {
                Ok(Value::Null)
            } else {
                fail("NULL into a NOT NULL column".into())
            };
        }
        (Coerce::None, v) => v,
        (Coerce::IntToDecimal, Value::Int(i)) => Value::Decimal(Dec::Finite(BigDecimal::from(i))),
        (Coerce::IntToFloat, Value::Int(i)) => Value::Float(i as f64),
        (Coerce::BoolToInt, Value::Bool(b)) => Value::Int(b as i64),
        (Coerce::DateToTimestamp, Value::Date(d)) => Value::Timestamp(match d {
            Bounded::Finite(days) => Bounded::Finite(calendar::compose(days, 0)),
            Bounded::Infinity => Bounded::Infinity,
            Bounded::NegInfinity => Bounded::NegInfinity,
        }),
        (Coerce::ToText, v) => Value::Text(v.to_text().unwrap_or_default()),
        (Coerce::UuidToBytes, Value::Uuid(u)) => Value::Bytes(u.to_vec()),
        (c, v) => return fail(format!("internal: {c:?} applied to {}", v.type_name())),
    };
    let pg = engine == Engine::Postgres;
    if let Some(digits) = col.fraction_digits
        && let Some(us) = micros_of_day(&v)
        && us % 10i128.pow(6 - u32::from(digits.min(6))) != 0
    {
        return fail(format!(
            "value has more than {digits} fractional-second digits; storing it would round"
        ));
    }
    if col.unsigned {
        let negative = match &v {
            Value::Int(i) => *i < 0,
            Value::Decimal(Dec::Finite(d)) => d < &BigDecimal::from(0),
            _ => false,
        };
        if negative {
            return fail("negative value into an UNSIGNED column".into());
        }
        if let (CanonicalType::Int { bits }, Value::Int(i)) = (&col.ty, &v)
            && *bits < 64
            && *i >= 1i64 << bits
        {
            return fail(format!("value does not fit UNSIGNED Int{bits}"));
        }
        if let Value::Decimal(Dec::Finite(d)) = &v
            && d > &BigDecimal::from(u64::MAX)
        {
            return fail("value does not fit BIGINT UNSIGNED".into());
        }
    }
    if engine.is_mysql_family()
        && let Some(why) = mysql_range(&col.ty, &v)
    {
        return fail(why.into());
    }
    match (&col.ty, v) {
        (CanonicalType::Int { .. }, v @ Value::Int(_)) if col.unsigned => Ok(v),
        (CanonicalType::Int { bits }, Value::Int(i)) if !int_fits(i, *bits) => {
            fail(format!("value does not fit Int{bits}"))
        }
        (CanonicalType::Float { bits: 32 }, Value::Float(f)) if f.is_finite() && (f as f32) as f64 != f => {
            fail("value is not exactly representable as Float32".into())
        }
        (CanonicalType::Text { max_chars, fixed }, Value::Text(t)) => {
            // char(n) pads with spaces and reads back without them, so trailing spaces are not part of the value.
            let t = if *fixed { t.trim_end_matches(' ').to_string() } else { t };
            if let Some(n) = max_chars
                && t.chars().count() > *n as usize
            {
                return fail(format!("text longer than {n} characters"));
            }
            if pg && t.contains('\0') {
                return fail("text contains a NUL character, which PostgreSQL cannot store".into());
            }
            Ok(Value::Text(t))
        }
        (CanonicalType::Enum { labels }, Value::Text(t)) => {
            if labels.contains(&t) {
                Ok(Value::Text(t))
            } else {
                fail("text is not one of the enum's labels".into())
            }
        }
        (CanonicalType::Decimal { precision, scale }, Value::Decimal(d)) => match &d {
            Dec::Finite(x) => {
                if let Some(s) = scale.map(i64::from)
                    && x.fractional_digit_count() > s
                    && x.with_scale(s) != *x
                {
                    return fail(format!(
                        "value has more than {s} fractional digits; storing it would round"
                    ));
                }
                if let Some(p) = precision
                    && digits_before_point(x) > i64::from(*p) - i64::from(scale.unwrap_or(0))
                {
                    return fail(format!("value exceeds numeric precision {p}"));
                }
                Ok(Value::Decimal(d))
            }
            Dec::Infinity | Dec::NegInfinity if precision.is_some() => {
                fail("infinity cannot be stored in a numeric with a precision".into())
            }
            _ => Ok(Value::Decimal(d)),
        },
        (
            CanonicalType::Timestamp | CanonicalType::TimestampTz,
            v @ (Value::Timestamp(Bounded::Finite(_)) | Value::TimestampTz(Bounded::Finite(_))),
        ) if pg => {
            let (Value::Timestamp(Bounded::Finite(us)) | Value::TimestampTz(Bounded::Finite(us))) = v else {
                unreachable!()
            };
            let (lo, hi) = pg_timestamp_range();
            if us < lo || us >= hi {
                fail("timestamp outside PostgreSQL's range".into())
            } else {
                Ok(v)
            }
        }
        (CanonicalType::Date, Value::Date(Bounded::Finite(d))) if pg => {
            let (lo, hi) = pg_date_range();
            if d < lo || d > hi {
                fail("date outside PostgreSQL's range".into())
            } else {
                Ok(Value::Date(Bounded::Finite(d)))
            }
        }
        (_, v) => Ok(v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(ty: CanonicalType, nullable: bool) -> Column {
        Column {
            name: "c".into(),
            ty,
            native: String::new(),
            nullable,
            default: None,
            identity: None,
            generated: false,
            sequence: None,
            unsigned: false,
            fraction_digits: None,
        }
    }

    fn ti(ty: Ty) -> TypeInfo {
        TypeInfo { ty, nullable: false }
    }

    fn rule(from: Ty, to: CanonicalType) -> Result<Coerce, Refused> {
        assignment(&ti(from), &col(to, true), Engine::Postgres)
    }

    #[test]
    fn static_rules() {
        use CanonicalType as C;
        let dec = |p, s| C::Decimal {
            precision: Some(p),
            scale: Some(s),
        };
        assert_eq!(rule(Ty::Int(32), C::Int { bits: 16 }), Ok(Coerce::None));
        assert_eq!(rule(Ty::Bool, C::Int { bits: 64 }), Ok(Coerce::BoolToInt));
        assert_eq!(rule(Ty::Int(64), dec(10, 2)), Ok(Coerce::IntToDecimal));
        assert_eq!(rule(Ty::Decimal(Some(2)), dec(10, 2)), Ok(Coerce::None));
        assert_eq!(rule(Ty::Decimal(None), dec(10, 2)), Ok(Coerce::None));
        assert!(
            rule(Ty::Decimal(Some(3)), dec(10, 2))
                .unwrap_err()
                .hint
                .unwrap()
                .contains("round(x, 2)")
        );
        assert_eq!(rule(Ty::Int(16), C::Float { bits: 32 }), Ok(Coerce::IntToFloat));
        assert_eq!(rule(Ty::Int(32), C::Float { bits: 64 }), Ok(Coerce::IntToFloat));
        assert!(rule(Ty::Int(32), C::Float { bits: 32 }).is_err());
        assert!(rule(Ty::Int(64), C::Float { bits: 64 }).is_err());
        assert!(rule(Ty::Decimal(None), C::Float { bits: 64 }).is_err());
        assert!(rule(Ty::Float(64), dec(10, 2)).is_err());
        assert_eq!(rule(Ty::Date, C::text()), Ok(Coerce::ToText));
        assert_eq!(rule(Ty::Text(None), C::Enum { labels: vec![] }), Ok(Coerce::None));
        assert!(
            rule(Ty::Text(None), C::Date)
                .unwrap_err()
                .hint
                .unwrap()
                .contains("date(x)")
        );
        assert!(
            rule(Ty::Timestamp, C::TimestampTz)
                .unwrap_err()
                .hint
                .unwrap()
                .contains("assume_utc")
        );
        assert!(
            rule(Ty::TimestampTz, C::Timestamp)
                .unwrap_err()
                .hint
                .unwrap()
                .contains("to_utc")
        );
        assert_eq!(rule(Ty::Date, C::Timestamp), Ok(Coerce::DateToTimestamp));
        assert!(rule(Ty::Date, C::TimestampTz).is_err());
        assert!(rule(Ty::Opaque, C::text()).is_err());
        assert_eq!(rule(Ty::Text(None), C::Opaque), Ok(Coerce::None));
        assert!(rule(Ty::Uuid, C::Bytes).is_err());
        assert_eq!(
            assignment(&ti(Ty::Uuid), &col(C::Bytes, true), Engine::Sqlite),
            Ok(Coerce::UuidToBytes)
        );
        assert_eq!(rule(Ty::Null, C::Uuid), Ok(Coerce::None));
        let nullable = TypeInfo {
            ty: Ty::Int(64),
            nullable: true,
        };
        assert!(
            assignment(&nullable, &col(C::Int { bits: 64 }, false), Engine::Postgres)
                .unwrap_err()
                .hint
                .unwrap()
                .contains("required")
        );
    }

    fn put(v: Value, ty: CanonicalType) -> Result<Value, RowError> {
        let coerce = match (&v, &ty) {
            (Value::Int(_), CanonicalType::Decimal { .. }) => Coerce::IntToDecimal,
            (Value::Text(_), _)
            | (_, CanonicalType::Int { .. } | CanonicalType::Float { .. } | CanonicalType::Decimal { .. }) => {
                Coerce::None
            }
            (_, CanonicalType::Text { .. }) => Coerce::ToText,
            _ => Coerce::None,
        };
        apply(v, coerce, &col(ty, false), Engine::Postgres)
    }

    fn d(s: &str) -> Value {
        Value::Decimal(Dec::parse(s).unwrap())
    }

    #[test]
    fn runtime_checks() {
        use CanonicalType as C;
        let numeric = C::Decimal {
            precision: Some(5),
            scale: Some(2),
        };
        assert!(put(Value::Int(40000), C::Int { bits: 16 }).is_err());
        assert!(put(Value::Int(-32768), C::Int { bits: 16 }).is_ok());
        assert!(put(Value::Int(i64::from(i32::MAX) + 1), C::Int { bits: 32 }).is_err());
        assert!(put(d("123.45"), numeric.clone()).is_ok());
        assert!(
            put(d("123.450"), numeric.clone()).is_ok(),
            "trailing zeros do not round"
        );
        assert!(
            put(d("123.455"), numeric.clone())
                .unwrap_err()
                .message
                .contains("round")
        );
        assert!(
            put(d("1234.5"), numeric.clone())
                .unwrap_err()
                .message
                .contains("precision")
        );
        assert!(put(d("-999.99"), numeric.clone()).is_ok());
        assert!(put(Value::Int(1000), numeric.clone()).is_err());
        assert!(put(d("NaN"), numeric.clone()).is_ok());
        assert!(put(d("Infinity"), numeric).is_err());
        assert!(
            put(
                d("Infinity"),
                C::Decimal {
                    precision: None,
                    scale: None
                }
            )
            .is_ok()
        );
        let varchar = C::Text {
            max_chars: Some(3),
            fixed: false,
        };
        assert!(put(Value::Text("abc".into()), varchar.clone()).is_ok());
        assert!(
            put(Value::Text("ab€d".into()), varchar.clone())
                .unwrap_err()
                .message
                .contains("longer than 3")
        );
        assert!(
            put(Value::Text("a\0".into()), varchar)
                .unwrap_err()
                .message
                .contains("NUL")
        );
        let fixed = C::Text {
            max_chars: Some(3),
            fixed: true,
        };
        assert_eq!(
            put(Value::Text("ab    ".into()), fixed).unwrap(),
            Value::Text("ab".into())
        );
        let e = C::Enum {
            labels: vec!["new".into(), "paid".into()],
        };
        assert!(put(Value::Text("paid".into()), e.clone()).is_ok());
        assert!(put(Value::Text("Paid".into()), e).is_err());
        assert!(put(Value::Float(0.1), C::Float { bits: 32 }).is_err());
        assert!(put(Value::Float(0.5), C::Float { bits: 32 }).is_ok());
        assert!(put(Value::Float(f64::NAN), C::Float { bits: 32 }).is_ok());
        assert_eq!(put(Value::Bool(true), C::text()).unwrap(), Value::Text("true".into()));
        let far = Value::TimestampTz(Bounded::Finite(calendar::compose(
            calendar::days_from_civil(300000, 1, 1),
            0,
        )));
        assert!(put(far.clone(), C::TimestampTz).unwrap_err().message.contains("range"));
        assert!(apply(far, Coerce::None, &col(C::TimestampTz, false), Engine::Sqlite).is_ok());
        assert!(put(Value::Null, C::Bool).unwrap_err().message.contains("NOT NULL"));
    }

    #[test]
    fn widths_unsigned_precision_and_mysql_ranges() {
        use CanonicalType as C;
        let my = |v: Value, c: Column| apply(v, Coerce::None, &c, Engine::Mysql);
        let int = |bits| col(C::Int { bits }, false);
        assert!(my(Value::Int(127), int(8)).is_ok());
        assert!(my(Value::Int(128), int(8)).is_err());
        assert!(my(Value::Int(-8_388_608), int(24)).is_ok());
        assert!(my(Value::Int(8_388_608), int(24)).is_err());
        let unsigned = |bits| Column {
            unsigned: true,
            ..int(bits)
        };
        assert!(my(Value::Int(255), unsigned(8)).is_ok());
        assert!(my(Value::Int(256), unsigned(8)).is_err());
        assert!(
            my(Value::Int(-1), unsigned(8))
                .unwrap_err()
                .message
                .contains("UNSIGNED")
        );
        assert!(
            my(Value::Int(4_294_967_295), unsigned(32)).is_ok(),
            "INT UNSIGNED exceeds Int32"
        );
        let big = Column {
            unsigned: true,
            ..col(
                C::Decimal {
                    precision: Some(20),
                    scale: Some(0),
                },
                false,
            )
        };
        let dec = |s: &str| Value::Decimal(Dec::parse(s).unwrap());
        assert!(my(dec("18446744073709551615"), big.clone()).is_ok());
        assert!(my(dec("18446744073709551616"), big.clone()).is_err());
        assert!(my(dec("-1"), big).is_err());

        let ts = |y, m, d, us: i128| {
            Value::Timestamp(Bounded::Finite(
                calendar::compose(calendar::days_from_civil(y, m, d), 0) + us,
            ))
        };
        let millis = Column {
            fraction_digits: Some(3),
            ..col(C::Timestamp, false)
        };
        assert!(my(ts(2024, 5, 1, 123_000), millis.clone()).is_ok());
        let e = my(ts(2024, 5, 1, 123_400), millis.clone()).unwrap_err();
        assert!(e.message.contains("would round"), "{}", e.message);
        assert!(
            apply(ts(1969, 12, 31, 999_001), Coerce::None, &millis, Engine::Postgres).is_err(),
            "negative instants too"
        );
        let seconds = Column {
            fraction_digits: Some(0),
            ..col(C::Time, false)
        };
        assert!(my(Value::Time(1_000_000), seconds.clone()).is_ok());
        assert!(my(Value::Time(1_000_001), seconds).is_err());

        assert!(my(ts(999, 12, 31, 0), col(C::Timestamp, false)).is_err());
        assert!(my(ts(9999, 12, 31, 86_399_999_999), col(C::Timestamp, false)).is_ok());
        let tz = |y, m, d, us: i128| {
            Value::TimestampTz(Bounded::Finite(
                calendar::compose(calendar::days_from_civil(y, m, d), 0) + us,
            ))
        };
        assert!(my(tz(1970, 1, 1, 0), col(C::TimestampTz, false)).is_err());
        assert!(my(tz(2038, 1, 19, 11_647_999_999), col(C::TimestampTz, false)).is_ok());
        assert!(my(tz(2038, 1, 19, 11_648_000_000), col(C::TimestampTz, false)).is_err());
        assert!(
            apply(
                tz(2038, 1, 19, 11_648_000_000),
                Coerce::None,
                &col(C::TimestampTz, false),
                Engine::Postgres
            )
            .is_ok()
        );
        assert!(my(Value::Float(f64::NAN), col(C::Float { bits: 64 }, false)).is_err());
        assert!(my(Value::Date(Bounded::Infinity), col(C::Date, false)).is_err());
        assert!(
            my(
                Value::Date(Bounded::Finite(calendar::days_from_civil(999, 1, 1))),
                col(C::Date, false)
            )
            .is_err()
        );
    }
}
