use super::*;
use crate::model::{ForeignKey, calendar};
use crate::spec;

fn col(name: &str, ty: CanonicalType, nullable: bool) -> Column {
    let native = format!("{ty}").to_lowercase();
    Column {
        name: name.into(),
        ty,
        native,
        nullable,
        default: None,
        identity: None,
        generated: false,
        sequence: None,
        unsigned: false,
        fraction_digits: None,
    }
}

fn table(name: &str, columns: Vec<Column>, pk: &[&str]) -> Table {
    Table {
        name: name.into(),
        columns,
        primary_key: pk.iter().map(|s| s.to_string()).collect(),
        uniques: vec![],
        foreign_keys: vec![],
        estimated_rows: None,
        strict: true,
    }
}

fn dataset(engine: Engine, tables: Vec<Table>) -> Dataset {
    Dataset {
        engine,
        namespace: "public".into(),
        tables: tables.into_iter().map(|t| (t.name.clone(), t)).collect(),
    }
}

fn int(bits: u8) -> CanonicalType {
    CanonicalType::Int { bits }
}

fn text(n: Option<u32>) -> CanonicalType {
    CanonicalType::Text {
        max_chars: n,
        fixed: false,
    }
}

fn source() -> Dataset {
    let users = table(
        "users",
        vec![
            col("id", int(32), false),
            col("email", text(None), false),
            col("name", text(None), true),
            col("password_hash", text(None), true),
            col("deleted_at", CanonicalType::TimestampTz, true),
        ],
        &["id"],
    );
    let mut orders = table(
        "orders",
        vec![
            col("id", int(64), false),
            col("user_id", int(32), true),
            col(
                "total",
                CanonicalType::Decimal {
                    precision: Some(12),
                    scale: Some(2),
                },
                false,
            ),
            col("placed", CanonicalType::Timestamp, false),
        ],
        &["id"],
    );
    orders.foreign_keys.push(ForeignKey {
        name: "orders_user_fk".into(),
        columns: vec!["user_id".into()],
        parent_table: "users".into(),
        parent_columns: vec!["id".into()],
    });
    dataset(Engine::Postgres, vec![users, orders])
}

fn dest() -> Dataset {
    let mut created = col("created", CanonicalType::TimestampTz, false);
    created.default = Some("now()".into());
    let customers = table(
        "customers",
        vec![
            col("id", CanonicalType::Uuid, false),
            col("legacy_id", int(64), false),
            col("email", text(Some(320)), false),
            col("name", text(None), true),
            created,
        ],
        &["id"],
    );
    let mut orders = table(
        "orders",
        vec![
            col("id", int(64), false),
            col("customer_id", CanonicalType::Uuid, true),
            col(
                "total",
                CanonicalType::Decimal {
                    precision: Some(12),
                    scale: Some(2),
                },
                false,
            ),
            col("placed_at", CanonicalType::TimestampTz, false),
        ],
        &["id"],
    );
    orders.foreign_keys.push(ForeignKey {
        name: "o_c".into(),
        columns: vec!["customer_id".into()],
        parent_table: "customers".into(),
        parent_columns: vec!["id".into()],
    });
    dataset(Engine::Postgres, vec![orders, customers])
}

const SPEC: &str = r#"
version = 1
[source]
engine = "postgres"
url = "postgres://reader@127.0.0.1:5432/shop"
[destination]
engine = "postgres"
url = "postgres://writer@127.0.0.1:5432/shop_v2"

[[target]]
table = "orders"
from = "orders"
[target.columns]
id = "id"
customer_id = "ref('customers', user_id)"
total = "total"
placed_at = "assume_utc(placed)"

[[target]]
table = "customers"
from = "users"
filter = "deleted_at is null"
ignore = ["password_hash"]
[target.columns]
id = "uuid('00000000-0000-0000-0000-' || substr('000000000000' || text(id), length(text(id)) + 1, 12))"
legacy_id = "id"
email = "lower(trim(email))"
name = "name"
"#;

