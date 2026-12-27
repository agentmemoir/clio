// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the TLS layer of the sync transport end to end over
//! loopback sockets: what crosses the wire, which servers a client trusts, and
//! the deadline on the server handshake.
//!
//! ## Owns
//! - The wire check: an `https://` exchange carries no token, header, or route
//!   in the clear, while a bare remote carries all three
//! - Certificate checks: an unknown root and a wrong host name are refused
//! - The handshake deadline against a peer that drips its handshake
//! - The refusals for unusable certificate, key, and CA files
//!
//! ## Does not own
//! - HTTP framing and read bounds (`http_tests`)
//! - Serving TLS through `sync_serve` (`server_tls_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{Conn, ServerTls, accept, client_config, server_config, server_name, split_remote};
use crate::http::{ReadRequestError, post_json_status, read_body, read_head};
use crate::server_conn::write_json;
use clio_types::ErrorCode;
use rustls::ServerConfig;
use serde_json::json;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// The token every exchange here sends; the wire check looks for it.
const TOKEN: &str = "tls-wire-check-token";

/// A test PEM file. The store crate's fixtures hold a private test CA and a
/// `localhost` certificate it signed, valid until 2126.
pub(crate) fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../clio-store/tests/fixtures")
        .join(name)
}

/// The `localhost` certificate and its key.
pub(crate) fn localhost_tls() -> ServerTls {
    ServerTls {
        cert_file: fixture("server.pem"),
        key_file: fixture("server.key.pem"),
    }
}

/// Accept one connection, or `None` after ten seconds, so a client that never
/// connects fails its test instead of hanging it.
fn accept_within(listener: &TcpListener) -> Option<TcpStream> {
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match listener.accept() {
            Ok((sock, _)) => {
                sock.set_nonblocking(false).expect("blocking socket");
                return Some(sock);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    }
    None
}

/// Serve one request on an ephemeral loopback port, over TLS when `config` is
/// set, and return the port with the request's `Authorization` value.
fn serve_once(config: Option<Arc<ServerConfig>>) -> (u16, JoinHandle<Option<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let served = thread::spawn(move || {
        let sock = accept_within(&listener)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut conn = match &config {
            Some(config) => accept(config, sock, deadline).ok()?,
            None => Conn::Plain(sock),
        };
        let head = read_head(&mut conn, deadline).ok()?;
        let authorization = head.authorization.clone();
        read_body(&mut conn, head, deadline).ok()?;
        write_json(conn, 200, &json!({ "ok": true })).ok()?;
        authorization
    });
    (port, served)
}

/// Forward one connection to `127.0.0.1:target` and return every byte the
/// client sent, as an observer on the path would see them.
fn relay(target: u16) -> (u16, JoinHandle<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind relay");
    let port = listener.local_addr().expect("relay addr").port();
    let seen = thread::spawn(move || {
        let Some(mut client) = accept_within(&listener) else {
            return Vec::new();
        };
        let mut server = TcpStream::connect(("127.0.0.1", target)).expect("relay connect");
        for sock in [&client, &server] {
            sock.set_read_timeout(Some(Duration::from_secs(10)))
                .expect("relay timeout");
        }
        let (mut from_server, mut to_client) = (
            server.try_clone().expect("clone"),
            client.try_clone().expect("clone"),
        );
        let back = thread::spawn(move || {
            let _ = std::io::copy(&mut from_server, &mut to_client);
            let _ = to_client.shutdown(Shutdown::Write);
        });
        let mut seen = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = client.read(&mut buf) {
            seen.extend_from_slice(&buf[..n]);
            if server.write_all(&buf[..n]).is_err() {
                break;
            }
        }
        let _ = server.shutdown(Shutdown::Write);
        let _ = back.join();
        seen
    });
    (port, seen)
}

fn holds(wire: &[u8], text: &str) -> bool {
    wire.windows(text.len()).any(|w| w == text.as_bytes())
}

/// What one exchange through the relay gives back: the `Authorization` value
/// the server read, and the bytes on the wire.
type RelayedExchange = (Option<String>, Vec<u8>);

/// One status exchange through the relay. The answer is checked before the
/// server and relay threads are joined: a client that never connected would
/// leave them waiting on `accept`, and the test must fail, not hang.
fn exchange_via_relay(tls: bool) -> RelayedExchange {
    let config = tls.then(|| server_config(&localhost_tls()).expect("server config"));
    let (server_port, served) = serve_once(config);
    let (relay_port, seen) = relay(server_port);
    let scheme = if tls { "https://" } else { "" };
    let ca = fixture("private_ca.pem");
    let answer = post_json_status(
        &format!("{scheme}localhost:{relay_port}"),
        Some(&ca),
        "/sync/status",
        Some(TOKEN),
        &json!({}),
    );
    assert_eq!(answer.expect("the exchange"), (200, json!({ "ok": true })));
    let token = served.join().expect("server thread");
    (token, seen.join().expect("relay thread"))
}

#[test]
fn an_https_remote_keeps_the_token_header_and_route_off_the_wire() {
    let (token, wire) = exchange_via_relay(true);
    assert_eq!(
        token,
        Some(format!("Bearer {TOKEN}")),
        "the server read the token"
    );
    assert!(!wire.is_empty(), "the relay saw the exchange");
    for clear in [TOKEN, "Authorization", "/sync/status"] {
        assert!(
            !holds(&wire, clear),
            "`{clear}` crossed the wire in the clear"
        );
    }
}

/// The plain transport, unchanged: what the TLS test above checks is absent.
#[test]
fn a_bare_remote_is_plain_http_and_carries_the_token_in_the_clear() {
    let (token, wire) = exchange_via_relay(false);
    assert_eq!(token, Some(format!("Bearer {TOKEN}")));
    assert!(
        holds(&wire, TOKEN),
        "a bare remote sends the token in the clear"
    );
}

/// A TLS exchange that must fail on the client's certificate check.
fn refused(remote: impl Fn(u16) -> String, ca: Option<&Path>) -> String {
    let (port, served) = serve_once(Some(server_config(&localhost_tls()).expect("config")));
    let err = post_json_status(&remote(port), ca, "/sync/status", Some(TOKEN), &json!({}))
        .expect_err("the certificate check refuses the server");
    assert_eq!(
        served.join().expect("server thread"),
        None,
        "no request was served"
    );
    err.message
}

#[test]
fn a_server_outside_the_trusted_roots_is_refused() {
    let message = refused(|port| format!("https://localhost:{port}"), None);
    assert!(message.contains("certificate"), "{message}");
}

#[test]
fn a_certificate_for_another_host_name_is_refused() {
    let ca = fixture("private_ca.pem");
    let message = refused(|port| format!("https://127.0.0.1:{port}"), Some(&ca));
    assert!(message.contains("certificate"), "{message}");
}

#[test]
fn a_dripped_handshake_is_cut_off_at_the_request_deadline() {
    let config = server_config(&localhost_tls()).expect("server config");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let dripper = thread::spawn(move || {
        let mut sock = TcpStream::connect(addr).expect("connect");
        // A handshake record header that promises 512 bytes, then one byte per
        // 100 ms: every socket read makes progress, none completes the record.
        let _ = sock.write_all(&[0x16, 0x03, 0x01, 0x02, 0x00]);
        for _ in 0..40 {
            thread::sleep(Duration::from_millis(100));
            if sock.write_all(&[0x01]).is_err() {
                break;
            }
        }
    });
    let (sock, _) = listener.accept().expect("accept");
    let started = Instant::now();
    let outcome = accept(&config, sock, started + Duration::from_secs(1));
    let elapsed = started.elapsed();
    assert!(
        matches!(outcome, Err(ReadRequestError::Deadline)),
        "the deadline ends the handshake"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "cut off after {elapsed:?}"
    );
    let _ = dripper.join();
}

/// A peer that sends its hello and never reads leaves the server's handshake
/// writes stalled; the deadline ends them too.
#[test]
fn an_unread_handshake_is_cut_off_at_the_request_deadline() {
    // A chain far larger than any socket buffer.
    let leaf = std::fs::read_to_string(fixture("server.pem")).expect("certificate");
    let chain = std::env::temp_dir().join(format!("clio-long-chain-{}.pem", std::process::id()));
    std::fs::write(&chain, leaf.repeat(12_000_000 / leaf.len())).expect("chain");
    let config = server_config(&ServerTls {
        cert_file: chain.clone(),
        ..localhost_tls()
    })
    .expect("server config");
    std::fs::remove_file(&chain).expect("chain removed");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let client = client_config(Some(&fixture("private_ca.pem"))).expect("client config");
    let mut hello =
        rustls::ClientConnection::new(client, server_name("localhost:0").expect("server name"))
            .expect("client");
    let mut sock = TcpStream::connect(addr).expect("connect");
    hello.write_tls(&mut sock).expect("hello");
    let (accepted, _) = listener.accept().expect("accept");
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let outcome = accept(&config, accepted, Instant::now() + Duration::from_secs(1));
        let _ = tx.send(matches!(outcome, Err(ReadRequestError::Deadline)));
    });
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(true),
        "the deadline ends the stalled write"
    );
    drop(sock);
}

