//! Type checking: AST → typed IR (docs/spec-language.md §3). Tracks nullability, Int width, Decimal scale and
//! Text length so the compiler can prove or refuse assignments (§4).

use super::parse::{BinOp, Expr, Kind};
use crate::model::{CanonicalType, Dec, Table, Value};
use std::collections::BTreeSet;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    /// The type of the `null` literal; unifies with anything.
    Null,
    Bool,
    Int(u8),
    /// Decimal with its scale when statically known.
    Decimal(Option<i64>),
    Float(u8),
    /// Text with its maximum length (in characters) when statically known.
    Text(Option<u32>),
    Bytes,
    Date,
    Time,
    Timestamp,
    TimestampTz,
    Uuid,
    Json,
    Opaque,
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Null => write!(f, "Null"),
            Ty::Bool => write!(f, "Bool"),
            Ty::Int(b) => write!(f, "Int{b}"),
            Ty::Decimal(None) => write!(f, "Decimal"),
            Ty::Decimal(Some(s)) => write!(f, "Decimal(scale {s})"),
            Ty::Float(b) => write!(f, "Float{b}"),
            Ty::Text(None) => write!(f, "Text"),
            Ty::Text(Some(n)) => write!(f, "Text({n})"),
            Ty::Bytes => write!(f, "Bytes"),
            Ty::Date => write!(f, "Date"),
            Ty::Time => write!(f, "Time"),
            Ty::Timestamp => write!(f, "Timestamp"),
            Ty::TimestampTz => write!(f, "TimestampTz"),
            Ty::Uuid => write!(f, "Uuid"),
            Ty::Json => write!(f, "Json"),
            Ty::Opaque => write!(f, "Opaque"),
        }
    }
}

impl Ty {
    pub fn of_column(t: &CanonicalType) -> Ty {
        match t {
            CanonicalType::Bool => Ty::Bool,
            CanonicalType::Int { bits } => Ty::Int(*bits),
            CanonicalType::Decimal { scale, .. } => Ty::Decimal(scale.map(i64::from)),
            CanonicalType::Float { bits } => Ty::Float(*bits),
            CanonicalType::Text { max_chars, .. } => Ty::Text(*max_chars),
            CanonicalType::Enum { .. } => Ty::Text(None),
            CanonicalType::Bytes => Ty::Bytes,
            CanonicalType::Date => Ty::Date,
            CanonicalType::Time => Ty::Time,
            CanonicalType::Timestamp => Ty::Timestamp,
            CanonicalType::TimestampTz => Ty::TimestampTz,
            CanonicalType::Uuid => Ty::Uuid,
            CanonicalType::Json { .. } => Ty::Json,
            CanonicalType::Opaque => Ty::Opaque,
        }
    }