fn compile_text(text: &str, src: &Dataset, dst: &Dataset) -> Result<Plan> {
    compile(&spec::parse(text, None).expect("spec parses"), src, dst)
}

fn errors(text: &str, src: &Dataset, dst: &Dataset) -> Vec<Diagnostic> {
    let e = compile_text(text, src, dst).expect_err("must fail");
    e.diagnostics
        .into_iter()
        .filter(|d| d.severity == crate::Severity::Error)
        .collect()
}

fn has(diags: &[Diagnostic], code: &str, needle: &str) -> bool {
    diags
        .iter()
        .any(|d| d.code == code && (d.message.contains(needle) || d.hint.as_deref().unwrap_or("").contains(needle)))
}

#[test]
fn compiles_a_two_target_plan() {
    let plan = compile_text(SPEC, &source(), &dest()).unwrap_or_else(|e| panic!("{e}\n{:#?}", e.diagnostics));
    // customers (index 1) is loaded before orders (index 0), which references it.
    assert_eq!(plan.order, vec![1, 0]);
    assert_eq!(
        plan.relationships,
        vec![Relationship {
            name: "orders_user_fk".into(),
            child: 0,
            child_columns: vec!["customer_id".into()],
            parent: 1,
            parent_columns: vec!["id".into()]
        }]
    );
    let customers = &plan.targets[1];
    assert_eq!(customers.unassigned, vec![("created".to_string(), "has a default")]);
    assert_eq!(customers.reads, vec![0, 1, 2, 4], "password_hash is not read");
    let d = plan.describe();
    assert!(
        d.contains("email text(320) = lower(trim(email))") && d.contains("checked per value"),
        "{d}"
    );
    assert_eq!(plan.hash.len(), 64);

    // The hash is stable and changes with the schema.
    assert_eq!(compile_text(SPEC, &source(), &dest()).unwrap().hash, plan.hash);
    let mut dst2 = dest();
    dst2.tables.get_mut("customers").unwrap().columns[3].ty = text(Some(100));
    assert_ne!(compile_text(SPEC, &source(), &dst2).unwrap().hash, plan.hash);

    // Transform, including ref() through the parent's key expression.
    let refs = PlanRefs { plan: &plan };
    let placed = calendar::parse_timestamp("2024-05-01T10:00:00").unwrap();
    let row = vec![
        Value::Int(9),
        Value::Int(42),
        Value::Decimal(crate::model::Dec::parse("10.50").unwrap()),
        Value::Timestamp(crate::model::Bounded::Finite(placed)),
    ];
    let at = |t: &TargetPlan, name: &str| t.columns.iter().position(|c| c.name == name).unwrap();
    let orders = &plan.targets[0];
    let Outcome::Row(out) = orders.transform(&row, &refs, Engine::Postgres).unwrap() else {
        panic!()
    };
    assert_eq!(
        out[at(orders, "customer_id")].to_text().unwrap(),
        "00000000-0000-0000-0000-000000000042"
    );
    assert_eq!(out[at(orders, "placed_at")].to_text().unwrap(), "2024-05-01T10:00:00Z");
    let deleted = vec![
        Value::Int(1),
        Value::Text("A@B".into()),
        Value::Null,
        Value::Null,
        Value::TimestampTz(crate::model::Bounded::Finite(0)),
    ];
    assert_eq!(
        plan.targets[1].transform(&deleted, &refs, Engine::Postgres).unwrap(),
        Outcome::Filtered
    );
    let live = vec![
        Value::Int(1),
        Value::Text(" A@B ".into()),
        Value::Null,
        Value::Null,
        Value::Null,
    ];
    let Outcome::Row(out) = plan.targets[1].transform(&live, &refs, Engine::Postgres).unwrap() else {
        panic!()
    };
    assert_eq!(out[at(&plan.targets[1], "email")], Value::Text("a@b".into()));
}

