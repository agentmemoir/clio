// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Streamable HTTP MCP transport under the
//! one stateless revision this server implements: one JSON-RPC endpoint, Origin
//! validation, and token auth.
//!
//! ## Owns
//! - Minimal HTTP/1.1 request parsing and response writing for `/mcp`
//! - The accept loop, connection cap, per-request dispatch (`http_candidate`),
//!   and the one trust fact it reads: whether the listener has a credential
//!   source; the credential source it accepts, and the bind rule requiring one
//! - The read order: the head, then its gates (`http_gate`), then the body
//! - The transport resource bounds (values defined below):
//!   - 64 KiB head cap (`MAX_HEAD_BYTES`) and 10 MiB body cap (`MAX_BODY`),
//!     separate because a client controls the header block and body apart
//!   - 30 s total request deadline for *reading* one request, from the first
//!     accepted byte to the end of `read_request`
//!     (`HttpConfig::deadline_secs`, `DEFAULT_DEADLINE_SECS`). Routing and the
//!     write run after it; the write is bounded by `WRITE_SLICE` per call
//!   - 2 s header-read slice of that total, clamped to it
//!     (`DEFAULT_HEAD_DEADLINE_SECS`, `head_deadline_secs`), so a partial
//!     unauthenticated head cannot hold a slot for the full total
//!   - 32 concurrent-connection cap (`conn_pool::MAX_CONNECTIONS`); above the
//!     cap the accept loop answers 503 and closes
//!   - A streamed answer is bounded by `WRITE_SLICE` per write and by the
//!     connection cap, not by the request deadline, which stops at the read end
//!
//! ## Does not own
//! - Protocol handling (see `protocol`)
//! - Legacy HTTP+SSE (optional compatibility, not implemented as primary)
//! - Request byte reading under those bounds (see `http_read`)
//! - Origin validation (see `http_guard`)
//! - Reading the credential store and resolving a presented secret (`http_auth`)
//! - Slot counting and release (see `conn_pool`)
//!
//! ## Boundary
//!
//! Changes to HTTP transport security or request gating should normally
//! require changes here or in `http_guard`. Changes to tool behavior should not
//! require changes here.
//!
//! Keep this module focused on the Streamable HTTP transport.

pub use self::http_start_guard::has_credential_source;
use crate::conn_pool::{ConnPool, MAX_CONNECTIONS};
use crate::http::http_start_guard::{BindRefusal, bind_refusal, serves_untrusted_network};
use crate::http_auth::CredentialStore;
use crate::http_auth_throttle::AuthThrottle;
use crate::http_candidate::CandidatePost;
use crate::http_gate::Gate;
use crate::http_post::{PostBody, PostContext, PostRoute, scoped_state};
use crate::http_read::{ReadBound, read_body, read_head};
use crate::protocol::McpHandler;
use crate::runtime::McpState;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "http_start_guard.rs"]
pub mod http_start_guard;

/// Maximum accepted request body, 10 MiB. Guards unbounded reads: a client
/// controls the header block and the body independently, and without this cap
/// it could push unbounded body bytes one small chunk at a time. The value is
/// recorded and pinned by a test; a reviewer who finds a raised `MAX_BODY`
/// has found a defect.
pub(crate) const MAX_BODY: usize = 10 * 1024 * 1024;

/// Maximum JSON values one request body may hold, 65 536.
///
/// The body is parsed into a `serde_json::Value` tree, and every value in it
/// costs a fixed node (32 bytes, and up to a few times that inside a map) on
/// top of its text. A body of small values, such as `[0,0,0,...]`, would
/// otherwise grow to many times its 10 MiB size. With this cap the tree is at
/// most the body's string bytes plus a few MiB of nodes. A batch call holds at
/// most 50 operations, so a valid request stays far below it.
pub(crate) const MAX_BODY_VALUES: usize = 64 * 1024;

/// Maximum accepted header block, 64 KiB. Guards unbounded header growth: a
/// client can grow the head one small chunk at a time without ever declaring
/// a large body, so the head is capped separately from `MAX_BODY`.
pub(crate) const MAX_HEAD_BYTES: usize = 64 * 1024;

