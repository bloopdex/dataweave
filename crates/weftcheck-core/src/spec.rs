//! Specification files (docs/spec-language.md §1–2): strict TOML, located diagnostics, every error reported.

use crate::engines::{Addressing, Ledger};
use crate::error::{Diagnostic, Error, Result};
use crate::model::Engine;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use toml::Spanned;

/// Specs larger than this are refused before parsing (hostile-input bound).
pub const MAX_SPEC_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located<T> {
    pub value: T,
    /// Byte offset of the first character of the value (inside the quotes for strings).
    pub offset: usize,
    /// Whether `value` is byte-for-byte the text at `offset` (no escapes), so offsets inside it are exact.
    pub verbatim: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsMode {
    Disable,
    /// Encrypt without verifying the server certificate.
    Require,
    VerifyFull,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerUrl {
    pub user: String,
    pub host: String,
    pub port: u16,
    pub database: String,
}

/// The 1.x name, kept for callers.
pub type PgUrl = ServerUrl;

impl ServerUrl {
    pub fn is_loopback(&self) -> bool {
        matches!(self.host.as_str(), "127.0.0.1" | "::1" | "localhost")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// A database server, addressed by URL (`Addressing::Server`).
    Server(ServerUrl),
    /// A database file (`Addressing::File`).
    File(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub engine: Engine,
    pub location: Location,
    pub password_env: Option<String>,
    /// A password supplied by the caller (the server's encrypted credential store), used instead of
    /// `password_env`. Never part of the spec text, never printed.
    pub password: Option<Secret>,
    pub schema: String,
    pub ledger_schema: String,
    pub tls: TlsMode,
    /// PEM file of CA certificates trusted for `verify-full`, in addition to the system store.
    pub ca_file: Option<PathBuf>,
    /// Key-value engines: table name → key prefix. A keyspace is the keys starting with its prefix (ADR-012).
    pub keyspaces: BTreeMap<String, String>,
}

impl Endpoint {
    /// A description safe to print and store: never contains a password.
    pub fn describe(&self) -> String {
        match (&self.location, self.engine.descriptor().addressing) {
            (
                Location::Server(u),
                Addressing::Server {
                    schema_is_database: true,
                    ..
                },
            ) => {
                format!("{}://{}@{}:{}/{}", self.engine, u.user, u.host, u.port, self.schema)
            }
            (Location::Server(u), _) => format!(
                "{}://{}@{}:{}/{} (schema {})",
                self.engine, u.user, u.host, u.port, u.database, self.schema
            ),
            (Location::File(p), _) => format!("{}:{}", self.engine, p.display()),
        }
    }

    /// The password to connect with: the supplied one, else the value of `password_env`, else none.
    pub fn resolve_password(&self) -> Result<Option<String>> {
        if let Some(p) = &self.password {
            return Ok(Some(p.expose().to_string()));
        }
        match &self.password_env {
            Some(var) => std::env::var(var)
                .map(Some)
                .map_err(|_| Error::precondition(format!("environment variable {var} is not set"))),
            None => Ok(None),
        }
    }
}

/// A secret string whose `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Self {
        Secret(s.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowErrorPolicy {
    Fail,
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOptions {
    pub batch_size: usize,
    pub on_row_error: RowErrorPolicy,
    pub max_rejected_rows: u64,
    pub allow_nonempty_destination: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSpec {
    pub table: Located<String>,
    pub from: Located<String>,
    pub source_key: Option<Vec<Located<String>>>,
    pub filter: Option<Located<String>>,
    pub ignore: Vec<Located<String>>,
    pub drop_relationships: Vec<Located<String>>,
    /// Destination column → expression, in file order of keys (sorted by name for determinism).
    pub columns: Vec<(String, Located<String>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invariant {
    pub name: String,
    pub source: Option<String>,
    pub destination: String,
    pub expect: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub version: u32,
    pub source: Endpoint,
    pub destination: Endpoint,
    pub run: RunOptions,
    pub targets: Vec<TargetSpec>,
    pub invariants: Vec<Invariant>,
    /// The file's text, kept for diagnostics and stored in the ledger (it contains no secrets).
    pub text: String,
    /// BLAKE3 of the text: the identity of the spec for resume decisions.
    pub hash: String,
}

impl Spec {
    /// 1-based line and column of a byte offset in the spec text.
    pub fn line_col(&self, offset: usize) -> (usize, usize) {
        line_col(&self.text, offset)
    }

    /// Location of a character inside a located string.
    pub fn locate(&self, l: &Located<String>, inner: usize) -> (usize, usize) {
        let off = if l.verbatim {
            l.offset + inner.min(l.value.len())
        } else {
            l.offset
        };
        self.line_col(off)
    }

    pub fn target(&self, name: &str) -> Option<&TargetSpec> {
        self.targets.iter().find(|t| t.table.value == name)
    }
}

pub fn line_col(text: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().map(|l| l.chars().count()).unwrap_or(0) + 1;
    (line, col)
}

// ---- raw TOML shape ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSpec {
    version: Spanned<i64>,
    source: Spanned<RawEndpoint>,
    destination: Spanned<RawEndpoint>,
    #[serde(default)]
    run: Option<Spanned<RawRun>>,
    #[serde(default)]
    target: Vec<Spanned<RawTarget>>,
    #[serde(default)]
    invariant: Vec<Spanned<RawInvariant>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEndpoint {
    engine: Spanned<String>,
    url: Option<Spanned<String>>,
    path: Option<Spanned<String>>,
    password_env: Option<Spanned<String>>,
    schema: Option<Spanned<String>>,
    ledger_schema: Option<Spanned<String>>,
    tls: Option<Spanned<String>>,
    ca_file: Option<Spanned<String>>,
    keyspaces: Option<Spanned<BTreeMap<String, Spanned<String>>>>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawRun {
    batch_size: Option<Spanned<i64>>,
    on_row_error: Option<Spanned<String>>,
    max_rejected_rows: Option<Spanned<i64>>,
    allow_nonempty_destination: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTarget {
    table: Spanned<String>,
    from: Spanned<String>,
    source_key: Option<Vec<Spanned<String>>>,
    filter: Option<Spanned<String>>,
    #[serde(default)]
    ignore: Vec<Spanned<String>>,
    #[serde(default)]
    drop_relationships: Vec<Spanned<String>>,
    #[serde(default)]
    columns: BTreeMap<String, Spanned<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawInvariant {
    name: Spanned<String>,
    source: Option<String>,
    destination: String,
    expect: Option<String>,
}

struct Ctx<'a> {
    text: &'a str,
    diags: Vec<Diagnostic>,
}

impl Ctx<'_> {
    fn err(&mut self, code: &'static str, at: usize, msg: impl Into<String>, hint: Option<&str>) {
        let mut d = Diagnostic::error(code, msg).at(Some(line_col(self.text, at)));
        if let Some(h) = hint {
            d = d.hint(h);
        }
        self.diags.push(d);
    }

    fn located(&self, s: &Spanned<String>) -> Located<String> {
        let span = s.span();
        let raw = self.text.get(span.clone()).unwrap_or("");
        // Strings are quoted in TOML: skip the opening quote; verbatim when the inner text equals the value.
        let (offset, inner) = match raw.chars().next() {
            Some(q @ ('"' | '\''))
                if raw.len() >= 2 && raw.ends_with(q) && !raw.starts_with("\"\"\"") && !raw.starts_with("'''") =>
            {
                (span.start + 1, &raw[1..raw.len() - 1])
            }
            _ => (span.start, raw),
        };
        Located {
            value: s.get_ref().clone(),
            offset,
            verbatim: inner == s.get_ref(),
        }
    }
}

/// Reads and parses a spec file. Relative SQLite paths are resolved against the spec's directory.
pub fn load(path: &Path) -> Result<Spec> {
    let meta = std::fs::metadata(path)
        .map_err(|e| Error::precondition(format!("cannot read spec {}: {e}", path.display())))?;
    if meta.len() as usize > MAX_SPEC_BYTES {
        return Err(Error::precondition(format!(
            "spec {} is larger than {MAX_SPEC_BYTES} bytes",
            path.display()
        )));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| Error::precondition(format!("cannot read spec {}: {e}", path.display())))?;
    parse(&text, path.parent())
}

/// Parses spec text. `base` resolves relative SQLite paths.
pub fn parse(text: &str, base: Option<&Path>) -> Result<Spec> {
    if text.len() > MAX_SPEC_BYTES {
        return Err(Error::precondition(format!(
            "spec is larger than {MAX_SPEC_BYTES} bytes"
        )));
    }
    let raw: RawSpec = match toml::from_str(text) {
        Ok(r) => r,
        Err(e) => {
            let loc = e.span().map(|s| line_col(text, s.start));
            return Err(Error::spec(vec![
                Diagnostic::error("E001", e.message().to_string()).at(loc),
            ]));
        }
    };
    let mut cx = Ctx {
        text,
        diags: Vec::new(),
    };

    if *raw.version.get_ref() != 1 {
        cx.err(
            "E002",
            raw.version.span().start,
            format!("unsupported spec version {}", raw.version.get_ref()),
            Some("this Weftcheck reads version = 1"),
        );
    }
    let source = endpoint(&mut cx, &raw.source, "source", base);
    let destination = endpoint(&mut cx, &raw.destination, "destination", base);
    if let (Some(s), Some(d)) = (&source, &destination)
        && let Err(why) = crate::compat::check(s.engine, d.engine)
    {
        cx.err(
            "E003",
            raw.source.span().start,
            format!("{} → {} is not a supported migration path: {why}", s.engine, d.engine),
            Some("see `weftcheck connectors` for the tested compatibility matrix"),
        );
    }

    let rr = raw.run.as_ref().map(|r| r.get_ref());
    let mut run = RunOptions {
        batch_size: 5000,
        on_row_error: RowErrorPolicy::Fail,
        max_rejected_rows: 100,
        allow_nonempty_destination: false,
    };
    if let Some(r) = rr {
        if let Some(b) = &r.batch_size {
            if (1..=100_000).contains(b.get_ref()) {
                run.batch_size = *b.get_ref() as usize;
            } else {
                cx.err("E004", b.span().start, "batch_size must be between 1 and 100000", None);
            }
        }
        if let Some(p) = &r.on_row_error {
            match p.get_ref().as_str() {
                "fail" => run.on_row_error = RowErrorPolicy::Fail,
                "reject" => run.on_row_error = RowErrorPolicy::Reject,
                other => cx.err(
                    "E005",
                    p.span().start,
                    format!("on_row_error must be \"fail\" or \"reject\", not {other:?}"),
                    None,
                ),
            }
        }
        if let Some(m) = &r.max_rejected_rows {
            if *m.get_ref() >= 0 {
                run.max_rejected_rows = *m.get_ref() as u64;
            } else {
                cx.err("E004", m.span().start, "max_rejected_rows must not be negative", None);
            }
        }
        if let Some(a) = r.allow_nonempty_destination {
            run.allow_nonempty_destination = a;
        }
    }

    let mut targets = Vec::new();
    for t in &raw.target {
        let rt = t.get_ref();
        let columns: Vec<(String, Located<String>)> =
            rt.columns.iter().map(|(k, v)| (k.clone(), cx.located(v))).collect();
        if columns.is_empty() {
            cx.err(
                "E006",
                t.span().start,
                format!("target {:?} maps no columns", rt.table.get_ref()),
                Some("add a [target.columns] table"),
            );
        }
        targets.push(TargetSpec {
            table: cx.located(&rt.table),
            from: cx.located(&rt.from),
            source_key: rt
                .source_key
                .as_ref()
                .map(|v| v.iter().map(|s| cx.located(s)).collect()),
            filter: rt.filter.as_ref().map(|f| cx.located(f)),
            ignore: rt.ignore.iter().map(|s| cx.located(s)).collect(),
            drop_relationships: rt.drop_relationships.iter().map(|s| cx.located(s)).collect(),
            columns,
        });
    }
    if targets.is_empty() {
        cx.err("E006", 0, "the spec has no [[target]]", None);
    }
    let mut seen = std::collections::BTreeSet::new();
    for t in &targets {
        if !seen.insert(t.table.value.clone()) {
            cx.err(
                "E007",
                t.table.offset,
                format!("destination table {:?} is targeted twice", t.table.value),
                Some("one [[target]] per destination table"),
            );
        }
    }

    let invariants = raw
        .invariant
        .iter()
        .map(|i| {
            let r = i.get_ref();
            if r.source.is_none() && r.expect.is_none() {
                cx.err(
                    "E008",
                    i.span().start,
                    format!("invariant {:?} needs `source` or `expect`", r.name.get_ref()),
                    None,
                );
            }
            let sides = [
                (r.source.is_some(), source.as_ref()),
                (true, destination.as_ref()),
            ];
            for (used, ep) in sides {
                if let Some(ep) = ep
                    && used
                    && !ep.engine.descriptor().capabilities.invariant_queries
                {
                    cx.err(
                        "E009",
                        i.span().start,
                        format!("invariant {:?}: {} cannot run invariant queries", r.name.get_ref(), ep.engine),
                        Some("compare aggregates another way, or remove the invariant: verification still compares every row"),
                    );
                }
            }
            Invariant {
                name: r.name.get_ref().clone(),
                source: r.source.clone(),
                destination: r.destination.clone(),
                expect: r.expect.clone(),
            }
        })
        .collect();

    if !cx.diags.is_empty() {
        return Err(Error::spec(cx.diags));
    }
    Ok(Spec {
        version: 1,
        source: source.expect("checked"),
        destination: destination.expect("checked"),
        run,
        targets,
        invariants,
        text: text.to_string(),
        hash: blake3::hash(text.as_bytes()).to_hex().to_string(),
    })
}

/// Parses a document holding one `[endpoint]` table, with the same rules as a spec's `[source]`/`[destination]`
/// (used by the server to open a single connection).
pub fn parse_endpoint(text: &str, base: Option<&Path>) -> Result<Endpoint> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct One {
        endpoint: Spanned<RawEndpoint>,
    }
    let raw: One = toml::from_str(text).map_err(|e| {
        let loc = e.span().map(|s| line_col(text, s.start));
        Error::spec(vec![Diagnostic::error("E001", e.message().to_string()).at(loc)])
    })?;
    let mut cx = Ctx {
        text,
        diags: Vec::new(),
    };
    let ep = endpoint(&mut cx, &raw.endpoint, "endpoint", base);
    match ep {
        Some(ep) if cx.diags.is_empty() => Ok(ep),
        _ => Err(Error::spec(cx.diags)),
    }
}

fn endpoint(cx: &mut Ctx, e: &Spanned<RawEndpoint>, side: &str, base: Option<&Path>) -> Option<Endpoint> {
    let r = e.get_ref();
    let Some(engine) = Engine::from_name(r.engine.get_ref()) else {
        cx.err(
            "E010",
            r.engine.span().start,
            crate::engines::refusal(r.engine.get_ref()),
            None,
        );
        return None;
    };
    let name = engine.descriptor().name;
    let mut schema = r.schema.as_ref().map(|s| s.get_ref().clone());
    let ledger_schema = r
        .ledger_schema
        .as_ref()
        .map(|s| s.get_ref().clone())
        .unwrap_or_else(|| "weftcheck".into());
    if let Some(p) = &r.password_env {
        let ok = !p.get_ref().is_empty() && p.get_ref().bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if !ok {
            cx.err(
                "E011",
                p.span().start,
                "password_env must be an environment variable name",
                None,
            );
        }
    }
    let location = match engine.descriptor().addressing {
        Addressing::Server {
            schemes,
            default_port,
            schema_is_database,
            default_schema,
            ledger,
        } => {
            if let Some(p) = &r.path {
                cx.err(
                    "E012",
                    p.span().start,
                    format!("{side}: `path` is for file databases; {name} uses `url`"),
                    None,
                );
            }
            if let (Ledger::DestinationSchema, Some(l)) = (ledger, &r.ledger_schema) {
                cx.err(
                    "E012",
                    l.span().start,
                    format!("{side}: {name} keeps the ledger in the destination schema (tables weftcheck_*)"),
                    Some("remove ledger_schema: on a server with many databases a shared ledger would mix runs"),
                );
            }
            let Some(u) = &r.url else {
                cx.err("E012", e.span().start, format!("{side}: {name} needs `url`"), None);
                return None;
            };
            match parse_server_url(u.get_ref(), schemes, default_port) {
                Ok(url) => {
                    if schema.is_none() {
                        schema = Some(if schema_is_database {
                            url.database.clone()
                        } else {
                            default_schema.to_string()
                        });
                    }
                    Location::Server(url)
                }
                Err(msg) => {
                    let hint = msg
                        .contains("password")
                        .then_some("put the password in an environment variable and name it with password_env");
                    cx.err("E013", u.span().start, format!("{side}: {msg}"), hint);
                    return None;
                }
            }
        }
        Addressing::File => {
            if r.url.is_some()
                || r.tls.is_some()
                || r.ca_file.is_some()
                || r.schema.is_some()
                || r.ledger_schema.is_some()
                || r.password_env.is_some()
            {
                cx.err(
                    "E012",
                    e.span().start,
                    format!("{side}: {name} takes only `engine` and `path`"),
                    None,
                );
            }
            let Some(p) = &r.path else {
                cx.err("E012", e.span().start, format!("{side}: {name} needs `path`"), None);
                return None;
            };
            let pb = PathBuf::from(p.get_ref());
            schema = Some("main".into());
            Location::File(if pb.is_relative() {
                base.map(|b| b.join(&pb)).unwrap_or(pb)
            } else {
                pb
            })
        }
    };
    let schema = schema.unwrap_or_default();
    let keyspaces = keyspaces(cx, r, engine, side);
    if let (true, Location::Server(u)) = (engine.is_redis_family(), &location) {
        let scheme = match engine.descriptor().addressing {
            Addressing::Server { schemes, .. } => schemes[0],
            Addressing::File => "",
        };
        if let Some(s) = &r.schema {
            cx.err(
                "E012",
                s.span().start,
                format!("{side}: {name} has no schemas; the database number is the URL's"),
                None,
            );
        }
        if u.database.parse::<u16>().is_err() {
            let at = r.url.as_ref().map_or(e.span().start, |u| u.span().start);
            cx.err(
                "E013",
                at,
                format!(
                    "{side}: a {name} url names a database number, such as {}user@host:6379/0",
                    scheme
                ),
                None,
            );
        }
    }
    let tls = match (&r.tls, &location) {
        (Some(t), _) => match t.get_ref().as_str() {
            "disable" => TlsMode::Disable,
            "require" => TlsMode::Require,
            "verify-full" => TlsMode::VerifyFull,
            other => {
                cx.err(
                    "E014",
                    t.span().start,
                    format!("tls must be disable, require or verify-full, not {other:?}"),
                    None,
                );
                TlsMode::VerifyFull
            }
        },
        (None, Location::Server(u)) if u.is_loopback() => TlsMode::Disable,
        (None, Location::Server(_)) => TlsMode::VerifyFull,
        (None, Location::File(_)) => TlsMode::Disable,
    };
    let ca_file = r.ca_file.as_ref().map(|c| {
        if tls != TlsMode::VerifyFull {
            cx.err(
                "E014",
                c.span().start,
                "ca_file is used only with tls = \"verify-full\"",
                None,
            );
        }
        let pb = PathBuf::from(c.get_ref());
        if pb.is_relative() {
            base.map(|b| b.join(&pb)).unwrap_or(pb)
        } else {
            pb
        }
    });
    Some(Endpoint {
        engine,
        location,
        password_env: r.password_env.as_ref().map(|p| p.get_ref().clone()),
        password: None,
        schema,
        ledger_schema,
        tls,
        ca_file,
        keyspaces,
    })
}

/// The prefix of the ledger keys a key-value destination writes; no keyspace may include them.
pub const LEDGER_KEY_PREFIX: &str = "weftcheck:";

/// Checks `keyspaces`: required for key-value engines and refused elsewhere. Prefixes must not overlap (a key would
/// belong to two tables) nor reach into the ledger's keys.
fn keyspaces(cx: &mut Ctx, r: &RawEndpoint, engine: Engine, side: &str) -> BTreeMap<String, String> {
    let name = engine.descriptor().name;
    let Some(k) = &r.keyspaces else {
        if engine.is_redis_family() {
            cx.err(
                "E015",
                r.engine.span().start,
                format!("{side}: {name} needs `keyspaces`: a table name for each key prefix to migrate"),
                Some("for example keyspaces = { sessions = \"session:\" }; only keys with these prefixes are read or written"),
            );
        }
        return BTreeMap::new();
    };
    if !engine.is_redis_family() {
        cx.err(
            "E012",
            k.span().start,
            format!("{side}: `keyspaces` is for key-value engines (redis, valkey), not {name}"),
            None,
        );
        return BTreeMap::new();
    }
    if k.get_ref().is_empty() {
        cx.err(
            "E015",
            k.span().start,
            format!("{side}: `keyspaces` names no keyspace"),
            None,
        );
    }
    let entries: Vec<(&String, &Spanned<String>)> = k.get_ref().iter().collect();
    for (i, (table, prefix)) in entries.iter().enumerate() {
        let at = prefix.span().start;
        if table.is_empty() || table.len() > 63 {
            cx.err("E015", at, format!("{side}: keyspace names are 1–63 characters"), None);
        }
        if prefix.get_ref().starts_with(LEDGER_KEY_PREFIX) {
            cx.err(
                "E015",
                at,
                format!("{side}: keyspace {table:?}: keys starting with {LEDGER_KEY_PREFIX} are the ledger's"),
                None,
            );
        }
        for (other, op) in &entries[..i] {
            let (a, b) = (op.get_ref(), prefix.get_ref());
            if a.starts_with(b.as_str()) || b.starts_with(a.as_str()) {
                cx.err(
                    "E015",
                    at,
                    format!("{side}: keyspaces {other:?} and {table:?} overlap: a key could belong to both"),
                    Some("use prefixes where neither is the start of the other, such as \"user:\" and \"session:\""),
                );
            }
        }
    }
    entries
        .into_iter()
        .map(|(t, p)| (t.clone(), p.get_ref().clone()))
        .collect()
}

/// `postgres://user@host[:port]/database`. Passwords and query parameters are refused.
pub fn parse_pg_url(s: &str) -> std::result::Result<ServerUrl, String> {
    parse_server_url(s, &["postgres://", "postgresql://"], 5432)
}

/// `<scheme>user@host[:port]/database` for one of `schemes`. Passwords and query parameters are refused.
pub fn parse_server_url(s: &str, schemes: &[&str], default_port: u16) -> std::result::Result<ServerUrl, String> {
    let scheme = schemes[0];
    let rest = schemes
        .iter()
        .find_map(|p| s.strip_prefix(p))
        .ok_or_else(|| format!("url must start with {scheme}"))?;
    if rest.contains('?') || rest.contains('#') {
        return Err("url query parameters are not supported; use the spec keys (tls, schema)".into());
    }
    let (auth, hostpath) = rest
        .rsplit_once('@')
        .ok_or_else(|| format!("url must name a user: {scheme}user@host/db"))?;
    if auth.contains(':') {
        return Err("url contains a password".into());
    }
    if auth.is_empty() {
        return Err("url must name a user".into());
    }
    let (hostport, db) = hostpath
        .split_once('/')
        .ok_or_else(|| format!("url must name a database: {scheme}user@host/db"))?;
    if db.is_empty() || db.contains('/') {
        return Err("url must name exactly one database".into());
    }
    let (host, port) = if let Some(h) = hostport.strip_prefix('[') {
        let (h, rest) = h.split_once(']').ok_or("unterminated IPv6 host")?;
        (h.to_string(), rest.strip_prefix(':'))
    } else {
        match hostport.split_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (hostport.to_string(), None),
        }
    };
    if host.is_empty() {
        return Err("url must name a host".into());
    }
    let port = match port {
        Some(p) => p.parse::<u16>().map_err(|_| format!("invalid port {p:?}"))?,
        None => default_port,
    };
    Ok(ServerUrl {
        user: auth.to_string(),
        host,
        port,
        database: db.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
version = 1
[source]
engine = "postgres"
url = "postgres://reader@127.0.0.1:5432/shop"
[destination]
engine = "postgres"
url = "postgres://writer@db.example.com/shop_v2"
password_env = "WEFT_DEST_PASSWORD"
[[target]]
table = "customers"
from = "users"
filter = "deleted_at is null"
[target.columns]
id = "id"
email = "lower(email)"
"#;

    #[test]
    fn mysql_and_mariadb_endpoints() {
        let text = MINIMAL
            .replace(
                "engine = \"postgres\"\nurl = \"postgres://reader@127.0.0.1:5432/shop\"",
                "engine = \"mysql\"\nurl = \"mysql://reader@127.0.0.1/shop\"",
            )
            .replace(
                "engine = \"postgres\"\nurl = \"postgres://writer@db.example.com/shop_v2\"",
                "engine = \"mariadb\"\nurl = \"mariadb://writer@db.example.com:3307/shop_v2\"",
            );
        let s = parse(&text, None).unwrap();
        assert_eq!(s.source.engine, Engine::Mysql);
        assert_eq!(s.source.schema, "shop", "a MySQL schema is the URL's database");
        assert_eq!(s.source.tls, TlsMode::Disable);
        assert_eq!(s.destination.tls, TlsMode::VerifyFull);
        let Location::Server(u) = &s.destination.location else {
            panic!()
        };
        assert_eq!((u.port, u.database.as_str()), (3307, "shop_v2"));
        assert_eq!(s.destination.describe(), "mariadb://writer@db.example.com:3307/shop_v2");

        let shared = text.replace("password_env", "ledger_schema = \"weftcheck\"\npassword_env");
        let e = parse(&shared, None).unwrap_err();
        assert!(
            e.diagnostics
                .iter()
                .any(|d| d.code == "E012" && d.message.contains("ledger"))
        );
        let pw = text.replace("mysql://reader@", "mysql://reader:hunter2@");
        let e = parse(&pw, None).unwrap_err();
        assert!(
            e.diagnostics
                .iter()
                .any(|d| d.code == "E013" && !d.message.contains("hunter2"))
        );
    }

    #[test]
    fn secrets_never_appear_in_debug_output() {
        let mut s = parse(MINIMAL, None).unwrap();
        s.destination.password = Some(Secret::new("hunter2"));
        assert!(!format!("{s:?}").contains("hunter2"));
        assert_eq!(s.destination.resolve_password().unwrap().as_deref(), Some("hunter2"));
    }

    #[test]
    fn a_single_endpoint_parses_with_the_spec_rules() {
        let ep = parse_endpoint(
            "[endpoint]\nengine = \"mysql\"\nurl = \"mysql://u@db.example.com/shop\"\n",
            None,
        )
        .unwrap();
        assert_eq!(
            (ep.engine, ep.schema.as_str(), ep.tls),
            (Engine::Mysql, "shop", TlsMode::VerifyFull)
        );
        let e = parse_endpoint(
            "[endpoint]\nengine = \"postgres\"\nurl = \"postgres://u:pw@h/db\"\n",
            None,
        )
        .unwrap_err();
        assert!(e.diagnostics.iter().any(|d| d.code == "E013"));
        assert!(parse_endpoint("[endpoint]\nengine = \"sqlite\"\npath = \"x.db\"\nhost = 1\n", None).is_err());
    }

    #[test]
    fn key_value_endpoints_need_disjoint_keyspaces() {
        let ep = |body: &str| parse_endpoint(&format!("[endpoint]\n{body}\n"), None);
        let codes =
            |body: &str| -> Vec<&'static str> { ep(body).unwrap_err().diagnostics.iter().map(|d| d.code).collect() };
        let ok = ep(
            "engine = \"valkey\"\nurl = \"valkey://weft@127.0.0.1/3\"\nkeyspaces = { s = \"session:\", u = \"user:\" }",
        )
        .unwrap();
        assert!(matches!(&ok.location, Location::Server(u) if u.database == "3"));
        assert_eq!(ok.keyspaces.len(), 2);
        assert_eq!(ok.keyspaces["s"], "session:");
        // Missing, empty, overlapping, or reaching into the ledger.
        assert_eq!(codes("engine = \"redis\"\nurl = \"redis://u@h/0\""), ["E015"]);
        assert_eq!(
            codes("engine = \"redis\"\nurl = \"redis://u@h/0\"\nkeyspaces = {}"),
            ["E015"]
        );
        assert_eq!(
            codes("engine = \"redis\"\nurl = \"redis://u@h/0\"\nkeyspaces = { a = \"user:\", b = \"user:1\" }"),
            ["E015"]
        );
        assert_eq!(
            codes("engine = \"redis\"\nurl = \"redis://u@h/0\"\nkeyspaces = { a = \"\", b = \"x\" }"),
            ["E015"]
        );
        assert_eq!(
            codes("engine = \"redis\"\nurl = \"redis://u@h/0\"\nkeyspaces = { l = \"weftcheck:runs\" }"),
            ["E015"]
        );
        // An empty prefix alone is the whole database (the ledger's keys are always left out).
        assert!(ep("engine = \"redis\"\nurl = \"redis://u@h/0\"\nkeyspaces = { all = \"\" }").is_ok());
        // The database is a number; there are no schemas; other engines take no keyspaces.
        assert_eq!(
            codes("engine = \"redis\"\nurl = \"redis://u@h/cache\"\nkeyspaces = { a = \"a\" }"),
            ["E013"]
        );
        assert_eq!(
            codes("engine = \"redis\"\nurl = \"redis://u@h/0\"\nschema = \"1\"\nkeyspaces = { a = \"a\" }"),
            ["E012"]
        );
        assert_eq!(
            codes("engine = \"mysql\"\nurl = \"mysql://u@h/shop\"\nkeyspaces = { a = \"a\" }"),
            ["E012"]
        );
    }

    #[test]
    fn minimal_spec_parses_with_defaults() {
        let s = parse(MINIMAL, None).unwrap();
        assert_eq!(s.run.batch_size, 5000);
        assert_eq!(s.source.tls, TlsMode::Disable, "loopback defaults to disable");
        assert_eq!(s.destination.tls, TlsMode::VerifyFull, "remote defaults to verify-full");
        assert_eq!(s.source.schema, "public");
        let t = &s.targets[0];
        assert_eq!(t.columns.len(), 2);
        let (_, email) = t.columns.iter().find(|(k, _)| k == "email").unwrap();
        assert_eq!(s.locate(email, 0), (16, 10));
        assert_eq!(s.locate(email, 6), (16, 16));
        assert_eq!(
            s.destination.describe(),
            "postgres://writer@db.example.com:5432/shop_v2 (schema public)"
        );
    }

    #[test]
    fn never_panics_on_mutated_specs() {
        // Seeded mutation harness: character edits (including multi-byte ones) of a valid spec. Every diagnostic
        // must point inside the file.
        let alphabet = ['[', ']', '"', '=', '\n', '\'', '.', 'é', 'ß', 'a', '1', ' ', '#', '('];
        let mut state: u64 = 0xD1B5_4A32_D192_ED03;
        for _ in 0..5_000 {
            let mut chars: Vec<char> = MINIMAL.chars().collect();
            for _ in 0..(1 + state % 6) {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let at = (state as usize >> 3) % (chars.len() + 1);
                let ch = alphabet[(state as usize >> 20) % alphabet.len()];
                match (state >> 40) % 3 {
                    0 if at < chars.len() => chars[at] = ch,
                    1 => chars.insert(at, ch),
                    _ if at < chars.len() => {
                        chars.remove(at);
                    }
                    _ => {}
                }
            }
            let text: String = chars.into_iter().collect();
            if let Err(e) = parse(&text, None) {
                let lines = text.lines().count().max(1);
                for d in &e.diagnostics {
                    if let Some((l, c)) = d.location {
                        assert!(l >= 1 && l <= lines + 1 && c >= 1, "{d:?} outside the file:\n{text}");
                    }
                }
            }
        }
    }

    #[test]
    fn passwords_in_urls_are_refused_and_never_echoed() {
        let text = MINIMAL.replace("reader@", "reader:hunter2@");
        let e = parse(&text, None).unwrap_err();
        let d = &e.diagnostics[0];
        assert_eq!(d.code, "E013");
        assert!(d.message.contains("password"));
        assert!(!format!("{d}").contains("hunter2"));
        assert!(d.hint.as_deref().unwrap().contains("password_env"));
    }

    #[test]
    fn every_error_is_reported_with_its_location() {
        let text = MINIMAL.replace("version = 1", "version = 2").replace(
            "engine = \"postgres\"\nurl = \"postgres://writer",
            "engine = \"oracle\"\nurl = \"postgres://writer",
        );
        let e = parse(&text, None).unwrap_err();
        let codes: Vec<_> = e.diagnostics.iter().map(|d| d.code).collect();
        assert_eq!(codes, vec!["E002", "E010"]);
        // An evaluated but unimplemented engine is refused with its reason, not as unknown.
        assert!(
            e.diagnostics[1]
                .message
                .contains("Oracle Database is evaluated, deferred: "),
            "{}",
            e.diagnostics[1].message
        );
        assert!(e.diagnostics.iter().all(|d| d.location.is_some()));
    }

    #[test]
    fn unknown_keys_are_errors() {
        let text = MINIMAL.replace("filter =", "fliter =");
        let e = parse(&text, None).unwrap_err();
        assert_eq!(e.diagnostics[0].code, "E001");
        assert!(
            e.diagnostics[0].message.contains("fliter"),
            "{}",
            e.diagnostics[0].message
        );
    }

    #[test]
    fn url_forms() {
        assert_eq!(
            parse_pg_url("postgresql://u@h/d").unwrap(),
            PgUrl {
                user: "u".into(),
                host: "h".into(),
                port: 5432,
                database: "d".into()
            }
        );
        assert_eq!(parse_pg_url("postgres://u@[::1]:6000/d").unwrap().host, "::1");
        for bad in [
            "mysql://u@h/d",
            "postgres://h/d",
            "postgres://u@h",
            "postgres://u@h/d?sslmode=require",
            "postgres://u@h:x/d",
            "postgres://u@/d",
        ] {
            assert!(parse_pg_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn sqlite_paths_resolve_relative_to_the_spec() {
        let text = MINIMAL.replace(
            "engine = \"postgres\"\nurl = \"postgres://writer@db.example.com/shop_v2\"\npassword_env = \"WEFT_DEST_PASSWORD\"",
            "engine = \"sqlite\"\npath = \"out/shop.db\"",
        );
        let s = parse(&text, Some(Path::new("/specs"))).unwrap();
        assert_eq!(
            s.destination.location,
            Location::File(Path::new("/specs").join("out/shop.db"))
        );
    }

    #[test]
    fn hash_identifies_the_text() {
        let a = parse(MINIMAL, None).unwrap();
        let b = parse(&MINIMAL.replace("lower(email)", "upper(email)"), None).unwrap();
        assert_ne!(a.hash, b.hash);
        assert_eq!(a.hash, parse(MINIMAL, None).unwrap().hash);
    }
}
