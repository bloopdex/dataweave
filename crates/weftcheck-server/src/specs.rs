//! A migration in the server is a mapping body (version, [run], [[target]], [[invariant]]) plus two connection
//! references. The full spec is the body followed by generated [source] and [destination] sections, parsed by
//! the same `spec::parse` the CLI uses; passwords are attached afterwards through `Endpoint.password`, so they
//! never appear in spec text, the ledger, or the plan.

use crate::crypto::Vault;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::Path;
use weftcheck_core::spec::{self, Secret, Spec};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConnectionFields {
    pub name: String,
    pub engine: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub schema: Option<String>,
    #[serde(default)]
    pub ledger_schema: Option<String>,
    #[serde(default)]
    pub tls: Option<String>,
}

pub const ENGINES: [&str; 4] = ["postgres", "mysql", "mariadb", "sqlite"];

impl ConnectionFields {
    /// Field checks done when a connection is saved; the spec parser checks the rest when it is used.
    pub fn validate(&self) -> Result<(), String> {
        let n = self.name.trim();
        if n.is_empty() || n.len() > 64 || n != self.name {
            return Err("name must be 1–64 characters without leading or trailing spaces".into());
        }
        if !ENGINES.contains(&self.engine.as_str()) {
            return Err(format!("engine must be one of {}", ENGINES.join(", ")));
        }
        if let Some(t) = &self.tls
            && !["disable", "require", "verify-full"].contains(&t.as_str())
        {
            return Err("tls must be disable, require or verify-full".into());
        }
        for (k, v) in [("schema", &self.schema), ("ledger_schema", &self.ledger_schema)] {
            if let Some(v) = v
                && (v.is_empty() || v.len() > 63)
            {
                return Err(format!("{k} must be 1–63 characters"));
            }
        }
        if self.engine == "sqlite" {
            if self.url.is_some() || self.tls.is_some() || self.schema.is_some() || self.ledger_schema.is_some() {
                return Err("a sqlite connection takes only a file name".into());
            }
            let p = self.path.as_deref().ok_or("a sqlite connection needs a file name")?;
            sqlite_file_name(p)?;
        } else {
            if self.path.is_some() {
                return Err(format!("{} connections use url, not path", self.engine));
            }
            let u = self.url.as_deref().ok_or("url is required")?;
            let (schemes, port): (&[&str], u16) = match self.engine.as_str() {
                "postgres" => (&["postgres://", "postgresql://"], 5432),
                _ => (&["mysql://", "mariadb://"], 3306),
            };
            spec::parse_server_url(u, schemes, port)?;
        }
        Ok(())
    }

    /// The TOML section for one side. Values are written by the TOML serializer, so no value can inject keys.
    fn section(&self, side: &str) -> String {
        let mut t = toml::Table::new();
        t.insert("engine".into(), self.engine.clone().into());
        for (k, v) in [
            ("url", &self.url),
            ("path", &self.path),
            ("schema", &self.schema),
            ("ledger_schema", &self.ledger_schema),
            ("tls", &self.tls),
        ] {
            if let Some(v) = v {
                t.insert(k.into(), v.clone().into());
            }
        }
        let mut outer = toml::Table::new();
        outer.insert(side.into(), toml::Value::Table(t));
        toml::to_string(&outer).expect("a table of strings serializes")
    }
}

/// SQLite databases live in `<data>/sqlite/`; a connection names a file there, never an arbitrary path.
pub fn sqlite_file_name(p: &str) -> Result<(), String> {
    let ok_chars =
        !p.is_empty() && p.len() <= 128 && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    let ok_ext = [".db", ".sqlite", ".sqlite3"].iter().any(|e| p.ends_with(e));
    if !ok_chars || !ok_ext || p.starts_with('.') {
        return Err("a sqlite file name is letters, digits, '.', '_' or '-', ending in .db, .sqlite or .sqlite3 (the file is in the server's data/sqlite directory)".into());
    }
    Ok(())
}

