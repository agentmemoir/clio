// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the sync server's connection lifecycle: the
//! non-blocking accept loop with its 50 ms `WouldBlock` sleep, bounded pool
//! slot acquisition with a readable 503 refusal above a cap, the read order
//! (head, then credential, then body), the total
//! request deadline (default [`DEFAULT_REQUEST_DEADLINE_SECS`], deployment
//! raise/lower knob `SyncServerOptions::deadline_secs`), and the refusal
//! writers that map read-bound failures to statuses (413 oversize head/body,
//! 408 deadline, 503 connection cap).
//!
//! ## Owns
//! - The accept loop (`serve_loop`), per-connection handling, and the pool
//!   slot hand-off (one worker thread per accepted connection)
//! - Which peer addresses the per-address connection cap counts
//! - Refusal status mapping and wording: 413 head/body cap, 408 deadline,
//!   503 connection limit; refusal messages name the bound and its value
//! - The response writers shared with the route handlers (`write_json`,
//!   `write_status_error`) and the short write bound on the above-cap refusal
//!   (`REFUSAL_WRITE_SLICE`), so no write runs unbounded in the accept loop
//! - The default total request deadline (30 s) and its per-connection start
//!
//! ## Does not own
//! - The bound constants and their in-loop enforcement (`http`)
//! - The pool accounting and cap values (`conn_pool`)
//! - Route semantics: push/pull/status handlers and auth of banks (`server`)
//! - The request's credential check is enforced here but resolution lives in
//!   `credential` and the material in `ServeOptions` (`server`)
//!
//! ## Boundary
//!
//! Changes to how connections are accepted, bounded, refused, or torn down
//! should normally require changes here. Changes to apply semantics or the
//! route payloads should not require changes here.
//!
//! Keep this module focused on the connection lifecycle.
//!
//! ## Stop and lifetime contract
//!
//! `stop` is polled at the top of the accept loop: on stop the loop stops
//! accepting and exits. In-flight connection workers are not killed: each
//! finishes its reads either at its own total request deadline or sooner on
//! disconnect. Work after the read is not preempted, so a worker that reached
//! an apply can outlive its deadline by an unbounded amount; a stopped
//! server's workers therefore do not die instantly, and a worker is not
//! guaranteed to stop at its deadline.
//!
//! # Why the write side is shut down
//!
//! Every response here is written and then the socket is dropped, and for some
//! refusal paths — the connection cap and the head cap — the request was never
//! fully read, so the peer's bytes are still sitting unread in the receive
//! queue. Closing a socket in that state is an *abortive* close: RFC 9293
//! (ABORT) sends a RST where CLOSE sends a FIN, and requires a graceful
//! close to keep reading "until the TCP implementation indicates there is no
//! more data". The kernel does not read for us, so the close is abortive.
//!
//! The reset does not merely replace the response, it discards it: a peer that
//! has not yet read the bytes sitting in its own receive buffer loses them, and
//! reads a truncated response followed by `ECONNRESET`. That is what made the cap
//! and head-cap refusals unreadable — the message naming the limit was written,
//! and then thrown away by the transport on the way out.
//!
//! Draining the peer's bytes first would also work, but it cannot be done on
//! these paths: the cap refusal runs inside the accept loop, so a drain that
//! waits for a client to finish sending is exactly the stall that issues #22 and
//! #23 were filed about. Shutting down only the write side queues a FIN behind
//! the payload the peer has already been promised, costs one syscall, and turns
//! the close back into a graceful one. Measured on this host over 20 repetitions
//! of a request-then-refuse exchange: a bare close delivered the body 10 times
//! out of 20, and a write-side shutdown delivered it 20 times out of 20.
//!
//! A request refused on its head runs on its own worker, not in the accept loop,
//! and its peer may still be sending a body. That path also discards what
//! arrives for a short bounded time (`refuse_unread`), so the peer finishes its
//! send and reads the refusal.

