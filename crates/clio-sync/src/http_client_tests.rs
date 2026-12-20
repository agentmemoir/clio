// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the JSON POST client of the HTTP transport against a raw
//! one-shot TCP responder: a valid decode for both shapes, every refusal of a
//! dead endpoint, a malformed or wrong-shape body, a non-200 status, the
//! refusal detail, and the response value bound.
//!
//! ## Owns
//! - Unit coverage for `http_client` (`post_json` and `post_json_status`)
//!
//! ## Does not own
//! - Request framing and the server-side read bounds (`http_tests`)
//!
//! ## Boundary
//!
//! Tests here break when the client POST exchange changes; they never change it.
//!
//! Keep this module focused on the client POST tests.

use super::post_json;
use crate::http::{MAX_RESPONSE_VALUES, content_length};
use crate::protocol::{PullResponse, PushAck};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

fn respond_once(response: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr").to_string();
    thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            // Read the whole request before answering; a close with unread bytes
            // sends RST and can discard the response the client already buffered.
            read_whole_request(&mut stream);
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Write);
            thread::sleep(Duration::from_millis(5));
        }
    });
    addr
}

/// Reads one request: the head up to its blank line, then the declared
/// `Content-Length` bytes. Returns when the request is complete, on close, or
/// on a read timeout.
fn read_whole_request(stream: &mut TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..pos]);
            if buf.len() >= pos + 4 + content_length(&head).unwrap_or(0) {
                return;
            }
        }
    }
}

fn body() -> serde_json::Value {
    serde_json::json!({ "bank": "b1" })
}

#[test]
fn post_json_decodes_a_valid_response_for_both_shapes() {
    let addr = respond_once(
        "HTTP/1.1 200 OK\r\nContent-Length: 46\r\n\r\n\
         {\"cursor\":\"c1\",\"accepted\":[],\"rejected\":[]}",
    );
    let ack: PushAck = post_json(&addr, None, "/sync/push", None, &body()).expect("push ack");
    assert_eq!(ack.cursor, "c1");

    let addr = respond_once(
        "HTTP/1.1 200 OK\r\nContent-Length: 49\r\n\r\n\
         {\"mutations\":[],\"next_cursor\":\"n1\",\"has_more\":false}",
    );
    let page: PullResponse =
        post_json(&addr, None, "/sync/pull", Some("tok"), &body()).expect("page");
    assert_eq!(page.next_cursor, "n1");
    assert!(!page.has_more);
}

#[test]
fn post_json_refuses_a_dead_endpoint_for_both_shapes() {
    let cmd = post_json::<PushAck>("127.0.0.1:1", None, "/sync/push", None, &body());
    assert!(cmd.is_err());
    let page = post_json::<PullResponse>("127.0.0.1:1", None, "/sync/pull", None, &body());
    assert!(page.is_err());
}

#[test]
fn post_json_rejects_a_malformed_response_body() {
    let addr = respond_once("HTTP/1.1 200 OK\r\n\r\nnot-json{");
    assert!(post_json::<PushAck>(&addr, None, "/sync/push", None, &body()).is_err());
    let addr = respond_once("HTTP/1.1 200 OK\r\n\r\nnot-json{");
    assert!(post_json::<PullResponse>(&addr, None, "/sync/pull", None, &body()).is_err());
}

/// A peer response of many small values is refused before it is parsed into a
/// tree.
#[test]
fn post_json_refuses_a_response_past_the_value_bound() {
    let zeros = vec!["0"; MAX_RESPONSE_VALUES].join(",");
    let response: &'static str =
        Box::leak(format!("HTTP/1.1 200 OK\r\n\r\n[{zeros}]").into_boxed_str());
    let addr = respond_once(response);
    let err = post_json::<PullResponse>(&addr, None, "/sync/pull", None, &body())
        .expect_err("a response past the value bound is refused");
    assert!(err.message.contains("JSON values"), "{err:?}");
}

#[test]
fn post_json_rejects_a_wrong_response_shape() {
    let addr = respond_once("HTTP/1.1 200 OK\r\n\r\n{\"ok\":true}");
    assert!(post_json::<PushAck>(&addr, None, "/sync/push", None, &body()).is_err());
    let addr = respond_once("HTTP/1.1 200 OK\r\n\r\n{\"ok\":true}");
    assert!(post_json::<PullResponse>(&addr, None, "/sync/pull", None, &body()).is_err());
}

#[test]
fn post_json_rejects_a_non_200_status() {
    let addr = respond_once("HTTP/1.1 403 Forbidden\r\n\r\n{\"message\":\"no\"}");
    let err = post_json::<PushAck>(&addr, None, "/sync/push", None, &body()).expect_err("403");
    assert!(err.message.contains("403"));
}

/// A peer that is not a sync server is not repeated: the remote is whatever
/// host the caller named, so its body would hand back an internal service's
/// answer.
#[test]
fn post_json_does_not_repeat_a_foreign_refusal_body() {
    let addr = respond_once("HTTP/1.1 400 Bad Request\r\n\r\n{\"leak\":\"INTERNAL_JSON_BODY\"}");
    let err = post_json::<PushAck>(&addr, None, "/sync/pull", None, &body()).expect_err("400");
    assert_eq!(err.message, "remote rejected (400)", "{err:?}");
}

/// A sync server's own refusal keeps its code and its message, cut short.
#[test]
fn post_json_repeats_a_sync_refusal_code_and_a_short_message() {
    let addr = respond_once(
        "HTTP/1.1 403 Forbidden\r\n\r\n{\"ok\":false,\"code\":\"forbidden\",\"message\":\"unauthorized\"}",
    );
    let err = post_json::<PushAck>(&addr, None, "/sync/push", None, &body()).expect_err("403");
    assert_eq!(
        err.message,
        "remote rejected (403): forbidden: unauthorized"
    );
    let long = Box::leak(
        format!(
            "HTTP/1.1 403 Forbidden\r\n\r\n{{\"ok\":false,\"code\":\"forbidden\",\"message\":\"{}\"}}",
            "x".repeat(500)
        )
        .into_boxed_str(),
    );
    let err = post_json::<PushAck>(&respond_once(long), None, "/sync/push", None, &body())
        .expect_err("403");
    let expected = format!("remote rejected (403): forbidden: {}", "x".repeat(200));
    assert_eq!(
        err.message, expected,
        "the message is cut to 200 characters"
    );
    let addr = respond_once(
        "HTTP/1.1 403 Forbidden\r\n\r\n{\"ok\":false,\"code\":\"Not Snake\",\"message\":\"m\"}",
    );
    let err = post_json::<PushAck>(&addr, None, "/sync/push", None, &body()).expect_err("403");
    assert_eq!(
        err.message, "remote rejected (403)",
        "a code that is not a sync code"
    );
}

/// A request whose body arrives after a pause must still be read whole before
/// the responder answers. Before the fix, the responder stopped reading after a
/// 50 ms idle window and answered while the request was still in flight.
#[test]
fn respond_once_answers_only_after_the_whole_request_arrives() {
    let addr = respond_once("HTTP/1.1 403 Forbidden\r\n\r\n{\"message\":\"no\"}");
    let payload = body().to_string();
    let head = format!(
        "POST /sync/push HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
        payload.len()
    );
    let mut stream = TcpStream::connect(&addr).expect("connect");
    stream.write_all(head.as_bytes()).expect("head");
    thread::sleep(Duration::from_millis(300));
    stream.write_all(payload.as_bytes()).expect("body");
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .expect("read the response");
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");
}