/// Top-level keys a body may contain; [source] and [destination] come from the connections.
const BODY_KEYS: [&str; 4] = ["version", "run", "target", "invariant"];

pub fn check_body(body: &str) -> Result<(), String> {
    if body.len() > 256 * 1024 {
        return Err("the mapping is larger than 256 KiB".into());
    }
    // Syntax errors are left to spec::parse, which locates them.
    if let Ok(t) = body.parse::<toml::Table>() {
        for k in t.keys() {
            if !BODY_KEYS.contains(&k.as_str()) {
                return Err(format!(
                    "the mapping may contain only {}; [{k}] is not allowed (the source and destination come from the migration's connections)",
                    BODY_KEYS.join(", ")
                ));
            }
        }
    }
    Ok(())
}

/// The spec text: the body first, so diagnostic line numbers point into the body.
pub fn compose(body: &str, src: &ConnectionFields, dst: &ConnectionFields) -> String {
    let mut s = body.trim_end().to_string();
    s.push_str("\n\n# Generated from the migration's connections.\n");
    s.push_str(&src.section("source"));
    s.push('\n');
    s.push_str(&dst.section("destination"));
    s
}

pub struct StoredConnection {
    pub id: i64,
    pub fields: ConnectionFields,
    pub secret: Option<Vec<u8>>,
}

pub fn load_connection(c: &Connection, id: i64) -> rusqlite::Result<Option<StoredConnection>> {
    c.query_row(
        "SELECT id, name, engine, url, path, schema_name, ledger_schema, tls, secret FROM connections WHERE id = ?1",
        [id],
        |r| {
            Ok(StoredConnection {
                id: r.get(0)?,
                fields: ConnectionFields {
                    name: r.get(1)?,
                    engine: r.get(2)?,
                    url: r.get(3)?,
                    path: r.get(4)?,
                    schema: r.get(5)?,
                    ledger_schema: r.get(6)?,
                    tls: r.get(7)?,
                },
                secret: r.get(8)?,
            })
        },
    )
    .optional()
}

pub fn secret_aad(connection_id: i64) -> String {
    format!("weftcheck.connection/{connection_id}")
}

/// A spec ready to open: parsed from the composed text, with decrypted passwords attached.
pub fn build(
    vault: &Vault,
    data_dir: &Path,
    body: &str,
    src: &StoredConnection,
    dst: &StoredConnection,
) -> Result<Spec, BuildError> {
    check_body(body).map_err(BuildError::Body)?;
    // Only a body that is valid TOML on its own is composed: an unterminated string in it could swallow the
    // connection sections appended after it, and the body's own endpoint keys would take their place.
    if body.parse::<toml::Table>().is_err() {
        return Err(match spec::parse(body, None) {
            Err(e) => BuildError::Spec(e),
            Ok(_) => BuildError::Body("the mapping is not valid TOML".into()),
        });
    }
    let text = compose(body, &src.fields, &dst.fields);
    let mut s = spec::parse(&text, Some(&data_dir.join("sqlite"))).map_err(BuildError::Spec)?;
    for (ep, c) in [(&mut s.source, src), (&mut s.destination, dst)] {
        if let Some(sealed) = &c.secret {
            let pw = vault
                .open_sealed(sealed, &secret_aad(c.id))
                .map_err(BuildError::Secret)?;
            ep.password = Some(Secret::new(pw));
        }
    }
    Ok(s)
}

/// One connection opened on its own (test, schema browsing), parsed with the spec rules.
pub fn endpoint(vault: &Vault, data_dir: &Path, c: &StoredConnection) -> Result<spec::Endpoint, BuildError> {
    let mut ep = spec::parse_endpoint(&c.fields.section("endpoint"), Some(&data_dir.join("sqlite")))
        .map_err(BuildError::Spec)?;
    if let Some(sealed) = &c.secret {
        ep.password = Some(Secret::new(
            vault
                .open_sealed(sealed, &secret_aad(c.id))
                .map_err(BuildError::Secret)?,
        ));
    }
    Ok(ep)
}

