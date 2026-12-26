//! Differential tests: the expression evaluator against PostgreSQL's own functions (docs/testing.md). Random operands
//! from a fixed seed; each case is evaluated by Weftcheck and by a real server, and the two must agree: both an error,
//! or equal values. Only functions whose documented semantics follow PostgreSQL are compared; intentional
//! differences (int() of a non-integral decimal is an error, not a rounding; whitespace in int() text) are excluded.

use weftcheck_core::expr::check::{RefInfo, RefResolver, Scope, check};
use weftcheck_core::expr::eval::{NoRefs, eval};
use weftcheck_core::expr::parse::parse;
use weftcheck_core::model::value::parse_text;
use weftcheck_core::model::{CanonicalType, Table, Value};
use weftcheck_testkit::PgCluster;

struct NoResolver;
impl RefResolver for NoResolver {
    fn resolve(&self, _: &str) -> Result<RefInfo, String> {
        Err("no refs here".into())
    }
}

/// splitmix64: deterministic, so a failure reproduces from the printed seed.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % (hi - lo + 1) as u64) as i64
    }
    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.next() as usize % xs.len()]
    }
    fn string(&mut self, alphabet: &[char], max: i64) -> String {
        (0..self.range(0, max)).map(|_| *self.pick(alphabet)).collect()
    }
    fn decimal(&mut self) -> String {
        let int = self.range(0, 99999);
        let scale = self.range(0, 4) as usize;
        let frac = self.range(0, 9999);
        let sign = if self.next().is_multiple_of(3) { "-" } else { "" };
        if scale == 0 {
            format!("{sign}{int}")
        } else {
            format!("{sign}{int}.{:0>4}", frac)[..format!("{sign}{int}.").len() + scale].to_string()
        }
    }
    fn timestamp(&mut self) -> String {
        let (y, mo, d) = (self.range(1900, 2100), self.range(1, 12), self.range(1, 28));
        let (h, mi, s, us) = (
            self.range(0, 23),
            self.range(0, 59),
            self.range(0, 59),
            self.range(0, 999_999),
        );
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{us:06}")
    }
}

const TEXT: &[char] = &['a', 'B', ' ', ',', '-', 'x', 'Y', 'é', '1'];
const ASCII: &[char] = &['a', 'B', ' ', 'q', 'Z', '-', '1'];

