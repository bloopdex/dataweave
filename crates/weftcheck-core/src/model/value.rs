//! Canonical values, their canonical text form (docs/spec-language.md §5), their canonical byte encoding,
//! and the equality and ordering derived from it (§6). This module is the single definition of "equal".

use super::calendar;
use super::schema::CanonicalType;
use bigdecimal::BigDecimal;
use serde_json::Value as Json;
use std::cmp::Ordering;
use std::str::FromStr;

/// A finite value or one of PostgreSQL's infinities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bounded<T> {
    NegInfinity,
    Finite(T),
    Infinity,
}

/// Exact decimal, including PostgreSQL's NaN and infinities.
#[derive(Debug, Clone)]
pub enum Dec {
    NaN,
    NegInfinity,
    Finite(BigDecimal),
    Infinity,
}

impl Dec {
    pub fn parse(s: &str) -> Option<Dec> {
        match s {
            "NaN" => Some(Dec::NaN),
            "Infinity" => Some(Dec::Infinity),
            "-Infinity" => Some(Dec::NegInfinity),
            _ => {
                let t = s.strip_prefix('+').unwrap_or(s);
                let digits = t.strip_prefix('-').unwrap_or(t);
                // Plain notation only (digits with at most one dot) — no exponents, no whitespace.
                let ok = !digits.is_empty()
                    && digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                    && digits.bytes().filter(|&b| b == b'.').count() <= 1
                    && digits.bytes().any(|b| b.is_ascii_digit());
                if !ok {
                    return None;
                }
                BigDecimal::from_str(t).ok().map(Dec::Finite)
            }
        }
    }

    /// Plain notation keeping the scale (`1.50`).
    pub fn to_text(&self) -> String {
        match self {
            Dec::NaN => "NaN".into(),
            Dec::Infinity => "Infinity".into(),
            Dec::NegInfinity => "-Infinity".into(),
            Dec::Finite(d) => d.to_plain_string(),
        }
    }

    /// Number of fractional digits as written (negative for values like 1E+3).
    pub fn scale(&self) -> Option<i64> {
        match self {
            Dec::Finite(d) => Some(d.fractional_digit_count()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Decimal(Dec),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
    /// Days since 1970-01-01.
    Date(Bounded<i64>),
    /// Microseconds since midnight (0 ..= 24:00:00).
    Time(i64),
    /// Microseconds since 1970-01-01T00:00:00, no zone.
    Timestamp(Bounded<i128>),
    /// Microseconds since 1970-01-01T00:00:00Z.
    TimestampTz(Bounded<i128>),
    Uuid([u8; 16]),
    Json(Json),
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// Name of the value's type, for messages.
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "Null",
            Value::Bool(_) => "Bool",
            Value::Int(_) => "Int",
            Value::Decimal(_) => "Decimal",
            Value::Float(_) => "Float",
            Value::Text(_) => "Text",
            Value::Bytes(_) => "Bytes",
            Value::Date(_) => "Date",
            Value::Time(_) => "Time",
            Value::Timestamp(_) => "Timestamp",
            Value::TimestampTz(_) => "TimestampTz",
            Value::Uuid(_) => "Uuid",
            Value::Json(_) => "Json",
        }
    }

    /// The canonical text form; `None` for NULL.
    pub fn to_text(&self) -> Option<String> {
        Some(match self {
            Value::Null => return None,
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Decimal(d) => d.to_text(),
            Value::Float(f) => float_text(*f),
            Value::Text(s) => s.clone(),
            Value::Bytes(b) => bytes_text(b),
            Value::Date(d) => bounded_text(d, |v| calendar::format_date(*v)),
            Value::Time(t) => calendar::format_time(*t),
            Value::Timestamp(t) => bounded_text(t, |v| calendar::format_timestamp(*v)),
            Value::TimestampTz(t) => bounded_text(t, |v| calendar::format_timestamptz(*v)),
            Value::Uuid(u) => uuid_text(u),
            Value::Json(j) => serde_json::to_string(j).unwrap_or_default(),
        })
    }

    /// Appends the canonical encoding. Equal values (§6) produce equal bytes and different values different bytes.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Value::Null => out.push(0),
            Value::Bool(b) => out.extend([1, *b as u8]),
            Value::Int(i) => {
                out.push(2);
                out.extend(i.to_be_bytes());
            }
            Value::Decimal(d) => encode_dec(d, out),
            Value::Float(f) => {
                out.push(7);
                let f = if *f == 0.0 {
                    0.0
                } else if f.is_nan() {
                    f64::NAN
                } else {
                    *f
                };
                out.extend(f.to_bits().to_be_bytes());
            }
            Value::Text(s) => encode_bytes(8, s.as_bytes(), out),
            Value::Bytes(b) => encode_bytes(9, b, out),
            Value::Date(d) => {
                out.push(10);
                encode_bounded(d, out, |v, o| o.extend(v.to_be_bytes()));
            }
            Value::Time(t) => {
                out.push(11);
                out.extend(t.to_be_bytes());
            }
            Value::Timestamp(t) => {
                out.push(12);
                encode_bounded(t, out, |v, o| o.extend(v.to_be_bytes()));
            }
            Value::TimestampTz(t) => {
                out.push(13);
                encode_bounded(t, out, |v, o| o.extend(v.to_be_bytes()));
            }
            Value::Uuid(u) => {
                out.push(14);
                out.extend(u);
            }
            Value::Json(j) => {
                out.push(15);
                encode_json(j, out);
            }
        }
    }

    pub fn encoded(&self) -> Vec<u8> {
        let mut v = Vec::new();
        self.encode(&mut v);
        v
    }

    /// Ordering for expression comparisons between values of one type; `None` when not comparable.
    pub fn compare(&self, other: &Value) -> Option<Ordering> {
        use Value::*;
        match (self, other) {
            (Bool(a), Bool(b)) => Some(a.cmp(b)),
            (Int(a), Int(b)) => Some(a.cmp(b)),
            (Decimal(a), Decimal(b)) => Some(dec_cmp(a, b)),
            (Int(a), Decimal(b)) => Some(dec_cmp(&Dec::Finite(BigDecimal::from(*a)), b)),
            (Decimal(a), Int(b)) => Some(dec_cmp(a, &Dec::Finite(BigDecimal::from(*b)))),
            (Float(a), Float(b)) => Some(float_cmp(*a, *b)),
            (Text(a), Text(b)) => Some(a.cmp(b)),
            (Bytes(a), Bytes(b)) => Some(a.cmp(b)),
            (Date(a), Date(b)) => Some(a.cmp(b)),
            (Time(a), Time(b)) => Some(a.cmp(b)),
            (Timestamp(a), Timestamp(b)) => Some(a.cmp(b)),
            (TimestampTz(a), TimestampTz(b)) => Some(a.cmp(b)),
            (Uuid(a), Uuid(b)) => Some(a.cmp(b)),
            (Json(_), Json(_)) => (self.encoded() == other.encoded()).then_some(Ordering::Equal),
            _ => None,
        }
    }
}

