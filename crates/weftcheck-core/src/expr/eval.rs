//! Evaluation of checked expressions over one source row (docs/spec-language.md §3.4).
//!
//! Row errors never carry the offending value: values may be personal data and end up in logs and reports.

use super::check::{ArOp, CmpOp, Func, Ir};
use crate::model::value::{parse_float, parse_json, parse_uuid};
use crate::model::{Bounded, Dec, Value, calendar};
use bigdecimal::{BigDecimal, RoundingMode};
use std::cmp::Ordering;
use std::str::FromStr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowError {
    pub message: String,
}

fn row_err<T>(message: impl Into<String>) -> Result<T, RowError> {
    Err(RowError {
        message: message.into(),
    })
}

/// Evaluates `ref('target', …)`: the referenced target's destination key for the given source key.
pub trait RefEval {
    fn eval_ref(&self, target: usize, key: &[Value]) -> Result<Value, RowError>;
}

/// For expressions that contain no `ref()`.
pub struct NoRefs;
impl RefEval for NoRefs {
    fn eval_ref(&self, _: usize, _: &[Value]) -> Result<Value, RowError> {
        row_err("internal: ref() outside a plan")
    }
}

pub fn eval(ir: &Ir, row: &[Value], refs: &dyn RefEval) -> Result<Value, RowError> {
    let ev = |e: &Ir| eval(e, row, refs);
    Ok(match ir {
        Ir::Const(v) => v.clone(),
        Ir::Col(i) => row.get(*i).cloned().ok_or_else(|| RowError {
            message: format!("internal: column {i} missing"),
        })?,
        Ir::Not(x) => match ev(x)? {
            Value::Bool(b) => Value::Bool(!b),
            _ => Value::Null,
        },
        Ir::And(a, b) => {
            let a = ev(a)?;
            if matches!(a, Value::Bool(false)) {
                return Ok(a);
            }
            match (a, ev(b)?) {
                (_, Value::Bool(false)) => Value::Bool(false),
                (Value::Bool(true), Value::Bool(true)) => Value::Bool(true),
                _ => Value::Null,
            }
        }
        Ir::Or(a, b) => {
            let a = ev(a)?;
            if matches!(a, Value::Bool(true)) {
                return Ok(a);
            }
            match (a, ev(b)?) {
                (_, Value::Bool(true)) => Value::Bool(true),
                (Value::Bool(false), Value::Bool(false)) => Value::Bool(false),
                _ => Value::Null,
            }
        }
        Ir::IsNull(x, negated) => Value::Bool(ev(x)?.is_null() != *negated),
        Ir::Cmp(op, a, b) => {
            let (a, b) = (ev(a)?, ev(b)?);
            if a.is_null() || b.is_null() {
                return Ok(Value::Null);
            }
            let ord = cmp(&a, &b)?;
            Value::Bool(match op {
                CmpOp::Eq => ord == Ordering::Equal,
                CmpOp::Ne => ord != Ordering::Equal,
                CmpOp::Lt => ord == Ordering::Less,
                CmpOp::Le => ord != Ordering::Greater,
                CmpOp::Gt => ord == Ordering::Greater,
                CmpOp::Ge => ord != Ordering::Less,
            })
        }
        Ir::Concat(a, b) => match (ev(a)?, ev(b)?) {
            (Value::Text(a), Value::Text(b)) => Value::Text(a + &b),
            _ => Value::Null,
        },
        Ir::Neg(x) => match ev(x)? {
            Value::Int(i) => Value::Int(i.checked_neg().ok_or_else(overflow)?),
            Value::Decimal(d) => Value::Decimal(dec_neg(d)),
            Value::Float(f) => Value::Float(-f),
            _ => Value::Null,
        },
        Ir::Arith(op, a, b) => arith(*op, ev(a)?, ev(b)?)?,
        Ir::If(c, a, b) => {
            if matches!(ev(c)?, Value::Bool(true)) {
                ev(a)?
            } else {
                ev(b)?
            }
        }
        Ir::Coalesce(xs) => {
            for x in xs {
                let v = ev(x)?;
                if !v.is_null() {
                    return Ok(v);
                }
            }
            Value::Null
        }
        Ir::NullIf(a, b) => {
            let (a, b) = (ev(a)?, ev(b)?);
            if !a.is_null() && !b.is_null() && cmp(&a, &b)? == Ordering::Equal {
                Value::Null
            } else {
                a
            }
        }
        Ir::Required(x) => match ev(x)? {
            Value::Null => return row_err("required() value is NULL"),
            v => v,
        },
        Ir::Ref(target, args) => {
            let key = args.iter().map(ev).collect::<Result<Vec<_>, _>>()?;
            if key.iter().any(Value::is_null) {
                return Ok(Value::Null);
            }
            refs.eval_ref(*target, &key)?
        }
        Ir::Func(f, args) => {
            let vals = args.iter().map(ev).collect::<Result<Vec<_>, _>>()?;
            if vals.iter().any(Value::is_null) {
                return Ok(Value::Null);
            }
            func(*f, vals)?
        }
    })
}