fn lit(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// One case: (function family, Weftcheck expression, PostgreSQL expression, result type).
fn case(r: &mut Rng) -> (&'static str, String, String, CanonicalType) {
    let text = CanonicalType::text();
    let int = CanonicalType::Int { bits: 64 };
    let dec = CanonicalType::Decimal {
        precision: None,
        scale: None,
    };
    let s = lit(&r.string(TEXT, 8));
    match r.range(0, 18) {
        0 => {
            let (a, b) = (r.range(-3, 10), r.range(-2, 10));
            (
                "substr",
                format!("substr({s}, {a}, {b})"),
                format!("substr({s}::text, {a}, {b})"),
                text,
            )
        }
        1 => {
            let (f, t) = (lit(&r.string(TEXT, 2)), lit(&r.string(TEXT, 2)));
            (
                "replace",
                format!("replace({s}, {f}, {t})"),
                format!("replace({s}::text, {f}, {t})"),
                text,
            )
        }
        2 => {
            let d = lit(r.pick(&[",", "-", "", ", ", "a"]));
            let n = r.range(-4, 4);
            (
                "split_part",
                format!("split_part({s}, {d}, {n})"),
                format!("split_part({s}::text, {d}, {n})"),
                text,
            )
        }
        3 => {
            let (w, p) = *r.pick(&[("trim", "btrim"), ("ltrim", "ltrim"), ("rtrim", "rtrim")]);
            ("trim", format!("{w}({s})"), format!("{p}({s}::text)"), text)
        }
        4 => ("length", format!("length({s})"), format!("char_length({s}::text)"), int),
        5 => {
            let a = lit(&r.string(ASCII, 8));
            let f = *r.pick(&["lower", "upper"]);
            (
                "lower/upper (ASCII)",
                format!("{f}({a})"),
                format!("{f}({a}::text)"),
                text,
            )
        }
        6 | 7 => {
            let (d, k) = (r.decimal(), r.range(0, 4));
            let f = *r.pick(&["round", "trunc"]);
            (
                "round/trunc",
                format!("{f}(decimal('{d}'), {k})"),
                format!("{f}('{d}'::numeric, {k})"),
                dec,
            )
        }
        8 => {
            let d = r.decimal();
            (
                "abs",
                format!("abs(decimal('{d}'))"),
                format!("abs('{d}'::numeric)"),
                dec,
            )
        }
        9 | 10 => {
            let (a, b) = (r.decimal(), r.decimal());
            let op = *r.pick(&["+", "-", "*"]);
            (
                "numeric + - *",
                format!("decimal('{a}') {op} decimal('{b}')"),
                format!("'{a}'::numeric {op} '{b}'::numeric"),
                dec,
            )
        }
        11 => {
            // Near the Int range limits, so overflow must be an error on both sides.
            let big = |r: &mut Rng| {
                if r.next().is_multiple_of(2) {
                    r.range(-50, 50)
                } else {
                    i64::MAX - r.range(0, 3)
                }
            };
            let (a, b) = (big(r), big(r));
            let op = *r.pick(&["+", "-", "*"]);
            (
                "int + - * (overflow)",
                format!("({a}) {op} ({b})"),
                format!("({a})::int8 {op} ({b})::int8"),
                int,
            )
        }
        12 => {
            let (a, b) = (r.decimal(), r.decimal());
            let (a, b) = if r.next().is_multiple_of(4) {
                (a.clone(), format!("{a}0"))
            } else {
                (a, b)
            };
            let b = if b.contains('.') || !b.ends_with('0') {
                b
            } else {
                format!("{b}.0")
            };
            let op = *r.pick(&["=", "<>", "<", "<=", ">", ">="]);
            (
                "compare numeric",
                format!("decimal('{a}') {op} decimal('{b}')"),
                format!("'{a}'::numeric {op} '{b}'::numeric"),
                CanonicalType::Bool,
            )
        }
        13 => {
            let t = lit(&r.string(TEXT, 4));
            let op = *r.pick(&["=", "<>", "<", "<=", ">", ">="]);
            (
                "compare text (C collation)",
                format!("{s} {op} {t}"),
                format!("{s}::text {op} {t}::text COLLATE \"C\""),
                CanonicalType::Bool,
            )
        }
        14 => {
            let t = if r.next().is_multiple_of(4) {
                "9".repeat(r.range(18, 20) as usize)
            } else {
                r.string(&['1', '0', '7', '-', '+', 'a'], 5)
            };
            (
                "int(text)",
                format!("int({})", lit(&t)),
                format!("{}::text::int8", lit(&t)),
                int,
            )
        }
        15 => {
            let i = r.range(-99999, 99999);
            let z = "0".repeat(r.range(0, 3) as usize);
            let d = if z.is_empty() {
                i.to_string()
            } else {
                format!("{i}.{z}")
            };
            (
                "int(integral decimal)",
                format!("int(decimal('{d}'))"),
                format!("'{d}'::numeric::int8"),
                int,
            )
        }
        16 => {
            let t = r.timestamp();
            (
                "epoch_ms",
                format!("epoch_ms(timestamptz('{t}Z'))"),
                format!("floor(extract(epoch FROM '{t}Z'::timestamptz) * 1000)::int8"),
                int,
            )
        }
        17 => {
            let ms = r.range(-4_000_000_000_000, 4_000_000_000_000);
            (
                "from_epoch_ms",
                format!("from_epoch_ms({ms})"),
                format!("'epoch'::timestamptz + ({ms})::int8 * interval '1 millisecond'"),
                CanonicalType::TimestampTz,
            )
        }
        _ => {
            let t = r.timestamp();
            (
                "date(timestamp)",
                format!("date(timestamp('{t}'))"),
                format!("'{t}'::timestamp::date"),
                CanonicalType::Date,
            )
        }
    }
}

fn weftcheck(src: &str) -> Result<Value, String> {
    let table = Table {
        name: "t".into(),
        columns: vec![],
        primary_key: vec![],
        uniques: vec![],
        foreign_keys: vec![],
        estimated_rows: None,
        strict: true,
    };
    let e = parse(src).unwrap_or_else(|e| panic!("generator produced unparsable {src}: {e:?}"));
    let scope = Scope {
        table: &table,
        only: None,
        refs: &NoResolver,
    };
    let c = check(&e, &scope).unwrap_or_else(|e| panic!("generator produced ill-typed {src}: {e:?}"));
    eval(&c.ir, &[], &NoRefs).map_err(|e| e.message)
}

#[test]
fn evaluator_agrees_with_postgresql() {
    let Some(pg) = PgCluster::start() else { return };
    let mut db = pg.client("postgres");
    db.batch_execute("SET TimeZone = 'UTC'; SET DateStyle = 'ISO, YMD'; SET extra_float_digits = 1")
        .unwrap();
    let seed = 0x5EED_2026_u64;
    let mut r = Rng(seed);
    let (mut mismatches, mut scale_only, mut tally) = (Vec::new(), 0, std::collections::BTreeMap::new());
    for _ in 0..4000 {
        let (family, w, p, ty) = case(&mut r);
        let ours = weftcheck(&w);
        let theirs = db
            .query_one(&format!("SELECT ({p})::text"), &[])
            .map(|row| row.get::<_, Option<String>>(0))
            .map_err(|e| {
                e.as_db_error()
                    .map(|d| d.message().to_string())
                    .unwrap_or(e.to_string())
            });
        let entry = tally.entry(family).or_insert((0, 0));
        entry.0 += 1;
        let agree = match (&ours, &theirs) {
            (Err(_), Err(_)) => {
                entry.1 += 1;
                true
            }
            (Ok(v), Ok(t)) => {
                let pv = t.as_deref().map_or(Some(Value::Null), |t| parse_text(t, &ty));
                // Text results must match character for character; other values by canonical equality, which is
                // what verification compares.
                let same = match (&ty, v) {
                    (CanonicalType::Text { .. }, Value::Text(s)) => Some(s.as_str()) == t.as_deref(),
                    _ => pv.as_ref() == Some(v),
                };
                if same && v.to_text() != *t && matches!(v, Value::Decimal(_)) {
                    scale_only += 1;
                }
                same
            }
            _ => false,
        };
        if !agree {
            mismatches.push(format!(
                "  {family}: {w}\n    weftcheck  {ours:?}\n    postgresql {theirs:?}  ({p})"
            ));
        }
    }
    let summary: Vec<String> = tally
        .iter()
        .map(|(f, (n, e))| format!("  {f:<28} {n:>4} cases, {e:>3} errors on both sides"))
        .collect();
    eprintln!(
        "differential (seed {seed:#x}): {} cases, {} mismatches, {scale_only} decimal results equal in value but \
         written with another scale\n{}",
        tally.values().map(|t| t.0).sum::<usize>(),
        mismatches.len(),
        summary.join("\n")
    );
    assert!(
        mismatches.is_empty(),
        "{} mismatches:\n{}",
        mismatches.len(),
        mismatches[..mismatches.len().min(25)].join("\n")
    );
}