pub enum BuildError {
    Body(String),
    Spec(weftcheck_core::Error),
    Secret(String),
}

/// Loads a migration's body and both connections.
pub fn load_migration(
    c: &Connection,
    id: i64,
) -> rusqlite::Result<Option<(String, String, StoredConnection, StoredConnection)>> {
    let Some((name, body, s, d)) = c
        .query_row(
            "SELECT name, body, source_id, destination_id FROM migrations WHERE id = ?1",
            params![id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(None);
    };
    let (Some(s), Some(d)) = (load_connection(c, s)?, load_connection(c, d)?) else {
        return Ok(None);
    };
    Ok(Some((name, body, s, d)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pg(name: &str) -> ConnectionFields {
        ConnectionFields {
            name: name.into(),
            engine: "postgres".into(),
            url: Some("postgres://u@h/db".into()),
            path: None,
            schema: Some("public".into()),
            ledger_schema: None,
            tls: Some("disable".into()),
        }
    }

    #[test]
    fn validation() {
        assert!(pg("a").validate().is_ok());
        let mut c = pg("a");
        c.url = Some("postgres://u:pw@h/db".into());
        assert!(c.validate().unwrap_err().contains("password"));
        let s = ConnectionFields {
            name: "s".into(),
            engine: "sqlite".into(),
            path: Some("../etc/passwd.db".into()),
            url: None,
            schema: None,
            ledger_schema: None,
            tls: None,
        };
        assert!(s.validate().is_err());
        for bad in ["a/b.db", "a\\b.db", ".hidden.db", "x.txt", "C:x.db"] {
            assert!(sqlite_file_name(bad).is_err(), "{bad}");
        }
        assert!(sqlite_file_name("shop_v2.sqlite").is_ok());
    }

    #[test]
    fn bodies_cannot_name_endpoints_and_values_cannot_inject() {
        assert!(check_body("version = 1\n[source]\nengine = \"sqlite\"\n").is_err());
        assert!(check_body("version = 1\n[[target]]\ntable = \"t\"\nfrom = \"t\"\n").is_ok());
        let mut c = pg("x");
        c.schema = Some("public\"\npassword_env = \"HOME".into());
        let text = compose("version = 1", &c, &pg("y"));
        let t: toml::Table = text.parse().unwrap();
        assert_eq!(t["source"]["schema"].as_str(), c.schema.as_deref());
        assert!(t["source"].get("password_env").is_none());
    }

    const TARGET: &str = "version = 1\n[[target]]\ntable = \"t\"\nfrom = \"t\"\n[target.columns]\nid = \"id\"\n";

    fn stored(id: i64, fields: ConnectionFields) -> StoredConnection {
        StoredConnection {
            id,
            fields,
            secret: None,
        }
    }

    /// docs/security/2.0-body-composition.md: a saved field holding `'''` closed a string the body left open, so the
    /// saved keys after it joined a `[source]` table the body wrote, with its own `password_env`. The server then
    /// sent that environment variable's value as the password to the saved host. PATH stands in for a secret.
    #[test]
    fn a_body_that_is_not_toml_on_its_own_cannot_add_endpoint_keys() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::open(dir.path()).unwrap();
        let mut f = pg("src");
        f.ledger_schema = Some("l'''#".into());
        assert!(f.validate().is_ok());
        let (src, dst) = (stored(1, f), stored(2, pg("dest")));
        let body = format!("{TARGET}[source]\nengine = \"postgres\"\npassword_env = \"PATH\"\nledger_schema = '''");
        match build(&vault, dir.path(), &body, &src, &dst) {
            Err(BuildError::Spec(e)) => {
                assert_eq!(e.diagnostics[0].code, "E001", "{e}");
                // The refusal names the body's problem, never the variable's value.
                let path = std::env::var("PATH").expect("PATH is set");
                assert!(!format!("{e} {e:?}").contains(&path));
            }
            Err(BuildError::Body(m) | BuildError::Secret(m)) => panic!("{m}"),
            Ok(_) => panic!("built: the body's password_env reached the source endpoint"),
        }
        // The same saved connection with a valid body still builds, with its field kept as data.
        let Ok(s) = build(&vault, dir.path(), TARGET, &src, &dst) else {
            panic!("a valid body builds")
        };
        assert_eq!(s.source.ledger_schema, "l'''#");
        assert!(s.source.password_env.is_none());
    }

    /// A bounded search: every free-text field a connection accepts, on either side and with each TLS mode, holding
    /// sequences of TOML delimiters, against bodies that end inside an unterminated string (in an invariant, or in an
    /// endpoint table of their own). No body may build a spec whose endpoints differ from the saved connections.
    #[test]
    fn no_saved_field_lets_a_body_change_an_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::open(dir.path()).unwrap();
        let toks = ["'''", "''''", "#", "\n", "\"", "\\", "x", "["];
        let mut vals = vec![String::new()];
        for _ in 0..2 {
            let next: Vec<String> = vals.iter().flat_map(|v| toks.map(|t| format!("{v}{t}"))).collect();
            vals.extend(next);
        }
        let mut bodies = Vec::new();
        for head in [
            "[source]\nengine = \"sqlite\"\npath = \"state.db\"\n",
            "[destination]\nengine = \"sqlite\"\npath = \"state.db\"\n",
        ] {
            bodies.push(format!(
                "{head}[[invariant]]\nname = \"n\"\nexpect = \"1\"\ndestination = "
            ));
        }
        for table in ["source", "destination"] {
            for key in ["schema", "ledger_schema", "password_env", "ca_file"] {
                for extra in [&[][..], &["engine"], &["engine", "password_env"]] {
                    if extra.contains(&key) {
                        continue;
                    }
                    let fixed: String = extra
                        .iter()
                        .map(|k| format!("{k} = \"{}\"\n", if *k == "engine" { "postgres" } else { "PATH" }))
                        .collect();
                    bodies.push(format!("[{table}]\n{fixed}{key} = "));
                }
            }
        }
        let key = |e: &spec::Endpoint| format!("{:?}{:?}{:?}{:?}", e.engine, e.location, e.password_env, e.ca_file);
        let mut built = Vec::new();
        for side in ["source", "destination"] {
            for field in ["schema", "ledger_schema", "user", "db", "host"] {
                for v in &vals {
                    for tls in [None, Some("disable"), Some("verify-full")] {
                        let mut f = pg("x");
                        f.tls = tls.map(String::from);
                        match field {
                            "schema" => f.schema = Some(format!("s{v}")),
                            "ledger_schema" => f.ledger_schema = Some(format!("l{v}")),
                            "user" => f.url = Some(format!("postgres://u{v}@h/db")),
                            "db" => f.url = Some(format!("postgres://u@h/d{v}")),
                            _ => f.url = Some(format!("postgres://u@h{v}/db")),
                        }
                        if f.validate().is_err() {
                            continue;
                        }
                        let (src, dst) = if side == "source" {
                            (stored(1, f), stored(2, pg("d")))
                        } else {
                            (stored(1, pg("s")), stored(2, f))
                        };
                        let saved = build(&vault, dir.path(), TARGET, &src, &dst).ok();
                        for b in &bodies {
                            for open in ["'''", "\"\"\"", "'''\n", "\"\"\"\n"] {
                                if let Ok(s) = build(&vault, dir.path(), &format!("{TARGET}{b}{open}"), &src, &dst)
                                    && saved.as_ref().is_none_or(|p| {
                                        key(&p.source) != key(&s.source) || key(&p.destination) != key(&s.destination)
                                    })
                                {
                                    built
                                        .push(format!("{side}.{field} = {v:?} (tls {tls:?}), body ends {b:?}{open:?}"));
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(
            built.is_empty(),
            "{} bodies changed an endpoint, e.g. {:?}",
            built.len(),
            &built[..built.len().min(3)]
        );
    }
}
