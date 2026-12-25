//! Live SMTP sink test (MAIL-SINK-LIVE-001). No container and no external service.
//!
//! The crate ships no transport: delivery goes through the caller's `MailSink`. This test
//! implements one that speaks SMTP over a real TCP socket to an in-process sink on `127.0.0.1:0`,
//! so a tenant's message crosses an actual connection. The connection target is the test's own
//! sink, chosen by the test and never taken from tenant settings, so the crate's SSRF endpoint
//! filter is untouched. Framework-free.

use std::convert::Infallible;
use std::future::{Future, Ready, ready};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use laravel_rust_tenancy_pro::mail::{
    MailError, MailSink, MailTransport, Outgoing, Resolved, Sender, TenantMailSettings,
    TenantMailers,
};
use laravel_rust_tenancy_pro::queue::{JobPolicy, run_in_tenant};
use laravel_rust_tenancy_pro::scope::TenantScope;
use laravel_rust_tenancy_pro::{
    DatabaseName, Secret, Tenant, TenantDatabase, TenantId, TenantStatus,
};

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

fn password(raw: &str) -> String {
    format!("smtp-pass-{raw}-canary-7f3a")
}

fn scope(raw: &str) -> TenantScope {
    let tenant = Tenant {
        id: id(raw),
        status: TenantStatus::Active,
        database: TenantDatabase {
            host: "localhost".into(),
            name: DatabaseName::new("t").unwrap(),
            username: "u".into(),
            password: Secret::new("p"),
            engine: None,
        },
    };
    let load = |_: TenantId| -> Ready<Result<Option<Tenant>, Infallible>> {
        ready(Ok(Some(tenant.clone())))
    };
    let context = block_on(run_in_tenant(
        Some(raw),
        JobPolicy::default(),
        load,
        |ctx| async move { ctx },
    ))
    .unwrap();
    TenantScope::of(&context).unwrap()
}

fn mailers(ids: &[&str]) -> TenantMailers {
    let mut m = TenantMailers::new();
    for raw in ids {
        let sender = Sender {
            address: format!("hello@{raw}.test"),
            name: None,
        };
        // The Resend key slot carries the tenant's SMTP password for this test's sink.
        let transport = MailTransport::Resend {
            api_key: Secret::new(password(raw)),
            endpoint: None,
        };
        m.set(id(raw), TenantMailSettings::new(sender, transport).unwrap());
    }
    m
}

