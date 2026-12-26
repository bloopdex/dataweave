//! Redis and Valkey source and destination (ADR-012).
//!
//! A keyspace (a key prefix the endpoint declares) is a table with four columns: `key` (the bytes after the
//! prefix), `type`, `value` (the whole value as Json, in one binary-safe form both directions use) and
//! `expires_at` (the absolute expiry time, so a copy keeps the moment a key expires rather than a duration that
//! shrinks while it travels). Keys are listed with SCAN, sorted, and read a chunk at a time with pipelines.

mod destination;
mod source;
#[cfg(test)]
mod tests;

pub use destination::RedisDestination;
pub use source::RedisSource;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bigdecimal::BigDecimal;
use redis::{Client, Connection, ConnectionAddr, IntoConnectionInfo, RedisConnectionInfo, TlsCertificates};
use serde_json::{Value as J, json};
use std::collections::{BTreeMap, HashSet};
use std::str::FromStr;
use std::time::Duration;
use weftcheck_core::model::{Bounded, CanonicalType, Column, Dataset, Engine, Table, Value};
use weftcheck_core::spec::{Endpoint, LEDGER_KEY_PREFIX, Location, TlsMode};
use weftcheck_core::{Error, ErrorKind, Result};

/// The Redis types Weftcheck copies; a key of any other type stops the run.
pub const TYPES: [&str; 6] = ["string", "hash", "list", "set", "zset", "stream"];
/// Keys of one keyspace are held in memory, sorted (keys only, not values).
pub const MAX_KEYS: usize = 5_000_000;
/// Elements of one collection, read with one command (HGETALL, LRANGE, …): bounded so no read is unbounded.
pub const MAX_ELEMENTS: i64 = 100_000;
pub const MAX_STRING: i64 = 64 << 20;
/// Fields of one stream entry: a script passes them as arguments, which Lua bounds.
const MAX_ENTRY_FIELDS: usize = 1_000;
/// Keys per SCAN call, and keys read per pipeline.
const SCAN_COUNT: u32 = 1_000;
const READ_CHUNK: usize = 500;

/// The server a session talks to, from INFO.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Server {
    pub engine: Engine,
    pub version: (u32, u32, u32),
}

impl Server {
    /// Hash fields with their own expiry: Redis 7.4 and Valkey 9.0 added them.
    fn has_field_ttl(&self) -> bool {
        match self.engine {
            Engine::Valkey => self.version >= (9, 0, 0),
            _ => self.version >= (7, 4, 0),
        }
    }
}

pub(crate) struct Session {
    pub conn: Connection,
    pub server: Server,
}

fn version(s: &str) -> Option<(u32, u32, u32)> {
    let mut p = s.trim().split('.').map(|x| x.parse::<u32>().ok());
    Some((p.next()??, p.next()??, p.next().flatten().unwrap_or(0)))
}

/// Which server INFO describes: Valkey says `server_name:valkey` (and still reports a `redis_version`).
pub(crate) fn identify(info: &str) -> Option<Server> {
    let field = |k: &str| {
        info.lines()
            .find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix(':')))
            .map(str::trim)
    };
    if field("server_name") == Some("valkey") {
        Some(Server {
            engine: Engine::Valkey,
            version: version(field("valkey_version")?)?,
        })
    } else {
        Some(Server {
            engine: Engine::Redis,
            version: version(field("redis_version")?)?,
        })
    }
}

/// Refuses a server Weftcheck cannot use: the other engine, an old version (no PEXPIRETIME or XSETID with
/// ENTRIESADDED), or a cluster node (a batch's keys must be on one server).
pub(crate) fn check_server(expected: Engine, info: &str, ctx: &str) -> Result<Server> {
    let s = identify(info).ok_or_else(|| Error::database(format!("{ctx}: INFO does not name the server version")))?;
    let (maj, min, patch) = s.version;
    if s.engine != expected {
        return Err(Error::precondition(format!(
            "{ctx}: the server is {} {maj}.{min}.{patch}, not {}",
            s.engine.descriptor().display,
            expected.descriptor().display
        ))
        .with_hint(format!("use engine = \"{}\"", s.engine)));
    }
    let minimum = if s.engine == Engine::Valkey {
        (7, 2, 0)
    } else {
        (7, 0, 0)
    };
    if s.version < minimum {
        return Err(Error::precondition(format!(
            "{ctx}: {} {maj}.{min}.{patch} is too old; Weftcheck needs {}.{} or later (PEXPIRETIME)",
            s.engine.descriptor().display,
            minimum.0,
            minimum.1
        )));
    }
    if info.lines().any(|l| l.trim() == "cluster_enabled:1") {
        return Err(Error::precondition(format!(
            "{ctx}: cluster mode is not supported: a batch's keys must be written by one script on one server"
        )));
    }
    Ok(s)
}