fn overflow() -> RowError {
    RowError {
        message: "integer overflow".into(),
    }
}

fn cmp(a: &Value, b: &Value) -> Result<Ordering, RowError> {
    a.compare(b).ok_or_else(|| RowError {
        message: format!("internal: cannot order {} and {}", a.type_name(), b.type_name()),
    })
}

fn to_dec(v: &Value) -> Option<Dec> {
    match v {
        Value::Int(i) => Some(Dec::Finite(BigDecimal::from(*i))),
        Value::Decimal(d) => Some(d.clone()),
        _ => None,
    }
}

fn zero() -> BigDecimal {
    BigDecimal::from(0)
}

fn dec_neg(d: Dec) -> Dec {
    match d {
        Dec::Finite(x) => Dec::Finite(-x),
        Dec::Infinity => Dec::NegInfinity,
        Dec::NegInfinity => Dec::Infinity,
        Dec::NaN => Dec::NaN,
    }
}

/// -1, 0 or 1; NaN is handled by callers.
fn dec_sign(d: &Dec) -> i32 {
    match d {
        Dec::Finite(x) => match x.cmp(&zero()) {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        },
        Dec::Infinity => 1,
        Dec::NegInfinity => -1,
        Dec::NaN => 0,
    }
}

/// PostgreSQL numeric semantics for NaN and infinities.
fn dec_arith(op: ArOp, a: Dec, b: Dec) -> Dec {
    use Dec::*;
    match (op, a, b) {
        (_, NaN, _) | (_, _, NaN) => NaN,
        (ArOp::Sub, a, b) => dec_arith(ArOp::Add, a, dec_neg(b)),
        (ArOp::Add, Finite(x), Finite(y)) => Finite(x + y),
        (ArOp::Add, Infinity, NegInfinity) | (ArOp::Add, NegInfinity, Infinity) => NaN,
        (ArOp::Add, Infinity, _) | (ArOp::Add, _, Infinity) => Infinity,
        (ArOp::Add, _, _) => NegInfinity,
        (ArOp::Mul, Finite(x), Finite(y)) => Finite(x * y),
        (ArOp::Mul, a, b) => match dec_sign(&a) * dec_sign(&b) {
            0 => NaN,
            1 => Infinity,
            _ => NegInfinity,
        },
    }
}

fn arith(op: ArOp, a: Value, b: Value) -> Result<Value, RowError> {
    Ok(match (a, b) {
        (Value::Null, _) | (_, Value::Null) => Value::Null,
        (Value::Int(x), Value::Int(y)) => Value::Int(
            match op {
                ArOp::Add => x.checked_add(y),
                ArOp::Sub => x.checked_sub(y),
                ArOp::Mul => x.checked_mul(y),
            }
            .ok_or_else(overflow)?,
        ),
        (Value::Float(x), Value::Float(y)) => Value::Float(match op {
            ArOp::Add => x + y,
            ArOp::Sub => x - y,
            ArOp::Mul => x * y,
        }),
        (a, b) => match (to_dec(&a), to_dec(&b)) {
            (Some(x), Some(y)) => Value::Decimal(dec_arith(op, x, y)),
            _ => {
                return row_err(format!(
                    "internal: arithmetic on {} and {}",
                    a.type_name(),
                    b.type_name()
                ));
            }
        },
    })
}

