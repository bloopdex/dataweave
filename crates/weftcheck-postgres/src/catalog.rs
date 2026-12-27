//! Discovery: pg_catalog → canonical model.

use crate::pg_error;
use postgres::Client;
use std::collections::{BTreeMap, HashMap};
use weftcheck_core::Result;
use weftcheck_core::model::{CanonicalType, Column, Dataset, Engine, ForeignKey, Identity, Table};

/// Per (table, column): the type a text value is cast to when writing. For modelled types it is the type's internal
/// name without a modifier, so the cast never truncates (an explicit `::varchar(3)` would) and the column's own
/// assignment rules apply. Not `format_type(t, NULL)`: for bpchar that is `character`, i.e. char(1), which truncates.
pub type Casts = HashMap<(String, String), String>;

const COLUMNS: &str = "
SELECT c.relname::text, a.attname::text,
       format_type(a.atttypid, a.atttypmod), quote_ident(tn.nspname) || '.' || quote_ident(t.typname),
       a.attnotnull OR t.typnotnull, pg_get_expr(d.adbin, d.adrelid),
       a.attidentity::text, a.attgenerated::text,
       bt.typname::text, bt.typtype::text, bt.typcategory::text,
       CASE WHEN t.typtype = 'd' THEN t.typtypmod ELSE a.atttypmod END,
       bt.oid::int8,
       pg_get_serial_sequence(quote_ident(n.nspname) || '.' || quote_ident(c.relname), a.attname),
       c.reltuples::float8
FROM pg_class c
JOIN pg_namespace n ON n.oid = c.relnamespace
JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
JOIN pg_type t ON t.oid = a.atttypid
JOIN pg_namespace tn ON tn.oid = t.typnamespace
JOIN pg_type bt ON bt.oid = CASE WHEN t.typtype = 'd' THEN t.typbasetype ELSE t.oid END
LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum
WHERE n.nspname = $1 AND c.relkind IN ('r', 'p') AND NOT coalesce(c.relispartition, false)";

/// CockroachDB lists hidden columns (the implicit `rowid` of a table without a primary key) in pg_attribute.
const NOT_HIDDEN: &str = "
AND NOT EXISTS (SELECT 1 FROM information_schema.columns ic WHERE ic.table_schema = n.nspname
                AND ic.table_name = c.relname AND ic.column_name = a.attname AND ic.is_hidden = 'YES')";

/// YugabyteDB: how many leading primary-key columns are hash-sharded (`yb_table_properties`). A table without a declared
/// primary key is sharded by a hidden hash key, so it reports one too. Partitioned parents have no tablets and are left
/// out: they are treated as hash-sharded (not range-readable).
const YB_HASH_COLUMNS: &str = "
SELECT c.relname, p.num_hash_key_columns::int8
FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace, LATERAL yb_table_properties(c.oid) p
WHERE n.nspname = $1 AND c.relkind = 'r' AND NOT coalesce(c.relispartition, false)";

const COLUMNS_ORDER: &str = "
ORDER BY c.relname, a.attnum";

const CONSTRAINTS: &str = "
SELECT c.relname::text, con.conname::text, con.contype::text,
       ARRAY(SELECT a.attname::text FROM unnest(con.conkey) WITH ORDINALITY k(n, o)
             JOIN pg_attribute a ON a.attrelid = con.conrelid AND a.attnum = k.n ORDER BY k.o),
       pn.nspname::text, pc.relname::text,
       ARRAY(SELECT a.attname::text FROM unnest(con.confkey) WITH ORDINALITY k(n, o)
             JOIN pg_attribute a ON a.attrelid = con.confrelid AND a.attnum = k.n ORDER BY k.o)
FROM pg_constraint con
JOIN pg_class c ON c.oid = con.conrelid
JOIN pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_class pc ON pc.oid = con.confrelid
LEFT JOIN pg_namespace pn ON pn.oid = pc.relnamespace
WHERE n.nspname = $1 AND con.contype IN ('p', 'u', 'f')
ORDER BY c.relname, con.conname";

