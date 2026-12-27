//! The compiler: a specification checked against both live schemas becomes a [`Plan`] (docs/spec-language.md §2,
//! docs/architecture.md). The plan is the single description of what a run does and what verification expects.

pub mod convert;
pub mod draft;

use crate::error::{Diagnostic, Error, Result};
use crate::expr::check::{self, Checked, Ir, RefInfo, RefResolver, Scope, Ty, TypeInfo, closest};
use crate::expr::eval::{self, RefEval, RowError};
use crate::expr::parse;
use crate::model::{CanonicalType, Column, Dataset, Engine, Identity, Table, Value};
use crate::spec::{Located, Spec, TargetSpec};
use convert::Coerce;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

#[derive(Debug, Clone)]
pub struct ColumnPlan {
    pub name: String,
    /// The expression as written in the spec.
    pub text: String,
    pub ir: Ir,
    pub ty: TypeInfo,
    pub coerce: Coerce,
    /// The destination column, as discovered.
    pub column: Column,
    /// `ref()` calls in the expression: referenced target and, per argument, the source column it is.
    pub refs: Vec<(usize, Vec<Option<usize>>)>,
}

#[derive(Debug, Clone)]
pub struct TargetPlan {
    /// Destination table name; also the target's name in `ref()`.
    pub name: String,
    pub source: Table,
    pub dest: Table,
    /// Source key column indexes, in key order.
    pub source_key: Vec<usize>,
    /// Source columns read (sorted), always including the key.
    pub reads: Vec<usize>,
    pub filter: Option<Ir>,
    pub columns: Vec<ColumnPlan>,
    /// Indexes into `columns` of the destination key, in key order.
    pub dest_key: Vec<usize>,
    /// Destination columns not assigned, with the reason they may be left out.
    pub unassigned: Vec<(String, &'static str)>,
    /// An assigned `GENERATED ALWAYS` identity column requires `OVERRIDING SYSTEM VALUE`.
    pub overriding_system_value: bool,
    /// Whether distinct source keys are proven to give distinct destination keys.
    pub key_mapping: KeyMapping,
}

/// Whether the destination key is a one-to-one function of the source key (docs/spec-language.md, "Keys").
///
/// `OneToOne` is a proof over the expression and the destination's key comparison: each destination key column is
/// a source key column, possibly through `text()` of a type with one text form, constant `||` affixes, `required()`
/// and the implicit conversions, and together they determine every source key column. Anything else is `Unproven`:
/// two source rows may then compute one destination key, which the destination refuses at write time (W103).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyMapping {
    OneToOne,
    Unproven(String),
}

/// The source key column an expression is a one-to-one function of, if it provably is one.
fn injective_column(ir: &Ir, source: &Table) -> Option<usize> {
    use CanonicalType as C;
    match ir {
        Ir::Col(i) => Some(*i),
        Ir::Required(x) => injective_column(x, source),
        Ir::Concat(a, b) => match (a.as_ref(), b.as_ref()) {
            (Ir::Const(Value::Text(_)), x) | (x, Ir::Const(Value::Text(_))) => injective_column(x, source),
            _ => None,
        },
        // text() is one-to-one where the type has a single text form: not floats (-0, NaN), JSON or bytes.
        Ir::Func(check::Func::Text, args) => match args.as_slice() {
            [Ir::Col(i)] => matches!(
                source.columns[*i].ty,
                C::Int { .. }
                    | C::Decimal { .. }
                    | C::Text { fixed: false, .. }
                    | C::Uuid
                    | C::Date
                    | C::Time
                    | C::Timestamp
                    | C::TimestampTz
                    | C::Bool
            )
            .then_some(*i),
            _ => None,
        },
        _ => None,
    }
}