fn msg(subject: &str) -> Outgoing {
    Outgoing {
        to: vec!["user@example.test".into()],
        subject: subject.into(),
        text: "hello from a tenant".into(),
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(data: &[u8]) -> String {
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn auth_plain(user: &str, pass: &str) -> String {
    base64(format!("\0{user}\0{pass}").as_bytes())
}

/// What the sink saw on one connection.
#[derive(Default, Clone)]
struct Seen {
    /// The `AUTH PLAIN` line, the only place a password may appear.
    auth: String,
    /// Every other client line (commands and message body).
    other: Vec<String>,
    mail_from: String,
    rcpt: Vec<String>,
    data: String,
}

struct Sink {
    addr: SocketAddr,
    connections: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Sink {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (c, s, st) = (connections.clone(), seen.clone(), stop.clone());
        let handle = thread::spawn(move || {
            while !st.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        c.fetch_add(1, Ordering::SeqCst);
                        let seen = serve(stream);
                        s.lock().unwrap().push(seen);
                    }
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Self {
            addr,
            connections,
            seen,
            stop,
            handle: Some(handle),
        }
    }

    fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn serve(stream: TcpStream) -> Seen {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut out = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let mut seen = Seen::default();
    let _ = out.write_all(b"220 sink ready\r\n");
    let mut line = String::new();
    let mut in_data = false;
    loop {
        line.clear();
        if !matches!(reader.read_line(&mut line), Ok(n) if n > 0) {
            break;
        }
        let text = line.trim_end_matches(['\r', '\n']).to_owned();
        if in_data {
            if text == "." {
                in_data = false;
                let _ = out.write_all(b"250 queued\r\n");
            } else {
                seen.data.push_str(&text);
                seen.data.push('\n');
                seen.other.push(text);
            }
            continue;
        }
        let upper = text.to_ascii_uppercase();
        let reply: &[u8] = if upper.starts_with("EHLO") {
            seen.other.push(text);
            b"250-sink\r\n250 AUTH PLAIN\r\n"
        } else if upper.starts_with("HELO") {
            seen.other.push(text);
            b"250 sink\r\n"
        } else if upper.starts_with("AUTH PLAIN ") {
            seen.auth = text;
            b"235 ok\r\n"
        } else if upper.starts_with("MAIL FROM:") {
            seen.mail_from = text[10..].trim().to_owned();
            seen.other.push(text);
            b"250 ok\r\n"
        } else if upper.starts_with("RCPT TO:") {
            seen.rcpt.push(text[8..].trim().to_owned());
            seen.other.push(text);
            b"250 ok\r\n"
        } else if upper == "DATA" {
            in_data = true;
            b"354 go\r\n"
        } else if upper == "QUIT" {
            let _ = out.write_all(b"221 bye\r\n");
            break;
        } else {
            seen.other.push(text);
            b"502 unsupported\r\n"
        };
        let _ = out.write_all(reply);
    }
    seen
}

/// A caller-side `MailSink` that sends over SMTP to one address.
struct SmtpSink(SocketAddr);

impl SmtpSink {
    fn expect(reader: &mut BufReader<TcpStream>, code: &str) -> Result<(), String> {
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).map_err(|_| "read failed")?;
            if !line.starts_with(code) {
                return Err("unexpected reply".into());
            }
            if line.as_bytes().get(3) != Some(&b'-') {
                return Ok(());
            }
        }
    }
}

impl MailSink for SmtpSink {
    fn deliver(&self, mail: &Resolved) -> Result<(), String> {
        let MailTransport::Resend { api_key, .. } = &mail.transport else {
            return Err("no smtp credentials".into());
        };
        let stream = TcpStream::connect(self.0).map_err(|_| "connect failed")?;
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|_| "timeout")?;
        let mut out = stream.try_clone().map_err(|_| "clone")?;
        let mut reader = BufReader::new(stream);
        let send = |out: &mut TcpStream, s: &str| out.write_all(s.as_bytes()).map_err(|_| "write");
        Self::expect(&mut reader, "220")?;
        send(&mut out, "EHLO tenant.test\r\n")?;
        Self::expect(&mut reader, "250")?;
        let user = &mail.sender.address;
        let auth = auth_plain(user, api_key.expose());
        send(&mut out, &format!("AUTH PLAIN {auth}\r\n"))?;
        Self::expect(&mut reader, "235")?;
        send(&mut out, &format!("MAIL FROM:<{user}>\r\n"))?;
        Self::expect(&mut reader, "250")?;
        for to in &mail.message.to {
            send(&mut out, &format!("RCPT TO:<{to}>\r\n"))?;
            Self::expect(&mut reader, "250")?;
        }
        send(&mut out, "DATA\r\n")?;
        Self::expect(&mut reader, "354")?;
        let body = format!(
            "From: {user}\r\nTo: {}\r\nSubject: {}\r\n\r\n{}\r\n.\r\n",
            mail.message.to.join(", "),
            mail.message.subject,
            mail.message.text
        );
        send(&mut out, &body)?;
        Self::expect(&mut reader, "250")?;
        send(&mut out, "QUIT\r\n")?;
        let mut rest = String::new();
        let _ = reader.read_to_string(&mut rest);
        Ok(())
    }
}

#[test]
fn tenant_message_reaches_the_sink_with_its_own_sender() {
    let sink = Sink::start();
    let m = mailers(&["acme", "globex"]);
    let smtp = SmtpSink(sink.addr);
    m.send_from(&scope("acme"), "hello@acme.test", msg("hi-acme"), &smtp)
        .unwrap();

    assert_eq!(sink.connections(), 1);
    let seen = sink.seen();
    assert_eq!(seen.len(), 1);
    let s = &seen[0];
    assert_eq!(s.mail_from, "<hello@acme.test>");
    assert_eq!(s.rcpt, vec!["<user@example.test>"]);
    assert!(s.data.contains("From: hello@acme.test"), "{}", s.data);
    assert!(s.data.contains("Subject: hi-acme"));
    assert!(s.data.contains("hello from a tenant"));
    assert!(!s.data.contains("globex"), "no other tenant in the message");
    assert_eq!(
        s.auth,
        format!(
            "AUTH PLAIN {}",
            auth_plain("hello@acme.test", &password("acme"))
        )
    );
    assert!(!s.auth.contains(&password("globex")));
}

#[test]
fn sender_of_another_tenant_is_refused_before_any_connection() {
    let sink = Sink::start();
    let m = mailers(&["acme", "globex"]);
    let smtp = SmtpSink(sink.addr);
    let got = m.send_from(&scope("acme"), "hello@globex.test", msg("spoof"), &smtp);
    assert_eq!(got, Err(MailError::SenderMismatch));
    // Give a stray connection time to show up before asserting there was none.
    thread::sleep(Duration::from_millis(100));
    assert_eq!(sink.connections(), 0, "nothing reached the sink");
    assert!(sink.seen().is_empty());
}

#[test]
fn smtp_password_stays_inside_the_auth_exchange() {
    let sink = Sink::start();
    let m = mailers(&["acme", "globex"]);
    let smtp = SmtpSink(sink.addr);
    let pass = password("acme");
    let b64_pass = base64(pass.as_bytes());
    let resolved = m.resolve(&scope("acme"), msg("secrets")).unwrap();
    m.send_as(&scope("acme"), msg("secrets"), &smtp).unwrap();

    let seen = sink.seen();
    assert_eq!(seen.len(), 1);
    let s = &seen[0];
    assert!(
        !s.auth.contains(&pass),
        "AUTH PLAIN is base64, not plain text"
    );
    let everything = format!(
        "{}\n{}\n{:?}\n{}",
        s.mail_from,
        s.data,
        s.rcpt,
        s.other.join("\n")
    );
    assert!(!everything.contains(&pass));
    assert!(!everything.contains(&b64_pass));

    // Debug text of the resolved mail and of the errors never shows it.
    let debug = format!("{resolved:?} {:?} {:?}", resolved.transport, m);
    assert!(!debug.contains(&pass), "{debug}");
    // A failing sink: the error is the fixed text and never carries the password.
    let dead = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let err = m
        .send_as(&scope("acme"), msg("x"), &SmtpSink(dead))
        .unwrap_err();
    assert_eq!(err, MailError::DeliveryFailed);
    let text = format!("{err} {err:?}");
    assert!(!text.contains(&pass) && !text.contains(&b64_pass));
}