const UNIQUE_INDEXES: &str = "
SELECT c.relname::text,
       ARRAY(SELECT a.attname::text FROM unnest(i.indkey::int2[]) WITH ORDINALITY k(n, o)
             JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.n ORDER BY k.o)
FROM pg_index i
JOIN pg_class c ON c.oid = i.indrelid
JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE n.nspname = $1 AND i.indisunique AND NOT i.indisprimary AND i.indpred IS NULL AND i.indexprs IS NULL
ORDER BY c.relname, i.indexrelid";

const ENUMS: &str = "SELECT enumtypid::int8, enumlabel::text FROM pg_enum ORDER BY enumtypid, enumsortorder";

/// Maps a (base) PostgreSQL type to the canonical model. Unmodelled types become `Opaque`.
pub fn canonical(
    typname: &str,
    typtype: &str,
    category: &str,
    typmod: i32,
    labels: Option<&Vec<String>>,
) -> CanonicalType {
    use CanonicalType as C;
    if category == "A" {
        return C::Opaque; // arrays
    }
    if typtype == "e" {
        return C::Enum {
            labels: labels.cloned().unwrap_or_default(),
        };
    }
    let len = (typmod >= 4).then(|| (typmod - 4) as u32);
    match typname {
        "bool" => C::Bool,
        "int2" => C::Int { bits: 16 },
        "int4" => C::Int { bits: 32 },
        "int8" => C::Int { bits: 64 },
        "numeric" if typmod >= 4 => {
            let m = typmod - 4;
            let scale = m & 0x7ff;
            // PostgreSQL 15+ allows negative scales, stored as an 11-bit two's complement.
            let scale = if scale & 0x400 != 0 { scale - 0x800 } else { scale };
            C::Decimal {
                precision: Some(((m >> 16) & 0xffff) as u32),
                scale: Some(scale),
            }
        }
        "numeric" => C::Decimal {
            precision: None,
            scale: None,
        },
        "float4" => C::Float { bits: 32 },
        "float8" => C::Float { bits: 64 },
        // CockroachDB's STRING(n) is text with a length modifier; PostgreSQL's text never has one.
        "text" | "varchar" => C::Text {
            max_chars: len,
            fixed: false,
        },
        "bpchar" => C::Text {
            max_chars: len,
            fixed: true,
        },
        "bytea" => C::Bytes,
        "date" => C::Date,
        "time" => C::Time,
        "timestamp" => C::Timestamp,
        "timestamptz" => C::TimestampTz,
        "uuid" => C::Uuid,
        "json" => C::Json { binary: false },
        "jsonb" => C::Json { binary: true },
        _ => C::Opaque,
    }
}