fn bounded<T>(s: &str, f: impl Fn(&str) -> Option<T>) -> Option<Bounded<T>> {
    match s {
        "infinity" => Some(Bounded::Infinity),
        "-infinity" => Some(Bounded::NegInfinity),
        _ => f(s).map(Bounded::Finite),
    }
}

fn map_bounded<T, U>(b: Bounded<T>, f: impl Fn(T) -> U) -> Bounded<U> {
    match b {
        Bounded::NegInfinity => Bounded::NegInfinity,
        Bounded::Finite(x) => Bounded::Finite(f(x)),
        Bounded::Infinity => Bounded::Infinity,
    }
}

fn chars_substr(t: &str, start: i64, len: i64) -> Result<String, RowError> {
    if len < 0 {
        return row_err("substr(): negative length");
    }
    // PostgreSQL: positions before 1 still count towards the length.
    let end = start.saturating_add(len);
    let begin = start.max(1);
    if end <= begin {
        return Ok(String::new());
    }
    Ok(t.chars()
        .skip((begin - 1) as usize)
        .take((end - begin) as usize)
        .collect())
}

fn split_part(t: &str, delim: &str, n: i64) -> Result<String, RowError> {
    if n == 0 {
        return row_err("split_part(): field position must not be zero");
    }
    let fields: Vec<&str> = if delim.is_empty() {
        vec![t]
    } else {
        t.split(delim).collect()
    };
    let idx = if n > 0 {
        usize::try_from(n - 1).ok()
    } else {
        fields.len().checked_sub(n.unsigned_abs() as usize)
    };
    Ok(idx.and_then(|i| fields.get(i)).copied().unwrap_or("").to_string())
}

fn dec_to_int(d: &Dec, what: &str) -> Result<i64, RowError> {
    let Dec::Finite(x) = d else {
        return row_err(format!("{what}: value is not finite"));
    };
    if !x.is_integer() {
        return row_err(format!("{what}: value is not integral"));
    }
    i64::from_str(&x.with_scale(0).to_plain_string()).or_else(|_| row_err(format!("{what}: value out of Int range")))
}

/// Float → Decimal through the shortest round-trip digits (Rust's `Display` never uses an exponent).
fn float_to_dec(f: f64) -> Dec {
    if f.is_nan() {
        Dec::NaN
    } else if f.is_infinite() {
        if f > 0.0 { Dec::Infinity } else { Dec::NegInfinity }
    } else {
        Dec::parse(&format!("{f}")).unwrap_or(Dec::NaN)
    }
}

fn dec_to_float(d: &Dec) -> f64 {
    match d {
        Dec::NaN => f64::NAN,
        Dec::Infinity => f64::INFINITY,
        Dec::NegInfinity => f64::NEG_INFINITY,
        // Correctly rounded: Rust's parser rounds exact decimal text to nearest.
        Dec::Finite(x) => x.to_plain_string().parse().unwrap_or(f64::NAN),
    }
}

