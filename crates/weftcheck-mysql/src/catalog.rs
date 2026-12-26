//! Discovery: `information_schema` → canonical model (docs/2.0/type-mapping.md § MySQL and MariaDB).

use crate::my_error;
use mysql::prelude::Queryable;
use mysql::{Conn, Row};
use std::collections::{BTreeMap, BTreeSet};
use weftcheck_core::Result;
use weftcheck_core::model::{CanonicalType, Column, Dataset, Engine, ForeignKey, Table};

const TABLES: &str = "SELECT TABLE_NAME, ENGINE, TABLE_ROWS FROM information_schema.TABLES \
    WHERE TABLE_SCHEMA = ? AND TABLE_TYPE = 'BASE TABLE' ORDER BY TABLE_NAME";

const COLUMNS: &str = "SELECT TABLE_NAME, COLUMN_NAME, COLUMN_DEFAULT, IS_NULLABLE, DATA_TYPE, COLUMN_TYPE, \
    CHARACTER_MAXIMUM_LENGTH, NUMERIC_PRECISION, NUMERIC_SCALE, DATETIME_PRECISION, EXTRA \
    FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME, ORDINAL_POSITION";

const KEYS: &str = "SELECT k.TABLE_NAME, k.CONSTRAINT_NAME, c.CONSTRAINT_TYPE, k.COLUMN_NAME, \
    k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME, k.REFERENCED_COLUMN_NAME \
    FROM information_schema.KEY_COLUMN_USAGE k JOIN information_schema.TABLE_CONSTRAINTS c \
    ON c.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA AND c.TABLE_SCHEMA = k.TABLE_SCHEMA \
    AND c.TABLE_NAME = k.TABLE_NAME AND c.CONSTRAINT_NAME = k.CONSTRAINT_NAME \
    WHERE k.TABLE_SCHEMA = ? AND c.CONSTRAINT_TYPE IN ('PRIMARY KEY', 'FOREIGN KEY') \
    ORDER BY k.TABLE_NAME, k.CONSTRAINT_NAME, k.ORDINAL_POSITION";

/// Unique indexes; prefix (`SUB_PART`) and functional (no column name) indexes do not make a column unique.
const UNIQUES: &str = "SELECT TABLE_NAME, INDEX_NAME, COLUMN_NAME, SUB_PART FROM information_schema.STATISTICS \
    WHERE TABLE_SCHEMA = ? AND NON_UNIQUE = 0 AND INDEX_NAME <> 'PRIMARY' \
    ORDER BY TABLE_NAME, INDEX_NAME, SEQ_IN_INDEX";

/// MariaDB's JSON is LONGTEXT with an automatic `json_valid` check.
const MARIADB_JSON: &str =
    "SELECT TABLE_NAME, CHECK_CLAUSE FROM information_schema.CHECK_CONSTRAINTS WHERE CONSTRAINT_SCHEMA = ?";

fn s(r: &Row, i: usize) -> Option<String> {
    r.get_opt::<Option<String>, _>(i).and_then(|v| v.ok()).flatten()
}

fn n(r: &Row, i: usize) -> Option<u64> {
    r.get_opt::<Option<u64>, _>(i).and_then(|v| v.ok()).flatten()
}