impl PartialEq for Value {
    /// Canonical equality (docs/spec-language.md §6).
    fn eq(&self, other: &Self) -> bool {
        self.encoded() == other.encoded()
    }
}

/// Parses a value of type `ty` from its canonical text form (§5) or from PostgreSQL's `::text` output under the
/// session settings Weftcheck uses (ISO dates, UTC, hex bytea). `None` if the text is not a value of that type.
pub fn parse_text(s: &str, ty: &CanonicalType) -> Option<Value> {
    fn bounded<T>(s: &str, f: impl Fn(&str) -> Option<T>) -> Option<Bounded<T>> {
        match s {
            "infinity" => Some(Bounded::Infinity),
            "-infinity" => Some(Bounded::NegInfinity),
            _ => f(s).map(Bounded::Finite),
        }
    }
    use CanonicalType as C;
    Some(match ty {
        C::Bool => Value::Bool(match s {
            "true" | "t" => true,
            "false" | "f" => false,
            _ => return None,
        }),
        C::Int { .. } => Value::Int(s.parse().ok()?),
        C::Decimal { .. } => Value::Decimal(Dec::parse(s)?),
        // A float4 is held as the f64 it widens to, so it round-trips exactly.
        C::Float { bits: 32 } => Value::Float(match parse_float(s)? {
            f if f.is_finite() => s.parse::<f32>().ok()? as f64,
            f => f,
        }),
        C::Float { .. } => Value::Float(parse_float(s)?),
        C::Text { fixed: true, .. } => Value::Text(s.trim_end_matches(' ').to_string()),
        C::Text { .. } | C::Enum { .. } | C::Opaque => Value::Text(s.to_string()),
        C::Bytes => Value::Bytes(parse_bytes_hex(s)?),
        C::Date => Value::Date(bounded(s, calendar::parse_date)?),
        C::Time => Value::Time(calendar::parse_time(s)?),
        C::Timestamp => Value::Timestamp(bounded(s, calendar::parse_timestamp)?),
        C::TimestampTz => Value::TimestampTz(bounded(s, calendar::parse_timestamptz)?),
        C::Uuid => Value::Uuid(parse_uuid(s)?),
        C::Json { .. } => Value::Json(parse_json(s)?),
    })
}