fn key_mapping(t: &TargetPlan, engine: Engine) -> KeyMapping {
    use CanonicalType as C;
    let mut covered = BTreeSet::new();
    for &k in &t.dest_key {
        let c = &t.columns[k];
        let why = match &c.column.ty {
            C::Float { .. } | C::Json { .. } | C::Opaque => {
                Some(format!("its type {} has no exact key equality", c.column.ty))
            }
            C::Text { fixed: true, .. } => Some("fixed-width text pads values, so 'a' and 'a ' are one key".into()),
            C::Text { .. } | C::Bytes | C::Enum { .. } if !engine.descriptor().rules.binary_key_equality => {
                Some(format!(
                    "{} compares text and binary keys by collation or padding, which can make distinct values equal",
                    engine.descriptor().display
                ))
            }
            _ => None,
        };
        if let Some(why) = why {
            return KeyMapping::Unproven(format!("destination key column {:?}: {why}", c.name));
        }
        let lossy_coerce = c.coerce == Coerce::ToText && matches!(c.ty.ty, Ty::Float(_) | Ty::Json | Ty::Bytes);
        match injective_column(&c.ir, &t.source) {
            Some(i) if !lossy_coerce => {
                covered.insert(i);
            }
            _ => {
                return KeyMapping::Unproven(format!(
                    "destination key column {:?} = {:?} is not provably one-to-one",
                    c.name, c.text
                ));
            }
        }
    }
    let missing: Vec<&str> = t
        .source_key
        .iter()
        .filter(|i| !covered.contains(*i))
        .map(|&i| t.source.columns[i].name.as_str())
        .collect();
    if missing.is_empty() {
        KeyMapping::OneToOne
    } else {
        KeyMapping::Unproven(format!(
            "the destination key does not determine source key column(s) {}",
            missing.join(", ")
        ))
    }
}

/// A source foreign key the destination must preserve: every non-NULL child reference has a parent row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relationship {
    pub name: String,
    pub child: usize,
    pub child_columns: Vec<String>,
    pub parent: usize,
    pub parent_columns: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Plan {
    /// Targets in spec order; `ref()` indexes refer to this order.
    pub targets: Vec<TargetPlan>,
    /// Execution order: parents first.
    pub order: Vec<usize>,
    pub relationships: Vec<Relationship>,
    pub warnings: Vec<Diagnostic>,
    pub source_engine: Engine,
    pub dest_engine: Engine,
    pub spec_hash: String,
    /// BLAKE3 of the plan description: changes when the spec or either schema changes anything the run depends on.
    pub hash: String,
}

/// A source row turned into destination values, or the reason it is not written.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Row(Vec<Value>),
    Filtered,
}

impl TargetPlan {
    /// Evaluates the target over one source row (indexed like `source.columns`; unread columns may be NULL).
    pub fn transform(
        &self,
        row: &[Value],
        refs: &dyn RefEval,
        engine: Engine,
    ) -> std::result::Result<Outcome, RowError> {
        if let Some(f) = &self.filter
            && !matches!(eval::eval(f, row, refs)?, Value::Bool(true))
        {
            return Ok(Outcome::Filtered);
        }
        let mut out = Vec::with_capacity(self.columns.len());
        for c in &self.columns {
            let v = eval::eval(&c.ir, row, refs)?;
            out.push(convert::apply(v, c.coerce, &c.column, engine)?);
        }
        Ok(Outcome::Row(out))
    }

    pub fn source_key_names(&self) -> Vec<&str> {
        self.source_key
            .iter()
            .map(|&i| self.source.columns[i].name.as_str())
            .collect()
    }

    pub fn dest_key_names(&self) -> Vec<&str> {
        self.dest_key.iter().map(|&i| self.columns[i].name.as_str()).collect()
    }
}

/// `ref()` at run time: the referenced target's destination key for a source key.
pub struct PlanRefs<'a> {
    pub plan: &'a Plan,
}

impl RefEval for PlanRefs<'_> {
    fn eval_ref(&self, target: usize, key: &[Value]) -> std::result::Result<Value, RowError> {
        let t = &self.plan.targets[target];
        let mut row = vec![Value::Null; t.source.columns.len()];
        for (&i, v) in t.source_key.iter().zip(key) {
            row[i] = v.clone();
        }
        let c = &t.columns[t.dest_key[0]];
        let v = eval::eval(&c.ir, &row, self)?;
        convert::apply(v, c.coerce, &c.column, self.plan.dest_engine)
    }
}

