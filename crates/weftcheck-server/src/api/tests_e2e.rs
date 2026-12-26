//! The API end to end against real SQLite databases (no mocks): setup, authentication and its protections,
//! roles, the credential store, a full run and verification through the job worker, tampering detection,
//! schedules without overlap, reports, and the security headers.

use super::*;
use axum::body::Body as AxBody;
use axum::http::Request as HttpRequest;
use http_body_util::BodyExt;
use tower::ServiceExt;

struct T {
    app: Router,
    state: Shared,
    dir: tempfile::TempDir,
}

struct Resp {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
}

impl Resp {
    fn json(&self) -> Json_ {
        serde_json::from_str(&self.text).unwrap_or_else(|_| panic!("not JSON ({}): {}", self.status, self.text))
    }
}

#[derive(Clone, Default)]
struct Who {
    cookie: Option<String>,
    csrf: Option<String>,
}

impl T {
    fn new() -> (T, String) {
        let dir = tempfile::tempdir().unwrap();
        #[derive(clap::Parser)]
        struct P {
            #[command(flatten)]
            s: Settings,
        }
        let s = <P as clap::Parser>::try_parse_from(["t", "--data-dir", dir.path().to_str().unwrap()])
            .unwrap()
            .s;
        std::fs::create_dir_all(s.data_dir.join("sqlite")).unwrap();
        let path = s.data_dir.join("state.db");
        let db = store::open(&path).unwrap();
        let vault = Vault::open(&s.data_dir).unwrap();
        let t = s.transport().unwrap();
        let state = AppState::new(s, t, db, path, vault);
        let token = access::prepare_setup(&state).unwrap().unwrap();
        (
            T {
                app: router(state.clone()),
                state,
                dir,
            },
            token,
        )
    }

    async fn req(&self, who: &Who, method: &str, uri: &str, body: Option<Json_>) -> Resp {
        self.req_from(who, method, uri, body, "127.0.0.1", "localhost:8080")
            .await
    }

