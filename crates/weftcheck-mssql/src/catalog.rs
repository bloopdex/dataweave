//! Discovery from the `sys` catalog views into the canonical model.

use crate::Session;
use std::collections::{BTreeMap, HashMap};
use tiberius::ColumnData;
use weftcheck_core::Result;
use weftcheck_core::model::{CanonicalType, Column, Dataset, Engine, ForeignKey, Identity, Table};

/// Per (table, column): the type to `CAST` written values to.
pub type Casts = HashMap<(String, String), String>;

const COLUMNS: &str = "SELECT t.name, c.name, \
  CASE WHEN ut.is_user_defined = 1 AND ut.is_assembly_type = 0 THEN TYPE_NAME(c.system_type_id) ELSE ut.name END, \
  CAST(c.max_length AS int), CAST(c.precision AS int), CAST(c.scale AS int), c.is_nullable, c.is_identity, \
  c.is_computed, c.collation_name, CAST(CASE WHEN c.default_object_id <> 0 THEN 1 ELSE 0 END AS bit) \
FROM sys.tables t JOIN sys.schemas s ON s.schema_id = t.schema_id JOIN sys.columns c ON c.object_id = t.object_id \
JOIN sys.types ut ON ut.user_type_id = c.user_type_id \
WHERE s.name = @P1 AND t.is_ms_shipped = 0 ORDER BY t.name, c.column_id";

const ROWS: &str = "SELECT t.name, CAST(SUM(p.rows) AS bigint) FROM sys.tables t \
JOIN sys.schemas s ON s.schema_id = t.schema_id JOIN sys.partitions p ON p.object_id = t.object_id \
WHERE s.name = @P1 AND p.index_id IN (0, 1) GROUP BY t.name";

/// Primary keys and unfiltered unique indexes or constraints, columns in key order.
const KEYS: &str = "SELECT t.name, i.name, i.is_primary_key, c.name FROM sys.indexes i \
JOIN sys.tables t ON t.object_id = i.object_id JOIN sys.schemas s ON s.schema_id = t.schema_id \
JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
WHERE s.name = @P1 AND i.is_unique = 1 AND i.has_filter = 0 AND ic.key_ordinal > 0 AND ic.is_included_column = 0 \
ORDER BY t.name, i.name, ic.key_ordinal";

/// Foreign keys between tables of the schema.
const FKS: &str = "SELECT t.name, fk.name, pc.name, rt.name, rc.name FROM sys.foreign_keys fk \
JOIN sys.tables t ON t.object_id = fk.parent_object_id JOIN sys.schemas s ON s.schema_id = t.schema_id \
JOIN sys.tables rt ON rt.object_id = fk.referenced_object_id \
JOIN sys.foreign_key_columns fkc ON fkc.constraint_object_id = fk.object_id \
JOIN sys.columns pc ON pc.object_id = fkc.parent_object_id AND pc.column_id = fkc.parent_column_id \
JOIN sys.columns rc ON rc.object_id = fkc.referenced_object_id AND rc.column_id = fkc.referenced_column_id \
WHERE s.name = @P1 AND rt.schema_id = t.schema_id ORDER BY t.name, fk.name, fkc.constraint_column_id";

fn text(c: &ColumnData<'static>) -> Option<String> {
    match c {
        ColumnData::String(Some(s)) => Some(s.to_string()),
        _ => None,
    }
}

fn int(c: &ColumnData<'static>) -> Option<i64> {
    match c {
        ColumnData::I32(v) => v.map(i64::from),
        ColumnData::I64(v) => *v,
        ColumnData::I16(v) => v.map(i64::from),
        ColumnData::U8(v) => v.map(i64::from),
        _ => None,
    }
}

fn bit(c: &ColumnData<'static>) -> bool {
    matches!(c, ColumnData::Bit(Some(true)))
}

/// The canonical type of a SQL Server type, and the type written values are cast to.
pub fn canonical(ty: &str, max_length: i64, precision: i64, scale: i64) -> (CanonicalType, String) {
    use CanonicalType as C;
    let len = |unit: i64| (max_length > 0).then(|| (max_length / unit) as u32);
    let sized = |name: &str, n: Option<u32>| match n {
        Some(n) => format!("{name}({n})"),
        None => format!("{name}(max)"),
    };
    match ty {
        "bit" => (C::Bool, "bit".into()),
        "tinyint" => (C::Int { bits: 8 }, "tinyint".into()),
        "smallint" => (C::Int { bits: 16 }, "smallint".into()),
        "int" => (C::Int { bits: 32 }, "int".into()),
        "bigint" => (C::Int { bits: 64 }, "bigint".into()),
        "decimal" | "numeric" => (
            C::Decimal {
                precision: Some(precision as u32),
                scale: Some(scale as i32),
            },
            format!("decimal({precision},{scale})"),
        ),
        "money" => (
            C::Decimal {
                precision: Some(19),
                scale: Some(4),
            },
            "money".into(),
        ),
        "smallmoney" => (
            C::Decimal {
                precision: Some(10),
                scale: Some(4),
            },
            "smallmoney".into(),
        ),
        "real" => (C::Float { bits: 32 }, "real".into()),
        "float" => (C::Float { bits: 64 }, "float".into()),
        "nchar" | "nvarchar" => {
            let n = len(2);
            (
                C::Text {
                    max_chars: n,
                    fixed: ty == "nchar",
                },
                sized(ty, n),
            )
        }
        "char" | "varchar" => {
            let n = len(1);
            (
                C::Text {
                    max_chars: n,
                    fixed: ty == "char",
                },
                sized(ty, n),
            )
        }
        "ntext" => (C::text(), "nvarchar(max)".into()),
        "text" => (C::text(), "varchar(max)".into()),
        "binary" | "varbinary" => (C::Bytes, sized(ty, len(1))),
        "image" => (C::Bytes, "varbinary(max)".into()),
        "date" => (C::Date, "date".into()),
        "time" => (C::Time, format!("time({scale})")),
        "datetime2" => (C::Timestamp, format!("datetime2({scale})")),
        "datetime" => (C::Timestamp, "datetime".into()),
        "smalldatetime" => (C::Timestamp, "smalldatetime".into()),
        "datetimeoffset" => (C::TimestampTz, format!("datetimeoffset({scale})")),
        "uniqueidentifier" => (C::Uuid, "uniqueidentifier".into()),
        // xml, sql_variant, geography, geometry, hierarchyid, rowversion: read as text through text() only.
        other => (C::Opaque, other.into()),
    }
}