impl Plan {
    /// Human-readable description; also the input of the plan hash, so it lists everything the run depends on.
    pub fn describe(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "weftcheck plan (format 1, weftcheck {})", crate::VERSION);
        let _ = writeln!(s, "spec {}", self.spec_hash);
        for &i in &self.order {
            let t = &self.targets[i];
            let _ = writeln!(s, "\ntarget {} <- {}", t.name, t.source.name);
            let _ = writeln!(
                s,
                "  source key: ({})  destination key: ({})",
                t.source_key_names().join(", "),
                t.dest_key_names().join(", ")
            );
            if let KeyMapping::Unproven(why) = &t.key_mapping {
                let _ = writeln!(s, "  key mapping: not proven one-to-one ({why})");
            }
            let reads: Vec<String> = t
                .reads
                .iter()
                .map(|&c| format!("{} {}", t.source.columns[c].name, t.source.columns[c].native))
                .collect();
            let _ = writeln!(s, "  reads: {}", reads.join(", "));
            if t.filter.is_some() {
                let _ = writeln!(s, "  filter: yes");
            }
            for c in &t.columns {
                let _ = write!(
                    s,
                    "  {} {} = {}  [{} -> {}",
                    c.name, c.column.native, c.text, c.ty.ty, c.column.ty
                );
                if let Some(d) = c.coerce.describe() {
                    let _ = write!(s, "; {d}");
                }
                if needs_runtime_check(&c.ty.ty, &c.column.ty) {
                    let _ = write!(s, "; checked per value");
                }
                let _ = writeln!(s, "]");
            }
            for (name, why) in &t.unassigned {
                let _ = writeln!(s, "  {name}: not assigned ({why})");
            }
            if t.overriding_system_value {
                let _ = writeln!(s, "  inserts use OVERRIDING SYSTEM VALUE");
            }
        }
        for r in &self.relationships {
            let _ = writeln!(
                s,
                "\nrelationship {}: {}({}) -> {}({})",
                r.name,
                self.targets[r.child].name,
                r.child_columns.join(", "),
                self.targets[r.parent].name,
                r.parent_columns.join(", ")
            );
        }
        for w in &self.warnings {
            let _ = writeln!(s, "\nwarning[{}]: {}", w.code, w.message);
        }
        s
    }
}

/// Whether a value-dependent limit of `to` is not already implied by the expression's type.
fn needs_runtime_check(from: &Ty, to: &CanonicalType) -> bool {
    use CanonicalType as C;
    match (from, to) {
        (Ty::Int(b), C::Int { bits }) => b > bits,
        (
            Ty::Text(Some(n)),
            C::Text {
                max_chars: Some(m),
                fixed: false,
            },
        ) => n > m,
        (_, C::Text { max_chars: Some(_), .. } | C::Enum { .. }) => true,
        (_, C::Decimal { precision: Some(_), .. } | C::Decimal { scale: Some(_), .. }) => true,
        (Ty::Float(64), C::Float { bits: 32 }) => true,
        _ => false,
    }
}

fn source_key_type_ok(t: &CanonicalType) -> bool {
    !matches!(
        t,
        CanonicalType::Float { .. } | CanonicalType::Json { .. } | CanonicalType::Opaque
    )
}

/// Per-target facts established before expressions are checked.
struct Pre<'a> {
    spec: &'a TargetSpec,
    src: &'a Table,
    dst: &'a Table,
    source_key: Vec<usize>,
    dest_key: Vec<String>,
}

enum KeyState {
    Pending,
    InProgress,
    Done(std::result::Result<RefInfo, String>),
}

struct Resolver<'a> {
    pres: &'a [Option<Pre<'a>>],
    names: Vec<&'a str>,
    memo: RefCell<Vec<KeyState>>,
}

impl RefResolver for Resolver<'_> {
    fn resolve(&self, target: &str) -> std::result::Result<RefInfo, String> {
        let Some(j) = self.names.iter().position(|n| *n == target) else {
            let hint = closest(target, self.names.iter().copied())
                .map(|h| format!("; did you mean '{h}'?"))
                .unwrap_or_default();
            return Err(format!("no target writes table {target:?}{hint}"));
        };
        match &self.memo.borrow()[j] {
            KeyState::Done(r) => return r.clone(),
            KeyState::InProgress => return Err(format!("ref('{target}', …) is part of a cycle of destination keys")),
            KeyState::Pending => {}
        }
        self.memo.borrow_mut()[j] = KeyState::InProgress;
        let r = self.key_info(j, target);
        self.memo.borrow_mut()[j] = KeyState::Done(r.clone());
        r
    }
}

