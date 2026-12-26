//! A first mapping between two discovered schemas: each destination table with a source table of the same name
//! becomes a target, and each destination column a source column of the same name. It is a starting point the
//! planner then judges like any other mapping; nothing here decides whether a conversion is allowed.

use crate::model::{Dataset, Table};
use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    /// A migration body: `version = 1` and one `[[target]]` per matched table.
    pub body: String,
    /// (destination table, source table) pairs that became targets.
    pub matched: Vec<(String, String)>,
    /// Destination tables without a source table of the same name.
    pub unmatched_destination: Vec<String>,
    /// Source tables no target reads.
    pub unmatched_source: Vec<String>,
    /// Columns that cannot be written in a spec (a name containing a backtick), as `table.column`.
    pub skipped_columns: Vec<String>,
}

/// A TOML key: bare when it can be, otherwise a basic string.
fn toml_key(s: &str) -> String {
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        s.to_string()
    } else {
        toml_string(s)
    }
}

fn toml_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A column reference in the expression language, or `None` if the name cannot be written.
fn column_ref(name: &str) -> Option<String> {
    const WORDS: &[&str] = &["and", "or", "not", "is", "null", "true", "false"];
    let plain = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !WORDS.contains(&name);
    if plain {
        Some(name.to_string())
    } else if name.contains('`') || name.is_empty() {
        None
    } else {
        Some(format!("`{name}`"))
    }
}

fn target(out: &mut String, dst: &Table, src: &Table, skipped: &mut Vec<String>) {
    let mut used = Vec::new();
    let mut lines = Vec::new();
    for c in &dst.columns {
        if c.generated {
            continue;
        }
        let from = if src.columns.iter().any(|s| s.name == c.name) {
            Some(c.name.as_str())
        } else if dst.primary_key.len() == 1
            && dst.primary_key[0] == c.name
            && src.primary_key.len() == 1
            && !dst.columns.iter().any(|d| d.name == src.primary_key[0])
        {
            // A single-column key under another name (`_id` ↔ `id`): the keys correspond.
            Some(src.primary_key[0].as_str())
        } else {
            None
        };
        let Some(from) = from else { continue };
        match column_ref(from) {
            Some(r) => {
                used.push(from.to_string());
                lines.push((c.name.clone(), r));
            }
            None => skipped.push(format!("{}.{from}", src.name)),
        }
    }
    let ignore: Vec<String> = src
        .columns
        .iter()
        .filter(|c| !used.contains(&c.name))
        .map(|c| c.name.clone())
        .collect();
    out.push('\n');
    out.push_str(&target_block(&dst.name, &src.name, &lines, &ignore));
}

/// One `[[target]]` block: `destination column = expression` lines, and the source columns it does not read.
pub fn target_block(table: &str, from: &str, columns: &[(String, String)], ignore: &[String]) -> String {
    let mut out = format!(
        "[[target]]\ntable = {}\nfrom = {}\n",
        toml_string(table),
        toml_string(from)
    );
    if !ignore.is_empty() {
        let names: Vec<String> = ignore.iter().map(|n| toml_string(n)).collect();
        let _ = writeln!(out, "ignore = [{}]", names.join(", "));
    }
    out.push_str("[target.columns]\n");
    for (name, expr) in columns {
        let _ = writeln!(out, "{} = {}", toml_key(name), toml_string(expr));
    }
    out
}

/// How the mapper fills one destination column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColumnSource {
    /// A source column, unchanged.
    Column(String),
    /// A one-argument function of a source column (`expr::check::ONE_ARGUMENT`).
    Apply { function: String, column: String },
    /// An expression written by hand; the planner checks it like any other.
    Expression(String),
}

/// The expression text for a column source, or why it cannot be written.
pub fn expression(s: &ColumnSource) -> Result<String, String> {
    let col = |c: &str| column_ref(c).ok_or_else(|| format!("the column name {c:?} cannot be written in a spec"));
    match s {
        ColumnSource::Column(c) => col(c),
        ColumnSource::Apply { function, column } => {
            if !crate::expr::check::ONE_ARGUMENT.contains(&function.as_str()) {
                return Err(format!("{function:?} is not a one-argument function"));
            }
            Ok(format!("{function}({})", col(column)?))
        }
        ColumnSource::Expression(e) if e.trim().is_empty() => Err("the expression is empty".into()),
        ColumnSource::Expression(e) => Ok(e.trim().to_string()),
    }
}