pub fn discover(conn: &mut Conn, schema: &str, engine: Engine, ctx: &str) -> Result<Dataset> {
    let err = |e| my_error(e, ctx);
    let mut tables: BTreeMap<String, Table> = BTreeMap::new();
    for r in conn.exec::<Row, _, _>(TABLES, (schema,)).map_err(err)? {
        let name = s(&r, 0).unwrap_or_default();
        let transactional = s(&r, 1).is_some_and(|e| e.eq_ignore_ascii_case("InnoDB"));
        tables.insert(
            name.clone(),
            Table {
                name,
                columns: Vec::new(),
                primary_key: Vec::new(),
                uniques: Vec::new(),
                foreign_keys: Vec::new(),
                estimated_rows: n(&r, 2),
                strict: transactional,
            },
        );
    }
    let mut json_columns: BTreeSet<(String, String)> = BTreeSet::new();
    if engine == Engine::Mariadb {
        for r in conn.exec::<Row, _, _>(MARIADB_JSON, (schema,)).map_err(err)? {
            let (t, clause) = (s(&r, 0).unwrap_or_default(), s(&r, 1).unwrap_or_default());
            if let Some(col) = clause.strip_prefix("json_valid(`").and_then(|c| c.strip_suffix("`)")) {
                json_columns.insert((t, col.replace("``", "`")));
            }
        }
    }
    for r in conn.exec::<Row, _, _>(COLUMNS, (schema,)).map_err(err)? {
        let table = s(&r, 0).unwrap_or_default();
        let Some(t) = tables.get_mut(&table) else { continue };
        let name = s(&r, 1).unwrap_or_default();
        let data_type = s(&r, 4).unwrap_or_default().to_ascii_lowercase();
        let column_type = s(&r, 5).unwrap_or_default().to_ascii_lowercase();
        let extra = s(&r, 10).unwrap_or_default().to_ascii_uppercase();
        let json = json_columns.contains(&(table.clone(), name.clone()));
        let (ty, unsigned) = canonical(&data_type, &column_type, n(&r, 6), n(&r, 7), n(&r, 8), json);
        let fraction_digits = matches!(data_type.as_str(), "datetime" | "timestamp" | "time")
            .then(|| n(&r, 9))
            .flatten()
            .and_then(|p| u8::try_from(p).ok())
            .filter(|p| *p < 6);
        let generated = ["VIRTUAL", "STORED", "PERSISTENT"].iter().any(|g| extra.contains(g));
        let auto = extra.contains("AUTO_INCREMENT");
        // MariaDB reports "no default" on a nullable column as the text NULL.
        let default = s(&r, 2)
            .filter(|d| !(engine == Engine::Mariadb && d == "NULL"))
            .or_else(|| auto.then(|| "auto_increment".to_string()));
        t.columns.push(Column {
            name,
            ty,
            native: column_type,
            nullable: s(&r, 3).as_deref() == Some("YES"),
            default,
            identity: None,
            generated,
            sequence: None,
            unsigned,
            fraction_digits,
        });
    }
    for r in conn.exec::<Row, _, _>(KEYS, (schema,)).map_err(err)? {
        let table = s(&r, 0).unwrap_or_default();
        let Some(t) = tables.get_mut(&table) else { continue };
        let (cname, kind, col) = (
            s(&r, 1).unwrap_or_default(),
            s(&r, 2).unwrap_or_default(),
            s(&r, 3).unwrap_or_default(),
        );
        if kind == "PRIMARY KEY" {
            t.primary_key.push(col);
            continue;
        }
        // References into another schema are outside the mapped dataset.
        if s(&r, 4).as_deref() != Some(schema) {
            continue;
        }
        if t.foreign_keys.last().is_none_or(|f| f.name != cname) {
            t.foreign_keys.push(ForeignKey {
                name: cname,
                columns: vec![],
                parent_table: s(&r, 5).unwrap_or_default(),
                parent_columns: vec![],
            });
        }
        let f = t.foreign_keys.last_mut().expect("pushed");
        f.columns.push(col);
        f.parent_columns.push(s(&r, 6).unwrap_or_default());
    }
    let mut current: Option<(String, String, Vec<String>, bool)> = None;
    let finish = |c: Option<(String, String, Vec<String>, bool)>, tables: &mut BTreeMap<String, Table>| {
        if let Some((t, _, cols, ok)) = c
            && ok
            && let Some(t) = tables.get_mut(&t)
        {
            t.uniques.push(cols);
        }
    };
    for r in conn.exec::<Row, _, _>(UNIQUES, (schema,)).map_err(err)? {
        let (table, index) = (s(&r, 0).unwrap_or_default(), s(&r, 1).unwrap_or_default());
        let (col, prefix) = (s(&r, 2), n(&r, 3));
        if current.as_ref().is_none_or(|c| c.0 != table || c.1 != index) {
            finish(current.take(), &mut tables);
            current = Some((table, index, vec![], true));
        }
        let c = current.as_mut().expect("set");
        match col {
            Some(col) if prefix.is_none() => c.2.push(col),
            _ => c.3 = false,
        }
    }
    finish(current.take(), &mut tables);
    Ok(Dataset {
        engine,
        namespace: schema.to_string(),
        tables,
    })
}