impl Resolver<'_> {
    fn key_info(&self, j: usize, target: &str) -> std::result::Result<RefInfo, String> {
        let Some(p) = &self.pres[j] else {
            return Err(format!("target {target:?} has errors"));
        };
        if p.dest_key.len() != 1 {
            return Err(format!(
                "ref() needs a single-column destination key; {target:?} has ({})",
                p.dest_key.join(", ")
            ));
        }
        let key = &p.dest_key[0];
        let col = p
            .dst
            .column(key)
            .ok_or_else(|| format!("target {target:?} has errors"))?;
        let expr = p
            .spec
            .columns
            .iter()
            .find(|(n, _)| n == key)
            .ok_or_else(|| format!("target {target:?} does not assign its key {key:?}"))?;
        let only: Vec<String> = p.source_key.iter().map(|&i| p.src.columns[i].name.clone()).collect();
        let ast = parse::parse(&expr.1.value).map_err(|_| format!("target {target:?} has errors"))?;
        check::check(
            &ast,
            &Scope {
                table: p.src,
                only: Some(&only),
                refs: self,
            },
        )
        .map_err(|_| format!("target {target:?} has errors"))?;
        Ok(RefInfo {
            index: j,
            key_types: p
                .source_key
                .iter()
                .map(|&i| Ty::of_column(&p.src.columns[i].ty))
                .collect(),
            result: Ty::of_column(&col.ty),
        })
    }
}

struct Ctx<'a> {
    spec: &'a Spec,
    diags: Vec<Diagnostic>,
}

impl Ctx<'_> {
    fn err(
        &mut self,
        code: &'static str,
        at: &Located<String>,
        inner: usize,
        msg: impl Into<String>,
        hint: Option<String>,
    ) {
        let mut d = Diagnostic::error(code, msg).at(Some(self.spec.locate(at, inner)));
        if let Some(h) = hint {
            d = d.hint(h);
        }
        self.diags.push(d);
    }
    fn warn(&mut self, code: &'static str, at: &Located<String>, msg: impl Into<String>) {
        self.diags
            .push(Diagnostic::warning(code, msg).at(Some(self.spec.locate(at, 0))));
    }
}

fn did_you_mean<'a>(name: &str, options: impl Iterator<Item = &'a str>) -> Option<String> {
    closest(name, options).map(|c| format!("did you mean {c:?}?"))
}

/// Compiles a specification against the discovered source and destination schemas.
pub fn compile(spec: &Spec, source: &Dataset, dest: &Dataset) -> Result<Plan> {
    let mut cx = Ctx {
        spec,
        diags: Vec::new(),
    };

    // 1. Tables and keys.
    let mut pres: Vec<Option<Pre>> = Vec::new();
    for t in &spec.targets {
        pres.push(prepare(&mut cx, t, source, dest));
    }

    // 2. Expressions.
    let resolver = Resolver {
        pres: &pres,
        names: spec.targets.iter().map(|t| t.table.value.as_str()).collect(),
        memo: RefCell::new(spec.targets.iter().map(|_| KeyState::Pending).collect()),
    };
    let mut targets: Vec<Option<TargetPlan>> = Vec::new();
    for p in &pres {
        targets.push(p.as_ref().and_then(|p| target_plan(&mut cx, p, &resolver, dest.engine)));
    }

    // 3. Coverage: every source column of a mapped table is used or deliberately ignored.
    let mut by_source: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, p) in pres.iter().enumerate() {
        if let Some(p) = p {
            by_source.entry(p.src.name.as_str()).or_default().push(i);
        }
    }
    for (table, readers) in &by_source {
        let src = pres[readers[0]].as_ref().map(|p| p.src).expect("reader");
        if readers.iter().any(|&i| targets[i].is_none()) {
            continue; // the target's own errors explain it
        }
        for (ci, c) in src.columns.iter().enumerate() {
            let used = readers.iter().any(|&i| {
                targets[i].as_ref().is_some_and(|t| t.reads.contains(&ci))
                    || spec.targets[i].ignore.iter().any(|g| g.value == c.name)
            });
            if !used {
                let at = &spec.targets[readers[0]].from;
                cx.err(
                    "E109",
                    at,
                    0,
                    format!("source column {table}.{} is neither migrated nor ignored", c.name),
                    Some(format!(
                        "use it in an expression, or add \"{}\" to this target's ignore list",
                        c.name
                    )),
                );
            }
        }
    }

    // 4. Relationships and order.
    let mut relationships = Vec::new();
    let mut edges: BTreeSet<(usize, usize)> = BTreeSet::new(); // (child, parent)
    for (i, p) in pres.iter().enumerate() {
        let (Some(p), Some(t)) = (p, &targets[i]) else { continue };
        relationships_of(&mut cx, i, p, t, &pres, &targets, &by_source, &mut relationships);
        for c in &t.columns {
            for (parent, _) in &c.refs {
                edges.insert((i, *parent));
            }
        }
        for fk in &p.dst.foreign_keys {
            for (j, q) in pres.iter().enumerate() {
                if q.as_ref().is_some_and(|q| q.dst.name == fk.parent_table) {
                    edges.insert((i, j));
                }
            }
        }
    }
    for r in &relationships {
        edges.insert((r.child, r.parent));
    }
    let order = topo_order(spec.targets.len(), &edges);
    if cx.diags.iter().all(|d| d.severity != crate::Severity::Error) && order.len() < spec.targets.len() {
        let stuck_idx: Vec<usize> = (0..spec.targets.len()).filter(|i| !order.contains(i)).collect();
        let stuck: Vec<&str> = stuck_idx
            .iter()
            .map(|&i| spec.targets[i].table.value.as_str())
            .collect();
        cx.err(
            "E113",
            &spec.targets[stuck_idx[0]].table,
            0,
            format!("targets reference each other in a cycle: {}", stuck.join(", ")),
            Some("v1 loads parents before children and cannot load cycles or self-references; list the relationship in drop_relationships".into()),
        );
    }

    if cx.diags.iter().any(|d| d.severity == crate::Severity::Error) {
        return Err(Error::spec(cx.diags));
    }
    let mut plan = Plan {
        targets: targets.into_iter().map(|t| t.expect("no errors")).collect(),
        order,
        relationships,
        warnings: cx.diags,
        source_engine: source.engine,
        dest_engine: dest.engine,
        spec_hash: spec.hash.clone(),
        hash: String::new(),
    };
    plan.hash = blake3::hash(plan.describe().as_bytes()).to_hex().to_string();
    Ok(plan)
}