/// The body with the `[[target]]` block for `table` replaced by `block`, or with `block` appended if there is none.
/// A block runs from its `[[target]]` line to the next header that is not one of its own `[target.…]` tables.
pub fn replace_target(body: &str, table: &str, block: &str) -> String {
    let lines: Vec<&str> = body.split_inclusive('\n').collect();
    let header = |l: &str| {
        let h: String = l.chars().filter(|c| !c.is_whitespace()).collect();
        h.starts_with('[').then_some(h)
    };
    let mut i = 0;
    while i < lines.len() {
        if header(lines[i]).as_deref() != Some("[[target]]") {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < lines.len() && header(lines[j]).is_none_or(|h| h.starts_with("[target.")) {
            j += 1;
        }
        let named = lines[i..j].concat().parse::<toml::Table>().ok().and_then(|t| {
            t.get("target")?
                .as_array()?
                .first()?
                .get("table")?
                .as_str()
                .map(String::from)
        });
        if named.as_deref() == Some(table) {
            let mut out = lines[..i].concat();
            out.push_str(block);
            if j < lines.len() {
                out.push('\n');
            }
            out.push_str(&lines[j..].concat());
            return out;
        }
        i = j;
    }
    let mut out = body.trim_end().to_string();
    out.push_str("\n\n");
    out.push_str(block);
    out
}

pub fn draft(source: &Dataset, destination: &Dataset) -> Draft {
    let mut body = String::from("version = 1\n");
    let (mut matched, mut unmatched_destination, mut skipped_columns) = (Vec::new(), Vec::new(), Vec::new());
    for (name, dst) in &destination.tables {
        match source.tables.get(name) {
            Some(src) => {
                target(&mut body, dst, src, &mut skipped_columns);
                matched.push((name.clone(), name.clone()));
            }
            None => unmatched_destination.push(name.clone()),
        }
    }
    let unmatched_source = source
        .tables
        .keys()
        .filter(|n| !destination.tables.contains_key(*n))
        .cloned()
        .collect();
    Draft {
        body,
        matched,
        unmatched_destination,
        unmatched_source,
        skipped_columns,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = "version = 1\n\n[run]\nbatch_size = 10\n\n[[target]]\ntable = \"a\"\nfrom = \"a\"\n[target.columns]\nid = \"id\"\n\n# b's mapping\n[[target]]\ntable = 'b'\nfrom = \"b\"\n[ target.columns ]\nid = \"id\"\n\n[[invariant]]\nname = \"n\"\nsource = \"SELECT 1\"\ndestination = \"SELECT 1\"\n";

    #[test]
    fn expressions_quote_names_and_refuse_what_cannot_be_written() {
        let e = |s| expression(&s);
        assert_eq!(e(ColumnSource::Column("id".into())), Ok("id".into()));
        assert_eq!(e(ColumnSource::Column("the value".into())), Ok("`the value`".into()));
        assert_eq!(e(ColumnSource::Column("null".into())), Ok("`null`".into()));
        assert!(e(ColumnSource::Column("a`b".into())).is_err());
        let apply = |f: &str| {
            e(ColumnSource::Apply {
                function: f.into(),
                column: "e mail".into(),
            })
        };
        assert_eq!(apply("lower"), Ok("lower(`e mail`)".into()));
        assert!(apply("substr").unwrap_err().contains("not a one-argument"));
        assert!(e(ColumnSource::Expression("  ".into())).is_err());
        assert_eq!(e(ColumnSource::Expression(" id + 1 ".into())), Ok("id + 1".into()));
    }

    #[test]
    fn a_block_replaces_its_own_target_and_nothing_else() {
        let block = target_block(
            "b",
            "src b",
            &[("id".into(), "id".into()), ("total \"x\"".into(), "round(t, 2)".into())],
            &["notes".into()],
        );
        assert_eq!(
            block,
            "[[target]]\ntable = \"b\"\nfrom = \"src b\"\nignore = [\"notes\"]\n[target.columns]\nid = \"id\"\n\"total \\\"x\\\"\" = \"round(t, 2)\"\n"
        );
        let out = replace_target(BODY, "b", &block);
        let t: toml::Table = out.parse().unwrap_or_else(|e| panic!("{e}\n{out}"));
        let targets = t["target"].as_array().unwrap();
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0]["columns"]["id"].as_str(), Some("id"), "a is untouched");
        assert_eq!(targets[1]["from"].as_str(), Some("src b"));
        assert_eq!(targets[1]["ignore"][0].as_str(), Some("notes"));
        assert_eq!(t["invariant"].as_array().unwrap().len(), 1, "{out}");
        assert_eq!(t["run"]["batch_size"].as_integer(), Some(10));
        // The first block, and a target that does not exist yet (appended).
        let out = replace_target(BODY, "a", &target_block("a", "z", &[], &[]));
        assert!(
            out.parse::<toml::Table>().unwrap()["target"][0]["from"].as_str() == Some("z"),
            "{out}"
        );
        let out = replace_target(BODY, "c", &target_block("c", "c", &[], &[]));
        let t: toml::Table = out.parse().unwrap();
        assert_eq!(t["target"].as_array().unwrap().len(), 3);
        assert!(out.ends_with("[target.columns]\n"));
    }
}
