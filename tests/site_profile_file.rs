//! SITE-001-F1: `FileSiteSource` reads `site/profile.txt` strictly. Every unusable file is "no
//! profile" (`None`), which the site answers with the canonical 404.

use std::convert::Infallible;
use std::future::Future;
use std::path::PathBuf;
use std::task::{Context, Poll, Waker};

use laravel_rust_tenancy_pro::queue::{JobPolicy, run_in_tenant};
use laravel_rust_tenancy_pro::scope::TenantScope;
use laravel_rust_tenancy_pro::site::{FileSiteSource, MAX_PROFILE_BYTES, PROFILE_FILE, SiteSource};
use laravel_rust_tenancy_pro::storage::StorageSettings;
use laravel_rust_tenancy_pro::{
    DatabaseName, Secret, Tenant, TenantDatabase, TenantId, TenantStatus,
};

fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

fn scope(id: &str) -> TenantScope {
    let t = Tenant {
        id: TenantId::new(id).unwrap(),
        status: TenantStatus::Active,
        database: TenantDatabase {
            host: "localhost".into(),
            name: DatabaseName::new("t").unwrap(),
            username: "u".into(),
            password: Secret::new("p"),
            engine: None,
        },
    };
    let context = block_on(run_in_tenant(
        Some(id),
        JobPolicy::default(),
        |_| async { Ok::<_, Infallible>(Some(t)) },
        |ctx| async move { ctx },
    ))
    .unwrap();
    TenantScope::of(&context).unwrap()
}

/// Writes `bytes` as the profile of tenant `acme` in a fresh root and reads it back.
fn read(name: &str, bytes: &[u8]) -> Option<laravel_rust_tenancy_pro::site::SiteProfile> {
    let base: PathBuf =
        std::env::temp_dir().join(format!("af-mt-profile-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let file = base.join("acme/files").join(PROFILE_FILE);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, bytes).unwrap();
    FileSiteSource::new(StorageSettings::Local { base }).profile(&scope("acme"))
}

const VALID: &str = "title: Acme\nprimary: #f00\nbackground: #fff\n";

/// `VALID` followed by a `#` comment line, padded so the whole file is exactly `len` bytes.
fn padded(len: u64) -> Vec<u8> {
    let mut text = format!("{VALID}#");
    let pad = len as usize - text.len();
    text.push_str(&"x".repeat(pad));
    assert_eq!(text.len() as u64, len);
    text.into_bytes()
}

#[test]
fn crlf_file_parses() {
    let p = read(
        "crlf",
        b"title: Acme\r\nprimary: #f00\r\nbackground: #fff\r\n",
    )
    .unwrap();
    assert_eq!(p.title(), "Acme");
}

#[test]
fn duplicate_title_in_a_file_is_no_profile() {
    assert!(read("dup-ok", VALID.as_bytes()).is_some());
    assert_eq!(
        read("dup", format!("{VALID}title: Other\n").as_bytes()),
        None
    );
}

#[test]
fn a_file_of_exactly_the_limit_is_accepted_and_one_byte_more_is_refused() {
    let at_limit = read("limit-at", &padded(MAX_PROFILE_BYTES)).unwrap();
    assert_eq!(at_limit.title(), "Acme");
    assert_eq!(read("limit-over", &padded(MAX_PROFILE_BYTES + 1)), None);
}

#[test]
fn non_utf8_bytes_are_no_profile() {
    let mut bytes = VALID.as_bytes().to_vec();
    bytes.extend_from_slice(b"# \xff\xfe\n");
    assert_eq!(read("utf8", &bytes), None);
}
