//! Queued tenant mail isolation (MAIL-QUEUE-001).
//!
//! Mail queued from a tenant request joins only that tenant's queue, the worker sends it with that
//! tenant's own settings, a suspended tenant's mail is refused, and a canary shows that tenant A's
//! mail never uses tenant B's sender, transport or queue. Framework-free: runs in the default
//! build and with the `laravel` feature.

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::{Future, Ready, ready};
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use laravel_rust_tenancy_pro::mail::{
    MailError, MailQueue, MailSink, MailTransport, Outgoing, QueuedMail, QueuedMailError, Resolved,
    Sender, TenantMailSettings, TenantMailers, dispatch_mail, work_mail,
};
use laravel_rust_tenancy_pro::queue::{JobPolicy, JobRefusal, RefusalAction, run_in_tenant};
use laravel_rust_tenancy_pro::scope::TenantScope;
use laravel_rust_tenancy_pro::{
    DatabaseName, Secret, Tenant, TenantDatabase, TenantId, TenantStatus,
};

/// The loaders here answer at once, so a no-op waker is enough.
fn block_on<F: Future>(fut: F) -> F::Output {
    let mut fut = pin!(fut);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(out) = fut.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

fn id(raw: &str) -> TenantId {
    TenantId::new(raw).unwrap()
}

/// The trusted tenant registry. A status can change between dispatch and work.
struct Registry(Mutex<HashMap<String, Tenant>>);

impl Registry {
    fn new(ids: &[&str]) -> Self {
        let tenants = ids.iter().map(|raw| {
            let database = TenantDatabase {
                host: "localhost".into(),
                name: DatabaseName::new("t").unwrap(),
                username: "u".into(),
                password: Secret::new("p"),
                engine: None,
            };
            let tenant = Tenant {
                id: id(raw),
                status: TenantStatus::Active,
                database,
            };
            ((*raw).to_owned(), tenant)
        });
        Self(Mutex::new(tenants.collect()))
    }

    fn set_status(&self, raw: &str, status: TenantStatus) {
        self.0.lock().unwrap().get_mut(raw).unwrap().status = status;
    }

    fn load(&self, id: TenantId) -> Ready<Result<Option<Tenant>, Infallible>> {
        ready(Ok(self.0.lock().unwrap().get(id.as_str()).cloned()))
    }

    /// The scope of a tenant request, made through the public resolution path.
    fn scope(&self, raw: &str) -> TenantScope {
        let load = |id| self.load(id);
        let context = block_on(run_in_tenant(
            Some(raw),
            JobPolicy::default(),
            load,
            |ctx| async move { ctx },
        ))
        .unwrap();
        TenantScope::of(&context).unwrap()
    }
}

#[derive(Default)]
struct MemQueue(Mutex<Vec<(String, QueuedMail)>>);

impl MailQueue for MemQueue {
    fn push(&self, queue: &str, mail: QueuedMail) -> Result<(), String> {
        self.0.lock().unwrap().push((queue.to_owned(), mail));
        Ok(())
    }
}

impl MemQueue {
    fn drain(&self) -> Vec<(String, QueuedMail)> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

#[derive(Default)]
struct Outbox(Mutex<Vec<Resolved>>);

impl MailSink for Outbox {
    fn deliver(&self, mail: &Resolved) -> Result<(), String> {
        self.0.lock().unwrap().push(mail.clone());
        Ok(())
    }
}

fn transport(raw: &str) -> MailTransport {
    MailTransport::Resend {
        api_key: Secret::new(format!("re_{raw}_canary")),
        endpoint: None,
    }
}

fn mailers(ids: &[&str]) -> TenantMailers {
    let mut m = TenantMailers::new();
    for raw in ids {
        let sender = Sender {
            address: format!("hello@{raw}.test"),
            name: None,
        };
        m.set(
            id(raw),
            TenantMailSettings::new(sender, transport(raw)).unwrap(),
        );
    }
    m
}

fn msg(subject: &str) -> Outgoing {
    Outgoing {
        to: vec!["user@example.test".into()],
        subject: subject.into(),
        text: "body".into(),
    }
}

fn work(
    reg: &Registry,
    queue: &str,
    mail: &QueuedMail,
    m: &TenantMailers,
    outbox: &Outbox,
) -> Result<(), QueuedMailError> {
    let policy = JobPolicy::default();
    block_on(work_mail(queue, mail, policy, |id| reg.load(id), m, outbox))
}

#[test]
fn mail_from_a_tenant_request_joins_only_that_tenants_queue() {
    let reg = Registry::new(&["acme", "globex"]);
    let m = mailers(&["acme", "globex"]);
    let q = MemQueue::default();
    let acme = dispatch_mail(&reg.scope("acme"), &m, msg("a"), &q);
    let globex = dispatch_mail(&reg.scope("globex"), &m, msg("g"), &q);
    assert_eq!(acme, Ok(String::from("tenant-acme")));
    assert_eq!(globex, Ok(String::from("tenant-globex")));
    let pushed = q.drain();
    let seen: Vec<_> = pushed
        .iter()
        .map(|(n, mail)| (n.as_str(), mail.tenant().as_str(), mail.queue_name()))
        .collect();
    assert_eq!(
        seen,
        [
            ("tenant-acme", "acme", "tenant-acme".to_owned()),
            ("tenant-globex", "globex", "tenant-globex".to_owned()),
        ]
    );
    for (_, mail) in &pushed {
        assert!(
            !format!("{mail:?}").contains("_canary"),
            "no key in the payload"
        );
    }

    let refused = dispatch_mail(&reg.scope("acme"), &TenantMailers::new(), msg("x"), &q);
    assert_eq!(refused, Err(QueuedMailError::Mail(MailError::NoSettings)));
    assert!(q.drain().is_empty(), "nothing queued without settings");
}

#[test]
fn worker_sends_with_the_tenants_own_settings() {
    let reg = Registry::new(&["acme", "globex"]);
    let m = mailers(&["acme", "globex"]);
    let q = MemQueue::default();
    dispatch_mail(&reg.scope("acme"), &m, msg("a"), &q).unwrap();
    dispatch_mail(&reg.scope("globex"), &m, msg("g"), &q).unwrap();
    let outbox = Outbox::default();
    for (queue, mail) in q.drain() {
        work(&reg, &queue, &mail, &m, &outbox).unwrap();
    }
    let sent = outbox.0.lock().unwrap();
    assert_eq!(sent.len(), 2);
    for r in sent.iter() {
        let t = r.tenant.as_str();
        assert_eq!(r.sender.address, format!("hello@{t}.test"));
        assert_eq!(r.transport, transport(t));
    }
}

#[test]
fn a_suspended_tenants_mail_is_refused() {
    let reg = Registry::new(&["acme"]);
    let mut m = mailers(&["acme"]);
    let q = MemQueue::default();
    let outbox = Outbox::default();

    // Suspended in the registry after dispatch: the worker reloads the tenant and refuses it.
    for status in [
        TenantStatus::Suspended,
        TenantStatus::Blocked,
        TenantStatus::Inactive,
    ] {
        reg.set_status("acme", TenantStatus::Active);
        dispatch_mail(&reg.scope("acme"), &m, msg("late"), &q).unwrap();
        reg.set_status("acme", status);
        let (queue, mail) = q.drain().pop().unwrap();
        let refusal = JobRefusal::UnservableTenant(id("acme"), RefusalAction::Fail);
        let got = work(&reg, &queue, &mail, &m, &outbox);
        assert_eq!(got, Err(QueuedMailError::Refused(refusal)), "{status:?}");
        // A suspended tenant's request gets no scope, so it cannot dispatch at all.
        let ctx = block_on(run_in_tenant(
            Some("acme"),
            JobPolicy::default(),
            |id| reg.load(id),
            |ctx| async move { ctx },
        ));
        assert!(ctx.is_err(), "{status:?}");
    }

    // Suspended in the mail registry: refused at dispatch and, for mail already queued, on the
    // worker, even while the tenant registry still says active.
    reg.set_status("acme", TenantStatus::Active);
    dispatch_mail(&reg.scope("acme"), &m, msg("queued"), &q).unwrap();
    m.set_status(id("acme"), TenantStatus::Suspended);
    let refused = dispatch_mail(&reg.scope("acme"), &m, msg("new"), &q);
    assert_eq!(
        refused,
        Err(QueuedMailError::Mail(MailError::TenantNotServable))
    );
    let (queue, mail) = q.drain().pop().unwrap();
    let got = work(&reg, &queue, &mail, &m, &outbox);
    assert_eq!(
        got,
        Err(QueuedMailError::Mail(MailError::TenantNotServable))
    );
    assert!(outbox.0.lock().unwrap().is_empty(), "nothing sent");
}

#[test]
fn canary_tenant_a_never_uses_tenant_b_sender_or_queue() {
    let reg = Registry::new(&["acme", "globex"]);
    let m = mailers(&["acme", "globex"]);
    let q = MemQueue::default();
    dispatch_mail(&reg.scope("acme"), &m, msg("canary-acme"), &q).unwrap();
    dispatch_mail(&reg.scope("globex"), &m, msg("canary-globex"), &q).unwrap();
    let pushed = q.drain();
    let outbox = Outbox::default();

    for (_, mail) in &pushed {
        let own = mail.tenant().as_str();
        let other = if own == "acme" { "globex" } else { "acme" };
        let own_queue = format!("tenant-{own}");
        // Popped from the other tenant's queue, a central queue or a malformed one.
        for queue in [format!("tenant-{other}"), "default".into(), String::new()] {
            let got = work(&reg, &queue, mail, &m, &outbox);
            let want = Err(QueuedMailError::Refused(JobRefusal::QueueMismatch));
            assert_eq!(got, want, "{own} on {queue:?}");
        }
        // A loader that answers with the other tenant.
        let policy = JobPolicy::default();
        let swap = |_: TenantId| reg.load(id(other));
        let got = block_on(work_mail(&own_queue, mail, policy, swap, &m, &outbox));
        assert!(
            matches!(
                got,
                Err(QueuedMailError::Refused(JobRefusal::UnknownTenant(..)))
            ),
            "{got:?}"
        );
        // A worker holding the other tenant's scope.
        let got = mail.deliver(&reg.scope(other), &own_queue, &m, &outbox);
        assert_eq!(got, Err(MailError::TenantMismatch));
        // A request naming the other tenant's sender.
        let from = format!("hello@{other}.test");
        let got = m.send_from(&reg.scope(own), &from, msg("x"), &outbox);
        assert_eq!(got, Err(MailError::SenderMismatch));
    }
    assert!(
        outbox.0.lock().unwrap().is_empty(),
        "no cross-tenant path sent"
    );

    for (queue, mail) in &pushed {
        work(&reg, queue, mail, &m, &outbox).unwrap();
    }
    let sent = outbox.0.lock().unwrap();
    assert_eq!(sent.len(), 2);
    for r in sent.iter() {
        let t = r.tenant.as_str();
        let other = if t == "acme" { "globex" } else { "acme" };
        assert_eq!(r.message.subject, format!("canary-{t}"));
        assert_eq!(r.sender.address, format!("hello@{t}.test"));
        assert_eq!(r.transport, transport(t));
        assert_ne!(r.transport, transport(other));
        assert!(!r.sender.address.contains(other));
    }
}