fn func(f: Func, mut v: Vec<Value>) -> Result<Value, RowError> {
    use Value as V;
    let bad = |name: &str| {
        row_err(format!(
            "internal: {name}() got {}",
            v.iter().map(Value::type_name).collect::<Vec<_>>().join(", ")
        ))
    };
    Ok(match (f, v.as_slice()) {
        (Func::Lower, [V::Text(t)]) => V::Text(t.to_lowercase()),
        (Func::Upper, [V::Text(t)]) => V::Text(t.to_uppercase()),
        (Func::Trim, [V::Text(t)]) => V::Text(t.trim_matches(' ').into()),
        (Func::Ltrim, [V::Text(t)]) => V::Text(t.trim_start_matches(' ').into()),
        (Func::Rtrim, [V::Text(t)]) => V::Text(t.trim_end_matches(' ').into()),
        (Func::Length, [V::Text(t)]) => V::Int(t.chars().count() as i64),
        (Func::Substr, [V::Text(t), V::Int(s), V::Int(n)]) => V::Text(chars_substr(t, *s, *n)?),
        // Like PostgreSQL, an empty `from` leaves the text unchanged.
        (Func::Replace, [V::Text(t), V::Text(from), _]) if from.is_empty() => V::Text(t.clone()),
        (Func::Replace, [V::Text(t), V::Text(from), V::Text(to)]) => V::Text(t.replace(from.as_str(), to)),
        (Func::SplitPart, [V::Text(t), V::Text(d), V::Int(n)]) => V::Text(split_part(t, d, *n)?),
        (Func::Abs, [V::Int(i)]) => V::Int(i.checked_abs().ok_or_else(overflow)?),
        (Func::Abs, [V::Decimal(d)]) => V::Decimal(if dec_sign(d) < 0 { dec_neg(d.clone()) } else { d.clone() }),
        (Func::Abs, [V::Float(x)]) => V::Float(x.abs()),
        (Func::Round(s) | Func::Trunc(s), [x @ (V::Int(_) | V::Decimal(_))]) => {
            let mode = if matches!(f, Func::Round(_)) {
                RoundingMode::HalfUp
            } else {
                RoundingMode::Down
            };
            V::Decimal(match to_dec(x) {
                Some(Dec::Finite(d)) => Dec::Finite(d.with_scale_round(s, mode)),
                Some(other) => other,
                None => return bad("round"),
            })
        }
        (Func::Text, [x]) => V::Text(x.to_text().unwrap_or_default()),
        (Func::ToInt, [V::Int(i)]) => V::Int(*i),
        (Func::ToInt, [V::Bool(b)]) => V::Int(*b as i64),
        (Func::ToInt, [V::Text(t)]) => {
            let ok = !t.is_empty() && t.trim_start_matches(['+', '-']).bytes().all(|b| b.is_ascii_digit());
            V::Int(t.parse().ok().filter(|_| ok).ok_or_else(|| RowError {
                message: "int(): text is not an integer in Int range".into(),
            })?)
        }
        (Func::ToInt, [V::Decimal(d)]) => V::Int(dec_to_int(d, "int()")?),
        (Func::ToInt, [V::Float(x)]) => V::Int(dec_to_int(&float_to_dec(*x), "int()")?),
        (Func::ToDecimal, [V::Text(t)]) => V::Decimal(Dec::parse(t).ok_or_else(|| RowError {
            message: "decimal(): text is not a decimal".into(),
        })?),
        (Func::ToDecimal, [V::Float(x)]) => V::Decimal(float_to_dec(*x)),
        (Func::ToDecimal, [x @ (V::Int(_) | V::Decimal(_))]) => V::Decimal(to_dec(x).unwrap_or(Dec::NaN)),
        (Func::ToFloat, [V::Int(i)]) => V::Float(*i as f64),
        (Func::ToFloat, [V::Decimal(d)]) => V::Float(dec_to_float(d)),
        (Func::ToFloat, [V::Float(x)]) => V::Float(*x),
        (Func::ToFloat, [V::Text(t)]) => V::Float(parse_float(t).ok_or_else(|| RowError {
            message: "float(): text is not a number".into(),
        })?),
        (Func::ToBool, [V::Bool(b)]) => V::Bool(*b),
        (Func::ToBool, [V::Text(t)]) => match t.as_str() {
            "true" => V::Bool(true),
            "false" => V::Bool(false),
            _ => return row_err("bool(): text is not 'true' or 'false'"),
        },
        (Func::ToBool, [V::Int(i)]) => match i {
            0 => V::Bool(false),
            1 => V::Bool(true),
            _ => return row_err("bool(): Int is not 0 or 1"),
        },
        (Func::ToUuid, [V::Uuid(u)]) => V::Uuid(*u),
        (Func::ToUuid, [V::Text(t)]) => V::Uuid(parse_uuid(t).ok_or_else(|| RowError {
            message: "uuid(): text is not a hyphenated UUID".into(),
        })?),
        (Func::ToDate, [V::Date(d)]) => V::Date(*d),
        (Func::ToDate, [V::Text(t)]) => V::Date(bounded(t, calendar::parse_date).ok_or_else(|| RowError {
            message: "date(): text is not YYYY-MM-DD".into(),
        })?),
        (Func::ToDate, [V::Timestamp(ts) | V::TimestampTz(ts)]) => {
            V::Date(map_bounded(*ts, |us| calendar::decompose(us).0))
        }
        (Func::ToTimestamp, [V::Timestamp(ts)]) => V::Timestamp(*ts),
        (Func::ToTimestamp, [V::Date(d)]) => V::Timestamp(map_bounded(*d, |days| calendar::compose(days, 0))),
        (Func::ToTimestamp, [V::Text(t)]) => {
            V::Timestamp(bounded(t, calendar::parse_timestamp).ok_or_else(|| RowError {
                message: "timestamp(): text is not a timestamp".into(),
            })?)
        }
        (Func::ToTimestampTz, [V::TimestampTz(ts)]) => V::TimestampTz(*ts),
        (Func::ToTimestampTz, [V::Text(t)]) => {
            V::TimestampTz(bounded(t, calendar::parse_timestamptz).ok_or_else(|| RowError {
                message: "timestamptz(): text is not a timestamp with an offset or Z".into(),
            })?)
        }
        (Func::AssumeUtc, [V::Timestamp(ts)]) => V::TimestampTz(*ts),
        (Func::ToUtc, [V::TimestampTz(ts)]) => V::Timestamp(*ts),
        (Func::EpochMs, [V::TimestampTz(ts)]) => match ts {
            // Floor, so instants before 1970 map to the millisecond that contains them.
            Bounded::Finite(us) => V::Int(i64::try_from(us.div_euclid(1000)).map_err(|_| overflow())?),
            _ => return row_err("epoch_ms(): timestamp is infinite"),
        },
        (Func::FromEpochMs, [V::Int(ms)]) => V::TimestampTz(Bounded::Finite(*ms as i128 * 1000)),
        (Func::ToJson, [V::Json(_)]) => v.swap_remove(0),
        (Func::ToJson, [V::Text(t)]) => V::Json(parse_json(t).ok_or_else(|| RowError {
            message: "json(): text is not valid JSON".into(),
        })?),
        (Func::JsonGet, [V::Json(j), V::Text(k)]) => match j.get(k.as_str()) {
            Some(m) => V::Json(m.clone()),
            _ => V::Null,
        },
        (Func::JsonText, [V::Json(j), V::Text(k)]) => match j.get(k.as_str()) {
            None | Some(serde_json::Value::Null) => V::Null,
            Some(serde_json::Value::String(s)) => V::Text(s.clone()),
            Some(m) => V::Text(serde_json::to_string(m).unwrap_or_default()),
        },
        _ => return bad(&format!("{f:?}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::check::{RefInfo, RefResolver, Scope, Ty, check};
    use crate::expr::parse::parse;
    use crate::model::{CanonicalType, Column, Table};

    fn table() -> Table {
        let col = |name: &str, ty| Column {
            name: name.into(),
            ty,
            native: String::new(),
            nullable: true,
            default: None,
            identity: None,
            generated: false,
            sequence: None,
            unsigned: false,
            fraction_digits: None,
        };
        Table {
            name: "src".into(),
            columns: vec![
                col("i", CanonicalType::Int { bits: 64 }),
                col("t", CanonicalType::text()),
                col(
                    "d",
                    CanonicalType::Decimal {
                        precision: None,
                        scale: None,
                    },
                ),
                col("ts", CanonicalType::Timestamp),
                col("tz", CanonicalType::TimestampTz),
                col("j", CanonicalType::Json { binary: true }),
                col("f", CanonicalType::Float { bits: 64 }),
            ],
            primary_key: vec!["i".into()],
            uniques: vec![],
            foreign_keys: vec![],
            estimated_rows: None,
            strict: false,
        }
    }

    struct Refs;
    impl RefResolver for Refs {
        fn resolve(&self, _: &str) -> Result<RefInfo, String> {
            Ok(RefInfo {
                index: 0,
                key_types: vec![Ty::Int(64)],
                result: Ty::Int(64),
            })
        }
    }
    struct Times1000;
    impl RefEval for Times1000 {
        fn eval_ref(&self, _: usize, key: &[Value]) -> Result<Value, RowError> {
            match key {
                [Value::Int(i)] => Ok(Value::Int(i * 1000)),
                _ => row_err("bad key"),
            }
        }
    }

    fn dec(s: &str) -> Value {
        Value::Decimal(Dec::parse(s).unwrap())
    }

    /// Row: i=7, t='Hello World', d=2.345, ts=2024-02-29T23:30:00, tz=1969-12-31T23:59:59.9995Z, j={"a":1,"b":"x","n":null}, f=1.5
    fn row() -> Vec<Value> {
        vec![
            Value::Int(7),
            Value::Text("Hello World".into()),
            dec("2.345"),
            Value::Timestamp(Bounded::Finite(
                calendar::parse_timestamp("2024-02-29T23:30:00").unwrap(),
            )),
            Value::TimestampTz(Bounded::Finite(-500)),
            Value::Json(parse_json(r#"{"b":"x","a":1.50,"n":null}"#).unwrap()),
            Value::Float(1.5),
        ]
    }

    fn run_on(src: &str, row: &[Value]) -> Result<Value, RowError> {
        let t = table();
        let c = check(
            &parse(src).unwrap(),
            &Scope {
                table: &t,
                only: None,
                refs: &Refs,
            },
        )
        .unwrap_or_else(|e| panic!("{src}: {e:?}"));
        eval(&c.ir, row, &Times1000)
    }

    fn txt(src: &str) -> String {
        match run_on(src, &row()).unwrap_or_else(|e| panic!("{src}: {e:?}")) {
            Value::Null => "NULL".into(),
            v => v.to_text().unwrap(),
        }
    }

    #[test]
    fn functions() {
        let cases = [
            ("lower(t) || upper('ß')", "hello worldSS"),
            (
                "trim('  a b  ') || '|' || ltrim('  a') || '|' || rtrim('a  ')",
                "a b|a|a",
            ),
            ("length('héllo')", "5"),
            ("substr(t, 1, 5)", "Hello"),
            ("substr(t, 0, 3)", "He"),
            ("substr(t, 7, 100)", "World"),
            ("substr(t, -5, 3)", ""),
            ("replace(t, 'o', '0')", "Hell0 W0rld"),
            ("replace(t, '', 'x')", "Hello World"),
            ("split_part('a,b,c', ',', 2)", "b"),
            ("split_part('a,b,c', ',', -1)", "c"),
            ("split_part('a,b,c', ',', 9)", ""),
            ("round(d, 2)", "2.35"),
            ("round(-2.345, 2)", "-2.35"),
            ("trunc(d, 2)", "2.34"),
            ("round(i, 2)", "7.00"),
            ("d * 2", "4.690"),
            ("d + i", "9.345"),
            ("int('-42') + int(3.0) + int(true)", "-38"),
            ("decimal(f)", "1.5"),
            ("float(d)", "2.345"),
            ("bool('true')", "true"),
            (
                "text(uuid('A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11'))",
                "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
            ),
            ("date(ts)", "2024-02-29"),
            ("timestamp(date('2024-03-01'))", "2024-03-01T00:00:00"),
            ("assume_utc(ts)", "2024-02-29T23:30:00Z"),
            (
                "to_utc(timestamptz('2024-03-01T01:30:00+02:00'))",
                "2024-02-29T23:30:00",
            ),
            ("epoch_ms(tz)", "-1"),
            ("from_epoch_ms(1500)", "1970-01-01T00:00:01.5Z"),
            ("date('infinity')", "infinity"),
            ("json_text(j, 'b') || json_text(j, 'a')", "x1.50"),
            ("json_text(j, 'n')", "NULL"),
            ("json_get(j, 'missing')", "NULL"),
            ("json_get(j, 'n')", "null"),
            ("text(j)", r#"{"a":1.50,"b":"x","n":null}"#),
            ("if(i > 5, 'big', 'small')", "big"),
            ("if(null, 'a', 'b')", "b"),
            ("coalesce(null, t)", "Hello World"),
            ("nullif(i, 7)", "NULL"),
            ("nullif(d, 2.3450)", "NULL"),
            ("ref('x', i)", "7000"),
            ("ref('x', null)", "NULL"),
            ("text(-i * 2 - 1)", "-15"),
        ];
        for (src, want) in cases {
            assert_eq!(txt(src), want, "{src}");
        }
        assert_eq!(txt("text(abs(-3)) || text(abs(-1.5)) || text(abs(f))"), "31.51.5");
    }

    #[test]
    fn three_valued_logic() {
        let cases = [
            ("null and false", "false"),
            ("null and true", "NULL"),
            ("null or true", "true"),
            ("null or false", "NULL"),
            ("not (null = 1)", "NULL"),
            ("null is null", "true"),
            ("t is not null", "true"),
            // Short-circuit: the failing conversion is not evaluated.
            ("false and int('x') = 1", "false"),
            ("true or int('x') = 1", "true"),
        ];
        for (src, want) in cases {
            assert_eq!(txt(src), want, "{src}");
        }
    }

    #[test]
    fn nulls_propagate() {
        let nulls = vec![Value::Null; 7];
        for src in [
            "lower(t)",
            "i + 1",
            "round(d, 1)",
            "t || 'x'",
            "int(t)",
            "epoch_ms(tz)",
            "-i",
        ] {
            assert_eq!(run_on(src, &nulls).unwrap(), Value::Null, "{src}");
        }
        assert_eq!(run_on("coalesce(t, 'd')", &nulls).unwrap(), Value::Text("d".into()));
    }

    #[test]
    fn decimal_specials_follow_postgres() {
        let r = |s: &str| txt(s);
        assert_eq!(r("decimal('Infinity') + 1"), "Infinity");
        assert_eq!(r("decimal('Infinity') - decimal('Infinity')"), "NaN");
        assert_eq!(r("decimal('-Infinity') * 0"), "NaN");
        assert_eq!(r("decimal('-Infinity') * -2"), "Infinity");
        assert_eq!(r("decimal('NaN') + 1"), "NaN");
        assert_eq!(r("abs(decimal('-Infinity'))"), "Infinity");
        assert_eq!(r("round(decimal('NaN'), 2)"), "NaN");
    }

    #[test]
    fn row_errors_carry_no_values() {
        let row = row();
        let secret = vec![
            Value::Int(i64::MAX),
            Value::Text("s3cr3t-value".into()),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
        ];
        let cases = [
            ("i + 1", "overflow"),
            ("i * 2", "overflow"),
            ("-(-i - 1)", "overflow"),
            ("int(t)", "not an integer"),
            ("uuid(t)", "UUID"),
            ("date(t)", "YYYY-MM-DD"),
            ("json(t)", "JSON"),
            ("bool(t)", "'true'"),
            ("decimal(t)", "not a decimal"),
            ("required(d)", "NULL"),
            ("substr(t, 1, -1)", "negative"),
            ("split_part(t, ',', 0)", "zero"),
        ];
        for (src, needle) in cases {
            let e = run_on(src, &secret).expect_err(src);
            assert!(e.message.contains(needle), "{src}: {e:?}");
            assert!(
                !e.message.contains("s3cr3t") && !e.message.contains(&i64::MAX.to_string()),
                "{src} leaked a value: {e:?}"
            );
        }
        assert!(run_on("int(2.5)", &row).unwrap_err().message.contains("not integral"));
        assert!(run_on("int(f)", &row).unwrap_err().message.contains("not integral"));
        assert!(
            run_on("epoch_ms(timestamptz('infinity'))", &row)
                .unwrap_err()
                .message
                .contains("infinite")
        );
    }
}
