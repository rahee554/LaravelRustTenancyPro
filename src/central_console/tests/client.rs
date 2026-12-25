//! The page's own HTTP client: where the pass goes, and where it never goes. The hosts are small
//! servers of this test, which keep what they were asked.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, channel};

use super::session::says_no_secret;
use super::site::{Site, TOKEN};
use crate::central_console::access::ProbeAccess;
use crate::central_console::central::client::{Reply, Target};
use crate::central_console::guard::PASS_HEADER;
use crate::secret::Secret;

/// A server that gives everybody this answer. The channel holds the head of each request.
fn server(status: &str, body: &str) -> (u16, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("its address").port();
    let length = body.len();
    let answer =
        format!("HTTP/1.1 {status}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}");
    let (sender, asked) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let (mut head, mut part) = (Vec::new(), [0; 1024]);
            while !head.windows(4).any(|end| end == b"\r\n\r\n") {
                match stream.read(&mut part) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => head.extend_from_slice(&part[..n]),
                }
            }
            // Before the answer, so the test finds it as soon as it has the answer.
            let _ = sender.send(String::from_utf8_lossy(&head).into_owned());
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    (port, asked)
}

fn access() -> ProbeAccess {
    ProbeAccess::new(&Secret::new(TOKEN), "/api")
}

async fn get(site: &Site, port: u16, path: &str) -> Reply {
    site.app
        .scope(async || Target::at(port).get("tenant1.local", path, &[]).await)
        .await
}

fn has_pass(head: &str) -> bool {
    head.contains(access().pass().expose())
}

#[laravel::test]
async fn the_pass_goes_to_a_probe_and_not_after_a_redirect() {
    let site = Site::new("client-redirect").await;
    let (elsewhere, never) = server("200 OK", "{}");
    let to = format!("302 Found\r\nlocation: http://127.0.0.1:{elsewhere}/taken");
    let (port, asked) = server(&to, "");
    let reply = get(&site, port, &format!("{}/identity", access().api)).await;
    assert_eq!(reply.status, 302, "{}", reply.text);
    let head = asked.try_recv().expect("it was asked");
    assert!(has_pass(&head) && head.to_lowercase().contains(PASS_HEADER));
    assert!(head.contains(&format!("tenant1.local:{port}")), "{head}");
    assert!(never.try_recv().is_err(), "nobody asked the other host");
}

#[laravel::test]
async fn another_page_of_the_tenant_gets_no_pass() {
    let site = Site::new("client-page").await;
    let (port, asked) = server("200 OK", "{}");
    let api = access().api;
    for path in [
        "/".to_owned(),
        format!("{api}/../../x"),
        format!("/x{api}/identity"),
    ] {
        assert_eq!(get(&site, port, &path).await.status, 200, "{path}");
        assert!(
            !has_pass(&asked.try_recv().expect("it was asked")),
            "{path}"
        );
    }
}

/// `http://127.0.0.1:80` and a path without its slash would be another host.
#[laravel::test]
async fn a_path_cannot_name_another_host() {
    let site = Site::new("client-host").await;
    let (port, asked) = server("200 OK", "{}");
    let probe = format!("{}/identity", access().api);
    for path in [format!("@127.0.0.1:{port}{probe}"), String::new()] {
        assert_eq!(get(&site, 1, &path).await.status, 0, "{path}");
    }
    assert!(asked.try_recv().is_err(), "nothing was sent");
}

#[laravel::test]
async fn what_an_answer_says_is_shown_without_the_address_and_the_pass() {
    let site = Site::new("client-snippet").await;
    let (access, probe) = (access(), format!("{}/identity", access().api));
    let pass = access.pass().expose();
    // The second one is cut in the middle of the pass.
    for said in [
        format!("no {probe} with {pass}"),
        format!("{}{pass}", "x".repeat(150)),
    ] {
        let body = serde_json::json!({ "message": said }).to_string();
        for body in [body, said] {
            let (port, _asked) = server("500 Oops", &body);
            let shown = get(&site, port, &probe).await.snippet();
            says_no_secret(&site, "a snippet", &shown);
            assert!(!shown.contains(&pass[..8]), "{shown}");
        }
    }
    // Nobody listens there. The client's error names the address.
    let reply = get(&site, 1, &probe).await;
    assert_eq!(reply.status, 0);
    says_no_secret(&site, "an error", &reply.snippet());
}
