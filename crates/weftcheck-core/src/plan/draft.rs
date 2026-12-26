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
    let _ = writeln!(
        out,
        "\n[[target]]\ntable = {}\nfrom = {}",
        toml_string(&dst.name),
        toml_string(&src.name)
    );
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
                lines.push(format!("{} = {}", toml_key(&c.name), toml_string(&r)));
            }
            None => skipped.push(format!("{}.{from}", src.name)),
        }
    }
    let ignore: Vec<String> = src
        .columns
        .iter()
        .filter(|c| !used.contains(&c.name))
        .map(|c| toml_string(&c.name))
        .collect();
    if !ignore.is_empty() {
        let _ = writeln!(out, "ignore = [{}]", ignore.join(", "));
    }
    let _ = writeln!(out, "[target.columns]");
    for l in lines {
        let _ = writeln!(out, "{l}");
    }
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