fn prepare<'a>(cx: &mut Ctx, t: &'a TargetSpec, source: &'a Dataset, dest: &'a Dataset) -> Option<Pre<'a>> {
    let src = source.table(&t.from.value);
    if src.is_none() {
        let hint = did_you_mean(&t.from.value, source.tables.keys().map(String::as_str));
        cx.err(
            "E101",
            &t.from,
            0,
            format!(
                "source table {:?} does not exist in schema {:?}",
                t.from.value, source.namespace
            ),
            hint,
        );
    }
    let dst = dest.table(&t.table.value);
    if dst.is_none() {
        let hint = did_you_mean(&t.table.value, dest.tables.keys().map(String::as_str))
            .or_else(|| Some("Weftcheck does not create tables: create it first (ADR-008)".into()));
        cx.err(
            "E102",
            &t.table,
            0,
            format!(
                "destination table {:?} does not exist in {:?}",
                t.table.value, dest.namespace
            ),
            hint,
        );
    }
    let (src, dst) = (src?, dst?);
    let mut ok = true;
    if dest.engine == Engine::Sqlite && !dst.strict {
        cx.err(
            "E119",
            &t.table,
            0,
            format!("SQLite table {:?} is not STRICT", dst.name),
            Some("non-STRICT tables convert values by type affinity without an error; recreate it with STRICT".into()),
        );
        ok = false;
    }
    if dest.engine.is_mysql_family() && !dst.strict {
        cx.err(
            "E120",
            &t.table,
            0,
            format!("{} table {:?} is not transactional (InnoDB)", dest.engine, dst.name),
            Some("each batch and its ledger record must commit together; convert it with ENGINE=InnoDB".into()),
        );
        ok = false;
    }
    if dest.engine == Engine::Mongodb && !dst.strict {
        cx.err(
            "E121",
            &t.table,
            0,
            format!(
                "MongoDB collection {:?} has no enforced validator that declares _id",
                dst.name
            ),
            Some(
                "Weftcheck writes only to a declared shape (ADR-012): add a $jsonSchema validator with _id among its \
                 properties, validationLevel strict and validationAction error"
                    .into(),
            ),
        );
        ok = false;
    }
    // YugabyteDB: the copy pages and verification reads by key range. On a hash-sharded key each such read scans and
    // sorts the whole table, so the cost grows with the square of the table (docs/3.1/yugabytedb.md).
    if source.engine == Engine::Yugabyte {
        let other_key = t
            .source_key
            .as_ref()
            .is_some_and(|k| !k.iter().map(|l| &l.value).eq(src.primary_key.iter()));
        let why = if !src.strict {
            Some("its primary key is hash-sharded (or it has none)")
        } else if other_key {
            Some("source_key is not its primary key")
        } else {
            None
        };
        if let Some(why) = why {
            cx.err(
                "E122",
                &t.from,
                0,
                format!(
                    "YugabyteDB source table {:?} cannot be read by key range: {why}",
                    src.name
                ),
                Some("declare a range-sharded primary key, for example PRIMARY KEY (id ASC), and read by it".into()),
            );
            ok = false;
        }
    }

    // Source key.
    let names: Vec<(String, &Located<String>)> = match &t.source_key {
        Some(k) => k.iter().map(|l| (l.value.clone(), l)).collect(),
        None => src.primary_key.iter().map(|n| (n.clone(), &t.from)).collect(),
    };
    if names.is_empty() {
        cx.err(
            "E107",
            &t.from,
            0,
            format!("source table {:?} has no primary key", src.name),
            Some("declare source_key = [\"col\", …]: non-null columns that identify a row".into()),
        );
        ok = false;
    }
    let mut source_key = Vec::new();
    for (n, at) in &names {
        match src.columns.iter().position(|c| c.name == *n) {
            None => {
                let hint = did_you_mean(n, src.columns.iter().map(|c| c.name.as_str()));
                cx.err(
                    "E107",
                    at,
                    0,
                    format!("source key column {n:?} does not exist in {:?}", src.name),
                    hint,
                );
                ok = false;
            }
            Some(i) => {
                let c = &src.columns[i];
                if c.nullable {
                    cx.err(
                        "E107",
                        at,
                        0,
                        format!("source key column {n:?} is nullable"),
                        Some("a key column must be NOT NULL".into()),
                    );
                    ok = false;
                }
                if !source_key_type_ok(&c.ty) {
                    cx.err(
                        "E107",
                        at,
                        0,
                        format!(
                            "source key column {n:?} has type {} which cannot order or compare exactly",
                            c.ty
                        ),
                        None,
                    );
                    ok = false;
                }
                if source_key.contains(&i) {
                    cx.err("E107", at, 0, format!("source key column {n:?} is listed twice"), None);
                    ok = false;
                }
                source_key.push(i);
            }
        }
    }

    // Destination key: the primary key, else a unique constraint whose columns are all assigned.
    let assigned = |c: &String| t.columns.iter().any(|(n, _)| n == c);
    let dest_key = if !dst.primary_key.is_empty() {
        dst.primary_key.clone()
    } else if let Some(u) = dst.uniques.iter().find(|u| u.iter().all(assigned)) {
        u.clone()
    } else {
        cx.err(
            "E108",
            &t.table,
            0,
            format!(
                "destination table {:?} has no primary key or fully assigned unique constraint",
                dst.name
            ),
            Some("each destination row must be identifiable to trace it to its source row".into()),
        );
        return None;
    };
    for k in &dest_key {
        if !assigned(k) {
            cx.err(
                "E108",
                &t.table,
                0,
                format!("destination key column {k:?} is not assigned"),
                Some(
                    "the destination key must be computed from the source key so each row traces to one source row"
                        .into(),
                ),
            );
            ok = false;
        }
    }
    ok.then_some(Pre {
        spec: t,
        src,
        dst,
        source_key,
        dest_key,
    })
}

