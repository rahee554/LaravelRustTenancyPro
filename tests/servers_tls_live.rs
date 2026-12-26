//! Live MySQL 8: a tenant on a registered server is opened only with that server's own certificate
//! authority, and only while the server is trusted.
//!
//! The test makes two certificate authorities with `openssl` in the temporary directory and gives
//! the server certificates of them while it runs (`SET GLOBAL ssl_*`, `ALTER INSTANCE RELOAD TLS`).
//! It puts the server's own files back at the end. Use a throw-away server.
//!
//! Needs `openssl`, `TENANCY_PRO_TEST_MYSQL_URL` with the host `127.0.0.1` (the registered server is
//! the same one under the name `localhost`), its password also in `TENANCY_PRO_SERVER_LIVE_PASSWORD`,
//! 32 characters or more in `TENANCY_PRO_REGISTRY_KEY`, and
//! `cargo test --features mysql --test servers_tls_live -- --ignored`.
//! It makes and drops the databases `tp_tls_central` and `tp_tls_acme`.

#![cfg(feature = "mysql")]

use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::Command;

use futures_util::FutureExt;
use laravel::Application;

#[path = "identity_live/mysql_app.rs"]
mod mysql_app;

use mysql_app::{URL, app, fails, page, passes, prepare, sql, value};

const CENTRAL: &str = "tp_tls_central";
const FILES: [&str; 3] = ["ssl_ca", "ssl_cert", "ssl_key"];

fn openssl(dir: &Path, args: &[&str]) {
    let run = Command::new("openssl")
        .current_dir(dir)
        // Git for Windows would read `/CN=..` as a path.
        .env("MSYS_NO_PATHCONV", "1")
        .args(args)
        .output()
        .expect("openssl runs");
    assert!(run.status.success(), "openssl {} failed", args[0]);
}

/// The authority `name` and a certificate `cert` of it for `host`.
fn issue(dir: &Path, name: &str, cert: &str, host: &str) {
    let file = |of: &str, end: &str| format!("{of}.{end}");
    let (ca, ca_key) = (file(name, "crt"), file(name, "key"));
    if !dir.join(&ca).exists() {
        let subject = format!("/CN=tp test authority {name}");
        openssl(
            dir,
            &[
                "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-keyout", &ca_key,
                "-out", &ca, "-subj", &subject,
            ],
        );
    }
    let (key, request, out) = (file(cert, "key"), file(cert, "csr"), file(cert, "crt"));
    let subject = format!("/CN={host}");
    openssl(
        dir,
        &[
            "req", "-newkey", "rsa:2048", "-nodes", "-keyout", &key, "-out", &request, "-subj",
            &subject,
        ],
    );
    let names = file(cert, "ext");
    std::fs::write(dir.join(&names), format!("subjectAltName=DNS:{host}\n")).expect("ext file");
    openssl(
        dir,
        &[
            "x509",
            "-req",
            "-in",
            &request,
            "-CA",
            &ca,
            "-CAkey",
            &ca_key,
            "-CAcreateserial",
            "-days",
            "2",
            "-extfile",
            &names,
            "-out",
            &out,
        ],
    );
}

fn text(path: PathBuf) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// The server shows these files' certificate from now on.
async fn serve(app: &Application, files: &[String; 3]) {
    for (name, file) in FILES.iter().zip(files) {
        sql(
            app,
            format!("SET GLOBAL {name} = '{}'", file.replace('\\', "\\\\")),
        )
        .await;
    }
    sql(app, "ALTER INSTANCE RELOAD TLS".to_owned()).await;
}

fn files(dir: &Path, authority: &str, cert: &str) -> [String; 3] {
    [
        text(dir.join(format!("{authority}.crt"))),
        text(dir.join(format!("{cert}.crt"))),
        text(dir.join(format!("{cert}.key"))),
    ]
}

async fn scenario(url: &str, dir: &Path) {
    let make = || app(url, CENTRAL, "true");
    let (first, port) = (make(), url.rsplit_once(':').unwrap().1);
    let port = port.split('/').next().unwrap();
    serve(&first, &files(dir, "right", "good")).await;
    prepare(&first, CENTRAL).await;
    sql(&first, "DROP DATABASE IF EXISTS tp_tls_acme".to_owned()).await;
    let ca = text(dir.join("right.crt"));
    let user = url.split_once("://").unwrap().1.split_once(':').unwrap().0;
    for command in [
        format!(
            "tenancy:server-add live --engine=mysql --host=localhost:{port} --username={user} \
             --password-env=TENANCY_PRO_SERVER_LIVE_PASSWORD --ca-file={ca}"
        ),
        "tenancy:server-trust live".to_owned(),
        "tenant:create acme --domain=acme.example.com --database=tp_tls_acme --server=live"
            .to_owned(),
        "tenant:activate acme".to_owned(),
    ] {
        passes(&first, &command).await;
    }
    let served = (200, "tp_tls_acme".to_owned());
    assert_eq!(page(&first, "/database").await, served);
    let (_, cipher) = page(&first, "/cipher").await;
    assert!(
        cipher.contains("AES") || cipher.contains("CHACHA"),
        "no TLS"
    );

    // The pool stays open; the trust goes and comes back.
    passes(&first, "tenancy:server-distrust live --confirm=live").await;
    assert_eq!(page(&first, "/database").await.0, 500);
    fails(&make(), "tenant:migrate --domain=acme.example.com").await;
    passes(&first, "tenancy:server-trust live").await;
    assert_eq!(page(&first, "/database").await, served);

    // Another authority, then the right one for another host: no new connection is opened.
    for (authority, cert) in [("wrong", "forged"), ("right", "elsewhere")] {
        serve(&first, &files(dir, authority, cert)).await;
        let other = make();
        let status = page(&other, "/database").await.0;
        assert!(status == 503 || status == 500, "{cert}: {status}");
        fails(&other, "tenant:migrate --domain=acme.example.com").await;
        fails(&other, "tenancy:server-check live").await;
    }
    serve(&first, &files(dir, "right", "good")).await;
    let other = make();
    assert_eq!(page(&other, "/database").await, served);
    passes(&other, "tenant:migrate --domain=acme.example.com").await;
    for command in [
        "tenant:suspend acme",
        "tenant:drop acme --confirm=acme --now --no-backup",
        "tenancy:server-remove live --confirm=live",
    ] {
        passes(&other, command).await;
    }
}

#[laravel::test]
#[ignore = "needs live MySQL 8 and openssl: set TENANCY_PRO_TEST_MYSQL_URL"]
async fn a_registered_server_is_opened_only_with_its_own_authority() {
    let url = std::env::var(URL).unwrap_or_else(|_| panic!("set {URL} to run this test"));
    let dir = std::env::temp_dir().join(format!("tp_tls_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a scratch folder");
    issue(&dir, "right", "good", "localhost");
    issue(&dir, "right", "elsewhere", "elsewhere.example.com");
    issue(&dir, "wrong", "forged", "localhost");
    let app = app(&url, CENTRAL, "true");
    let mut before = [String::new(), String::new(), String::new()];
    for (file, name) in before.iter_mut().zip(FILES) {
        let set = value(&app, format!("SELECT @@GLOBAL.{name}")).await;
        *file = set.expect("the server has TLS files of its own");
    }
    let done = AssertUnwindSafe(scenario(&url, &dir)).catch_unwind().await;
    serve(&app, &before).await;
    for name in ["tp_tls_acme", CENTRAL] {
        sql(&app, format!("DROP DATABASE IF EXISTS {name}")).await;
    }
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(panic) = done {
        std::panic::resume_unwind(panic);
    }
}