/// Fractional-second digits a temporal column keeps, when fewer than microseconds.
fn fraction_digits(ty: &str, scale: i64) -> Option<u8> {
    match ty {
        "datetime" => Some(3),
        "smalldatetime" => Some(0),
        "time" | "datetime2" | "datetimeoffset" if scale < 6 => Some(scale as u8),
        _ => None,
    }
}

pub fn discover(s: &mut Session, schema: &str, ctx: &str) -> Result<(Dataset, Casts)> {
    let p = [Some(schema.to_string())];
    let mut tables: BTreeMap<String, Table> = BTreeMap::new();
    let mut casts = Casts::new();
    for r in s.rows(COLUMNS, &p, ctx)? {
        let table = text(&r[0]).unwrap_or_default();
        let name = text(&r[1]).unwrap_or_default();
        let ty = text(&r[2]).unwrap_or_default();
        let (max_length, precision, scale) = (
            int(&r[3]).unwrap_or(0),
            int(&r[4]).unwrap_or(0),
            int(&r[5]).unwrap_or(0),
        );
        let (canonical_ty, cast) = canonical(&ty, max_length, precision, scale);
        // Non-Unicode text keeps the collation: it decides which characters the column can store.
        let native = match (ty.as_str(), text(&r[9])) {
            ("char" | "varchar" | "text", Some(coll)) => format!("{cast} COLLATE {coll}"),
            _ => cast.clone(),
        };
        let computed = bit(&r[8]);
        let t = tables.entry(table.clone()).or_insert_with(|| Table {
            name: table.clone(),
            columns: Vec::new(),
            primary_key: Vec::new(),
            uniques: Vec::new(),
            foreign_keys: Vec::new(),
            estimated_rows: None,
            strict: true,
        });
        t.columns.push(Column {
            name: name.clone(),
            ty: canonical_ty,
            native,
            nullable: bit(&r[6]),
            default: bit(&r[10]).then(|| "DEFAULT".to_string()),
            // Explicit identity values need SET IDENTITY_INSERT, which the plan states (OVERRIDING SYSTEM VALUE).
            identity: bit(&r[7]).then_some(Identity::Always),
            // rowversion is set by the server on every write: never assignable.
            generated: computed || ty == "timestamp",
            sequence: None,
            unsigned: ty == "tinyint",
            fraction_digits: fraction_digits(&ty, scale),
        });
        casts.insert((table, name), cast);
    }
    for r in s.rows(ROWS, &p, ctx)? {
        if let Some(t) = text(&r[0]).and_then(|n| tables.get_mut(&n)) {
            t.estimated_rows = int(&r[1]).map(|n| n.max(0) as u64);
        }
    }
    let mut keys: BTreeMap<(String, String), (bool, Vec<String>)> = BTreeMap::new();
    for r in s.rows(KEYS, &p, ctx)? {
        let k = keys
            .entry((text(&r[0]).unwrap_or_default(), text(&r[1]).unwrap_or_default()))
            .or_insert((bit(&r[2]), Vec::new()));
        k.1.push(text(&r[3]).unwrap_or_default());
    }
    for ((table, _), (primary, cols)) in keys {
        if let Some(t) = tables.get_mut(&table) {
            if primary {
                t.primary_key = cols;
            } else {
                t.uniques.push(cols);
            }
        }
    }
    let mut fks: BTreeMap<(String, String), ForeignKey> = BTreeMap::new();
    for r in s.rows(FKS, &p, ctx)? {
        let (table, name) = (text(&r[0]).unwrap_or_default(), text(&r[1]).unwrap_or_default());
        let fk = fks.entry((table, name.clone())).or_insert_with(|| ForeignKey {
            name,
            columns: Vec::new(),
            parent_table: text(&r[3]).unwrap_or_default(),
            parent_columns: Vec::new(),
        });
        fk.columns.push(text(&r[2]).unwrap_or_default());
        fk.parent_columns.push(text(&r[4]).unwrap_or_default());
    }
    for ((table, _), fk) in fks {
        if let Some(t) = tables.get_mut(&table) {
            t.foreign_keys.push(fk);
        }
    }
    Ok((
        Dataset {
            engine: Engine::Mssql,
            namespace: schema.to_string(),
            tables,
        },
        casts,
    ))
}