#[test]
fn reports_all_errors_with_locations() {
    let bad = SPEC
        .replace("from = \"users\"", "from = \"user\"")
        .replace(
            "table = \"orders\"\nfrom = \"orders\"",
            "table = \"orders\"\nfrom = \"orders\"\nignore = [\"nope\"]",
        )
        .replace("total = \"total\"", "total = \"total * 1.5\"\nbogus = \"id\"");
    let d = errors(&bad, &source(), &dest());
    assert!(has(&d, "E101", "did you mean \"users\"?"), "{d:#?}");
    assert!(has(&d, "E114", "nope"), "{d:#?}");
    assert!(has(&d, "E106", "round(x, 2)"), "{d:#?}");
    assert!(has(&d, "E103", "bogus"), "{d:#?}");
    let total = d.iter().find(|x| x.code == "E106").unwrap();
    let line = bad.lines().position(|l| l.starts_with("total = ")).unwrap() + 1;
    assert_eq!(total.location, Some((line, 10)));
}

#[test]
fn coverage_keys_and_nullability() {
    let uncovered = SPEC.replace("ignore = [\"password_hash\"]\n", "");
    assert!(has(
        &errors(&uncovered, &source(), &dest()),
        "E109",
        "users.password_hash"
    ));
    let bad_key = SPEC.replace("id = \"uuid('00000000", "id = \"uuid(email || '00000000");
    assert!(has(&errors(&bad_key, &source(), &dest()), "E105", "only on source key"));

    let mut dst = dest();
    dst.tables.get_mut("customers").unwrap().columns[3].nullable = false;
    let d = errors(SPEC, &source(), &dst);
    assert!(has(&d, "E106", "required"), "{d:#?}");

    let nameless = SPEC.replace("name = \"name\"\n", "");
    let mut dst = dest();
    dst.tables.get_mut("customers").unwrap().columns[3].nullable = false;
    assert!(has(&errors(&nameless, &source(), &dst), "E110", "customers.name"));

    let mut src = source();
    src.tables.get_mut("users").unwrap().primary_key.clear();
    assert!(has(&errors(SPEC, &src, &dest()), "E107", "source_key"));
}

#[test]
fn relationships_must_be_carried_or_dropped() {
    let uncarried = SPEC.replace("customer_id = \"ref('customers', user_id)\"\n", "");
    let d = errors(&uncarried, &source(), &dest());
    assert!(has(&d, "E112", "ref('customers', user_id)"), "{d:#?}");
    // user_id is now unused: coverage also complains.
    assert!(has(&d, "E109", "orders.user_id"), "{d:#?}");

    let dropped = uncarried.replace(
        "from = \"orders\"\n",
        "from = \"orders\"\ndrop_relationships = [\"orders_user_fk\"]\nignore = [\"user_id\"]\n",
    );
    let plan = compile_text(&dropped, &source(), &dest()).unwrap_or_else(|e| panic!("{:#?}", e.diagnostics));
    assert!(plan.relationships.is_empty());
    // The destination foreign key still orders customers first.
    assert_eq!(plan.order, vec![1, 0]);

    assert!(has(
        &errors(&dropped.replace("orders_user_fk", "orders_usr_fk"), &source(), &dest()),
        "E115",
        "did you mean"
    ));
}

#[test]
fn self_reference_is_a_cycle() {
    let mut src = source();
    let users = src.tables.get_mut("users").unwrap();
    users.columns.push(col("referrer", int(32), true));
    users.foreign_keys.push(ForeignKey {
        name: "ref_fk".into(),
        columns: vec!["referrer".into()],
        parent_table: "users".into(),
        parent_columns: vec!["id".into()],
    });
    let mut dst = dest();
    dst.tables
        .get_mut("customers")
        .unwrap()
        .columns
        .push(col("referrer", CanonicalType::Uuid, true));
    let text = SPEC.replace(
        "name = \"name\"",
        "name = \"name\"\nreferrer = \"ref('customers', referrer)\"",
    );
    let d = errors(&text, &src, &dst);
    assert!(has(&d, "E113", "cycle"), "{d:#?}");
}