/// PostgreSQL orders NaN above every number and treats NaN = NaN.
fn float_cmp(a: f64, b: f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        _ => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
    }
}

fn dec_rank(d: &Dec) -> u8 {
    match d {
        Dec::NegInfinity => 0,
        Dec::Finite(_) => 1,
        Dec::Infinity => 2,
        Dec::NaN => 3,
    }
}

pub fn dec_cmp(a: &Dec, b: &Dec) -> Ordering {
    match (a, b) {
        (Dec::Finite(x), Dec::Finite(y)) => x.cmp(y),
        _ => dec_rank(a).cmp(&dec_rank(b)),
    }
}

fn encode_bytes(tag: u8, b: &[u8], out: &mut Vec<u8>) {
    out.push(tag);
    out.extend((b.len() as u64).to_be_bytes());
    out.extend(b);
}

fn encode_bounded<T>(b: &Bounded<T>, out: &mut Vec<u8>, f: impl Fn(&T, &mut Vec<u8>)) {
    match b {
        Bounded::NegInfinity => out.push(0),
        Bounded::Finite(v) => {
            out.push(1);
            f(v, out);
        }
        Bounded::Infinity => out.push(2),
    }
}

fn encode_dec(d: &Dec, out: &mut Vec<u8>) {
    match d {
        Dec::NaN => out.push(4),
        Dec::Infinity => out.push(5),
        Dec::NegInfinity => out.push(6),
        Dec::Finite(v) => {
            // Normalized: trailing zeros removed, so 1.10 and 1.1 encode identically; zero has one form.
            let n = v.normalized();
            let (int, exp) = n.as_bigint_and_exponent();
            let (sign, mag) = int.to_bytes_be();
            out.push(3);
            out.push(match sign {
                bigdecimal::num_bigint::Sign::Minus => 0,
                bigdecimal::num_bigint::Sign::NoSign => 1,
                bigdecimal::num_bigint::Sign::Plus => 2,
            });
            let exp = if int.sign() == bigdecimal::num_bigint::Sign::NoSign {
                0
            } else {
                exp
            };
            out.extend(exp.to_be_bytes());
            out.extend((mag.len() as u64).to_be_bytes());
            out.extend(mag);
        }
    }
}

fn encode_json(j: &Json, out: &mut Vec<u8>) {
    match j {
        Json::Null => out.push(0),
        Json::Bool(b) => out.extend([1, *b as u8]),
        Json::Number(n) => {
            // Numbers compare as decimals: 1.0 and 1 are equal JSON numbers.
            let s = n.to_string();
            match BigDecimal::from_str(&s) {
                Ok(d) => encode_dec(&Dec::Finite(d), out),
                Err(_) => encode_bytes(8, s.as_bytes(), out),
            }
        }
        Json::String(s) => encode_bytes(8, s.as_bytes(), out),
        Json::Array(a) => {
            out.push(16);
            out.extend((a.len() as u64).to_be_bytes());
            for v in a {
                encode_json(v, out);
            }
        }
        Json::Object(m) => {
            // serde_json's map is ordered by key without the `preserve_order` feature.
            out.push(17);
            out.extend((m.len() as u64).to_be_bytes());
            for (k, v) in m {
                encode_bytes(8, k.as_bytes(), out);
                encode_json(v, out);
            }
        }
    }
}

fn bounded_text<T>(b: &Bounded<T>, f: impl Fn(&T) -> String) -> String {
    match b {
        Bounded::NegInfinity => "-infinity".into(),
        Bounded::Finite(v) => f(v),
        Bounded::Infinity => "infinity".into(),
    }
}

pub fn float_text(f: f64) -> String {
    if f.is_nan() {
        "NaN".into()
    } else if f.is_infinite() {
        if f > 0.0 { "Infinity".into() } else { "-Infinity".into() }
    } else if f != 0.0 && (f.abs() >= 1e16 || f.abs() < 1e-5) {
        format!("{f:e}")
    } else {
        format!("{f}")
    }
}

pub fn bytes_text(b: &[u8]) -> String {
    let mut s = String::with_capacity(2 + b.len() * 2);
    s.push_str("\\x");
    for byte in b {
        s.push_str(&format!("{byte:02x}"));
    }
    s
}