use crate::conn_pool::{ConnectionPool, PoolFull, PoolSlot, charged_address};
use crate::credential::authorize_current_request;
use crate::http::{
    BODY_CAP_BYTES, HEAD_CAP_BYTES, READ_SLICE, ReadRequestError, Route, io_read, read_body,
    read_head,
};
use crate::server::{ServeOptions, handle_pull, handle_push, handle_status};
use crate::tls::{Conn, accept};
use clio_types::{AmError, ErrorCode};
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Default total request deadline for one request, measured from the first
/// accepted byte toward the response: a slow-dripping client is cut off at
/// the same point a silent client is. Deployments raise or lower it via
/// `SyncServerOptions::deadline_secs`.
pub(crate) const DEFAULT_REQUEST_DEADLINE_SECS: u64 = 30;

/// Write timeout for the above-cap connection refusal, kept short so a peer
/// that never reads its 503 cannot stall the accept loop. The refusal is
/// written before any per-connection write timeout is installed, so it needs
/// its own bound.
const REFUSAL_WRITE_SLICE: Duration = Duration::from_secs(2);

/// Longest a worker keeps discarding what a peer refused on its head still sends.
const REFUSAL_LINGER: Duration = Duration::from_secs(1);

/// Shared accept-loop context: the listener, stop flag, serve options, TTL,
/// and the bounded connection pool.
pub(crate) struct ServeContext {
    /// Bound (non-blocking) listener.
    pub(crate) listener: TcpListener,
    /// Stop flag polled at the top of the accept loop.
    pub(crate) stop: Arc<AtomicBool>,
    /// Route-handler options (also carries the request deadline).
    pub(crate) options: Arc<ServeOptions>,
    /// Auto-stop TTL seconds.
    pub(crate) ttl_secs: u64,
    /// When serving started (TTL anchor).
    pub(crate) started: Instant,
    /// Bounded connection pool; a full pool refuses with 503.
    pub(crate) pool: ConnectionPool,
}

/// Refusal body: `ok: false` with a code string and a message that names the
/// bound and its value. Never echoes request bodies or Authorization values.
fn refusal_body(code: &str, message: &str) -> serde_json::Value {
    serde_json::json!({ "ok": false, "code": code, "message": message })
}

fn head_cap_message() -> String {
    format!(
        "header block exceeds the {} KiB head cap",
        HEAD_CAP_BYTES / 1024
    )
}

fn body_cap_message() -> String {
    format!(
        "declared body exceeds the {} MiB body cap",
        BODY_CAP_BYTES / (1024 * 1024)
    )
}

fn deadline_message(secs: u64) -> String {
    format!("request deadline exceeded ({secs} s per request)")
}

/// Take a slot for a connection from `peer`. A loopback peer (a reverse proxy or
/// port forward on this machine) may stand for many clients, so only the total
/// cap counts it.
fn take_slot(pool: &ConnectionPool, peer: IpAddr) -> Result<PoolSlot, PoolFull> {
    let counted = (!peer.to_canonical().is_loopback()).then(|| charged_address(peer));
    pool.try_acquire_for(counted)
}

/// Refuse a connection accepted above a connection cap with a readable 503
/// and close. This runs in the accept loop, before any per-connection write
/// timeout exists, so the write is bounded here: a peer that never reads its
/// refusal must not stall accepting. The refusal is best-effort by decision —
/// a failed timeout setup or a failed write just drops the connection — so
/// both results are deliberately discarded.
fn refuse_over_cap(stream: TcpStream, full: PoolFull) -> Result<(), AmError> {
    let _ = stream.set_write_timeout(Some(REFUSAL_WRITE_SLICE));
    write_json(
        Conn::Plain(stream),
        503,
        &refusal_body("service_unavailable", &full.to_string()),
    )
}