fn target_plan(cx: &mut Ctx, p: &Pre, resolver: &Resolver, engine: Engine) -> Option<TargetPlan> {
    let t = p.spec;
    let mut ok = true;
    let only: Vec<String> = p.source_key.iter().map(|&i| p.src.columns[i].name.clone()).collect();
    let check_expr = |cx: &mut Ctx, at: &Located<String>, key: bool| -> Option<Checked> {
        let ast = match parse::parse(&at.value) {
            Ok(a) => a,
            Err(e) => {
                cx.err("E104", at, e.pos, e.message, None);
                return None;
            }
        };
        let scope = Scope {
            table: p.src,
            only: key.then_some(only.as_slice()),
            refs: resolver,
        };
        match check::check(&ast, &scope) {
            Ok(c) => Some(c),
            Err(e) => {
                cx.err("E105", at, e.pos, e.message, e.hint);
                None
            }
        }
    };

    let mut reads: BTreeSet<usize> = p.source_key.iter().copied().collect();
    let filter = match &t.filter {
        None => None,
        Some(f) => match check_expr(cx, f, false) {
            Some(c) if matches!(c.info.ty, Ty::Bool | Ty::Null) => {
                reads.extend(c.columns.iter().copied());
                Some(c.ir)
            }
            Some(c) => {
                cx.err("E116", f, 0, format!("filter must be Bool, found {}", c.info.ty), None);
                ok = false;
                None
            }
            None => {
                ok = false;
                None
            }
        },
    };

    let mut columns = Vec::new();
    let mut overriding = false;
    for (name, at) in &t.columns {
        let Some(col) = p.dst.column(name) else {
            let hint = did_you_mean(name, p.dst.columns.iter().map(|c| c.name.as_str()));
            cx.err(
                "E103",
                at,
                0,
                format!("destination table {:?} has no column {name:?}", p.dst.name),
                hint,
            );
            ok = false;
            continue;
        };
        if col.generated {
            cx.err(
                "E111",
                at,
                0,
                format!("column {name:?} is generated and cannot be assigned"),
                Some("remove it; the database computes it".into()),
            );
            ok = false;
            continue;
        }
        let Some(c) = check_expr(cx, at, p.dest_key.contains(name)) else {
            ok = false;
            continue;
        };
        let coerce = match convert::assignment(&c.info, col, engine) {
            Ok(k) => k,
            Err(r) => {
                cx.err("E106", at, 0, r.message, r.hint);
                ok = false;
                continue;
            }
        };
        if let Some(id) = col.identity {
            overriding |= id == Identity::Always;
            let seq = col.sequence.as_deref().unwrap_or("its sequence");
            cx.warn(
                "W102",
                at,
                format!(
                    "{}.{name} is an identity column: Weftcheck writes the values but does not advance {seq}",
                    p.dst.name
                ),
            );
        }
        reads.extend(c.columns.iter().copied());
        columns.push(ColumnPlan {
            name: name.clone(),
            text: at.value.clone(),
            ir: c.ir,
            ty: c.info,
            coerce,
            column: col.clone(),
            refs: c.refs,
        });
    }

    for g in &t.ignore {
        match p.src.columns.iter().position(|c| c.name == g.value) {
            None => {
                let hint = did_you_mean(&g.value, p.src.columns.iter().map(|c| c.name.as_str()));
                cx.err(
                    "E114",
                    g,
                    0,
                    format!("ignored column {:?} does not exist in {:?}", g.value, p.src.name),
                    hint,
                );
                ok = false;
            }
            Some(i) if reads.contains(&i) && !p.source_key.contains(&i) => {
                cx.err(
                    "E114",
                    g,
                    0,
                    format!("column {:?} is ignored but used by this target", g.value),
                    None,
                );
                ok = false;
            }
            Some(_) => {}
        }
    }

    let mut unassigned = Vec::new();
    for c in &p.dst.columns {
        if t.columns.iter().any(|(n, _)| *n == c.name) {
            continue;
        }
        let why = if c.generated {
            "generated"
        } else if c.identity.is_some() {
            "identity"
        } else if c.default.is_some() {
            "has a default"
        } else if c.nullable {
            "NULL"
        } else {
            cx.err(
                "E110",
                &t.table,
                0,
                format!(
                    "destination column {}.{} is NOT NULL, has no default and is not assigned",
                    p.dst.name, c.name
                ),
                Some(format!("add `{} = \"…\"` under [target.columns]", c.name)),
            );
            ok = false;
            continue;
        };
        unassigned.push((c.name.clone(), why));
    }

    if !ok {
        return None;
    }
    let dest_key = p
        .dest_key
        .iter()
        .map(|k| {
            columns
                .iter()
                .position(|c: &ColumnPlan| c.name == *k)
                .expect("key assigned")
        })
        .collect();
    let mut plan = TargetPlan {
        name: p.dst.name.clone(),
        source: p.src.clone(),
        dest: p.dst.clone(),
        source_key: p.source_key.clone(),
        reads: reads.into_iter().collect(),
        filter,
        columns,
        dest_key,
        unassigned,
        overriding_system_value: overriding,
        key_mapping: KeyMapping::OneToOne,
    };
    plan.key_mapping = key_mapping(&plan, engine);
    if let KeyMapping::Unproven(why) = &plan.key_mapping {
        cx.warn(
            "W103",
            &t.table,
            format!(
                "{}: {why}; two source rows could get the same destination key. The destination refuses the second \
                 (no overwrite), and the run stops at that batch with nothing of it written",
                p.dst.name
            ),
        );
    }
    Some(plan)
}