#[test]
fn sqlite_destination_must_be_strict() {
    let mut dst = dest();
    dst.engine = Engine::Sqlite;
    dst.tables.get_mut("orders").unwrap().strict = false;
    let text = SPEC.replace(
        "engine = \"postgres\"\nurl = \"postgres://writer@127.0.0.1:5432/shop_v2\"",
        "engine = \"sqlite\"\npath = \"x.db\"",
    );
    assert!(has(&errors(&text, &source(), &dst), "E119", "STRICT"));
}

/// Evidence E2: every compiler diagnostic is reachable from a realistic mistake, names the problem, and points at the
/// spec line that causes it. The corpus must cover every code the compiler can emit (checked against its source).
#[test]
fn diagnostics_corpus_covers_every_code() {
    type Case = (&'static str, &'static str, Box<dyn Fn() -> (String, Dataset, Dataset)>);
    let s = |text: String| (text, source(), dest());
    let cases: Vec<Case> = vec![
        (
            "E101",
            "did you mean \"users\"",
            Box::new(move || s(SPEC.replace("from = \"users\"", "from = \"user\""))),
        ),
        (
            "E102",
            "did you mean \"customers\"",
            Box::new(move || s(SPEC.replace("table = \"customers\"", "table = \"customer\""))),
        ),
        (
            "E103",
            "bogus",
            Box::new(move || s(SPEC.replace("total = \"total\"", "total = \"total\"\nbogus = \"id\""))),
        ),
        (
            "E104",
            "",
            Box::new(move || s(SPEC.replace("email = \"lower(trim(email))\"", "email = \"lower(trim(email)\""))),
        ),
        (
            "E105",
            "only on source key",
            Box::new(move || s(SPEC.replace("id = \"uuid('00000000", "id = \"uuid(email || '00000000"))),
        ),
        (
            "E106",
            "round(x, 2)",
            Box::new(move || s(SPEC.replace("total = \"total\"", "total = \"total * 1.5\""))),
        ),
        (
            "E107",
            "source_key",
            Box::new(move || {
                let mut src = source();
                src.tables.get_mut("users").unwrap().primary_key.clear();
                (SPEC.into(), src, dest())
            }),
        ),
        (
            "E108",
            "primary key",
            Box::new(move || {
                let mut dst = dest();
                dst.tables.get_mut("customers").unwrap().primary_key.clear();
                (SPEC.into(), source(), dst)
            }),
        ),
        (
            "E109",
            "users.password_hash",
            Box::new(move || s(SPEC.replace("ignore = [\"password_hash\"]\n", ""))),
        ),
        (
            "E110",
            "customers.name",
            Box::new(move || {
                let mut dst = dest();
                dst.tables.get_mut("customers").unwrap().columns[3].nullable = false;
                (SPEC.replace("name = \"name\"\n", ""), source(), dst)
            }),
        ),
        (
            "E111",
            "generated",
            Box::new(move || {
                let mut dst = dest();
                dst.tables.get_mut("customers").unwrap().columns[3].generated = true;
                (SPEC.into(), source(), dst)
            }),
        ),
        (
            "E112",
            "ref('customers', user_id)",
            Box::new(move || s(SPEC.replace("customer_id = \"ref('customers', user_id)\"\n", ""))),
        ),
        (
            "E113",
            "cycle",
            Box::new(move || {
                let mut src = source();
                let users = src.tables.get_mut("users").unwrap();
                users.columns.push(col("referrer", int(32), true));
                users.foreign_keys.push(ForeignKey {
                    name: "ref_fk".into(),
                    columns: vec!["referrer".into()],
                    parent_table: "users".into(),
                    parent_columns: vec!["id".into()],
                });
                let mut dst = dest();
                dst.tables
                    .get_mut("customers")
                    .unwrap()
                    .columns
                    .push(col("referrer", CanonicalType::Uuid, true));
                (
                    SPEC.replace(
                        "name = \"name\"",
                        "name = \"name\"\nreferrer = \"ref('customers', referrer)\"",
                    ),
                    src,
                    dst,
                )
            }),
        ),
        (
            "E114",
            "nope",
            Box::new(move || s(SPEC.replace("ignore = [\"password_hash\"]", "ignore = [\"password_hash\", \"nope\"]"))),
        ),
        (
            "E115",
            "orders_usr_fk",
            Box::new(move || {
                s(SPEC.replace(
                    "from = \"orders\"\n",
                    "from = \"orders\"\ndrop_relationships = [\"orders_usr_fk\"]\n",
                ))
            }),
        ),
        (
            "E116",
            "Bool",
            Box::new(move || s(SPEC.replace("filter = \"deleted_at is null\"", "filter = \"id + 1\""))),
        ),
        (
            "E119",
            "STRICT",
            Box::new(move || {
                let mut dst = dest();
                dst.engine = Engine::Sqlite;
                dst.tables.get_mut("orders").unwrap().strict = false;
                let text = SPEC.replace(
                    "engine = \"postgres\"\nurl = \"postgres://writer@127.0.0.1:5432/shop_v2\"",
                    "engine = \"sqlite\"\npath = \"x.db\"",
                );
                (text, source(), dst)
            }),
        ),
        (
            "E120",
            "InnoDB",
            Box::new(move || {
                let mut dst = dest();
                dst.engine = Engine::Mysql;
                dst.tables.get_mut("orders").unwrap().strict = false;
                let text = SPEC.replace(
                    "engine = \"postgres\"\nurl = \"postgres://writer@127.0.0.1:5432/shop_v2\"",
                    "engine = \"mysql\"\nurl = \"mysql://writer@127.0.0.1:3306/shop_v2\"",
                );
                (text, source(), dst)
            }),
        ),
        (
            "E121",
            "no enforced validator",
            Box::new(move || {
                let mut dst = dest();
                dst.engine = Engine::Mongodb;
                dst.tables.get_mut("orders").unwrap().strict = false;
                let text = SPEC.replace(
                    "engine = \"postgres\"\nurl = \"postgres://writer@127.0.0.1:5432/shop_v2\"",
                    "engine = \"mongodb\"\nurl = \"mongodb://writer@127.0.0.1:27017/shop_v2\"",
                );
                (text, source(), dst)
            }),
        ),
        (
            "E122",
            "hash-sharded",
            Box::new(move || {
                let mut src = source();
                src.engine = Engine::Yugabyte;
                src.tables.get_mut("orders").unwrap().strict = false;
                let text = SPEC.replacen(
                    "engine = \"postgres\"\nurl = \"postgres://reader@",
                    "engine = \"yugabytedb\"\nurl = \"postgres://reader@",
                    1,
                );
                (text, src, dest())
            }),
        ),
        (
            "W101",
            "regions",
            Box::new(move || {
                let mut src = source();
                let users = src.tables.get_mut("users").unwrap();
                users.columns.push(col("region_id", int(32), true));
                users.foreign_keys.push(ForeignKey {
                    name: "users_region_fk".into(),
                    columns: vec!["region_id".into()],
                    parent_table: "regions".into(),
                    parent_columns: vec!["id".into()],
                });
                (
                    SPEC.replace(
                        "ignore = [\"password_hash\"]",
                        "ignore = [\"password_hash\", \"region_id\"]",
                    ),
                    src,
                    dest(),
                )
            }),
        ),
        (
            "W102",
            "does not advance",
            Box::new(move || {
                let mut dst = dest();
                dst.tables.get_mut("customers").unwrap().columns[1].identity = Some(crate::model::Identity::ByDefault);
                (SPEC.into(), source(), dst)
            }),
        ),
        (
            "W103",
            "not provably one-to-one",
            Box::new(move || (SPEC.into(), source(), dest())),
        ),
    ];

    for (code, needle, make) in &cases {
        let (text, src, dst) = make();
        let diags = match compile_text(&text, &src, &dst) {
            Ok(plan) => plan.warnings,
            Err(e) => e.diagnostics,
        };
        let d = diags
            .iter()
            .find(|d| d.code == *code)
            .unwrap_or_else(|| panic!("{code} not reported: {diags:#?}"));
        assert!(
            has(&diags, code, needle),
            "{code}: {needle:?} not in message or hint: {d:#?}"
        );
        let (line, col) = d.location.unwrap_or_else(|| panic!("{code} has no location"));
        assert!(
            line >= 1 && col >= 1 && line <= text.lines().count(),
            "{code}: {line}:{col}"
        );
        // The location points into the target the mistake is in, not at the top of the file.
        assert!(line > 8, "{code} points at the header: {line}:{col}");
    }

    // Completeness: every code literal the compiler emits has a corpus case.
    let src = include_str!("mod.rs");
    let mut emitted: Vec<&str> = src
        .match_indices('"')
        .filter_map(|(i, _)| src.get(i + 1..i + 5))
        .filter(|c| {
            c.len() == 4 && (c.starts_with('E') || c.starts_with('W')) && c[1..].bytes().all(|b| b.is_ascii_digit())
        })
        .collect();
    emitted.sort();
    emitted.dedup();
    let covered: Vec<&str> = cases.iter().map(|c| c.0).collect();
    let missing: Vec<&&str> = emitted.iter().filter(|c| !covered.contains(c)).collect();
    assert!(missing.is_empty(), "codes without a corpus case: {missing:?}");
    assert!(emitted.len() >= 19, "scan found too few codes: {emitted:?}");
}