/// Total request deadline, applied when `HttpConfig::deadline_secs` is `None`.
/// A per-read timeout alone does not bound a client that drips bytes, so the
/// deadline is total — but it bounds *reading*, from the first accepted byte to
/// the end of the read. Routing and the response write run after the last
/// check; the write is bounded per call by [`WRITE_SLICE`] instead.
/// Recorded and pinned by a test.
pub(crate) const DEFAULT_DEADLINE_SECS: u64 = 30;

/// Header-read deadline, applied when `HttpConfig::head_deadline_secs` is
/// `None` and clamped to the total deadline. Pinned by a test.
pub(crate) const DEFAULT_HEAD_DEADLINE_SECS: u64 = 2;

/// Longest single blocking write wait for response bytes, so a peer that
/// never reads cannot hold a connection slot forever.
const WRITE_SLICE: Duration = Duration::from_secs(5);

/// Write timeout for the above-cap connection refusal, kept short so a
/// hostile non-reading peer cannot stall the accept loop.
const REFUSAL_WRITE_SLICE: Duration = Duration::from_secs(2);

/// Longest a connection thread keeps reading from a peer it has refused.
const REFUSAL_LINGER: Duration = Duration::from_secs(1);

/// The header block a streamed answer sends after the status and extra headers:
/// the SSE content type, no caching, no proxy buffering, and a close. A stream
/// carries no `Content-Length`, because its length is unknown when the head is
/// written.
const STREAM_HEADERS: &str = "Content-Type: text/event-stream\r\nCache-Control: no-store\r\n\
     X-Accel-Buffering: no\r\nConnection: close\r\n\r\n";

/// Configuration for the Streamable HTTP transport.
#[derive(Debug, Clone)]
pub struct HttpConfig {
    /// Bind address; serving it requires a credential source unless
    /// `insecure_no_auth` is set.
    pub bind: String,
    /// Loaded network-credential store (actor plus banks per record).
    ///
    /// A supplied store is a credential source even when it holds no record: it
    /// then refuses every request, so the bind is refused at start rather than
    /// serving a listener that answers only 401.
    pub credentials: Option<Arc<CredentialStore>>,
    /// Serve without requiring any credential, even on loopback.
    ///
    /// Off by default: every bind requires a credential store unless this is
    /// set. It is the explicit operator opt-out behind `--insecure-no-auth`; a
    /// loopback bind with no `--token-file` is otherwise refused at start.
    pub insecure_no_auth: bool,
    /// Also allow a non-loopback bind under `insecure_no_auth`; off by default.
    pub insecure_bind_any: bool,
    /// Extra allowed Origin hosts (localhost is always allowed).
    pub allowed_origins: Vec<String>,
    /// Total request deadline override in seconds, bounding the *read* of one
    /// request (first accepted byte through the end of the read). `None` keeps
    /// the 30 s default (`DEFAULT_DEADLINE_SECS`); the default keeps a slow or
    /// silent client from holding a slot forever. Routing and the response
    /// write are not covered; the write is bounded by `WRITE_SLICE`.
    pub deadline_secs: Option<u64>,
    /// Header-read deadline override in seconds, bounding the head read until
    /// the blank line. `None` keeps `DEFAULT_HEAD_DEADLINE_SECS` (2 s). The
    /// value has a 1 s floor and is clamped to the total deadline.
    pub head_deadline_secs: Option<u64>,
    /// Peer addresses the failed-credential lockout does not count, as for a
    /// loopback peer: a reverse proxy or NAT that many clients share.
    pub trusted_proxies: Vec<std::net::IpAddr>,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:0".into(),
            credentials: None,
            insecure_no_auth: false,
            insecure_bind_any: false,
            allowed_origins: vec![],
            deadline_secs: None,
            head_deadline_secs: None,
            trusted_proxies: vec![],
        }
    }
}

/// Serve MCP over Streamable HTTP until the listener fails.
///
/// # Errors
/// Listener setup failures; a bind without a credential fails closed unless the
/// operator opted out (both opt-outs outside loopback).
pub fn serve(state: Arc<McpState>, cfg: HttpConfig) -> std::io::Result<()> {
    let listener = TcpListener::bind(&cfg.bind)?;
    serve_with_listener(state, cfg, listener)
}