pub fn parse_bytes_hex(s: &str) -> Option<Vec<u8>> {
    let h = s.strip_prefix("\\x")?;
    if h.len() % 2 != 0 {
        return None;
    }
    (0..h.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(h.get(i..i + 2)?, 16).ok())
        .collect()
}

pub fn uuid_text(u: &[u8; 16]) -> String {
    let h: String = u.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// Hyphenated form, any case.
pub fn parse_uuid(s: &str) -> Option<[u8; 16]> {
    let b = s.as_bytes();
    if b.len() != 36 || [8, 13, 18, 23].iter().any(|&i| b[i] != b'-') {
        return None;
    }
    let hex: String = s.chars().filter(|&c| c != '-').collect();
    let mut out = [0u8; 16];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Parses a float in Rust/PostgreSQL text forms (`1e+21`, `NaN`, `Infinity`, `-Infinity`).
pub fn parse_float(s: &str) -> Option<f64> {
    match s {
        "NaN" => Some(f64::NAN),
        "Infinity" => Some(f64::INFINITY),
        "-Infinity" => Some(f64::NEG_INFINITY),
        _ if s
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E')) =>
        {
            s.parse().ok()
        }
        _ => None,
    }
}

/// Parses JSON with numbers kept exactly (serde_json's `arbitrary_precision`).
pub fn parse_json(s: &str) -> Option<Json> {
    serde_json::from_str(s).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn dec(s: &str) -> Value {
        Value::Decimal(Dec::parse(s).unwrap())
    }

    #[test]
    fn decimals_are_equal_numerically_but_keep_their_text() {
        assert_eq!(dec("1.10"), dec("1.1"));
        assert_eq!(dec("0.000"), dec("0"));
        assert_eq!(dec("-0.0"), dec("0"));
        assert_ne!(dec("1.1"), dec("1.01"));
        assert_eq!(dec("1.50").to_text().unwrap(), "1.50");
        assert_eq!(
            dec("123456789012345678901234567890.12345678901234567890")
                .to_text()
                .unwrap(),
            "123456789012345678901234567890.12345678901234567890"
        );
        assert_eq!(dec("0.0000001").to_text().unwrap(), "0.0000001");
        assert_ne!(dec("NaN"), dec("Infinity"));
        assert_eq!(dec("NaN"), dec("NaN"));
    }

    #[test]
    fn decimal_parsing_is_strict() {
        for s in ["1e5", " 1", "1.", ".5", "--1", "1.2.3", "", "abc", "1,5"] {
            let ok = Dec::parse(s).is_some();
            // "1." and ".5" are accepted by PostgreSQL; we accept them too since they are unambiguous.
            if s == "1." || s == ".5" {
                assert!(ok, "{s}");
            } else {
                assert!(!ok, "{s}");
            }
        }
    }

    #[test]
    fn parse_text_reads_canonical_and_postgres_forms() {
        use CanonicalType as C;
        let txt = |s: &str, ty: &C| parse_text(s, ty).map(|v| v.to_text().unwrap());
        let cases: &[(&str, C, &str)] = &[
            ("t", C::Bool, "true"),
            ("-9223372036854775808", C::Int { bits: 64 }, "-9223372036854775808"),
            (
                "1.50",
                C::Decimal {
                    precision: None,
                    scale: None,
                },
                "1.50",
            ),
            (
                "NaN",
                C::Decimal {
                    precision: None,
                    scale: None,
                },
                "NaN",
            ),
            ("1e+21", C::Float { bits: 64 }, "1e21"),
            (
                "ab  ",
                C::Text {
                    max_chars: Some(4),
                    fixed: true,
                },
                "ab",
            ),
            ("\\xdeadbeef", C::Bytes, "\\xdeadbeef"),
            ("0044-03-15 BC", C::Date, "-0043-03-15"),
            ("-0043-03-15", C::Date, "-0043-03-15"),
            ("infinity", C::Date, "infinity"),
            ("24:00:00", C::Time, "24:00:00"),
            ("2024-05-01 10:00:00.5", C::Timestamp, "2024-05-01T10:00:00.5"),
            ("2024-05-01T10:00:00", C::Timestamp, "2024-05-01T10:00:00"),
            ("2024-05-01 10:00:00+00", C::TimestampTz, "2024-05-01T10:00:00Z"),
            ("2024-05-01T10:00:00Z", C::TimestampTz, "2024-05-01T10:00:00Z"),
            ("-infinity", C::TimestampTz, "-infinity"),
            (
                "A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11",
                C::Uuid,
                "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
            ),
            (
                "{\"b\": 1, \"a\": [true]}",
                C::Json { binary: true },
                "{\"a\":[true],\"b\":1}",
            ),
        ];
        for (input, ty, want) in cases {
            assert_eq!(txt(input, ty).as_deref(), Some(*want), "{input} as {ty}");
        }
        for (input, ty) in [
            ("yes", C::Bool),
            ("1.5", C::Int { bits: 64 }),
            ("2024-02-30", C::Date),
            ("xyz", C::Uuid),
            ("\\xabc", C::Bytes),
        ] {
            assert!(parse_text(input, &ty).is_none(), "{input} as {ty}");
        }
        // float4 values are widened exactly.
        assert_eq!(
            parse_text("0.1", &C::Float { bits: 32 }),
            Some(Value::Float(0.1f32 as f64))
        );
    }

    #[test]
    fn floats_follow_postgres_equality() {
        assert_eq!(Value::Float(0.0), Value::Float(-0.0));
        assert_eq!(Value::Float(f64::NAN), Value::Float(f64::NAN));
        assert_ne!(Value::Float(0.1), Value::Float(0.1 + f64::EPSILON));
        assert_eq!(float_text(0.1), "0.1");
        assert_eq!(float_text(1e21), "1e21");
        assert_eq!(float_text(1.5e-7), "1.5e-7");
        assert_eq!(float_text(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(parse_float("1e+21"), Some(1e21));
    }

    #[test]
    fn different_types_never_compare_equal() {
        assert_ne!(Value::Int(1), dec("1"));
        assert_ne!(Value::Text("1".into()), Value::Int(1));
        assert_ne!(Value::Null, Value::Text(String::new()));
        assert_ne!(
            Value::Timestamp(Bounded::Finite(0)),
            Value::TimestampTz(Bounded::Finite(0))
        );
    }

    #[test]
    fn json_is_structural_with_decimal_numbers() {
        let a = Value::Json(parse_json(r#"{"b":[1,2.50],"a":null}"#).unwrap());
        let b = Value::Json(parse_json(r#"{"a": null, "b": [1.0, 2.5]}"#).unwrap());
        assert_eq!(a, b);
        let c = Value::Json(parse_json(r#"{"a": null, "b": [2.5, 1]}"#).unwrap());
        assert_ne!(a, c, "array order is significant");
        // Duplicate keys: the last one wins, as in jsonb.
        let d = Value::Json(parse_json(r#"{"a":1,"a":2}"#).unwrap());
        assert_eq!(d, Value::Json(parse_json(r#"{"a":2}"#).unwrap()));
        assert_eq!(a.to_text().unwrap(), r#"{"a":null,"b":[1,2.50]}"#);
    }

    #[test]
    fn bytes_and_uuid_text_forms() {
        assert_eq!(bytes_text(&[0, 255]), "\\x00ff");
        assert_eq!(parse_bytes_hex("\\x00FF"), Some(vec![0, 255]));
        assert_eq!(parse_bytes_hex("\\x"), Some(vec![]));
        assert_eq!(parse_bytes_hex("00ff"), None);
        let u = parse_uuid("A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11").unwrap();
        assert_eq!(uuid_text(&u), "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11");
        assert_eq!(parse_uuid("a0eebc999c0b4ef8bb6d6bb9bd380a11"), None);
    }

    proptest! {
        #[test]
        fn decimal_text_round_trip(int in any::<i64>(), scale in 0u32..30) {
            let s = if scale == 0 { int.to_string() } else {
                let digits = format!("{:0>width$}", int.unsigned_abs(), width = scale as usize + 1);
                let (a, b) = digits.split_at(digits.len() - scale as usize);
                format!("{}{a}.{b}", if int < 0 { "-" } else { "" })
            };
            let d = Dec::parse(&s).unwrap();
            prop_assert_eq!(d.to_text(), s.clone());
            prop_assert_eq!(Value::Decimal(Dec::parse(&d.to_text()).unwrap()), Value::Decimal(d));
        }

        #[test]
        fn float_text_round_trip(f in any::<f64>()) {
            let back = parse_float(&float_text(f)).unwrap();
            prop_assert_eq!(Value::Float(back), Value::Float(f));
        }

        #[test]
        fn encoding_is_injective_on_ints_and_texts(a in any::<i64>(), b in any::<i64>(), s in ".{0,20}", t in ".{0,20}") {
            prop_assert_eq!(Value::Int(a) == Value::Int(b), a == b);
            prop_assert_eq!(Value::Text(s.clone()) == Value::Text(t.clone()), s == t);
        }
    }
}
