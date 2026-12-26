//! TLS against a real PostgreSQL server with generated certificates: verify-full checks the chain and the host,
//! require only encrypts, and nothing falls back to plaintext.

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use std::path::Path;
use weftcheck_core::adapter::Source;
use weftcheck_core::model::{Engine, Value};
use weftcheck_core::spec::{Endpoint, Location, TlsMode, parse_pg_url};
use weftcheck_postgres::PgSource;
use weftcheck_testkit::PgCluster;

fn endpoint(pg: &PgCluster, tls: TlsMode, ca_file: Option<&Path>) -> Endpoint {
    Endpoint {
        engine: Engine::Postgres,
        location: Location::Server(parse_pg_url(&pg.url("postgres")).unwrap()),
        password_env: None,
        schema: "public".into(),
        ledger_schema: "weftcheck".into(),
        password: None,
        tls,
        ca_file: ca_file.map(Path::to_path_buf),
        keyspaces: Default::default(),
    }
}

/// Installs a server certificate for `names`, signed by `ca`, and turns SSL on.
fn install_cert(pg: &PgCluster, ca: &CertifiedIssuer<'_, KeyPair>, names: &[&str]) {
    let key = KeyPair::generate().unwrap();
    let cert = CertificateParams::new(names.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        .unwrap()
        .signed_by(&key, ca)
        .unwrap();
    std::fs::write(pg.data_dir().join("server.crt"), cert.pem()).unwrap();
    let key_file = pg.data_dir().join("server.key");
    std::fs::write(&key_file, key.serialize_pem()).unwrap();
    // On Unix PostgreSQL ignores a key file others can read: SSL stays off while `SHOW ssl` says on.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let loaded = |pg: &PgCluster| -> (String, String) {
        let row = pg
            .client("postgres")
            .query_one("SELECT pg_conf_load_time()::text, current_setting('ssl')", &[])
            .unwrap();
        (row.get(0), row.get(1))
    };
    let before = loaded(pg).0;
    pg.exec("postgres", "ALTER SYSTEM SET ssl = on");
    pg.exec("postgres", "SELECT pg_reload_conf()");
    // Reload is asynchronous: wait until the server has reloaded (the new certificate with it) with ssl on.
    for _ in 0..50 {
        let (at, ssl) = loaded(pg);
        if at != before && ssl == "on" {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("ssl did not turn on:\n{}", pg.log());
}

fn uses_ssl(src: &mut PgSource) -> bool {
    matches!(
        src.query_scalar("SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()")
            .unwrap(),
        Value::Bool(true)
    )
}

fn connect_error(ep: &Endpoint) -> String {
    match PgSource::connect(ep) {
        Ok(_) => panic!("connection must fail with tls = {:?}", ep.tls),
        Err(e) => e.message,
    }
}

#[test]
fn tls_modes_against_a_real_server() {
    let Some(pg) = PgCluster::start() else { return };
    let dir = tempfile::tempdir().unwrap();

    // No TLS on the server: requiring it fails instead of falling back to plaintext.
    let e = connect_error(&endpoint(&pg, TlsMode::Require, None));
    assert!(e.to_lowercase().contains("tls") || e.contains("SSL"), "{e}");

    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = CertifiedIssuer::self_signed(ca_params, KeyPair::generate().unwrap()).unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, ca.pem()).unwrap();
    install_cert(&pg, &ca, &["127.0.0.1", "localhost"]);

    // verify-full with the CA: encrypted and authenticated.
    let mut src =
        PgSource::connect(&endpoint(&pg, TlsMode::VerifyFull, Some(&ca_file))).expect("verify-full with ca_file");
    assert!(uses_ssl(&mut src));
    drop(src);

    // verify-full without the CA: the server is not trusted.
    let e = connect_error(&endpoint(&pg, TlsMode::VerifyFull, None));
    assert!(e.contains("certificate") || e.contains("UnknownIssuer"), "{e}");

    // require: encrypted without verification.
    let mut src = PgSource::connect(&endpoint(&pg, TlsMode::Require, None)).expect("require");
    assert!(uses_ssl(&mut src));
    drop(src);

    // A certificate for another host fails verify-full even from a trusted CA.
    install_cert(&pg, &ca, &["db.example"]);
    let e = connect_error(&endpoint(&pg, TlsMode::VerifyFull, Some(&ca_file)));
    assert!(e.contains("certificate") || e.contains("NotValidForName"), "{e}");

    // A missing or empty ca_file is a precondition error, not a silent fallback to system roots.
    let missing = dir.path().join("missing.pem");
    assert!(connect_error(&endpoint(&pg, TlsMode::VerifyFull, Some(&missing))).contains("cannot read ca_file"));
    let empty = dir.path().join("empty.pem");
    std::fs::write(&empty, "").unwrap();
    assert!(connect_error(&endpoint(&pg, TlsMode::VerifyFull, Some(&empty))).contains("no certificates"));
}