pub(crate) fn connect(ep: &Endpoint) -> Result<Session> {
    let Location::Server(url) = &ep.location else {
        return Err(Error::internal("Redis adapter given a non-server endpoint"));
    };
    let ctx = ep.describe();
    let db: i64 = url
        .database
        .parse()
        .map_err(|_| Error::precondition(format!("{ctx}: the database must be a number")))?;
    // rustls picks no provider on its own when two are linked (tiberius brings aws-lc-rs): pin ring.
    #[allow(deprecated)] // ring lacks post-quantum key exchange: see the shortcut in weftcheck-postgres tls.rs
    let _ = rustls::crypto::ring::default_provider().install_default();
    let addr = match ep.tls {
        TlsMode::Disable => ConnectionAddr::Tcp(url.host.clone(), url.port),
        // Encrypted, certificate not verified: no plaintext fallback.
        TlsMode::Require | TlsMode::VerifyFull => ConnectionAddr::TcpTls {
            host: url.host.clone(),
            port: url.port,
            insecure: ep.tls == TlsMode::Require,
            tls_params: None,
        },
    };
    // The password exists only in this RedisConnectionInfo; it is never formatted, logged or stored.
    let mut settings = RedisConnectionInfo::default()
        .set_db(db)
        .set_username(&url.user)
        .set_skip_set_lib_name();
    if let Some(p) = ep.resolve_password()? {
        settings = settings.set_password(p);
    }
    let info = addr
        .into_connection_info()
        .map_err(|e| redis_error(e, &ctx))?
        .set_redis_settings(settings);
    let client = match (&ep.tls, &ep.ca_file) {
        (TlsMode::VerifyFull, Some(ca)) => {
            let pem = std::fs::read(ca)
                .map_err(|e| Error::precondition(format!("cannot read ca_file {}: {e}", ca.display())))?;
            if !String::from_utf8_lossy(&pem).contains("-----BEGIN CERTIFICATE-----") {
                return Err(Error::precondition(format!(
                    "ca_file {} contains no certificates",
                    ca.display()
                )));
            }
            Client::build_with_tls(
                info,
                TlsCertificates {
                    client_tls: None,
                    root_cert: Some(pem),
                },
            )
        }
        _ => Client::open(info),
    }
    .map_err(|e| redis_error(e, &ctx))?;
    let mut conn = client
        .get_connection_with_timeout(Duration::from_secs(10))
        .map_err(|e| redis_error(e, &ctx))?;
    // A read of 100,000 elements is slow but bounded; a stalled server is not waited for forever.
    conn.set_read_timeout(Some(Duration::from_secs(300)))
        .and_then(|_| conn.set_write_timeout(Some(Duration::from_secs(60))))
        .map_err(|e| redis_error(e, &ctx))?;
    let text: String = redis::cmd("INFO")
        .arg("server")
        .arg("cluster")
        .query(&mut conn)
        .map_err(|e| redis_error(e, &ctx))?;
    let server = check_server(ep.engine, &text, &ctx)?;
    Ok(Session { conn, server })
}

/// A client error as a Weftcheck error. Server messages are cut before the first quote: ACL errors quote key names,
/// which can be data (a session token in a key).
pub(crate) fn redis_error(e: redis::RedisError, ctx: &str) -> Error {
    use redis::ErrorKind as K;
    if e.kind() == K::AuthenticationFailed || e.code() == Some("WRONGPASS") {
        return Error::connection(format!("{ctx}: authentication failed"))
            .with_hint("check the user in the URL and the password (password_env)");
    }
    if e.is_io_error() || e.is_timeout() || e.is_connection_dropped() || e.is_connection_refusal() {
        return Error::connection(format!("{ctx}: cannot reach the server: {}", redact(&e.to_string())));
    }
    if e.kind() == K::InvalidClientConfig {
        return Error::precondition(format!("{ctx}: {}", redact(&e.to_string())));
    }
    // A server reply as Redis prints it (`CODE detail`); the client's Display quotes the code.
    let text = match e.code() {
        Some(code) => format!("{code} {}", e.detail().unwrap_or_default())
            .trim_end()
            .to_string(),
        None => e.to_string(),
    };
    let err = Error::new(ErrorKind::Database, format!("{ctx}: {}", redact(&text)));
    match hint(&text) {
        Some(h) => err.with_hint(h),
        None => err,
    }
}