/// The canonical type of a column, and whether it is UNSIGNED.
pub(crate) fn canonical(
    data_type: &str,
    column_type: &str,
    char_len: Option<u64>,
    precision: Option<u64>,
    scale: Option<u64>,
    mariadb_json: bool,
) -> (CanonicalType, bool) {
    use CanonicalType as C;
    let unsigned = column_type.contains("unsigned");
    let int = |bits| (C::Int { bits }, unsigned);
    let chars = char_len.and_then(|n| u32::try_from(n).ok());
    let ty = match data_type {
        "tinyint" => return int(8),
        "smallint" => return int(16),
        "mediumint" => return int(24),
        "int" | "integer" => return int(32),
        // BIGINT UNSIGNED exceeds i64: exact as a 20-digit decimal.
        "bigint" if unsigned => {
            return (
                C::Decimal {
                    precision: Some(20),
                    scale: Some(0),
                },
                true,
            );
        }
        "bigint" => return int(64),
        "decimal" | "numeric" => C::Decimal {
            precision: precision.and_then(|p| u32::try_from(p).ok()),
            scale: scale.and_then(|s| i32::try_from(s).ok()),
        },
        // FLOAT(M,D) and DOUBLE(M,D) round to D digits on write: only text() may assign them.
        "float" | "double" | "real" if column_type.contains(',') => C::Opaque,
        "float" => C::Float { bits: 32 },
        "double" | "real" => C::Float { bits: 64 },
        "char" => C::Text {
            max_chars: chars,
            fixed: true,
        },
        "varchar" => C::Text {
            max_chars: chars,
            fixed: false,
        },
        "longtext" if mariadb_json => C::Json { binary: false },
        // TEXT limits are bytes, not characters: the server refuses a value that is too long.
        "tinytext" | "text" | "mediumtext" | "longtext" => C::text(),
        "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" => C::Bytes,
        "date" => C::Date,
        "datetime" => C::Timestamp,
        "timestamp" => C::TimestampTz,
        "time" => C::Time,
        "year" => C::Int { bits: 16 },
        "json" => C::Json { binary: true },
        "uuid" => C::Uuid,
        "enum" => C::Enum {
            labels: enum_labels(column_type),
        },
        _ => C::Opaque,
    };
    let decimal = matches!(ty, C::Decimal { .. });
    (ty, unsigned && decimal)
}

/// Labels of `enum('a','it''s')`.
fn enum_labels(column_type: &str) -> Vec<String> {
    let inner = column_type
        .strip_prefix("enum(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or("");
    let mut labels = Vec::new();
    let mut cur = String::new();
    let mut chars = inner.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('\'', false) => quoted = true,
            ('\'', true) if chars.peek() == Some(&'\'') => {
                cur.push('\'');
                chars.next();
            }
            ('\'', true) => {
                quoted = false;
                labels.push(std::mem::take(&mut cur));
            }
            (c, true) => cur.push(c),
            _ => {}
        }
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;
    use CanonicalType as C;

    #[test]
    fn native_types_map_to_canonical_types() {
        let t = |d: &str, ct: &str| canonical(d, ct, Some(10), Some(12), Some(2), false);
        assert_eq!(t("tinyint", "tinyint(1)"), (C::Int { bits: 8 }, false));
        assert_eq!(t("int", "int unsigned"), (C::Int { bits: 32 }, true));
        assert_eq!(t("mediumint", "mediumint"), (C::Int { bits: 24 }, false));
        assert_eq!(
            t("bigint", "bigint unsigned"),
            (
                C::Decimal {
                    precision: Some(20),
                    scale: Some(0)
                },
                true
            )
        );
        assert_eq!(
            t("decimal", "decimal(12,2) unsigned"),
            (
                C::Decimal {
                    precision: Some(12),
                    scale: Some(2)
                },
                true
            )
        );
        assert_eq!(t("float", "float(7,4)").0, C::Opaque);
        assert_eq!(t("double", "double").0, C::Float { bits: 64 });
        assert_eq!(
            t("char", "char(10)").0,
            C::Text {
                max_chars: Some(10),
                fixed: true
            }
        );
        assert_eq!(t("datetime", "datetime(3)").0, C::Timestamp);
        assert_eq!(t("timestamp", "timestamp").0, C::TimestampTz);
        assert_eq!(t("json", "json").0, C::Json { binary: true });
        assert_eq!(
            canonical("longtext", "longtext", None, None, None, true).0,
            C::Json { binary: false }
        );
        assert_eq!(t("set", "set('a','b')").0, C::Opaque);
        assert_eq!(t("bit", "bit(1)").0, C::Opaque);
    }

    #[test]
    fn enum_labels_unquote() {
        assert_eq!(enum_labels("enum('new','it''s','a,b')"), vec!["new", "it's", "a,b"]);
    }
}