/// Accept loop: non-blocking accept with a 50 ms `WouldBlock` sleep; the stop
/// flag is polled at the top of every iteration. Each accepted connection
/// takes one pool slot and runs on its own worker thread; when the pool or the
/// peer address's share of it is full the connection is refused with a readable
/// 503 and closed.
pub(crate) fn serve_loop(ctx: &ServeContext) {
    loop {
        if ctx.stop.load(Ordering::SeqCst)
            || ctx.started.elapsed() > Duration::from_secs(ctx.ttl_secs)
        {
            return;
        }
        match ctx.listener.accept() {
            Ok((stream, peer)) => {
                // The accepted stream inherits the listener's non-blocking
                // mode on some platforms; every read below relies on blocking
                // behavior with timeouts, so this setup failure is a broken
                // invariant and is named here rather than discarded.
                stream
                    .set_nonblocking(false)
                    .expect("accepted stream must return to blocking mode");
                match take_slot(&ctx.pool, peer.ip()) {
                    Ok(slot) => {
                        let options = Arc::clone(&ctx.options);
                        std::thread::Builder::new()
                            .name("clio-sync-conn".into())
                            .spawn(move || {
                                let _slot = slot; // released by Drop on every exit path
                                let _ = handle_connection(&options, stream);
                            })
                            .expect("connection worker spawn");
                    }
                    // A TLS peer cannot read a plain refusal, and a handshake
                    // here would stall the accept loop, so it is closed unanswered.
                    Err(_) if ctx.options.tls.is_some() => drop(stream),
                    Err(full) => {
                        let _ = refuse_over_cap(stream, full);
                    }
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return,
        }
    }
}

/// Handle one connection from first byte to response. The total request
/// deadline starts here, at the first accepted byte.
fn handle_connection(options: &ServeOptions, stream: TcpStream) -> Result<(), AmError> {
    let deadline = Instant::now() + Duration::from_secs(options.deadline_secs);
    // Bound response writes too: a client that never reads must not hold its
    // connection slot on a stalled write.
    stream.set_write_timeout(Some(READ_SLICE)).map_err(|e| {
        AmError::new(
            ErrorCode::Internal,
            format!("write timeout setup failed: {e}"),
        )
    })?;
    // The handshake runs under the same deadline as the read. A failed one has
    // no channel to answer on, so the connection closes without a response.
    let mut stream = match &options.tls {
        None => Conn::Plain(stream),
        Some(config) => accept(config, stream, deadline)
            .map_err(|_| AmError::new(ErrorCode::Internal, "sync TLS handshake failed"))?,
    };
    let head = match read_head(&mut stream, deadline) {
        Ok(head) => head,
        Err(e) => return refuse_read(options, stream, e),
    };
    let Some(route) = head.route else {
        return refuse_unread(
            stream,
            404,
            &serde_json::json!({ "ok": false, "code": "not_found", "message": "unknown route" }),
        );
    };
    // Credentials are resolved here, after route resolution and before the body
    // is read: the store is read as it is now, and the handlers read the scope
    // this request was bound to. No other path reaches a handler, and a peer
    // without a credential never makes the server buffer a body.
    let Ok(auth) = authorize_current_request(
        options.token_file.as_deref(),
        options.dev_mode,
        head.authorization.as_deref(),
    ) else {
        return refuse_unread(
            stream,
            401,
            &serde_json::json!({ "ok": false, "code": "forbidden", "message": "unauthorized" }),
        );
    };
    let body = match read_body(&mut stream, head, deadline) {
        Ok(body) => body,
        Err(e) => return refuse_read(options, stream, e),
    };
    // One deadline check, here: receiving is bounded by the loop in `http`, and
    // this catches a request whose read finished so close to the deadline that
    // the work has already spent. There is deliberately no check after the
    // handler runs — a push whose apply overruns finishes and is answered with
    // its normal acknowledgement, not refused after the fact.
    if Instant::now() >= deadline {
        return refuse_read(options, stream, ReadRequestError::Deadline);
    }
    match route {
        Route::Push => handle_push(options, stream, &body, &auth),
        Route::Pull => handle_pull(options, stream, &body, &auth),
        Route::Status => handle_status(options, stream, &auth),
    }
}

/// Answer a request whose head or body could not be read.
fn refuse_read(
    options: &ServeOptions,
    stream: Conn,
    error: ReadRequestError,
) -> Result<(), AmError> {
    let (status, code, message) = match error {
        ReadRequestError::OversizeHead => (413, "payload_too_large", head_cap_message()),
        ReadRequestError::OversizeBody => (413, "payload_too_large", body_cap_message()),
        ReadRequestError::Malformed => (400, "bad_request", "malformed request head".to_owned()),
        ReadRequestError::Deadline => (
            408,
            "request_timeout",
            deadline_message(options.deadline_secs),
        ),
        // Pure I/O errors close the connection silently, as before the
        // bounds existed: there is no meaningful response to send.
        ReadRequestError::Io(e) => return Err(io_read(e)),
    };
    write_json(stream, status, &refusal_body(code, &message))
}

/// Refuse a request on its head alone, then discard what the peer is still
/// sending for at most `REFUSAL_LINGER` and `BODY_CAP_BYTES`. A client sends its
/// whole body before it reads the answer, and a close with unread bytes resets
/// the connection, so without this its send would fail and the refusal be lost.
fn refuse_unread(mut stream: Conn, status: u16, body: &serde_json::Value) -> Result<(), AmError> {
    respond(&mut stream, status, body)?;
    let until = Instant::now() + REFUSAL_LINGER;
    let mut chunk = [0u8; 8192];
    let mut left = BODY_CAP_BYTES;
    while left > 0 {
        let wait = until.saturating_duration_since(Instant::now());
        if wait.is_zero() || stream.set_read_timeout(Some(wait)).is_err() {
            break;
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => left = left.saturating_sub(n),
            // A TLS stream also answers this for a record that is not complete.
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(_) => break,
        }
    }
    Ok(())
}

/// Write one JSON response with a `Connection: close` head.
///
/// The write side is shut down before the socket is dropped. See the module's
/// "Why the write side is shut down" note: dropping a socket that still has the
/// peer's request bytes unread in its receive queue aborts the connection, and
/// the reset discards the response the peer has not read yet.
pub(crate) fn write_json(
    mut stream: Conn,
    status: u16,
    body: &serde_json::Value,
) -> Result<(), AmError> {
    respond(&mut stream, status, body)
}

/// [`write_json`] on a stream the caller keeps.
fn respond(stream: &mut Conn, status: u16, body: &serde_json::Value) -> Result<(), AmError> {
    // Serializing a `serde_json::Value` cannot fail.
    let payload = serde_json::to_vec(body).expect("serialize response");
    let status_text = if status == 200 { "OK" } else { "Error" };
    let head = format!(
        "HTTP/1.1 {status} {status_text}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(&payload))
        .map_err(|e| AmError::new(ErrorCode::Internal, format!("write failed: {e}")))?;
    let _ = stream.flush();
    // The head already promised `Connection: close`, so the FIN belongs here: it
    // is queued behind the payload, so the peer reads the response first and the
    // close afterwards. A best-effort call by decision — a peer that has already
    // gone away makes this fail, and there is nothing left to say to it.
    stream.close_write();
    Ok(())
}

pub(crate) fn write_status_error(stream: Conn, status: u16, err: &AmError) -> Result<(), AmError> {
    write_json(
        stream,
        status,
        &serde_json::json!({ "ok": false, "code": err.code.as_str(), "message": err.message }),
    )
}

#[cfg(test)]
#[path = "server_conn_refusal_tests.rs"]
mod server_conn_refusal_tests;

#[cfg(test)]
#[path = "server_conn_tests.rs"]
pub(crate) mod server_conn_tests;