/// The hint for a server error. Errors raised inside the batch script arrive wrapped (`WEFTCHECK write failed: …`),
/// and an ACL refusal there reads `NOPERM …` (Valkey) or `ERR ACL failure in script: …` (Redis 8).
pub(crate) fn hint(text: &str) -> Option<&'static str> {
    let has = |code: &str| text.split_whitespace().any(|w| w == code);
    if has("NOPERM") || text.contains("ACL failure") {
        Some("the user's ACL lacks a command or a key pattern: see docs/connectors/redis.md for the rules")
    } else if has("OOM") {
        Some("the destination reached maxmemory: nothing of this batch was kept")
    } else {
        None
    }
}

pub(crate) fn redact(msg: &str) -> String {
    match msg.find('\'') {
        Some(i) => format!("{}…", msg[..i].trim_end()),
        None => msg.to_string(),
    }
}

// ---- keyspaces as tables ----

fn column(name: &str, ty: CanonicalType, nullable: bool) -> Column {
    Column {
        name: name.into(),
        ty,
        native: name.into(),
        nullable,
        default: None,
        identity: None,
        generated: false,
        sequence: None,
        unsigned: false,
        fraction_digits: (name == "expires_at").then_some(3),
    }
}

/// The fixed shape of every keyspace.
pub fn table(name: &str) -> Table {
    Table {
        name: name.into(),
        columns: vec![
            column("key", CanonicalType::Bytes, false),
            column(
                "type",
                CanonicalType::Enum {
                    labels: TYPES.iter().map(|t| t.to_string()).collect(),
                },
                false,
            ),
            column("value", CanonicalType::Json { binary: true }, false),
            column("expires_at", CanonicalType::TimestampTz, true),
        ],
        primary_key: vec!["key".into()],
        uniques: Vec::new(),
        foreign_keys: Vec::new(),
        estimated_rows: None,
        strict: true,
    }
}

pub(crate) fn dataset(ep: &Endpoint) -> Dataset {
    Dataset {
        engine: ep.engine,
        namespace: ep.schema.clone(),
        tables: ep.keyspaces.keys().map(|n| (n.clone(), table(n))).collect(),
    }
}

pub(crate) fn prefix<'a>(ep: &'a Endpoint, table: &str) -> Result<&'a str> {
    ep.keyspaces
        .get(table)
        .map(String::as_str)
        .ok_or_else(|| Error::internal(format!("no keyspace {table:?}")))
}

// ---- listing keys ----

/// A MATCH pattern for keys starting with `prefix`: glob characters in it are escaped.
pub(crate) fn pattern(prefix: &str) -> String {
    let mut p = String::new();
    for c in prefix.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            p.push('\\');
        }
        p.push(c);
    }
    p.push('*');
    p
}

/// Collects the keys of one keyspace from SCAN pages, which may repeat keys and may include keys outside it (a
/// MATCH is applied after COUNT, so pages are filtered again here, and the ledger's keys are always left out).
pub(crate) struct Keys {
    prefix: Vec<u8>,
    keys: Vec<Vec<u8>>,
}

impl Keys {
    pub fn new(prefix: &str) -> Self {
        Keys {
            prefix: prefix.as_bytes().to_vec(),
            keys: Vec::new(),
        }
    }
    pub fn add(&mut self, page: Vec<Vec<u8>>) -> std::result::Result<(), String> {
        let ledger = LEDGER_KEY_PREFIX.as_bytes();
        self.keys.extend(
            page.into_iter()
                .filter(|k| k.starts_with(&self.prefix) && !k.starts_with(ledger)),
        );
        if self.keys.len() > MAX_KEYS {
            self.keys.sort_unstable();
            self.keys.dedup();
            if self.keys.len() > MAX_KEYS {
                return Err(format!(
                    "the keyspace has more than {MAX_KEYS} keys; split it into keyspaces with longer prefixes"
                ));
            }
        }
        Ok(())
    }
    /// Sorted, each key once.
    pub fn finish(mut self) -> Vec<Vec<u8>> {
        self.keys.sort_unstable();
        self.keys.dedup();
        self.keys
    }
}