    /// Same type family, ignoring width, scale and length.
    pub fn same_base(&self, other: &Ty) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }

    fn is_numeric(&self) -> bool {
        matches!(self, Ty::Int(_) | Ty::Decimal(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeInfo {
    pub ty: Ty,
    pub nullable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArOp {
    Add,
    Sub,
    Mul,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Func {
    Lower,
    Upper,
    Trim,
    Ltrim,
    Rtrim,
    Length,
    Substr,
    Replace,
    SplitPart,
    Abs,
    Round(i64),
    Trunc(i64),
    Text,
    ToInt,
    ToDecimal,
    ToFloat,
    ToBool,
    ToUuid,
    ToDate,
    ToTimestamp,
    ToTimestampTz,
    AssumeUtc,
    ToUtc,
    EpochMs,
    FromEpochMs,
    ToJson,
    JsonGet,
    JsonText,
}

/// Typed, executable form of an expression.
#[derive(Debug, Clone, PartialEq)]
pub enum Ir {
    Const(Value),
    Col(usize),
    Not(Box<Ir>),
    Neg(Box<Ir>),
    And(Box<Ir>, Box<Ir>),
    Or(Box<Ir>, Box<Ir>),
    Cmp(CmpOp, Box<Ir>, Box<Ir>),
    Concat(Box<Ir>, Box<Ir>),
    Arith(ArOp, Box<Ir>, Box<Ir>),
    IsNull(Box<Ir>, bool),
    /// A function call; `pos` is kept for row-error messages.
    Func(Func, Vec<Ir>),
    If(Box<Ir>, Box<Ir>, Box<Ir>),
    Coalesce(Vec<Ir>),
    NullIf(Box<Ir>, Box<Ir>),
    Required(Box<Ir>),
    /// `ref(target, args…)`: index of the referenced target.
    Ref(usize, Vec<Ir>),
}

/// What a `ref()` call needs to know about the referenced target.
#[derive(Debug, Clone)]
pub struct RefInfo {
    pub index: usize,
    /// Types of the referenced target's source key columns, in order.
    pub key_types: Vec<Ty>,
    /// Type of the referenced target's (single-column) destination key expression.
    pub result: Ty,
}

pub trait RefResolver {
    fn resolve(&self, target: &str) -> Result<RefInfo, String>;
}

/// The columns an expression may see.
pub struct Scope<'a> {
    pub table: &'a Table,
    /// When set, only these source columns may be referenced (destination key expressions).
    pub only: Option<&'a [String]>,
    pub refs: &'a dyn RefResolver,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckError {
    pub pos: usize,
    pub message: String,
    pub hint: Option<String>,
}

fn err<T>(pos: usize, message: impl Into<String>) -> Result<T, CheckError> {
    Err(CheckError {
        pos,
        message: message.into(),
        hint: None,
    })
}

fn err_hint<T>(pos: usize, message: impl Into<String>, hint: impl Into<String>) -> Result<T, CheckError> {
    Err(CheckError {
        pos,
        message: message.into(),
        hint: Some(hint.into()),
    })
}

/// A checked expression.
#[derive(Debug, Clone)]
pub struct Checked {
    pub ir: Ir,
    pub info: TypeInfo,
    /// Source column indexes referenced.
    pub columns: BTreeSet<usize>,
    /// `ref()` calls: referenced target index and, per argument, the source column it is (if a plain column).
    pub refs: Vec<(usize, Vec<Option<usize>>)>,
}

pub fn check(e: &Expr, scope: &Scope) -> Result<Checked, CheckError> {
    let mut c = Checker {
        scope,
        columns: BTreeSet::new(),
        refs: Vec::new(),
    };
    let (ir, info) = c.expr(e)?;
    Ok(Checked {
        ir,
        info,
        columns: c.columns,
        refs: c.refs,
    })
}

struct Checker<'a, 'b> {
    scope: &'b Scope<'a>,
    columns: BTreeSet<usize>,
    refs: Vec<(usize, Vec<Option<usize>>)>,
}

fn ti(ty: Ty, nullable: bool) -> TypeInfo {
    TypeInfo { ty, nullable }
}

/// Least common type of branches (`if`, `coalesce`); `None` when they do not unify.
fn unify(a: &Ty, b: &Ty) -> Option<Ty> {
    Some(match (a, b) {
        (Ty::Null, t) | (t, Ty::Null) => t.clone(),
        (Ty::Int(x), Ty::Int(y)) => Ty::Int(*x.max(y)),
        (Ty::Decimal(x), Ty::Decimal(y)) => Ty::Decimal(if x == y { *x } else { None }),
        (Ty::Int(_), Ty::Decimal(s)) | (Ty::Decimal(s), Ty::Int(_)) => {
            Ty::Decimal(if *s == Some(0) { Some(0) } else { None })
        }
        (Ty::Float(x), Ty::Float(y)) => Ty::Float(*x.max(y)),
        (Ty::Text(x), Ty::Text(y)) => Ty::Text(match (x, y) {
            (Some(x), Some(y)) => Some(*x.max(y)),
            _ => None,
        }),
        (x, y) if x == y => x.clone(),
        _ => return None,
    })
}

/// Inserts an Int→Decimal promotion when a branch is Int but the unified type is Decimal.
fn promote(ir: Ir, from: &Ty, to: &Ty) -> Ir {
    if matches!(from, Ty::Int(_)) && matches!(to, Ty::Decimal(_)) {
        Ir::Func(Func::ToDecimal, vec![ir])
    } else {
        ir
    }
}

impl Checker<'_, '_> {
    fn expr(&mut self, e: &Expr) -> Result<(Ir, TypeInfo), CheckError> {
        Ok(match &e.kind {
            Kind::Null => (Ir::Const(Value::Null), ti(Ty::Null, true)),
            Kind::Bool(b) => (Ir::Const(Value::Bool(*b)), ti(Ty::Bool, false)),
            Kind::Int(i) => (Ir::Const(Value::Int(*i)), ti(Ty::Int(64), false)),
            Kind::Dec(d) => {
                let v = Dec::parse(d).ok_or_else(|| CheckError {
                    pos: e.pos,
                    message: "invalid decimal literal".into(),
                    hint: None,
                })?;
                let scale = v.scale();
                (Ir::Const(Value::Decimal(v)), ti(Ty::Decimal(scale), false))
            }
            Kind::Str(s) => {
                let len = s.chars().count() as u32;
                (Ir::Const(Value::Text(s.clone())), ti(Ty::Text(Some(len)), false))
            }
            Kind::Col(name) => self.column(name, e.pos)?,
            Kind::Not(x) => {
                let (ir, t) = self.expr(x)?;
                self.expect(&t, &Ty::Bool, x.pos, "not")?;
                (Ir::Not(Box::new(ir)), ti(Ty::Bool, t.nullable))
            }
            Kind::Neg(x) => {
                let (ir, t) = self.expr(x)?;
                if !matches!(t.ty, Ty::Int(_) | Ty::Decimal(_) | Ty::Float(_) | Ty::Null) {
                    return err(x.pos, format!("cannot negate {}", t.ty));
                }
                let ty = match t.ty {
                    Ty::Int(_) => Ty::Int(64),
                    other => other,
                };
                (Ir::Neg(Box::new(ir)), ti(ty, t.nullable))
            }
            Kind::IsNull(x, negated) => {
                let (ir, _) = self.expr(x)?;
                (Ir::IsNull(Box::new(ir), *negated), ti(Ty::Bool, false))
            }
            Kind::Bin(op, a, b) => self.binary(*op, a, b, e.pos)?,
            Kind::Call(name, args) => self.call(name, args, e.pos)?,
        })
    }

    fn column(&mut self, name: &str, pos: usize) -> Result<(Ir, TypeInfo), CheckError> {
        let table = self.scope.table;
        let Some(idx) = table.columns.iter().position(|c| c.name == name) else {
            let hint = closest(name, table.columns.iter().map(|c| c.name.as_str()));
            return Err(CheckError {
                pos,
                message: format!("source table {:?} has no column {name:?}", table.name),
                hint: hint.map(|h| format!("did you mean `{h}`?")),
            });
        };
        if let Some(only) = self.scope.only
            && !only.iter().any(|k| k == name)
        {
            return err_hint(
                pos,
                format!(
                    "a destination key may depend only on source key columns ({}); {name:?} is not one",
                    only.join(", ")
                ),
                "the destination key must be a function of the source key, so each destination row traces to one source row",
            );
        }
        self.columns.insert(idx);
        let col = &table.columns[idx];
        Ok((Ir::Col(idx), ti(Ty::of_column(&col.ty), col.nullable)))
    }

    fn expect(&self, t: &TypeInfo, want: &Ty, pos: usize, what: &str) -> Result<(), CheckError> {
        if t.ty == Ty::Null || t.ty.same_base(want) {
            Ok(())
        } else {
            err(pos, format!("{what} expects {want}, found {}", t.ty))
        }
    }

    fn binary(&mut self, op: BinOp, a: &Expr, b: &Expr, pos: usize) -> Result<(Ir, TypeInfo), CheckError> {
        let (ia, ta) = self.expr(a)?;
        let (ib, tb) = self.expr(b)?;
        let nullable = ta.nullable || tb.nullable;
        Ok(match op {
            BinOp::And | BinOp::Or => {
                self.expect(&ta, &Ty::Bool, a.pos, op.symbol())?;
                self.expect(&tb, &Ty::Bool, b.pos, op.symbol())?;
                let ir = if op == BinOp::And {
                    Ir::And(Box::new(ia), Box::new(ib))
                } else {
                    Ir::Or(Box::new(ia), Box::new(ib))
                };
                (ir, ti(Ty::Bool, nullable))
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let comparable = ta.ty == Ty::Null
                    || tb.ty == Ty::Null
                    || ta.ty.same_base(&tb.ty)
                    || (ta.ty.is_numeric() && tb.ty.is_numeric());
                if !comparable {
                    return err_hint(
                        pos,
                        format!("cannot compare {} with {}", ta.ty, tb.ty),
                        "convert one side explicitly, e.g. text(x) or decimal(x)",
                    );
                }
                if matches!(ta.ty, Ty::Json | Ty::Opaque) && !matches!(op, BinOp::Eq | BinOp::Ne) {
                    return err(pos, format!("{} values support only = and !=", ta.ty));
                }
                if ta.ty == Ty::Opaque || tb.ty == Ty::Opaque {
                    return err_hint(
                        pos,
                        "values of an unmodelled type cannot be compared",
                        "compare text(x) instead",
                    );
                }
                let cop = match op {
                    BinOp::Eq => CmpOp::Eq,
                    BinOp::Ne => CmpOp::Ne,
                    BinOp::Lt => CmpOp::Lt,
                    BinOp::Le => CmpOp::Le,
                    BinOp::Gt => CmpOp::Gt,
                    _ => CmpOp::Ge,
                };
                (Ir::Cmp(cop, Box::new(ia), Box::new(ib)), ti(Ty::Bool, nullable))
            }
            BinOp::Concat => {
                for (t, e) in [(&ta, a), (&tb, b)] {
                    if !matches!(t.ty, Ty::Text(_) | Ty::Null) {
                        return err_hint(
                            e.pos,
                            format!("|| concatenates Text, found {}", t.ty),
                            "convert with text(…)",
                        );
                    }
                }
                let len = match (&ta.ty, &tb.ty) {
                    (Ty::Text(Some(x)), Ty::Text(Some(y))) => x.checked_add(*y),
                    _ => None,
                };
                (Ir::Concat(Box::new(ia), Box::new(ib)), ti(Ty::Text(len), nullable))
            }
            BinOp::Add | BinOp::Sub | BinOp::Mul => {
                let ty = match (&ta.ty, &tb.ty) {
                    (Ty::Int(_), Ty::Int(_)) => Ty::Int(64),
                    (Ty::Float(_), Ty::Float(_)) => Ty::Float(64),
                    (x, y) if x.is_numeric() && y.is_numeric() => {
                        let s = |t: &Ty| match t {
                            Ty::Int(_) => Some(0),
                            Ty::Decimal(s) => *s,
                            _ => None,
                        };
                        Ty::Decimal(match (s(x), s(y)) {
                            (Some(p), Some(q)) => Some(if op == BinOp::Mul { p + q } else { p.max(q) }),
                            _ => None,
                        })
                    }
                    (Ty::Null, t) | (t, Ty::Null)
                        if matches!(t, Ty::Int(_) | Ty::Decimal(_) | Ty::Float(_) | Ty::Null) =>
                    {
                        if *t == Ty::Null {
                            Ty::Int(64)
                        } else {
                            t.clone()
                        }
                    }
                    (x, y) => {
                        return err_hint(
                            pos,
                            format!("cannot apply {} to {x} and {y}", op.symbol()),
                            "Float does not mix with Int or Decimal without float(…) or decimal(…)",
                        );
                    }
                };
                let aop = match op {
                    BinOp::Add => ArOp::Add,
                    BinOp::Sub => ArOp::Sub,
                    _ => ArOp::Mul,
                };
                (Ir::Arith(aop, Box::new(ia), Box::new(ib)), ti(ty, nullable))
            }
        })
    }

    fn call(&mut self, name: &str, args: &[Expr], pos: usize) -> Result<(Ir, TypeInfo), CheckError> {
        // Special forms first: they control nullability or evaluation.
        match name {
            "if" => {
                arity(name, args, 3, pos)?;
                let (c, tc) = self.expr(&args[0])?;
                self.expect(&tc, &Ty::Bool, args[0].pos, "if condition")?;
                let (a, ta) = self.expr(&args[1])?;
                let (b, tb) = self.expr(&args[2])?;
                let ty = unify(&ta.ty, &tb.ty).ok_or_else(|| CheckError {
                    pos,
                    message: format!("if branches have different types: {} and {}", ta.ty, tb.ty),
                    hint: None,
                })?;
                let (a, b) = (promote(a, &ta.ty, &ty), promote(b, &tb.ty, &ty));
                return Ok((
                    Ir::If(Box::new(c), Box::new(a), Box::new(b)),
                    ti(ty, ta.nullable || tb.nullable),
                ));
            }
            "coalesce" => {
                if args.is_empty() {
                    return err(pos, "coalesce needs at least one argument");
                }
                let mut parts = Vec::new();
                let mut ty = Ty::Null;
                for a in args {
                    let (ir, t) = self.expr(a)?;
                    ty = unify(&ty, &t.ty).ok_or_else(|| CheckError {
                        pos: a.pos,
                        message: format!("coalesce arguments have different types: {ty} and {}", t.ty),
                        hint: None,
                    })?;
                    parts.push((ir, t));
                }
                let nullable = parts.iter().all(|(_, t)| t.nullable);
                let irs = parts.into_iter().map(|(ir, t)| promote(ir, &t.ty, &ty)).collect();
                return Ok((Ir::Coalesce(irs), ti(ty, nullable)));
            }
            "nullif" => {
                arity(name, args, 2, pos)?;
                let (a, ta) = self.expr(&args[0])?;
                let (b, tb) = self.expr(&args[1])?;
                if unify(&ta.ty, &tb.ty).is_none() {
                    return err(
                        pos,
                        format!("nullif arguments have different types: {} and {}", ta.ty, tb.ty),
                    );
                }
                return Ok((Ir::NullIf(Box::new(a), Box::new(b)), ti(ta.ty, true)));
            }
            "required" => {
                arity(name, args, 1, pos)?;
                let (a, ta) = self.expr(&args[0])?;
                return Ok((Ir::Required(Box::new(a)), ti(ta.ty, false)));
            }
            "ref" => return self.reference(args, pos),
            _ => {}
        }

        let mut irs = Vec::new();
        let mut tys = Vec::new();
        for a in args {
            let (ir, t) = self.expr(a)?;
            irs.push(ir);
            tys.push(t);
        }
        let nullable = tys.iter().any(|t| t.nullable);
        let text = |i: usize| -> Result<(), CheckError> {
            if matches!(tys[i].ty, Ty::Text(_) | Ty::Null) {
                Ok(())
            } else {
                err(args[i].pos, format!("{name} expects Text, found {}", tys[i].ty))
            }
        };
        let int = |i: usize| -> Result<(), CheckError> {
            if matches!(tys[i].ty, Ty::Int(_) | Ty::Null) {
                Ok(())
            } else {
                err(args[i].pos, format!("{name} expects Int, found {}", tys[i].ty))
            }
        };
        let one_of = |i: usize, allowed: &[Ty]| -> Result<(), CheckError> {
            if tys[i].ty == Ty::Null || allowed.iter().any(|a| a.same_base(&tys[i].ty)) {
                Ok(())
            } else {
                let names: Vec<String> = allowed.iter().map(|t| base_name(t).to_string()).collect();
                err(
                    args[i].pos,
                    format!("{name} accepts {}, found {}", names.join(", "), tys[i].ty),
                )
            }
        };
        let (func, ty) = match name {
            "lower" | "upper" => {
                arity(name, args, 1, pos)?;
                text(0)?;
                let f = if name == "lower" { Func::Lower } else { Func::Upper };
                // Full case mapping can lengthen text (ß → SS), so the bound is dropped.
                (f, Ty::Text(None))
            }
            "trim" | "ltrim" | "rtrim" => {
                arity(name, args, 1, pos)?;
                text(0)?;
                let f = match name {
                    "trim" => Func::Trim,
                    "ltrim" => Func::Ltrim,
                    _ => Func::Rtrim,
                };
                (f, tys[0].ty.clone().text_or_unbounded())
            }
            "length" => {
                arity(name, args, 1, pos)?;
                text(0)?;
                (Func::Length, Ty::Int(64))
            }
            "substr" => {
                arity(name, args, 3, pos)?;
                text(0)?;
                int(1)?;
                int(2)?;
                (Func::Substr, tys[0].ty.clone().text_or_unbounded())
            }
            "replace" => {
                arity(name, args, 3, pos)?;
                (0..3).try_for_each(&text)?;
                (Func::Replace, Ty::Text(None))
            }
            "split_part" => {
                arity(name, args, 3, pos)?;
                text(0)?;
                text(1)?;
                int(2)?;
                (Func::SplitPart, tys[0].ty.clone().text_or_unbounded())
            }
            "abs" => {
                arity(name, args, 1, pos)?;
                one_of(0, &[Ty::Int(64), Ty::Decimal(None), Ty::Float(64)])?;
                let ty = match &tys[0].ty {
                    Ty::Int(_) => Ty::Int(64),
                    other => other.clone(),
                };
                (Func::Abs, ty)
            }
            "round" | "trunc" => {
                arity(name, args, 2, pos)?;
                one_of(0, &[Ty::Int(64), Ty::Decimal(None)])?;
                let s = match &args[1].kind {
                    Kind::Int(s) if (0..=1000).contains(s) => *s,
                    _ => {
                        return err_hint(
                            args[1].pos,
                            format!("{name}'s scale must be an Int literal between 0 and 1000"),
                            format!("e.g. {name}(x, 2)"),
                        );
                    }
                };
                let f = if name == "round" {
                    Func::Round(s)
                } else {
                    Func::Trunc(s)
                };
                irs.truncate(1);
                (f, Ty::Decimal(Some(s)))
            }
            "text" => {
                arity(name, args, 1, pos)?;
                (Func::Text, Ty::Text(None))
            }
            "int" => {
                arity(name, args, 1, pos)?;
                one_of(
                    0,
                    &[Ty::Text(None), Ty::Decimal(None), Ty::Bool, Ty::Float(64), Ty::Int(64)],
                )?;
                (Func::ToInt, Ty::Int(64))
            }
            "decimal" => {
                arity(name, args, 1, pos)?;
                one_of(0, &[Ty::Int(64), Ty::Text(None), Ty::Float(64), Ty::Decimal(None)])?;
                let ty = match &tys[0].ty {
                    Ty::Int(_) => Ty::Decimal(Some(0)),
                    Ty::Decimal(s) => Ty::Decimal(*s),
                    _ => Ty::Decimal(None),
                };
                (Func::ToDecimal, ty)
            }
            "float" => {
                arity(name, args, 1, pos)?;
                one_of(0, &[Ty::Int(64), Ty::Decimal(None), Ty::Text(None), Ty::Float(64)])?;
                (Func::ToFloat, Ty::Float(64))
            }
            "bool" => {
                arity(name, args, 1, pos)?;
                one_of(0, &[Ty::Text(None), Ty::Int(64), Ty::Bool])?;
                (Func::ToBool, Ty::Bool)
            }
            "uuid" => {
                arity(name, args, 1, pos)?;
                one_of(0, &[Ty::Text(None), Ty::Uuid])?;
                (Func::ToUuid, Ty::Uuid)
            }
            "date" => {
                arity(name, args, 1, pos)?;
                one_of(0, &[Ty::Text(None), Ty::Timestamp, Ty::TimestampTz, Ty::Date])?;
                (Func::ToDate, Ty::Date)
            }
            "timestamp" => {
                arity(name, args, 1, pos)?;
                one_of(0, &[Ty::Text(None), Ty::Date, Ty::Timestamp])?;
                (Func::ToTimestamp, Ty::Timestamp)
            }
            "timestamptz" => {
                arity(name, args, 1, pos)?;
                one_of(0, &[Ty::Text(None), Ty::TimestampTz])?;
                (Func::ToTimestampTz, Ty::TimestampTz)
            }
            "assume_utc" => {
                arity(name, args, 1, pos)?;
                one_of(0, &[Ty::Timestamp])?;
                (Func::AssumeUtc, Ty::TimestampTz)
            }
            "to_utc" => {
                arity(name, args, 1, pos)?;
                one_of(0, &[Ty::TimestampTz])?;
                (Func::ToUtc, Ty::Timestamp)
            }
            "epoch_ms" => {
                arity(name, args, 1, pos)?;
                one_of(0, &[Ty::TimestampTz])?;
                (Func::EpochMs, Ty::Int(64))
            }
            "from_epoch_ms" => {
                arity(name, args, 1, pos)?;
                int(0)?;
                (Func::FromEpochMs, Ty::TimestampTz)
            }
            "json" => {
                arity(name, args, 1, pos)?;
                one_of(0, &[Ty::Text(None), Ty::Json])?;
                (Func::ToJson, Ty::Json)
            }
            "json_get" | "json_text" => {
                arity(name, args, 2, pos)?;
                one_of(0, &[Ty::Json])?;
                text(1)?;
                let (f, ty) = if name == "json_get" {
                    (Func::JsonGet, Ty::Json)
                } else {
                    (Func::JsonText, Ty::Text(None))
                };
                // A missing member is NULL, so the result is always nullable.
                return Ok((Ir::Func(f, irs), ti(ty, true)));
            }
            _ => {
                let hint = closest(name, FUNCTIONS.iter().copied());
                return Err(CheckError {
                    pos,
                    message: format!("unknown function {name:?}"),
                    hint: hint.map(|h| format!("did you mean {h}()?")),
                });
            }
        };
        if tys.iter().any(|t| t.ty == Ty::Opaque) && func != Func::Text {
            return err_hint(
                pos,
                format!("{name} cannot take a value of an unmodelled type"),
                "only text(x) accepts it",
            );
        }
        Ok((Ir::Func(func, irs), ti(ty, nullable)))
    }

    fn reference(&mut self, args: &[Expr], pos: usize) -> Result<(Ir, TypeInfo), CheckError> {
        let target = match args.first().map(|a| &a.kind) {
            Some(Kind::Str(t)) => t.clone(),
            _ => {
                return err_hint(
                    pos,
                    "ref's first argument must be a target name in quotes",
                    "e.g. ref('customers', customer_id)",
                );
            }
        };
        let info = self.scope.refs.resolve(&target).map_err(|m| CheckError {
            pos: args[0].pos,
            message: m,
            hint: None,
        })?;
        let rest = &args[1..];
        if rest.len() != info.key_types.len() {
            return err(
                pos,
                format!(
                    "ref('{target}', …) needs {} key argument(s), found {}",
                    info.key_types.len(),
                    rest.len()
                ),
            );
        }
        let mut irs = Vec::new();
        let mut cols = Vec::new();
        let mut nullable = false;
        for (a, want) in rest.iter().zip(&info.key_types) {
            let (ir, t) = self.expr(a)?;
            if !(t.ty == Ty::Null || t.ty.same_base(want)) {
                return err(
                    a.pos,
                    format!("ref('{target}', …) key argument must be {want}, found {}", t.ty),
                );
            }
            nullable |= t.nullable;
            cols.push(match ir {
                Ir::Col(i) => Some(i),
                _ => None,
            });
            irs.push(ir);
        }
        self.refs.push((info.index, cols));
        Ok((Ir::Ref(info.index, irs), ti(info.result, nullable)))
    }
}

impl Ty {
    fn text_or_unbounded(self) -> Ty {
        match self {
            Ty::Text(n) => Ty::Text(n),
            _ => Ty::Text(None),
        }
    }
}

fn base_name(t: &Ty) -> &'static str {
    match t {
        Ty::Null => "Null",
        Ty::Bool => "Bool",
        Ty::Int(_) => "Int",
        Ty::Decimal(_) => "Decimal",
        Ty::Float(_) => "Float",
        Ty::Text(_) => "Text",
        Ty::Bytes => "Bytes",
        Ty::Date => "Date",
        Ty::Time => "Time",
        Ty::Timestamp => "Timestamp",
        Ty::TimestampTz => "TimestampTz",
        Ty::Uuid => "Uuid",
        Ty::Json => "Json",
        Ty::Opaque => "Opaque",
    }
}

fn arity(name: &str, args: &[Expr], n: usize, pos: usize) -> Result<(), CheckError> {
    if args.len() == n {
        Ok(())
    } else {
        err(pos, format!("{name} takes {n} argument(s), found {}", args.len()))
    }
}

pub const FUNCTIONS: &[&str] = &[
    "lower",
    "upper",
    "trim",
    "ltrim",
    "rtrim",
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
    "ref",
];

/// The functions that take exactly one argument: what the mapper offers to apply to a column.
pub const ONE_ARGUMENT: &[&str] = &[
    "lower",
    "upper",
    "trim",
    "ltrim",
    "rtrim",
    "length",
    "abs",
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
    "required",
];

/// The closest candidate by edit distance (for "did you mean" hints), if reasonably close.
pub fn closest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    candidates
        .map(|c| (levenshtein(&name.to_lowercase(), &c.to_lowercase()), c))
        .filter(|(d, c)| *d <= 2.max(c.len() / 3))
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + (ca != *cb) as usize).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expr::parse::parse;
    use crate::model::{Column, Table};

    fn col(name: &str, ty: CanonicalType, nullable: bool) -> Column {
        Column {
            name: name.into(),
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

    fn table() -> Table {
        Table {
            name: "src".into(),
            columns: vec![
                col("id", CanonicalType::Int { bits: 32 }, false),
                col(
                    "name",
                    CanonicalType::Text {
                        max_chars: Some(10),
                        fixed: false,
                    },
                    true,
                ),
                col(
                    "price",
                    CanonicalType::Decimal {
                        precision: Some(10),
                        scale: Some(2),
                    },
                    false,
                ),
                col("ratio", CanonicalType::Float { bits: 64 }, false),
                col("at", CanonicalType::Timestamp, true),
                col("blob", CanonicalType::Opaque, true),
                col("cust", CanonicalType::Int { bits: 64 }, true),
            ],
            primary_key: vec!["id".into()],
            uniques: vec![],
            foreign_keys: vec![],
            estimated_rows: None,
            strict: false,
        }
    }

    struct Refs;
    impl RefResolver for Refs {
        fn resolve(&self, target: &str) -> Result<RefInfo, String> {
            match target {
                "customers" => Ok(RefInfo {
                    index: 3,
                    key_types: vec![Ty::Int(64)],
                    result: Ty::Uuid,
                }),
                _ => Err(format!("no target named {target:?}")),
            }
        }
    }

    fn run(src: &str, only: Option<&[String]>) -> Result<Checked, CheckError> {
        let t = table();
        check(
            &parse(src).unwrap(),
            &Scope {
                table: &t,
                only,
                refs: &Refs,
            },
        )
    }

    fn ty(src: &str) -> TypeInfo {
        run(src, None).unwrap_or_else(|e| panic!("{src}: {e:?}")).info
    }

    #[test]
    fn one_argument_functions_are_exactly_those_the_checker_accepts_with_one_argument() {
        for f in FUNCTIONS {
            // coalesce is variadic: with one argument it is the identity, so it is not offered.
            // ref takes a target name first, never a column alone.
            if ["coalesce", "ref"].contains(f) {
                assert!(!ONE_ARGUMENT.contains(f));
                continue;
            }
            let one = match run(&format!("{f}(id)"), None) {
                Ok(_) => true,
                Err(e) => !e.message.contains("argument(s), found"),
            };
            assert_eq!(ONE_ARGUMENT.contains(f), one, "{f}");
        }
        assert!(ONE_ARGUMENT.iter().all(|f| FUNCTIONS.contains(f)));
    }

    fn fails(src: &str, needle: &str) -> CheckError {
        let e = run(src, None).expect_err(src);
        assert!(
            e.message.contains(needle) || e.hint.as_deref().unwrap_or("").contains(needle),
            "{src}: {e:?}"
        );
        e
    }

    #[test]
    fn types_and_nullability() {
        assert_eq!(
            ty("id"),
            TypeInfo {
                ty: Ty::Int(32),
                nullable: false
            }
        );
        assert_eq!(
            ty("name"),
            TypeInfo {
                ty: Ty::Text(Some(10)),
                nullable: true
            }
        );
        assert_eq!(
            ty("coalesce(name, 'x')"),
            TypeInfo {
                ty: Ty::Text(Some(10)),
                nullable: false
            }
        );
        assert!(!ty("required(name)").nullable);
        assert!(ty("nullif(id, 0)").nullable);
        assert_eq!(
            ty("name is null"),
            TypeInfo {
                ty: Ty::Bool,
                nullable: false
            }
        );
        assert_eq!(ty("name || '-' || name").ty, Ty::Text(Some(21)));
        assert_eq!(ty("upper(name)").ty, Ty::Text(None));
        assert_eq!(ty("trim(name)").ty, Ty::Text(Some(10)));
        assert_eq!(ty("price * 2").ty, Ty::Decimal(Some(2)));
        assert_eq!(ty("price * price").ty, Ty::Decimal(Some(4)));
        assert_eq!(ty("price + 1.5").ty, Ty::Decimal(Some(2)));
        assert_eq!(ty("id + 1").ty, Ty::Int(64));
        assert_eq!(ty("round(price, 0)").ty, Ty::Decimal(Some(0)));
        assert_eq!(ty("if(id > 0, price, 0)").ty, Ty::Decimal(None));
        assert_eq!(ty("if(id > 0, price, 0.00)").ty, Ty::Decimal(Some(2)));
        assert_eq!(
            ty("assume_utc(at)"),
            TypeInfo {
                ty: Ty::TimestampTz,
                nullable: true
            }
        );
        assert_eq!(ty("text(blob)").ty, Ty::Text(None));
        assert!(ty("json_text(json('{}'), 'a')").nullable);
    }

    #[test]
    fn int_branch_promoted_to_decimal() {
        let c = run("if(id > 0, price, 0)", None).unwrap();
        let Ir::If(_, _, b) = c.ir else { panic!() };
        assert_eq!(*b, Ir::Func(Func::ToDecimal, vec![Ir::Const(Value::Int(0))]));
    }

    #[test]
    fn refs_and_columns() {
        let c = run("ref('customers', cust)", None).unwrap();
        assert_eq!(
            c.info,
            TypeInfo {
                ty: Ty::Uuid,
                nullable: true
            }
        );
        assert_eq!(c.refs, vec![(3, vec![Some(6)])]);
        assert_eq!(c.columns.into_iter().collect::<Vec<_>>(), vec![6]);
        fails("ref('nope', cust)", "no target");
        fails("ref('customers')", "needs 1 key");
        fails("ref('customers', name)", "must be Int");
        fails("ref(customers, cust)", "in quotes");
    }

    #[test]
    fn key_scope() {
        let only = vec!["id".to_string()];
        assert!(run("id * 10", Some(&only)).is_ok());
        let e = run("name", Some(&only)).unwrap_err();
        assert!(e.message.contains("only on source key"), "{e:?}");
    }

    #[test]
    fn errors() {
        let e = fails("nme", "has no column");
        assert_eq!(e.hint.as_deref(), Some("did you mean `name`?"));
        assert_eq!(
            fails("lowr(name)", "unknown function").hint.as_deref(),
            Some("did you mean lower()?")
        );
        fails("price + ratio", "Float does not mix");
        fails("name = id", "cannot compare");
        fails("id || name", "concatenates Text");
        fails("not id", "not expects Bool");
        fails("blob = blob", "unmodelled");
        fails("lower(blob)", "Text");
        fails("round(price, id)", "Int literal");
        fails("if(id, 1, 2)", "Bool");
        fails("if(id > 0, name, id)", "different types");
        fails("coalesce()", "at least one");
        fails("substr(name, 1)", "takes 3");
        fails("assume_utc(name)", "accepts Timestamp");
        // Positions point at the offending operand.
        assert_eq!(fails("1 + lower(id)", "Text").pos, 10);
    }
}