#[test]
fn destination_keys_are_proven_one_to_one_or_warned() {
    let items = table(
        "items",
        vec![col("id", int(32), false), col("name", text(None), true)],
        &["id"],
    );
    let pairs = table(
        "pairs",
        vec![col("a", int(32), false), col("b", int(32), false)],
        &["a", "b"],
    );
    let src = dataset(Engine::Postgres, vec![items, pairs]);
    let key_table = |name: &str, ty: CanonicalType| table(name, vec![col("k", ty, false)], &["k"]);
    let fixed = CanonicalType::Text {
        max_chars: Some(20),
        fixed: true,
    };
    let dst = |engine: Engine| {
        dataset(
            engine,
            vec![
                key_table("t_int", int(64)),
                key_table("t_text", text(None)),
                key_table("t_char", fixed.clone()),
                key_table("t_float", CanonicalType::Float { bits: 64 }),
            ],
        )
    };
    let compile_key = |engine: Engine, dest: &str, from: &str, key: &str| {
        let url = |e: Engine| match e {
            Engine::Mysql => "mysql://w@127.0.0.1:3306/d",
            _ => "postgres://w@127.0.0.1:5432/d",
        };
        let text = format!(
            "version = 1\n[source]\nengine = \"postgres\"\nurl = \"{}\"\n[destination]\nengine = \"{engine}\"\nurl = \"{}\"\n\
             [[target]]\ntable = \"{dest}\"\nfrom = \"{from}\"\nignore = [\"name\"]\n[target.columns]\nk = \"{key}\"\n",
            url(Engine::Postgres),
            url(engine)
        )
        .replace("ignore = [\"name\"]\n", if from == "items" { "ignore = [\"name\"]\n" } else { "" });
        compile_text(&text, &src, &dst(engine)).unwrap_or_else(|e| panic!("{key}: {e}\n{:#?}", e.diagnostics))
    };
    let proven = |engine, dest, from, key| {
        let p = compile_key(engine, dest, from, key);
        assert_eq!(
            p.targets[0].key_mapping,
            KeyMapping::OneToOne,
            "{key} into {dest} on {engine}"
        );
        assert!(!p.warnings.iter().any(|w| w.code == "W103"), "{key}: {:?}", p.warnings);
        assert!(!p.describe().contains("key mapping"));
    };
    let unproven = |engine, dest, from, key, why: &str| {
        let p = compile_key(engine, dest, from, key);
        let KeyMapping::Unproven(reason) = &p.targets[0].key_mapping else {
            panic!("{key} into {dest} on {engine} was proven one-to-one")
        };
        assert!(reason.contains(why), "{key}: {reason}");
        assert!(
            p.warnings
                .iter()
                .any(|w| w.code == "W103" && w.message.contains(why) && w.message.contains("no overwrite")),
            "{key}: {:?}",
            p.warnings
        );
        assert!(p.describe().contains("key mapping: not proven one-to-one"));
        assert_eq!(crate::json::plan(&p)["targets"][0]["key_mapping"]["one_to_one"], false);
    };

    proven(Engine::Postgres, "t_int", "items", "id");
    proven(Engine::Postgres, "t_text", "items", "'item:' || text(id)");
    proven(Engine::Postgres, "t_text", "items", "text(id) || ':' ");
    proven(Engine::Postgres, "t_text", "items", "required(text(id))");
    // Integer keys compare exactly whatever the collation.
    proven(Engine::Mysql, "t_int", "items", "id");

    unproven(
        Engine::Postgres,
        "t_text",
        "items",
        "lower(text(id))",
        "not provably one-to-one",
    );
    unproven(
        Engine::Postgres,
        "t_text",
        "items",
        "substr(text(id), 1, 3)",
        "not provably one-to-one",
    );
    unproven(
        Engine::Postgres,
        "t_int",
        "pairs",
        "a",
        "does not determine source key column(s) b",
    );
    unproven(Engine::Postgres, "t_char", "items", "text(id)", "fixed-width text");
    unproven(Engine::Postgres, "t_float", "items", "id", "no exact key equality");
    unproven(Engine::Mysql, "t_text", "items", "text(id)", "collation");
    assert_eq!(
        crate::json::plan(&compile_key(Engine::Postgres, "t_int", "items", "id"))["targets"][0]["key_mapping"],
        serde_json::json!({"one_to_one": true})
    );
}