/// Every key of a keyspace, sorted. With `first_only`, stops at the first key found.
pub(crate) fn list_keys(s: &mut Session, prefix: &str, first_only: bool, ctx: &str) -> Result<Vec<Vec<u8>>> {
    let mut keys = Keys::new(prefix);
    let pat = pattern(prefix);
    let mut cursor: u64 = 0;
    loop {
        let (next, page): (u64, Vec<Vec<u8>>) = redis::cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg(&pat)
            .arg("COUNT")
            .arg(SCAN_COUNT)
            .query(&mut s.conn)
            .map_err(|e| redis_error(e, ctx))?;
        keys.add(page).map_err(|m| Error::precondition(format!("{ctx}: {m}")))?;
        if next == 0 || (first_only && !keys.keys.is_empty()) {
            return Ok(keys.finish());
        }
        cursor = next;
    }
}

// ---- values ----

/// One Redis string (a value, a member, a field) as JSON: a JSON string when it is UTF-8, otherwise
/// `{"$base64": "…"}`. Every byte string has exactly one form.
pub fn element(b: &[u8]) -> J {
    match std::str::from_utf8(b) {
        Ok(s) => J::String(s.into()),
        Err(_) => json!({ "$base64": BASE64.encode(b) }),
    }
}

/// The bytes of an element; refuses any other JSON, and a `$base64` form of UTF-8 bytes (which would read back
/// as a plain string).
pub fn element_bytes(j: &J) -> std::result::Result<Vec<u8>, String> {
    match j {
        J::String(s) => Ok(s.as_bytes().to_vec()),
        J::Object(o) if o.len() == 1 => {
            let b = o
                .get("$base64")
                .and_then(J::as_str)
                .and_then(|s| BASE64.decode(s).ok())
                .ok_or("an element is a JSON string or {\"$base64\": \"…\"}")?;
            if std::str::from_utf8(&b).is_ok() {
                return Err(
                    "{\"$base64\": …} is only for bytes that are not UTF-8; write UTF-8 as a JSON string".into(),
                );
            }
            Ok(b)
        }
        _ => Err("an element is a JSON string or {\"$base64\": \"…\"}".into()),
    }
}

/// A sorted-set score as Redis prints it: `inf`, `-inf`, or a double.
pub fn score(s: &str) -> std::result::Result<J, String> {
    match s {
        "inf" | "+inf" => Ok(J::String("inf".into())),
        "-inf" => Ok(J::String("-inf".into())),
        _ => s
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(J::Number)
            .ok_or_else(|| "a score that is not a number".to_string()),
    }
}

/// A score to write: `inf`, `-inf`, or a number a double holds exactly (otherwise it would read back changed).
pub fn score_arg(j: &J) -> std::result::Result<String, String> {
    match j {
        J::String(s) if s == "inf" || s == "-inf" => Ok(s.clone()),
        J::Number(n) => {
            let text = n.to_string();
            let f: f64 = text.parse().map_err(|_| "a score out of range")?;
            let exact = BigDecimal::from_str(&text).ok() == BigDecimal::from_str(&f.to_string()).ok();
            if !f.is_finite() || !exact {
                return Err(format!("score {text} is not exactly a double"));
            }
            Ok(f.to_string())
        }
        _ => Err("a score is a number, \"inf\" or \"-inf\"".into()),
    }
}