pub fn discover(client: &mut Client, engine: Engine, schema: &str, context: &str) -> Result<(Dataset, Casts)> {
    let err = |e| pg_error(e, context);
    let mut enums: HashMap<i64, Vec<String>> = HashMap::new();
    for r in client.query(ENUMS, &[]).map_err(err)? {
        enums.entry(r.get(0)).or_default().push(r.get(1));
    }
    let mut tables: BTreeMap<String, Table> = BTreeMap::new();
    let mut casts = Casts::new();
    let hidden = if engine == Engine::Cockroach { NOT_HIDDEN } else { "" };
    let columns = format!("{COLUMNS}{hidden}{COLUMNS_ORDER}");
    for r in client.query(&columns, &[&schema]).map_err(err)? {
        let (table, name): (String, String) = (r.get(0), r.get(1));
        let (native, base): (String, String) = (r.get(2), r.get(3));
        let (typname, typtype, category): (String, String, String) = (r.get(8), r.get(9), r.get(10));
        let oid: i64 = r.get(12);
        let ty = canonical(&typname, &typtype, &category, r.get(11), enums.get(&oid));
        let identity = match r.get::<_, String>(6).as_str() {
            "a" => Some(Identity::Always),
            "d" => Some(Identity::ByDefault),
            _ => None,
        };
        let cast = if ty == CanonicalType::Opaque {
            native.clone()
        } else {
            base
        };
        casts.insert((table.clone(), name.clone()), cast);
        let reltuples: Option<f64> = r.get(14);
        let t = tables.entry(table.clone()).or_insert_with(|| Table {
            name: table.clone(),
            columns: Vec::new(),
            primary_key: Vec::new(),
            uniques: Vec::new(),
            foreign_keys: Vec::new(),
            estimated_rows: reltuples.filter(|n| *n >= 0.0).map(|n| n as u64),
            strict: true,
        });
        t.columns.push(Column {
            name,
            ty,
            native,
            nullable: !r.get::<_, bool>(4),
            default: r.get(5),
            identity,
            generated: !r.get::<_, String>(7).is_empty(),
            sequence: r.get(13),
            unsigned: false,
            // For time, timestamp and timestamptz the type modifier is the fractional-digit precision.
            fraction_digits: match typname.as_str() {
                "time" | "timestamp" | "timestamptz" => u8::try_from(r.get::<_, i32>(11)).ok().filter(|p| *p < 6),
                _ => None,
            },
        });
    }
    for r in client.query(CONSTRAINTS, &[&schema]).map_err(err)? {
        let Some(t) = tables.get_mut(&r.get::<_, String>(0)) else {
            continue;
        };
        let cols: Vec<String> = r.get(3);
        match r.get::<_, String>(2).as_str() {
            "p" => t.primary_key = cols,
            "u" => t.uniques.push(cols),
            _ => {
                let (ps, pt): (Option<String>, Option<String>) = (r.get(4), r.get(5));
                let pt = pt.unwrap_or_default();
                // A parent in another schema is named qualified, so it never matches a table of this schema.
                let parent_table = if ps.as_deref() == Some(schema) {
                    pt
                } else {
                    format!("{}.{pt}", ps.unwrap_or_default())
                };
                t.foreign_keys.push(ForeignKey {
                    name: r.get(1),
                    columns: cols,
                    parent_table,
                    parent_columns: r.get(6),
                });
            }
        }
    }
    for r in client.query(UNIQUE_INDEXES, &[&schema]).map_err(err)? {
        if let Some(t) = tables.get_mut(&r.get::<_, String>(0)) {
            let cols: Vec<String> = r.get(1);
            if !t.uniques.contains(&cols) {
                t.uniques.push(cols);
            }
        }
    }
    // YugabyteDB: `strict` means the primary key is range-sharded, so it can serve reads by key range (E122).
    if engine == Engine::Yugabyte {
        let mut hash: HashMap<String, i64> = HashMap::new();
        for r in client.query(YB_HASH_COLUMNS, &[&schema]).map_err(err)? {
            hash.insert(r.get(0), r.get(1));
        }
        for t in tables.values_mut() {
            t.strict = hash.get(&t.name) == Some(&0);
        }
    }
    // A key over a column that is not listed (a hidden one) is not usable: the table then has no such key.
    for t in tables.values_mut() {
        let names: std::collections::HashSet<String> = t.columns.iter().map(|c| c.name.clone()).collect();
        let known = |cols: &[String]| cols.iter().all(|c| names.contains(c));
        if !known(&t.primary_key) {
            t.primary_key.clear();
        }
        let uniques = std::mem::take(&mut t.uniques);
        t.uniques = uniques.into_iter().filter(|u| known(u)).collect();
        let fks = std::mem::take(&mut t.foreign_keys);
        t.foreign_keys = fks.into_iter().filter(|f| known(&f.columns)).collect();
    }
    Ok((
        Dataset {
            engine,
            namespace: schema.to_string(),
            tables,
        },
        casts,
    ))
}