    async fn req_from(&self, who: &Who, method: &str, uri: &str, body: Option<Json_>, ip: &str, host: &str) -> Resp {
        let mut b = HttpRequest::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, host);
        if let Some(c) = &who.cookie {
            b = b.header(header::COOKIE, format!("{SESSION_COOKIE}={c}"));
        }
        if let Some(c) = &who.csrf {
            b = b.header("x-csrf-token", c);
        }
        let body = match body {
            Some(j) => {
                b = b.header(header::CONTENT_TYPE, "application/json");
                AxBody::from(j.to_string())
            }
            None => AxBody::empty(),
        };
        let mut r = b.body(body).unwrap();
        r.extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(ip.parse().unwrap(), 50000)));
        let res = self.app.clone().oneshot(r).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        Resp {
            status,
            headers,
            text: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    async fn login(&self, user: &str, pw: &str, ip: &str) -> (Resp, Who) {
        let r = self
            .req_from(
                &Who::default(),
                "POST",
                "/api/v1/auth/login",
                Some(json!({"username": user, "password": pw})),
                ip,
                "localhost",
            )
            .await;
        let who = session_of(&r);
        (r, who)
    }

    fn sqlite(&self, name: &str) -> rusqlite::Connection {
        rusqlite::Connection::open(self.dir.path().join("sqlite").join(name)).unwrap()
    }

    /// Runs queued jobs to completion with the real worker, then returns the job.
    async fn finish(&self, who: &Who, job: i64) -> Json_ {
        for _ in 0..600 {
            let j = self.req(who, "GET", &format!("/api/v1/jobs/{job}"), None).await.json();
            if !matches!(j["status"].as_str(), Some("queued" | "running")) {
                return j;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("job {job} did not finish");
    }
}

fn session_of(r: &Resp) -> Who {
    let cookie = r
        .headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .and_then(|kv| kv.strip_prefix(&format!("{SESSION_COOKIE}=")))
        .map(String::from);
    let csrf = serde_json::from_str::<Json_>(&r.text)
        .ok()
        .and_then(|j| j["csrf_token"].as_str().map(String::from));
    Who { cookie, csrf }
}

const BODY: &str = r#"version = 1

[[target]]
table = "customers"
from = "customers"

[target.columns]
id = "id"
email = "lower(email)"
password_hash = "password_hash"
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_dashboard_api_end_to_end() {
    let (t, token) = T::new();
    tokio::spawn(crate::jobs::worker(t.state.clone()));
    let anon = Who::default();

    // ---- setup and authentication
    assert_eq!(t.req(&anon, "GET", "/api/v1/setup", None).await.json()["needed"], true);
    let r = t
        .req(
            &anon,
            "POST",
            "/api/v1/setup",
            Some(json!({"token": "nope", "username": "admin", "password": "a long admin password"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = t
        .req(
            &anon,
            "POST",
            "/api/v1/setup",
            Some(json!({"token": token, "username": "admin", "password": "short"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "password policy: {}", r.text);
    let r = t
        .req(
            &anon,
            "POST",
            "/api/v1/setup",
            Some(json!({"token": token, "username": "admin", "password": "a long admin password"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let set_cookie = r.headers[header::SET_COOKIE].to_str().unwrap().to_string();
    assert!(
        set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Strict"),
        "{set_cookie}"
    );
    let admin = session_of(&r);
    assert!(admin.cookie.is_some() && admin.csrf.is_some());
    let r = t
        .req(
            &anon,
            "POST",
            "/api/v1/setup",
            Some(json!({"token": token, "username": "x", "password": "a long admin password"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "setup is one-time");
    let pw_hash: String = t
        .state
        .db()
        .query_row("SELECT password_hash FROM users", [], |r| r.get(0))
        .unwrap();
    assert!(pw_hash.starts_with("$argon2id$") && !pw_hash.contains("a long admin password"));

    assert_eq!(
        t.req(&anon, "GET", "/api/v1/connections", None).await.status,
        StatusCode::UNAUTHORIZED
    );
    let no_csrf = Who {
        csrf: None,
        ..admin.clone()
    };
    let r = t
        .req(
            &no_csrf,
            "POST",
            "/api/v1/connections",
            Some(json!({"name": "x", "engine": "sqlite", "path": "x.db"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "unsafe methods need the CSRF token");
    let r = t
        .req_from(&admin, "GET", "/api/v1/auth/me", None, "127.0.0.1", "evil.example")
        .await;
    assert_eq!(
        r.status,
        StatusCode::MISDIRECTED_REQUEST,
        "unknown Host is refused (DNS rebinding)"
    );
    assert_eq!(r.headers["x-frame-options"], "DENY");
    assert!(
        r.headers["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("script-src 'self'")
    );

    // ---- connections: passwords are write-only and sealed
    let src_db = t.sqlite("src.db");
    src_db
        .execute_batch(
            "CREATE TABLE customers (id INTEGER PRIMARY KEY, email TEXT NOT NULL, password_hash TEXT);
             INSERT INTO customers VALUES (1, 'A@X.ORG', 'h1'), (2, 'b@x.org', 'h2'), (3, 'C@x.org', NULL);",
        )
        .unwrap();
    t.sqlite("dst.db")
        .execute_batch(
            "CREATE TABLE customers (id INTEGER PRIMARY KEY, email TEXT NOT NULL, password_hash TEXT) STRICT;",
        )
        .unwrap();
    let mk = |name: &str, path: &str| json!({"name": name, "engine": "sqlite", "path": path});
    let src = t
        .req(&admin, "POST", "/api/v1/connections", Some(mk("legacy", "src.db")))
        .await;
    assert_eq!(src.status, StatusCode::CREATED, "{}", src.text);
    let src_id = src.json()["id"].as_i64().unwrap();
    let dst_id = t
        .req(&admin, "POST", "/api/v1/connections", Some(mk("new", "dst.db")))
        .await
        .json()["id"]
        .as_i64()
        .unwrap();
    let r = t
        .req(&admin, "POST", "/api/v1/connections", Some(mk("evil", "../state.db")))
        .await;
    assert_eq!(
        r.status,
        StatusCode::BAD_REQUEST,
        "sqlite files stay inside data/sqlite"
    );
    let pg = t
        .req(&admin, "POST", "/api/v1/connections", Some(json!({"name": "pg", "engine": "postgres", "url": "postgres://app@db.internal/shop", "password": "s3cr3t-Value"})))
        .await;
    assert_eq!(pg.status, StatusCode::CREATED, "{}", pg.text);
    assert!(!pg.text.contains("s3cr3t-Value") && pg.json()["has_password"] == true);
    let listing = t.req(&admin, "GET", "/api/v1/connections", None).await.text;
    assert!(!listing.contains("s3cr3t-Value"));
    let sealed: Vec<u8> = t
        .state
        .db()
        .query_row("SELECT secret FROM connections WHERE name = 'pg'", [], |r| r.get(0))
        .unwrap();
    assert!(!sealed.windows(6).any(|w| w == b"s3cr3t"), "stored encrypted");
    let r = t
        .req(
            &admin,
            "POST",
            "/api/v1/connections",
            Some(json!({"name": "pw-in-url", "engine": "postgres", "url": "postgres://app:pw@db/shop"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let test = t
        .req(
            &admin,
            "POST",
            &format!("/api/v1/connections/{src_id}/test"),
            Some(json!({"role": "source"})),
        )
        .await
        .json();
    assert_eq!(
        (test["ok"].as_bool(), test["tables"].as_i64()),
        (Some(true), Some(1)),
        "{test}"
    );

    // ---- migration: validate, plan (dry run), preview with masking
    let m = t
        .req(
            &admin,
            "POST",
            "/api/v1/migrations",
            Some(json!({"name": "customers", "source_id": src_id, "destination_id": dst_id, "body": BODY})),
        )
        .await;
    assert_eq!(m.status, StatusCode::CREATED, "{}", m.text);
    let mid = m.json()["id"].as_i64().unwrap();
    let bad = t
        .req(
            &admin,
            "POST",
            &format!("/api/v1/migrations/{mid}/validate"),
            Some(json!({"body": "version = 1\n[source]\nengine='sqlite'"})),
        )
        .await
        .json();
    assert_eq!(bad["valid"], false, "{bad}");
    let r = t
        .req(
            &admin,
            "POST",
            &format!("/api/v1/migrations/{mid}/plan"),
            Some(json!({})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json()["plan"]["format"], "weftcheck.plan/v1");
    let ledger_tables: i64 = t
        .sqlite("dst.db")
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name LIKE 'weftcheck%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ledger_tables, 0, "a dry run writes nothing, not even the ledger");

    // ---- the advisor: public advice from the descriptors, and a check of two saved connections
    let r = t.req(&anon, "GET", "/api/v1/connectors/postgres/sqlite", None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(r.json()["format"], "weftcheck.advice/v1");
    assert_eq!(r.json()["status"], "supported");
    assert_eq!(
        t.req(&anon, "GET", "/api/v1/connectors/redis/postgres", None)
            .await
            .json()["status"],
        "refused"
    );
    assert_eq!(
        t.req(&anon, "GET", "/api/v1/connectors/nope/sqlite", None).await.status,
        StatusCode::NOT_FOUND
    );
    let check = json!({"source_id": src_id, "destination_id": dst_id});
    assert_eq!(
        t.req(&anon, "POST", "/api/v1/advisor/check", Some(check.clone()))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    let r = t.req(&admin, "POST", "/api/v1/advisor/check", Some(check)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let c = r.json();
    assert_eq!(c["advice"]["status"], "supported", "{c}");
    assert_eq!(c["draft"]["matched"][0]["table"], "customers", "{c}");
    assert_eq!(c["plan"]["format"], "weftcheck.plan/v1", "{c}");
    let ledger_tables: i64 = t
        .sqlite("dst.db")
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name LIKE 'weftcheck%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ledger_tables, 0, "the advisor check writes nothing");

    // ---- the explorer: metadata only, searched and paged on the server
    t.sqlite("src.db")
        .execute_batch("CREATE TABLE orders (id INTEGER PRIMARY KEY, customer INTEGER REFERENCES customers(id));")
        .unwrap();
    let r = t
        .req(
            &admin,
            "GET",
            &format!("/api/v1/connections/{src_id}/schema?limit=1"),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let s = r.json();
    assert_eq!(
        (s["total"].as_u64(), s["matched"].as_u64(), s["limit"].as_u64()),
        (Some(2), Some(2), Some(1)),
        "{s}"
    );
    assert_eq!(s["tables"].as_array().unwrap().len(), 1);
    assert_eq!(s["engine"], "sqlite");
    let r = t
        .req(
            &admin,
            "GET",
            &format!("/api/v1/connections/{src_id}/schema?q=ORD&offset=0"),
            None,
        )
        .await;
    let s = r.json();
    assert_eq!(s["matched"], 1, "{s}");
    assert_eq!(s["tables"][0]["name"], "orders");
    assert_eq!(s["tables"][0]["foreign_keys"][0]["parent_table"], "customers");
    let r = t
        .req(&anon, "GET", &format!("/api/v1/connections/{src_id}/schema"), None)
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // ---- the mapper: functions from the core, blocks written and placed by the server
    let f = t.req(&anon, "GET", "/api/v1/functions", None).await.json();
    assert!(f["one_argument"].as_array().unwrap().contains(&json!("lower")), "{f}");
    let body =
        "version = 1\n\n[[target]]\ntable = \"customers\"\nfrom = \"customers\"\n[target.columns]\nid = \"id\"\n";
    let r = t
        .req(
            &admin,
            "POST",
            "/api/v1/mapping/target",
            Some(json!({"body": body, "table": "customers", "from": "customers", "ignore": ["password_hash"],
                "columns": [{"name": "id", "column": "id"}, {"name": "email", "column": "email", "function": "lower"}]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let new_body = r.json()["body"].as_str().unwrap().to_string();
    assert_eq!(new_body.matches("[[target]]").count(), 1, "{new_body}");
    assert!(new_body.contains("email = \"lower(email)\""), "{new_body}");
    let r = t
        .req(
            &admin,
            "POST",
            "/api/v1/mapping/target",
            Some(json!({"body": body, "table": "customers", "from": "customers", "columns": [{"name": "id", "column": "id", "function": "substr"}]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.text);
    assert!(r.text.contains("not a one-argument function"), "{}", r.text);
    let r = t
        .req(
            &admin,
            "POST",
            "/api/v1/mapping/target",
            Some(json!({"body": "[source]\nengine = \"sqlite\"", "table": "x", "from": "x", "columns": []})),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::BAD_REQUEST,
        "a body may not name connections: {}",
        r.text
    );
    let p = t
        .req(
            &admin,
            "POST",
            &format!("/api/v1/migrations/{mid}/preview"),
            Some(json!({"limit": 2})),
        )
        .await;
    assert_eq!(p.status, StatusCode::OK, "{}", p.text);
    let p = p.json();
    assert_eq!(p["rows"].as_array().unwrap().len(), 2);
    assert_eq!(
        p["rows"][0]["result"]["values"]["email"]["text"], "a@x.org",
        "the core transformed it: {p}"
    );
    assert_eq!(p["rows"][0]["result"]["values"]["password_hash"]["masked"], true);
    assert!(
        !p.to_string().contains("\"h1\""),
        "masked columns never leave the server"
    );

    // ---- a run needs confirmation, then copies and verifies
    let r = t
        .req(
            &admin,
            "POST",
            &format!("/api/v1/migrations/{mid}/jobs"),
            Some(json!({"kind": "run"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_REQUIRED, "{}", r.text);
    let r = t
        .req(
            &admin,
            "POST",
            &format!("/api/v1/migrations/{mid}/jobs"),
            Some(json!({"kind": "run", "confirm": "customers"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.text);
    let job = t.finish(&admin, r.json()["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["status"], "succeeded", "{job}");
    assert_eq!(
        (job["rows_written"].as_i64(), job["verification"].as_str()),
        (Some(3), Some("passed"))
    );
    assert_eq!(
        job["progress"][0]["rows_written"], 3,
        "progress is the committed batches: {job}"
    );
    let jid = job["id"].as_i64().unwrap();
    let ev = t
        .req(&admin, "GET", &format!("/api/v1/jobs/{jid}/events"), None)
        .await
        .json();
    let names: Vec<&str> = ev["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["name"].as_str())
        .collect();
    assert!(
        names.contains(&"batch_committed")
            && names.contains(&"verification_finished")
            && names.last() == Some(&"job_finished"),
        "{names:?}"
    );
    let csv = t
        .req(&admin, "GET", &format!("/api/v1/jobs/{jid}/report?format=csv"), None)
        .await;
    assert!(
        csv.text.starts_with("section,")
            && csv.headers[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/csv")
    );
    let html = t
        .req(&admin, "GET", &format!("/api/v1/jobs/{jid}/report?format=html"), None)
        .await;
    assert!(html.text.contains("<!DOCTYPE html>") && html.text.contains("passed"));
    let stream = t.req(&admin, "GET", &format!("/api/v1/jobs/{jid}/stream"), None).await;
    assert!(
        stream.text.contains("event: events") && stream.text.contains("event: end"),
        "{}",
        stream.text
    );
    let hist = t
        .req(&admin, "GET", &format!("/api/v1/migrations/{mid}/history"), None)
        .await
        .json();
    assert_eq!(hist["runs"][0]["status"], "completed", "{hist}");

    // ---- tampering is caught: a verification never reports success when checks fail
    t.sqlite("dst.db")
        .execute("UPDATE customers SET email = 'tampered@x.org' WHERE id = 2", [])
        .unwrap();
    let r = t
        .req(
            &admin,
            "POST",
            &format!("/api/v1/migrations/{mid}/jobs"),
            Some(json!({"kind": "verify"})),
        )
        .await;
    let v = t.finish(&admin, r.json()["job_id"].as_i64().unwrap()).await;
    assert_eq!(v["status"], "verification_failed", "{v}");
    assert_ne!(v["verification"], "passed");
    let page = t
        .req(
            &admin,
            "GET",
            &format!("/api/v1/jobs?migration_id={mid}&limit=1&has_report=true"),
            None,
        )
        .await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    let page = page.json();
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let cursor = page["next_cursor"].as_i64().expect("a second page");
    let rest = t
        .req(&admin, "GET", &format!("/api/v1/jobs?limit=50&cursor={cursor}"), None)
        .await
        .json();
    assert!(
        rest["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|j| j["id"].as_i64().unwrap() < cursor)
    );
    let ev = t.req(&admin, "GET", "/api/v1/events?limit=3&level=info", None).await;
    assert_eq!(
        (ev.status, ev.json()["items"].as_array().unwrap().len()),
        (StatusCode::OK, 3)
    );

    // ---- schedules never stack runs
    let r = t
        .req(
            &admin,
            "POST",
            "/api/v1/schedules",
            Some(json!({"migration_id": mid, "kind": "run", "interval_minutes": 60})),
        )
        .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_REQUIRED);
    let r = t
        .req(
            &admin,
            "POST",
            "/api/v1/schedules",
            Some(json!({"migration_id": mid, "kind": "verify", "interval_minutes": 60, "start_in_minutes": 0})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
    let sid = r.json()["id"].as_i64().unwrap();
    {
        let mut db = t.state.db();
        // An active job of the migration: the due schedule must skip, not queue a second one.
        assert!(matches!(
            crate::jobs::enqueue(&mut db, mid, "verify", "test", None).unwrap(),
            crate::jobs::Enqueued::Job(_)
        ));
        assert!(matches!(
            crate::jobs::enqueue(&mut db, mid, "run", "test", None).unwrap(),
            crate::jobs::Enqueued::Busy(_)
        ));
        db.execute("UPDATE jobs SET status = 'running' WHERE status = 'queued'", [])
            .unwrap();
    }
    crate::jobs::tick(&t.state).unwrap();
    let s = t.req(&admin, "GET", "/api/v1/schedules", None).await.json();
    assert!(
        s["items"][0]["last_outcome"].as_str().unwrap().starts_with("skipped"),
        "{s}"
    );
    let r = t
        .req(
            &admin,
            "POST",
            &format!("/api/v1/migrations/{mid}/jobs"),
            Some(json!({"kind": "run", "confirm": "customers"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "runs never overlap");
    t.state
        .db()
        .execute("UPDATE jobs SET status = 'failed' WHERE status = 'running'", [])
        .unwrap();
    t.state
        .db()
        .execute("UPDATE schedules SET next_run_at = 0 WHERE id = ?1", [sid])
        .unwrap();
    crate::jobs::tick(&t.state).unwrap();
    let s = t.req(&admin, "GET", "/api/v1/schedules", None).await.json();
    assert!(
        s["items"][0]["last_outcome"].as_str().unwrap().contains("queued"),
        "{s}"
    );

    // ---- overview is computed from what happened
    let o = t.req(&admin, "GET", "/api/v1/overview", None).await.json();
    assert_eq!(
        (o["connections"].as_i64(), o["migrations"].as_i64()),
        (Some(3), Some(1))
    );
    assert_eq!(o["last_30_days"]["rows_written"], 3, "{o}");
    assert_eq!(o["last_30_days"]["verifications_passed"], 1);

    // ---- roles, forced password change, lockout
    let r = t
        .req(
            &admin,
            "POST",
            "/api/v1/users",
            Some(json!({"username": "viv", "role": "viewer", "password": "temporary password 1"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text);
    let (r, viewer) = t.login("viv", "temporary password 1", "10.0.0.2").await;
    assert_eq!(r.json()["user"]["must_change_password"], true);
    let r = t.req(&viewer, "GET", "/api/v1/connections", None).await;
    assert_eq!(r.json()["error"]["code"], "password_change_required");
    let r = t
        .req(
            &viewer,
            "POST",
            "/api/v1/auth/password",
            Some(json!({"current_password": "temporary password 1", "new_password": "viewer password 22"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{}", r.text);
    assert_eq!(
        t.req(&viewer, "GET", "/api/v1/connections", None).await.status,
        StatusCode::OK
    );
    let r = t
        .req(&viewer, "POST", "/api/v1/connections", Some(mk("v", "v.db")))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "viewers cannot change anything");
    let r = t
        .req(
            &viewer,
            "POST",
            &format!("/api/v1/migrations/{mid}/jobs"),
            Some(json!({"kind": "verify"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "viewers cannot run jobs");
    assert_eq!(
        t.req(&viewer, "GET", "/api/v1/audit", None).await.status,
        StatusCode::FORBIDDEN
    );
    for _ in 0..5 {
        assert_eq!(
            t.login("viv", "wrong password!!", "10.0.0.3").await.0.status,
            StatusCode::UNAUTHORIZED
        );
    }
    let (r, _) = t.login("viv", "viewer password 22", "10.0.0.4").await;
    assert_eq!(
        r.status,
        StatusCode::UNAUTHORIZED,
        "locked after 5 failures, even with the right password"
    );
    let (r, _) = t.login("nobody", "whatever password", "10.0.0.4").await;
    assert_eq!(
        r.json()["error"]["code"],
        "invalid_credentials",
        "unknown users get the same answer"
    );
    for _ in 0..10 {
        t.login("x", "y", "10.0.0.9").await;
    }
    assert_eq!(
        t.login("x", "y", "10.0.0.9").await.0.status,
        StatusCode::TOO_MANY_REQUESTS
    );

    // ---- destructive actions: typed confirmation; logout ends the session
    let r = t
        .req(
            &admin,
            "DELETE",
            &format!("/api/v1/migrations/{mid}"),
            Some(json!({"confirm": "wrong"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::PRECONDITION_REQUIRED);
    let audit = t.req(&admin, "GET", "/api/v1/audit?limit=200", None).await;
    assert!(
        !audit.text.contains("s3cr3t-Value") && !audit.text.contains("viewer password 22"),
        "no secrets in the audit log"
    );
    let backup = t.req(&admin, "GET", "/api/v1/backup", None).await;
    assert!(backup.text.contains("\"had_password\": true") && !backup.text.contains("s3cr3t-Value"));
    assert_eq!(
        t.req(&admin, "POST", "/api/v1/auth/logout", None).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        t.req(&admin, "GET", "/api/v1/auth/me", None).await.status,
        StatusCode::UNAUTHORIZED
    );
}
