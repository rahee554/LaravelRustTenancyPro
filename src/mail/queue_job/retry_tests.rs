//! A failed tenant lookup for a mail job, through the framework's real worker (`queue:work`) on an
//! in-memory driver (`crate::memory_queue`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use laravel::Application;
use laravel::config::queue::{ConnectionConfig, FailedJobs};
use laravel::context::add_hidden;
use laravel::crypt::{Cipher, Encrypter};
use laravel::testing::MakesConsoleRequests;
use laravel::time::ExactDuration;

use super::*;
use crate::backend::{BackendError, BoxFuture};
use crate::mail::{MailTransport, Resolved, Sender, TenantMailSettings};
use crate::memory_queue::{Memory, QUEUE, only_job};
use crate::middleware::{ConnectionSettings, test_support::serial};
use crate::pool::tests::tenant;
use crate::pool::{PoolBudget, PoolLimits};
use crate::queue::{JobPolicy, TenantLoader};
use crate::scope::scope_for_tests as sc;
use crate::secret::Secret;
use crate::tenant::{Tenant, TenantId};

static SENT: LazyLock<Mutex<Vec<String>>> = LazyLock::new(Mutex::default);
/// While set, the loader fails, as during a central database outage.
static CENTRAL_DOWN: AtomicBool = AtomicBool::new(false);

struct Collect;

impl MailSink for Collect {
    fn deliver(&self, mail: &Resolved) -> Result<(), String> {
        SENT.lock().unwrap().push(mail.tenant.to_string());
        Ok(())
    }
}

struct Loader(HashMap<String, Tenant>);

impl TenantLoader for Loader {
    fn load<'a>(&'a self, id: &'a TenantId) -> BoxFuture<'a, Result<Option<Tenant>, BackendError>> {
        Box::pin(async move {
            if CENTRAL_DOWN.load(Ordering::SeqCst) {
                return Err(BackendError::new("central database unreachable"));
            }
            Ok(self.0.get(id.as_str()).cloned())
        })
    }
}

fn mailers() -> TenantMailers {
    let transport = MailTransport::Resend {
        api_key: Secret::new("re_job_secret"),
        endpoint: None,
    };
    let sender = Sender {
        address: "mb@mb.test".into(),
        name: None,
    };
    let mut m = TenantMailers::new();
    for id in ["mb", "ghost"] {
        let settings = TenantMailSettings::new(sender.clone(), transport.clone()).unwrap();
        m.set(TenantId::new(id).unwrap(), settings);
    }
    m
}

fn create() -> Application {
    let tenants = [tenant("mb")]
        .into_iter()
        .map(|t| (t.id.as_str().to_owned(), t))
        .collect();
    let settings = ConnectionSettings {
        acquire_timeout: ExactDuration::default(),
        idle_timeout: ExactDuration::default(),
    };
    let pools = PoolBudget::new(PoolLimits::new(4, 300, 100).unwrap());
    let runtime = TenantJobRuntime::new(Arc::new(Loader(tenants)), pools, settings)
        .with_policy(JobPolicy::default());
    let service = TenantMailService::new(mailers(), Collect);
    Application::configure()
        .with_envs([("APP_KEY", Encrypter::generate_key(Cipher::Aes256Cbc))])
        .with_config(|config, _| {
            config
                .queue
                .add_connection("memory", ConnectionConfig::custom("memory"));
            config.queue.failed = FailedJobs::Discard;
        })
        .with_services(move |app| {
            app.queue()
                .extend("memory", |_, _| async { Ok::<_, laravel::Error>(Memory) });
            app.instance(runtime);
            app.instance(service);
        })
        .create()
}

fn job(id: &str) -> TenantMailJob {
    let m = Outgoing {
        to: vec!["u@x.test".into()],
        subject: "Hi".into(),
        text: "Body".into(),
    };
    TenantMailJob {
        tenant: id.to_owned(),
        sealed: laravel::crypt::encrypt((&m.to, &m.subject, &m.text)).unwrap(),
    }
}

/// Clears the queue and the record, and dispatches a mail job for tenant `id` to the memory queue.
async fn dispatch(app: &Application, id: &'static str) {
    QUEUE.lock().unwrap().clear();
    SENT.lock().unwrap().clear();
    app.scope(async move || {
        add_hidden(TENANT_MARKER, id);
        laravel::queue::dispatch(job(id))
            .on_connection("memory")
            .on_queue(tenant_queue_name(&sc(id)))
            .await
            .unwrap();
    })
    .await;
}

async fn work_one(app: &Application) {
    app.command("queue:work memory --max-jobs 1 --stop-when-empty")
        .await
        .assert_successful();
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_failed_lookup_releases_a_mail_job_and_it_is_sent_later(app: Application) {
    let _serial = serial();
    dispatch(&app, "mb").await;
    CENTRAL_DOWN.store(true, Ordering::SeqCst);
    work_one(&app).await;
    CENTRAL_DOWN.store(false, Ordering::SeqCst);
    let (attempts, released, ended) = only_job();
    assert_eq!((attempts, ended), (1, None), "released, not failed");
    assert!(
        released.len() == 1
            && (Duration::from_millis(2500)..=Duration::from_secs(5)).contains(&released[0]),
        "{released:?}"
    );
    assert!(
        SENT.lock().unwrap().is_empty(),
        "nothing sent without its tenant"
    );

    work_one(&app).await;
    assert_eq!(only_job().2.as_deref(), Some("deleted"), "succeeded");
    assert_eq!(*SENT.lock().unwrap(), ["mb"]);
}

/// `sync` drops released jobs, so there a failed lookup fails the job at once.
#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn a_failed_lookup_fails_a_sync_mail_job(app: Application) {
    let _serial = serial();
    SENT.lock().unwrap().clear();
    CENTRAL_DOWN.store(true, Ordering::SeqCst);
    let result = app
        .scope(async || {
            add_hidden(TENANT_MARKER, "mb");
            laravel::queue::dispatch_sync(job("mb")).await
        })
        .await;
    CENTRAL_DOWN.store(false, Ordering::SeqCst);
    let err = result.unwrap_err().to_string();
    assert!(err.contains("lookup of tenant `mb` failed"), "{err}");
    assert!(
        !err.contains("unreachable"),
        "loader error text hidden: {err}"
    );
    assert!(SENT.lock().unwrap().is_empty());
}

#[allow(clippy::await_holding_lock)]
#[laravel::test(app = create)]
async fn an_unknown_tenant_still_fails_a_mail_job_for_good(app: Application) {
    let _serial = serial();
    dispatch(&app, "ghost").await;
    work_one(&app).await;
    let (attempts, released, ended) = only_job();
    assert_eq!(attempts, 1);
    assert!(released.is_empty(), "not released: {released:?}");
    assert!(ended.is_some_and(|e| e.starts_with("failed")), "failed");
    assert!(SENT.lock().unwrap().is_empty());
}