fn stream_id(s: &str) -> Option<(u64, u64)> {
    let (a, b) = s.split_once('-')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

type Pairs = Vec<(Vec<u8>, Vec<u8>)>;

fn pairs(j: &J, what: &str) -> std::result::Result<Pairs, String> {
    j.as_array()
        .ok_or(format!("{what} is an array of [field, value] pairs"))?
        .iter()
        .map(|p| match p.as_array().map(Vec::as_slice) {
            Some([f, v]) => Ok((element_bytes(f)?, element_bytes(v)?)),
            _ => Err(format!("{what} is an array of [field, value] pairs")),
        })
        .collect()
}

/// The arguments the batch script takes for one value (`type`, then its type's arguments), checked against the
/// type: anything Redis would merge, drop or change is refused.
pub fn value_args(ty: &str, v: &J) -> std::result::Result<Vec<Vec<u8>>, String> {
    let nonempty = |a: &Vec<J>| {
        if a.is_empty() {
            Err(format!("a {ty} cannot be empty in Redis"))
        } else {
            Ok(())
        }
    };
    let array = || v.as_array().ok_or(format!("a {ty} value is a JSON array"));
    match ty {
        "string" => Ok(vec![element_bytes(v)?]),
        "hash" => {
            nonempty(array()?)?;
            let p = pairs(v, "a hash")?;
            let mut seen = HashSet::new();
            let mut out = Vec::new();
            for (f, val) in p {
                if !seen.insert(f.clone()) {
                    return Err("a hash names a field twice".into());
                }
                out.extend([f, val]);
            }
            Ok(out)
        }
        "list" => {
            let a = array()?;
            nonempty(a)?;
            a.iter().map(element_bytes).collect()
        }
        "set" => {
            let a = array()?;
            nonempty(a)?;
            let m: Vec<Vec<u8>> = a.iter().map(element_bytes).collect::<std::result::Result<_, _>>()?;
            if m.iter().collect::<HashSet<_>>().len() != m.len() {
                return Err("a set names a member twice".into());
            }
            Ok(m)
        }
        "zset" => {
            let a = array()?;
            nonempty(a)?;
            let mut seen = HashSet::new();
            let mut out = Vec::new();
            for p in a {
                let Some([m, s]) = p.as_array().map(Vec::as_slice) else {
                    return Err("a zset is an array of [member, score] pairs".into());
                };
                let m = element_bytes(m)?;
                if !seen.insert(m.clone()) {
                    return Err("a zset names a member twice".into());
                }
                out.extend([score_arg(s)?.into_bytes(), m]);
            }
            Ok(out)
        }
        "stream" => stream_args(v),
        other => Err(format!("{other:?} is not a type Weftcheck writes")),
    }
}

/// `[entries, (id, fields, field, value, …)…, last_id, entries_added, max_deleted_id]`.
fn stream_args(v: &J) -> std::result::Result<Vec<Vec<u8>>, String> {
    let shape =
        "a stream is {\"entries\": [[id, [[field, value], …]], …], \"last_id\", \"entries_added\", \"max_deleted_id\"}";
    let o = v.as_object().filter(|o| o.len() == 4).ok_or(shape)?;
    let entries = o.get("entries").and_then(J::as_array).ok_or(shape)?;
    let id = |k: &str| {
        o.get(k)
            .and_then(J::as_str)
            .filter(|s| stream_id(s).is_some())
            .ok_or(format!("{k} is a stream ID such as \"1700000000000-0\""))
    };
    let (last_id, max_deleted) = (id("last_id")?, id("max_deleted_id")?);
    let added = o
        .get("entries_added")
        .and_then(J::as_u64)
        .ok_or("entries_added is a non-negative integer")?;
    let mut out = vec![entries.len().to_string().into_bytes()];
    let mut prev = (0, 0);
    for e in entries {
        let Some([eid, fields]) = e.as_array().map(Vec::as_slice) else {
            return Err(shape.into());
        };
        let eid = eid.as_str().ok_or(shape)?;
        let n = stream_id(eid).ok_or(format!("{eid:?} is not a stream ID"))?;
        if n <= prev {
            return Err("stream entry IDs must increase, starting above 0-0".into());
        }
        prev = n;
        let p = pairs(fields, "a stream entry")?;
        if p.is_empty() || p.len() > MAX_ENTRY_FIELDS {
            return Err(format!("a stream entry has 1 to {MAX_ENTRY_FIELDS} fields"));
        }
        out.push(eid.as_bytes().to_vec());
        out.push(p.len().to_string().into_bytes());
        for (f, val) in p {
            out.extend([f, val]);
        }
    }
    if stream_id(last_id) < Some(prev) || (added as usize) < entries.len() {
        return Err("last_id and entries_added cannot be below the stream's own entries".into());
    }
    out.extend([last_id.into(), added.to_string().into_bytes(), max_deleted.into()]);
    Ok(out)
}

// ---- reading keys ----

type Raw = redis::Value;

fn raw_bytes(v: &Raw) -> Option<Vec<u8>> {
    match v {
        Raw::BulkString(b) => Some(b.clone()),
        Raw::SimpleString(s) => Some(s.clone().into_bytes()),
        Raw::Okay => Some(b"OK".to_vec()),
        _ => None,
    }
}

fn raw_text(v: &Raw) -> Option<String> {
    raw_bytes(v).and_then(|b| String::from_utf8(b).ok())
}

fn raw_array(v: &Raw) -> Option<&[Raw]> {
    match v {
        Raw::Array(a) | Raw::Set(a) => Some(a),
        _ => None,
    }
}

fn raw_int(v: &Raw) -> Option<i64> {
    match v {
        Raw::Int(i) => Some(*i),
        _ => raw_text(v)?.parse().ok(),
    }
}

/// A row from the replies for one key; `None` when the key went away between the commands.
fn decode(ty: &str, reply: &Raw, info: Option<&Raw>) -> std::result::Result<Option<J>, String> {
    let bad = || format!("an unexpected reply reading a {ty}");
    let flat = |r: &Raw| -> std::result::Result<Vec<Vec<u8>>, String> {
        raw_array(r)
            .ok_or_else(bad)?
            .iter()
            .map(|x| raw_bytes(x).ok_or_else(bad))
            .collect()
    };
    Ok(match ty {
        "string" => match reply {
            Raw::Nil => None,
            r => Some(element(&raw_bytes(r).ok_or_else(bad)?)),
        },
        "hash" | "zset" => {
            let f = flat(reply)?;
            if f.is_empty() {
                return Ok(None);
            }
            let mut p: Vec<(Vec<u8>, Vec<u8>)> = f.chunks(2).map(|c| (c[0].clone(), c[1].clone())).collect();
            if ty == "hash" {
                p.sort();
                Some(J::Array(
                    p.iter().map(|(a, b)| json!([element(a), element(b)])).collect(),
                ))
            } else {
                // Redis's own order: by score, then member.
                let mut out = Vec::new();
                for (m, s) in p {
                    out.push(json!([element(&m), score(&String::from_utf8_lossy(&s))?]));
                }
                Some(J::Array(out))
            }
        }
        "list" | "set" => {
            let mut f = flat(reply)?;
            if f.is_empty() {
                return Ok(None);
            }
            if ty == "set" {
                f.sort();
            }
            Some(J::Array(f.iter().map(|b| element(b)).collect()))
        }
        "stream" => {
            // XINFO STREAM fails once the key is gone.
            let Some(info) = info.and_then(raw_array) else {
                return Ok(None);
            };
            let meta: BTreeMap<String, &Raw> = info
                .chunks(2)
                .filter_map(|c| Some((raw_text(&c[0])?, c.get(1)?)))
                .collect();
            let text = |k: &str| meta.get(k).and_then(|v| raw_text(v)).ok_or_else(bad);
            let mut entries = Vec::new();
            for e in raw_array(reply).ok_or_else(bad)? {
                let Some([id, fields]) = raw_array(e) else {
                    return Err(bad());
                };
                let f = flat(fields)?;
                let p: Vec<J> = f.chunks(2).map(|c| json!([element(&c[0]), element(&c[1])])).collect();
                entries.push(json!([raw_text(id).ok_or_else(bad)?, p]));
            }
            Some(json!({
                "entries": entries,
                "last_id": text("last-generated-id")?,
                "entries_added": meta.get("entries-added").and_then(|v| raw_int(v)).ok_or_else(bad)?,
                "max_deleted_id": text("max-deleted-entry-id")?,
            }))
        }
        _ => return Err(bad()),
    })
}

fn len_cmd(ty: &str) -> &'static str {
    match ty {
        "string" => "STRLEN",
        "hash" => "HLEN",
        "list" => "LLEN",
        "set" => "SCARD",
        "zset" => "ZCARD",
        _ => "XLEN",
    }
}