#[test]
fn a_peer_that_closes_mid_handshake_ends_the_connection() {
    let config = server_config(&localhost_tls()).expect("server config");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    drop(TcpStream::connect(addr).expect("connect"));
    let (sock, _) = listener.accept().expect("accept");
    let outcome = accept(&config, sock, Instant::now() + Duration::from_secs(5));
    assert!(matches!(outcome, Err(ReadRequestError::Io(_))));
}

#[test]
fn unusable_files_are_refused_with_the_file_named() {
    let missing = ServerTls {
        cert_file: fixture("absent.pem"),
        key_file: fixture("server.key.pem"),
    };
    let no_cert = ServerTls {
        cert_file: fixture("server.key.pem"),
        key_file: fixture("server.key.pem"),
    };
    let no_key = ServerTls {
        cert_file: fixture("server.pem"),
        key_file: fixture("server.pem"),
    };
    for (tls, named) in [
        (missing, "absent.pem"),
        (no_cert, "holds no certificate"),
        (no_key, "key file"),
    ] {
        let err = server_config(&tls).expect_err("an unusable file is refused");
        assert_eq!(err.code, ErrorCode::InvalidArgument);
        assert!(err.message.contains(named), "{named}: {}", err.message);
    }
    let err = client_config(Some(&fixture("server.key.pem"))).expect_err("no CA in a key file");
    assert!(
        err.message.contains("holds no certificate"),
        "{}",
        err.message
    );
    assert!(client_config(None).is_ok(), "the bundled roots alone");
}

#[test]
fn the_remote_form_selects_tls_and_names_the_host() {
    assert_eq!(
        split_remote("https://relay.example.com:8788"),
        ("relay.example.com:8788", true)
    );
    assert_eq!(split_remote("127.0.0.1:8788"), ("127.0.0.1:8788", false));
    for (addr, name) in [
        ("relay.example.com:8788", "relay.example.com"),
        ("[::1]:8788", "::1"),
    ] {
        let parsed = server_name(addr).expect("a server name");
        assert_eq!(parsed.to_str(), name);
    }
    let err = server_name("not a host:8788").expect_err("a host with a space");
    assert!(err.message.contains("not a host:8788"), "{}", err.message);
}