#[test]
fn a_draft_maps_same_names_and_compiles() {
    // The same schema on both sides: the draft is a complete, valid mapping.
    let src = source();
    let mut dst = source();
    dst.engine = Engine::Sqlite;
    let mut odd = table(
        "Odd Table",
        vec![col("id", int(32), false), col("the value", text(None), true)],
        &["id"],
    );
    odd.columns.push(col("has`tick", text(None), true));
    let mut odd_src = odd.clone();
    odd_src.columns.retain(|c| c.name != "has`tick");
    odd_src.columns.push(col("has`tick", text(None), true));
    dst.tables.insert(odd.name.clone(), odd);
    let mut src2 = src.clone();
    src2.tables.insert(odd_src.name.clone(), odd_src);
    src2.tables
        .insert("extra".into(), table("extra", vec![col("id", int(32), false)], &["id"]));
    let d = draft::draft(&src2, &dst);
    assert_eq!(d.unmatched_source, ["extra"]);
    assert!(d.unmatched_destination.is_empty());
    assert_eq!(d.skipped_columns, ["Odd Table.has`tick"]);
    assert!(d.body.contains("\"the value\" = \"`the value`\""), "{}", d.body);
    let text = d.body.replacen(
        "version = 1\n",
        "version = 1\n[source]\nengine = \"postgres\"\nurl = \"postgres://r@127.0.0.1:5432/a\"\n\
         [destination]\nengine = \"sqlite\"\npath = \"b.db\"\n",
        1,
    );
    // The draft compiles; the column it cannot name is left to its NULL default and listed in `skipped_columns`.
    let p = compile_text(&text, &src2, &dst).unwrap_or_else(|e| panic!("{e}\n{:#?}\n{text}", e.diagnostics));
    assert_eq!(p.targets.len(), 3);
    let odd = p.targets.iter().find(|t| t.name == "Odd Table").unwrap();
    assert_eq!(odd.unassigned, [("has`tick".to_string(), "NULL")]);

    // A differently named single-column key is paired (MongoDB `_id` ↔ `id`).
    let mut mongo = source();
    mongo.engine = Engine::Mongodb;
    let users = mongo.tables.get_mut("users").unwrap();
    users.columns[0].name = "_id".into();
    users.primary_key = vec!["_id".into()];
    let d = draft::draft(&source(), &mongo);
    assert!(d.body.contains("_id = \"id\""), "{}", d.body);
}