/// Reads `keys` (full keys) as rows `[key, type, value, expires_at]`, in the order given; keys that no longer exist
/// are left out. Three pipelined round trips (types and expiry times, sizes, values), plus one for hash field
/// expiry times on servers that have them.
pub(crate) fn read_rows(s: &mut Session, prefix_len: usize, keys: &[Vec<u8>], ctx: &str) -> Result<Vec<Vec<Value>>> {
    let err = |e| redis_error(e, ctx);
    let mut p = redis::pipe();
    for k in keys {
        p.cmd("TYPE").arg(k).cmd("PEXPIRETIME").arg(k);
    }
    let head: Vec<Raw> = p.query(&mut s.conn).map_err(err)?;
    let mut live = Vec::new();
    for (k, r) in keys.iter().zip(head.chunks(2)) {
        let ty = raw_text(&r[0]).unwrap_or_default();
        let exp = raw_int(&r[1]).unwrap_or(-2);
        if ty == "none" || exp == -2 {
            continue;
        }
        if !TYPES.contains(&ty.as_str()) {
            return Err(Error::precondition(format!(
                "{ctx}: a key of type {ty:?}: Weftcheck copies strings, hashes, lists, sets, sorted sets and streams"
            )));
        }
        live.push((k, ty, exp));
    }

    let mut p = redis::pipe();
    for (k, ty, _) in &live {
        p.cmd(len_cmd(ty)).arg(k);
    }
    let sizes: Vec<Raw> = p.query(&mut s.conn).map_err(err)?;
    for ((_, ty, _), n) in live.iter().zip(&sizes) {
        let n = raw_int(n).unwrap_or(0);
        let (limit, what) = if ty == "string" {
            (MAX_STRING, "bytes")
        } else {
            (MAX_ELEMENTS, "elements")
        };
        if n > limit {
            return Err(Error::precondition(format!(
                "{ctx}: a {ty} of {n} {what} is larger than Weftcheck reads in one command ({limit})"
            )));
        }
    }

    let mut p = redis::pipe();
    p.ignore_errors();
    for (k, ty, _) in &live {
        match ty.as_str() {
            "string" => p.cmd("GET").arg(k),
            "hash" => p.cmd("HGETALL").arg(k),
            "list" => p.cmd("LRANGE").arg(k).arg(0).arg(-1),
            "set" => p.cmd("SMEMBERS").arg(k),
            "zset" => p.cmd("ZRANGE").arg(k).arg(0).arg(-1).arg("WITHSCORES"),
            _ => p
                .cmd("XRANGE")
                .arg(k)
                .arg("-")
                .arg("+")
                .cmd("XINFO")
                .arg("STREAM")
                .arg(k),
        };
    }
    let replies: Vec<Raw> = p.query(&mut s.conn).map_err(err)?;
    let mut replies = replies.iter();
    let mut rows = Vec::new();
    let mut hashes = Vec::new();
    for (k, ty, exp) in &live {
        let reply = replies
            .next()
            .ok_or_else(|| Error::database(format!("{ctx}: a reply is missing")))?;
        let info = if ty == "stream" { replies.next() } else { None };
        if let Raw::ServerError(e) = reply {
            // The key changed type after TYPE: read the page again.
            return Err(Error::connection(format!(
                "{ctx}: a key changed while it was read ({})",
                e.code()
            )));
        }
        let info = info.filter(|i| !matches!(i, Raw::ServerError(_)));
        let Some(value) = decode(ty, reply, info).map_err(|m| Error::database(format!("{ctx}: {m}")))? else {
            continue;
        };
        if ty == "hash"
            && let J::Array(p) = &value
        {
            let fields = p.iter().filter_map(|f| element_bytes(&f[0]).ok()).collect();
            hashes.push((*k, fields));
        }
        let expires = if *exp >= 0 {
            Value::TimestampTz(Bounded::Finite(i128::from(*exp) * 1000))
        } else {
            Value::Null
        };
        rows.push(vec![
            Value::Bytes(k[prefix_len..].to_vec()),
            Value::Text(ty.clone()),
            Value::Json(value),
            expires,
        ]);
    }
    check_field_ttl(s, &hashes, ctx)?;
    Ok(rows)
}

/// Hash fields with their own expiry times would be copied without them: refused instead (servers with field
/// expiry only).
fn check_field_ttl(s: &mut Session, hashes: &[(&Vec<u8>, Vec<Vec<u8>>)], ctx: &str) -> Result<()> {
    if hashes.is_empty() || !s.server.has_field_ttl() {
        return Ok(());
    }
    let mut p = redis::pipe();
    for (k, fields) in hashes {
        p.cmd("HPEXPIRETIME")
            .arg(*k)
            .arg("FIELDS")
            .arg(fields.len())
            .arg(fields);
    }
    let replies: Vec<Vec<i64>> = p.query(&mut s.conn).map_err(|e| redis_error(e, ctx))?;
    if replies.iter().flatten().any(|t| *t >= 0) {
        return Err(Error::precondition(format!(
            "{ctx}: a hash has fields with their own expiry times, which Weftcheck does not copy"
        ))
        .with_hint("remove the field expiry times (HPERSIST) or leave those keys out of the keyspace"));
    }
    Ok(())
}
