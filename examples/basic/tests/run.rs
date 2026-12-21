//! Runs the built demo binary in a fresh temp directory and checks what each tenant got back.
//! Port 9191 must be free. The test prints no configuration or secrets.

use std::path::PathBuf;
use std::process::Command;

/// A scratch working directory that is removed when dropped, even if an assertion fails.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn line_for<'a>(stdout: &'a str, domain: &str) -> &'a str {
    stdout
        .lines()
        .find(|l| l.starts_with(&format!("GET http://{domain}/api/tenant")))
        .unwrap_or_else(|| panic!("no output line for {domain}:\n{stdout}"))
}

#[test]
fn each_tenant_gets_its_own_data_and_unknown_domain_is_refused() {
    let dir = std::env::temp_dir().join(format!("tenancy-pro-basic-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let scratch = Scratch(dir);

    let output = Command::new(env!("CARGO_BIN_EXE_basic"))
        .current_dir(&scratch.0)
        .output()
        .expect("run the basic example");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

    assert!(
        output.status.success(),
        "exit {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status.code()
    );

    let acme = line_for(&stdout, "acme.example.test");
    assert!(acme.contains("200"), "{acme}");
    assert!(
        acme.contains(r#""tenant":"acme""#) && acme.contains("Acme Corporation"),
        "{acme}"
    );
    assert!(
        !acme.contains("globex") && !acme.contains("Globex"),
        "acme leaked globex data: {acme}"
    );

    let globex = line_for(&stdout, "globex.example.test");
    assert!(globex.contains("200"), "{globex}");
    assert!(
        globex.contains(r#""tenant":"globex""#) && globex.contains("Globex Industries"),
        "{globex}"
    );
    assert!(
        !globex.contains("acme") && !globex.contains("Acme"),
        "globex leaked acme data: {globex}"
    );

    let unknown = line_for(&stdout, "unknown.example.test");
    assert!(unknown.contains("404"), "{unknown}");
    assert!(
        !unknown.contains("Acme Corporation") && !unknown.contains("Globex Industries"),
        "{unknown}"
    );
}
