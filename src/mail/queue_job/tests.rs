use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use laravel::Application;
use laravel::context::add_hidden;
use laravel::crypt::{Cipher, Encrypter};
use laravel::time::ExactDuration;

use super::*;
use crate::backend::{BackendError, BoxFuture};
use crate::mail::{MailTransport, Resolved, Sender, TenantMailSettings};
use crate::middleware::{ConnectionSettings, test_support::serial};
use crate::pool::tests::tenant;
use crate::pool::{PoolBudget, PoolLimits};
use crate::queue::{JobPolicy, TenantLoader};
use crate::scope::scope_for_tests as sc;
use crate::secret::Secret;
use crate::tenant::{Tenant, TenantId, TenantStatus};

type Sent = Arc<Mutex<Vec<(String, String, String)>>>;

struct Collect(Sent);

impl MailSink for Collect {
    fn deliver(&self, mail: &Resolved) -> Result<(), String> {
        self.0.lock().unwrap().push((
            mail.tenant.to_string(),
            mail.sender.address.clone(),
            mail.message.subject.clone(),
        ));
        Ok(())
    }
}

struct Fixture(HashMap<String, Tenant>);

impl TenantLoader for Fixture {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move { Ok(self.0.get(id.as_str()).cloned()) })
    }
}

fn settings(from: &str) -> TenantMailSettings {
    let transport = MailTransport::Resend {
        api_key: Secret::new("re_job_secret"),
        endpoint: None,
    };
    let sender = Sender {
        address: from.into(),
        name: None,
    };
    TenantMailSettings::new(sender, transport).unwrap()
}

fn mailers() -> TenantMailers {
    let mut m = TenantMailers::new();
    for id in ["a", "b", "sus"] {
        m.set(
            TenantId::new(id).unwrap(),
            settings(&format!("{id}@{id}.test")),
        );
    }
    m
}

fn msg() -> Outgoing {
    Outgoing {
        to: vec!["u@x.test".into()],
        subject: "Hi".into(),
        text: "Secret body".into(),
    }
}

static SENT: LazyLock<Sent> = LazyLock::new(Sent::default);

fn create() -> Application {
    let mut suspended = tenant("sus");
    suspended.status = TenantStatus::Suspended;
    let tenants = [tenant("a"), tenant("b"), suspended]
        .into_iter()
        .map(|t| (t.id.as_str().to_owned(), t))
        .collect();
    let settings = ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    };
    let pools = PoolBudget::new(PoolLimits::new(4, 300, 100).unwrap());
    let runtime = TenantJobRuntime::new(Arc::new(Fixture(tenants)), pools, settings)
        .with_policy(JobPolicy::default());
    let service = TenantMailService::new(mailers(), Collect(SENT.clone()));
    Application::configure()
        .with_envs([("APP_KEY", Encrypter::generate_key(Cipher::Aes256Cbc))])
        .with_services(move |app| {
            app.instance(runtime);
            app.instance(service);
        })
        .create()
}

fn sent() -> Vec<(String, String, String)> {
    SENT.lock().unwrap().clone()
}

/// Runs `queue_tenant_mail` for `scope_id` on the `sync` connection, as a request would.
async fn send(
    app: &Application,
    scope_id: &'static str,
    marker: Option<&'static str>,
) -> Result<(), String> {
    app.scope(async move || {
        if let Some(marker) = marker {
            add_hidden(TENANT_MARKER, marker);
        }
        let job = TenantMailJob {
            tenant: scope_id.to_owned(),
            sealed: laravel::crypt::encrypt((&msg().to, &msg().subject, &msg().text)).unwrap(),
        };
        laravel::queue::dispatch_sync(job)
            .await
            .map_err(|e| e.to_string())
    })
    .await
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn queued_mail_goes_to_the_tenant_queue_sealed_and_stamped(app: Application) {
    let _serial = serial();
    let fake = laravel::queue::fake();
    app.scope(async move || {
        queue_tenant_mail(&sc("a"), &mailers(), msg())
            .await
            .unwrap();
        let none = queue_tenant_mail(&sc("zzz"), &mailers(), msg()).await;
        assert!(none.unwrap_err().to_string().contains("no mail settings"));
    })
    .await;
    fake.assert_pushed_times::<TenantMailJob>(1);
    fake.assert_pushed_where::<TenantMailJob>(|p| {
        p.queue() == "tenant-a"
            && p.job().tenant == "a"
            && !p.job().sealed.contains("Secret body")
            && !format!("{:?}", p.job()).contains("Secret body")
    });
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn worker_sends_with_the_marker_tenants_sender(app: Application) {
    let _serial = serial();
    SENT.lock().unwrap().clear();
    send(&app, "a", Some("a")).await.unwrap();
    send(&app, "b", Some("b")).await.unwrap();
    let got = sent();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0], ("a".into(), "a@a.test".into(), "Hi".into()));
    assert_eq!(got[1], ("b".into(), "b@b.test".into(), "Hi".into()));
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn worker_refuses_missing_foreign_unknown_or_suspended_tenants(app: Application) {
    let _serial = serial();
    SENT.lock().unwrap().clear();
    let cases = [
        ("a", None, "no tenant"),
        ("a", Some("b"), "another tenant"),
        ("ghost", Some("ghost"), "unknown tenant"),
        ("sus", Some("sus"), "not active"),
        ("a", Some("A/../b"), "invalid"),
    ];
    for (tenant, marker, reason) in cases {
        let err = send(&app, tenant, marker).await.unwrap_err();
        assert!(err.contains(reason), "{tenant} {marker:?}: {err}");
    }
    assert!(sent().is_empty(), "no refused mail was sent");
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_tampered_payload_is_refused(app: Application) {
    let _serial = serial();
    SENT.lock().unwrap().clear();
    let err = app
        .scope(async || {
            add_hidden(TENANT_MARKER, "a");
            let job = TenantMailJob {
                tenant: "a".into(),
                sealed: "not-sealed".into(),
            };
            laravel::queue::dispatch_sync(job)
                .await
                .map_err(|e| e.to_string())
        })
        .await
        .unwrap_err();
    assert!(err.contains("cannot be opened"), "{err}");
    assert!(sent().is_empty());
}