/// Serve MCP over an already-bound listener (testable entrypoint).
#[allow(clippy::needless_pass_by_value)]
pub fn serve_with_listener(
    state: Arc<McpState>,
    cfg: HttpConfig,
    listener: TcpListener,
) -> std::io::Result<()> {
    serve_with_listener_and(state, cfg, listener, Arc::new(CandidatePost))
}

/// Serve over an already-bound listener with the given POST dispatch strategy.
#[allow(clippy::needless_pass_by_value)]
pub(crate) fn serve_with_listener_and<P>(
    state: Arc<McpState>,
    cfg: HttpConfig,
    listener: TcpListener,
    post: Arc<P>,
) -> std::io::Result<()>
where
    P: PostRoute + Send + Sync + 'static,
{
    let loopback = listener.local_addr().is_ok_and(|a| a.ip().is_loopback());
    if let Some(refusal) = bind_refusal(&cfg, loopback) {
        // The bind is refused, so the accept loop never starts. Each refusal
        // names the one way an operator satisfies the rule, and the opening
        // phrases are pinned substrings a runbook and a search hold.
        let message = match refusal {
            BindRefusal::Loopback => {
                "mcp http: loopback bind requires an auth token: point --token-file at a store \
                 holding at least one record, or pass --insecure-no-auth to serve without \
                 authentication"
            }
            BindRefusal::NonLoopback => {
                "mcp http: non-loopback bind requires an auth token: point --token-file at a \
                 store holding at least one record, or pass --insecure-no-auth with \
                 --insecure-bind-any to serve without authentication"
            }
        };
        return Err(std::io::Error::other(message));
    }
    let mut handler = McpHandler::new(state);
    handler.set_network_trusted(!serves_untrusted_network(&cfg));
    let handler = Arc::new(handler);
    let pool = Arc::new(ConnPool::default());
    let throttle = Arc::new(AuthThrottle::default());
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        // `try_acquire` never blocks: a full pool refuses immediately instead
        // of queueing unbounded work behind slow clients.
        let Some(slot) = pool.try_acquire() else {
            refuse_over_cap(&mut stream);
            continue;
        };
        // A socket that cannot report its peer is treated as off-machine.
        let peer = stream
            .peer_addr()
            .unwrap_or(SocketAddr::from(([0, 0, 0, 0], 0)));
        let handler = Arc::clone(&handler);
        let cfg = cfg.clone();
        let post = Arc::clone(&post);
        let throttle = Arc::clone(&throttle);
        std::thread::spawn(move || {
            // The slot guard is held for the whole connection and released by
            // Drop on every exit path: success, client error, server error,
            // write failure, timeout, or panic.
            let _slot = slot;
            let gate = Gate {
                cfg: &cfg,
                loopback,
                throttle: &throttle,
            };
            let _ = handle_conn(&handler, &gate, &*post, stream, peer);
        });
    }
    Ok(())
}

/// Answer a connection accepted above the connection cap with a readable 503
/// and close. Best-effort by decision: a peer that never reads must not stall
/// the accept loop, so the write timeout is short and setup or write failures
/// just drop the connection.
fn refuse_over_cap(stream: &mut TcpStream) {
    let _ = stream.set_write_timeout(Some(REFUSAL_WRITE_SLICE));
    let message = format!("connection limit reached ({MAX_CONNECTIONS}); retry later");
    let _ = write_simple(stream, 503, &message);
}

