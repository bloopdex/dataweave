//! The mapping expression language (docs/spec-language.md §3): parse, type-check, evaluate.

pub mod check;
pub mod eval;
pub mod parse;

#[cfg(test)]
mod robustness {
    //! Random token streams through the whole pipeline: parse → check → evaluate must return errors, never panic.

    use super::check::{RefInfo, RefResolver, Scope, check};
    use super::eval::{NoRefs, eval};
    use super::parse::parse;
    use crate::model::{Bounded, CanonicalType as C, Column, Dec, Table, Value};
    use proptest::prelude::*;

    const ATOMS: &[&str] = &[
        "i",
        "t",
        "d",
        "f",
        "ts",
        "j",
        "null",
        "true",
        "false",
        "0",
        "1",
        "-1",
        "2",
        "9223372036854775807",
        "99999999999999999999",
        "1.5",
        "0.000001",
        "'x'",
        "''",
        "'ß'",
        "'2024-02-29'",
        "'{\"a\":1}'",
        "'a'",
    ];
    const FUNCS: &[&str] = &[
        "lower",
        "upper",
        "trim",
        "length",
        "substr",
        "replace",
        "split_part",
        "abs",
        "round",
        "trunc",
        "text",
        "int",
        "decimal",
        "float",
        "bool",
        "uuid",
        "date",
        "timestamp",
        "timestamptz",
        "assume_utc",
        "to_utc",
        "epoch_ms",
        "from_epoch_ms",
        "json",
        "json_get",
        "json_text",
        "if",
        "coalesce",
        "nullif",
        "required",
    ];
    const OPS: &[&str] = &["+", "-", "*", "||", "=", "<", ">=", "!=", "and", "or"];

    /// Syntactically plausible expressions with arbitrary function arities and operand types.
    fn expr() -> impl Strategy<Value = String> {
        let atom = (0..ATOMS.len()).prop_map(|i| ATOMS[i].to_string());
        atom.prop_recursive(5, 48, 4, |inner| {
            prop_oneof![
                ((0..FUNCS.len()), proptest::collection::vec(inner.clone(), 0..4)).prop_map(|(f, args)| format!(
                    "{}({})",
                    FUNCS[f],
                    args.join(", ")
                )),
                (inner.clone(), (0..OPS.len()), inner.clone()).prop_map(|(a, o, b)| format!("({a} {} {b})", OPS[o])),
                inner.clone().prop_map(|a| format!("not ({a})")),
                inner.clone().prop_map(|a| format!("-({a})")),
                inner.prop_map(|a| format!("({a}) is not null")),
            ]
        })
    }

    struct Refs;
    impl RefResolver for Refs {
        fn resolve(&self, _: &str) -> Result<RefInfo, String> {
            Err("no targets".into())
        }
    }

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
            name: "s".into(),
            columns: vec![
                col("i", C::Int { bits: 64 }),
                col("t", C::text()),
                col(
                    "d",
                    C::Decimal {
                        precision: None,
                        scale: None,
                    },
                ),
                col("f", C::Float { bits: 64 }),
                col("ts", C::Timestamp),
                col("j", C::Json { binary: true }),
            ],
            primary_key: vec!["i".into()],
            uniques: vec![],
            foreign_keys: vec![],
            estimated_rows: None,
            strict: true,
        }
    }

    fn rows() -> Vec<Vec<Value>> {
        vec![
            vec![Value::Null; 6],
            vec![
                Value::Int(i64::MIN),
                Value::Text("".into()),
                Value::Decimal(Dec::NaN),
                Value::Float(f64::NAN),
                Value::Timestamp(Bounded::Infinity),
                Value::Json(serde_json::json!(null)),
            ],
            vec![
                Value::Int(i64::MAX),
                Value::Text("ﬀ ß 🦀".into()),
                Value::Decimal(Dec::parse("-123456789012345678901234567890.5").unwrap()),
                Value::Float(-0.0),
                Value::Timestamp(Bounded::Finite(-62_135_596_800_000_000)),
                Value::Json(serde_json::json!({"a": [1, "x"]})),
            ],
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 3000, ..ProptestConfig::default() })]
        #[test]
        fn pipeline_never_panics(src in expr()) {
            let t = table();
            if let Ok(ast) = parse(&src)
                && let Ok(c) = check(&ast, &Scope { table: &t, only: None, refs: &Refs })
            {
                for row in rows() {
                    let _ = eval(&c.ir, &row, &NoRefs);
                }
                // The checker's type is a promise about evaluation: a non-nullable expression never yields NULL.
                if !c.info.nullable {
                    for row in rows() {
                        if let Ok(v) = eval(&c.ir, &row, &NoRefs) {
                            prop_assert!(!v.is_null(), "{src}: typed non-null, evaluated to NULL");
                        }
                    }
                }
            }
        }
    }

    /// Guards the test above: enough generated expressions must type-check to exercise the evaluator.
    #[test]
    fn generator_reaches_evaluation() {
        use proptest::strategy::ValueTree;
        let mut runner = proptest::test_runner::TestRunner::deterministic();
        let t = table();
        let (mut parsed, mut checked) = (0, 0);
        for _ in 0..2000 {
            let src = expr().new_tree(&mut runner).unwrap().current();
            if let Ok(ast) = parse(&src) {
                parsed += 1;
                checked += check(
                    &ast,
                    &Scope {
                        table: &t,
                        only: None,
                        refs: &Refs,
                    },
                )
                .is_ok() as usize;
            }
        }
        assert!(
            parsed > 1800 && checked > 300,
            "parsed {parsed}, checked {checked} of 2000"
        );
    }
}