/// A source foreign key is carried by `ref()` to a target reading the parent, or by copying raw key columns into a
/// target whose destination key is a plain copy of the parent's source key.
#[allow(clippy::too_many_arguments)]
fn relationships_of(
    cx: &mut Ctx,
    i: usize,
    p: &Pre,
    t: &TargetPlan,
    pres: &[Option<Pre>],
    targets: &[Option<TargetPlan>],
    by_source: &BTreeMap<&str, Vec<usize>>,
    out: &mut Vec<Relationship>,
) {
    let spec = p.spec;
    for d in &spec.drop_relationships {
        if !p.src.foreign_keys.iter().any(|fk| fk.name == d.value) {
            let hint = did_you_mean(&d.value, p.src.foreign_keys.iter().map(|f| f.name.as_str()));
            cx.err(
                "E115",
                d,
                0,
                format!("source table {:?} has no foreign key {:?}", p.src.name, d.value),
                hint,
            );
        }
    }
    let col_idx = |n: &str| p.src.columns.iter().position(|c| c.name == n);
    for fk in &p.src.foreign_keys {
        if spec.drop_relationships.iter().any(|d| d.value == fk.name) {
            continue;
        }
        let Some(parents) = by_source.get(fk.parent_table.as_str()) else {
            cx.warn(
                "W101",
                &spec.from,
                format!(
                    "foreign key {} references {:?}, which no target migrates: references may dangle",
                    fk.name, fk.parent_table
                ),
            );
            continue;
        };
        let fk_cols: Option<Vec<usize>> = fk.columns.iter().map(|c| col_idx(c)).collect();
        let Some(fk_cols) = fk_cols else { continue };
        let mut found = None;
        for &j in parents {
            let (Some(q), Some(pt)) = (&pres[j], &targets[j]) else {
                continue;
            };
            let parent_key: Vec<&str> = q.source_key.iter().map(|&k| q.src.columns[k].name.as_str()).collect();
            // By ref(): the arguments are the foreign-key columns, in the parent's source-key order.
            if parent_key == fk.parent_columns.iter().map(String::as_str).collect::<Vec<_>>()
                && let Some(c) = t.columns.iter().find(|c| {
                    c.refs
                        .iter()
                        .any(|(r, args)| *r == j && args.iter().copied().eq(fk_cols.iter().map(|&k| Some(k))))
                })
            {
                found = Some((
                    j,
                    vec![c.name.clone()],
                    pt.dest_key_names().iter().map(|s| s.to_string()).collect(),
                ));
                break;
            }
            // By copy: the parent's key columns are copied unchanged, and so are the child's reference columns.
            let mut child_cols = Vec::new();
            let mut parent_cols = Vec::new();
            for (fc, pc) in fk_cols.iter().zip(&fk.parent_columns) {
                let parent_dest = pt
                    .dest_key
                    .iter()
                    .map(|&k| &pt.columns[k])
                    .find(|c| matches!(c.ir, Ir::Col(x) if q.src.columns[x].name == *pc));
                let child_dest = t.columns.iter().find(|c| matches!(c.ir, Ir::Col(x) if x == *fc));
                if let (Some(pd), Some(cd)) = (parent_dest, child_dest) {
                    parent_cols.push(pd.name.clone());
                    child_cols.push(cd.name.clone());
                }
            }
            if child_cols.len() == fk.columns.len() && parent_cols.len() == pt.dest_key.len() {
                found = Some((j, child_cols, parent_cols));
                break;
            }
        }
        match found {
            Some((parent, child_columns, parent_columns)) => {
                out.push(Relationship {
                    name: fk.name.clone(),
                    child: i,
                    child_columns,
                    parent,
                    parent_columns,
                });
            }
            None => {
                let parent_target = pres[parents[0]].as_ref().map(|q| q.dst.name.as_str()).unwrap_or("?");
                cx.err(
                    "E112",
                    &spec.table,
                    0,
                    format!(
                        "foreign key {} ({}) -> {}({}) is not carried into the destination",
                        fk.name,
                        fk.columns.join(", "),
                        fk.parent_table,
                        fk.parent_columns.join(", ")
                    ),
                    Some(format!(
                        "assign a column = \"ref('{parent_target}', {})\", or list \"{}\" in drop_relationships",
                        fk.columns.join(", "),
                        fk.name
                    )),
                );
            }
        }
    }
}

/// Kahn's algorithm, lowest index first for determinism; returns fewer than `n` nodes when there is a cycle.
fn topo_order(n: usize, edges: &BTreeSet<(usize, usize)>) -> Vec<usize> {
    let mut pending: Vec<usize> = vec![0; n];
    for &(c, _) in edges {
        pending[c] += 1;
    }
    let mut order = Vec::new();
    let mut ready: BTreeSet<usize> = (0..n).filter(|&i| pending[i] == 0).collect();
    while let Some(i) = ready.pop_first() {
        order.push(i);
        for &(c, p) in edges {
            if p == i {
                pending[c] -= 1;
                if pending[c] == 0 {
                    ready.insert(c);
                }
            }
        }
    }
    order
}

#[cfg(test)]
mod tests;