fn handle_conn<P>(
    handler: &Arc<McpHandler>,
    gate: &Gate<'_>,
    post: &P,
    mut stream: TcpStream,
    peer: SocketAddr,
) -> std::io::Result<()>
where
    P: PostRoute,
{
    // Total request deadline, from the first accepted byte (accept hands the
    // connection over immediately) and bounding the read; the header budget is a
    // slice of this same clock. A per-read timeout alone cannot bound a drip, and
    // routing is not cut off because nothing checks it after the read returns.
    let now = Instant::now();
    let deadline_secs = gate.cfg.deadline_secs.unwrap_or(DEFAULT_DEADLINE_SECS);
    let total = ReadBound::total(now, deadline_secs);
    let head_secs = gate
        .cfg
        .head_deadline_secs
        .unwrap_or(DEFAULT_HEAD_DEADLINE_SECS);
    let head = ReadBound::head(now, deadline_secs, head_secs);
    // Socket setup results are propagated: a socket that cannot take a
    // timeout cannot be bounded, so it must not hold a connection slot.
    stream.set_write_timeout(Some(WRITE_SLICE))?;
    let (mut req, pending) = match read_head(&mut stream, &head) {
        Ok(Some(read)) => read,
        Ok(None) => return Ok(()),
        Err((status, message)) => return refuse(&mut stream, status, &message),
    };
    let mut refused = false;
    // Every gate is judged on the head, so a refused request is answered
    // before any of its body is read.
    let (status, body, extra) = match gate.admit(&req, peer.ip(), Instant::now()) {
        Err(refusal) => {
            refused = true;
            refusal
        }
        Ok(principal) => {
            if let Err((status, message)) = read_body(&mut stream, &mut req, pending, &total, &head)
            {
                return refuse(&mut stream, status, &message);
            }
            // The request-scoped state carries the credential's principal, so
            // dispatch runs through the bound entry point and the shared
            // `Mutex`-held state stays one instance rather than a per-request
            // fork.
            let request_state = scoped_state(handler, principal);
            post.respond(PostContext {
                state: &request_state,
                req: &req,
            })
        }
    };
    let mut response = String::new();
    let _ = write!(response, "HTTP/1.1 {status}\r\n");
    for (k, v) in extra {
        let _ = write!(response, "{k}: {v}\r\n");
    }
    match body {
        PostBody::Buffered(body) => {
            let _ = write!(
                response,
                "Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes())?;
            if !body.is_empty() {
                stream.write_all(body.as_bytes())?;
            }
            stream.flush()?;
        }
        PostBody::Stream(mut body) => {
            response.push_str(STREAM_HEADERS);
            stream.write_all(response.as_bytes())?;
            body.pump(&mut stream)?;
        }
    }
    finish(&mut stream);
    if refused {
        linger(&mut stream);
    }
    Ok(())
}

/// Refuse a request on its own connection thread, then [`linger`].
fn refuse(stream: &mut TcpStream, status: u16, message: &str) -> std::io::Result<()> {
    write_simple(stream, status, message)?;
    linger(stream);
    Ok(())
}

/// Read and discard what a refused peer is still sending, for at most
/// `REFUSAL_LINGER` and `MAX_BODY` bytes. A close with unread bytes in the
/// receive queue resets the connection, which breaks the peer's send and can
/// drop the refusal before the peer reads it.
fn linger(stream: &mut TcpStream) {
    let until = Instant::now() + REFUSAL_LINGER;
    let mut chunk = [0u8; 8192];
    let mut left = MAX_BODY;
    while left > 0 {
        let wait = until.saturating_duration_since(Instant::now());
        if wait.is_zero() || stream.set_read_timeout(Some(wait)).is_err() {
            break;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => left = left.saturating_sub(n),
        }
    }
}

fn write_simple(stream: &mut TcpStream, status: u16, message: &str) -> std::io::Result<()> {
    // An empty message means an empty body: Content-Length must match exactly,
    // otherwise strict clients read a truncated response.
    let body = if message.is_empty() {
        String::new()
    } else {
        format!("{{\"error\":\"{message}\"}}")
    };
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status_text(status),
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body.as_bytes())?;
    }
    stream.flush()?;
    finish(stream);
    Ok(())
}

/// Half-close the write side, so dropping the socket queues a FIN behind the
/// bytes the peer has already been promised.
///
/// The head promised `Connection: close`, so the FIN belongs here. A refusal
/// on a connection thread then runs [`linger`]. The cap refusal does not: it
/// runs in the accept loop, so waiting for a client to stop sending would stall
/// the loop, and it stays best-effort.
fn finish(stream: &mut TcpStream) {
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

#[must_use]
fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

#[cfg(test)]
#[path = "http_request_bounds_tests.rs"]
mod http_request_bounds_tests;
#[cfg(test)]
#[path = "http_retention_parity_tests.rs"]
mod http_retention_parity_tests;
#[cfg(test)]
#[path = "http_start_auth_tests.rs"]
mod http_start_auth_tests;
#[cfg(test)]
#[path = "http_stream_tests.rs"]
mod http_stream_tests;
#[cfg(test)]
#[path = "http_test_support_tests.rs"]
pub(crate) mod http_test_support_tests;
#[cfg(test)]
#[path = "http_tests.rs"]
mod http_tests;
