//! SQL Server for integration tests (docs/testing.md § Database servers in tests).
//!
//! SQL Server has no portable build to start from a directory: tests use an existing server given by
//! `WEFTCHECK_MSSQL_URL` (`sa@host:port`) with the administrator password in `WEFTCHECK_MSSQL_SA_PASSWORD`, as the CI
//! container provides. Each test database gets a random suffix, UTF-8 default collation and snapshot isolation, and
//! is dropped afterwards. `WEFTCHECK_REQUIRE_MSSQL=1` turns a missing server into a failure.

use std::cell::RefCell;
use tiberius::{AuthMethod, Client, ColumnData, Config, EncryptionLevel};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

/// The login tests connect as: SQL authentication, least privilege (see `create_database`).
pub const TEST_USER: &str = "weft";
pub const TEST_PASSWORD: &str = "weft-Test-pw-1";

pub struct MsServer {
    host: String,
    port: u16,
    sa_password: String,
    rt: tokio::runtime::Runtime,
    created: RefCell<Vec<String>>,
}

type Conn = Client<Compat<TcpStream>>;

impl MsServer {
    /// The configured server, or `None` (with a notice) when none is configured and none is required.
    pub fn start() -> Option<MsServer> {
        let url = std::env::var("WEFTCHECK_MSSQL_URL").ok().filter(|v| !v.is_empty());
        let Some(url) = url else {
            if std::env::var("WEFTCHECK_REQUIRE_MSSQL").as_deref() == Ok("1") {
                panic!("WEFTCHECK_REQUIRE_MSSQL=1 but no SQL Server is configured (WEFTCHECK_MSSQL_URL)");
            }
            eprintln!(
                "SKIPPED: no SQL Server — set WEFTCHECK_MSSQL_URL and WEFTCHECK_MSSQL_SA_PASSWORD to run this test"
            );
            return None;
        };
        let (user, hostport) = url.split_once('@').expect("URL is sa@host:port");
        assert_eq!(user, "sa", "the test server URL must name sa");
        let (host, port) = hostport.rsplit_once(':').expect("URL is sa@host:port");
        let server = MsServer {
            host: host.into(),
            port: port.parse().expect("port"),
            sa_password: std::env::var("WEFTCHECK_MSSQL_SA_PASSWORD").expect("WEFTCHECK_MSSQL_SA_PASSWORD"),
            rt: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime"),
            created: Default::default(),
        };
        server.wait_ready();
        server.exec(
            "master",
            &format!(
                "IF SUSER_ID(N'{TEST_USER}') IS NULL CREATE LOGIN [{TEST_USER}] WITH PASSWORD = N'{TEST_PASSWORD}', \
                 CHECK_POLICY = OFF"
            ),
        );
        Some(server)
    }

    fn connect(&self, db: &str) -> Result<Conn, String> {
        let mut cfg = Config::new();
        cfg.host(&self.host);
        cfg.port(self.port);
        cfg.database(db);
        cfg.authentication(AuthMethod::sql_server("sa", &self.sa_password));
        cfg.encryption(EncryptionLevel::Required);
        cfg.trust_cert();
        self.rt.block_on(async {
            let tcp = TcpStream::connect(cfg.get_addr()).await.map_err(|e| e.to_string())?;
            Client::connect(cfg, tcp.compat_write())
                .await
                .map_err(|e| e.to_string())
        })
    }

    fn wait_ready(&self) {
        let start = std::time::Instant::now();
        loop {
            match self.connect("master") {
                Ok(_) => return,
                Err(e) if start.elapsed().as_secs() > 120 => panic!("SQL Server did not accept connections: {e}"),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(500)),
            }
        }
    }

    /// Runs a T-SQL batch as sa in `db`.
    pub fn exec(&self, db: &str, sql: &str) {
        let mut c = self.connect(db).expect("connect as sa");
        self.rt.block_on(async {
            let r = match c.simple_query(sql).await {
                Ok(s) => s.into_results().await.map(|_| ()),
                Err(e) => Err(e),
            };
            r.unwrap_or_else(|e| panic!("SQL failed: {e}\n{sql}"));
        });
    }

    /// The first column of the first row, as an integer.
    pub fn scalar_i64(&self, db: &str, sql: &str) -> i64 {
        let mut c = self.connect(db).expect("connect as sa");
        self.rt.block_on(async {
            let row = c
                .simple_query(sql)
                .await
                .expect("query")
                .into_row()
                .await
                .expect("query")
                .expect("a row");
            match row.into_iter().next() {
                Some(ColumnData::I64(Some(v))) => v,
                Some(ColumnData::I32(Some(v))) => i64::from(v),
                Some(ColumnData::I16(Some(v))) => i64::from(v),
                Some(ColumnData::U8(Some(v))) => i64::from(v),
                Some(ColumnData::Bit(Some(v))) => i64::from(v),
                other => panic!("not an integer: {other:?}"),
            }
        })
    }

    /// A fresh database (UTF-8 default collation, snapshot isolation allowed) where the test login may read and
    /// insert in `dbo` and create the ledger schema and its tables, and nothing else.
    pub fn create_database(&self, prefix: &str) -> String {
        let name = format!("{prefix}_{:08x}", rand_u32());
        self.exec(
            "master",
            &format!(
                "CREATE DATABASE [{name}] COLLATE Latin1_General_100_CI_AS_SC_UTF8; \
                 ALTER DATABASE [{name}] SET ALLOW_SNAPSHOT_ISOLATION ON"
            ),
        );
        self.created.borrow_mut().push(name.clone());
        self.exec(
            &name,
            &format!(
                "CREATE USER [{TEST_USER}] FOR LOGIN [{TEST_USER}]; \
                 GRANT SELECT, INSERT ON SCHEMA::dbo TO [{TEST_USER}]; \
                 GRANT CREATE SCHEMA, CREATE TABLE TO [{TEST_USER}]"
            ),
        );
        name
    }

    /// A spec URL for a database, as the test login.
    pub fn url(&self, db: &str) -> String {
        format!("sqlserver://{TEST_USER}@{}:{}/{db}", self.host, self.port)
    }
}

fn rand_u32() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u8(0);
    h.finish() as u32
}

impl Drop for MsServer {
    fn drop(&mut self) {
        for db in self.created.borrow().iter() {
            if let Ok(mut c) = self.connect("master") {
                let sql =
                    format!("ALTER DATABASE [{db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{db}]");
                self.rt.block_on(async {
                    if let Ok(s) = c.simple_query(sql).await {
                        let _ = s.into_results().await;
                    }
                });
            }
        }
    }
}
