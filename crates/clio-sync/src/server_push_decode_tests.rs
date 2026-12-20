// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests push body decoding: a body that is not JSON or a row that
//! does not decode is an argument error, a body past the value bound or a push
//! past the mutation bound is out of range, and the largest batch a client
//! sends decodes.
//!
//! ## Owns
//! - Behavior coverage for `decode_push` and its two bounds
//! - The 413 the push route answers for a body past the value bound
//!
//! ## Does not own
//! - The byte cap on the body (`server_conn` tests)
//! - Authorization and apply on the push route (`server_push` tests)
//!
//! ## Boundary
//!
//! These tests break when push decoding or its bounds change; they never
//! change either.
//!
//! Keep this module focused on push body decoding.

use super::{MAX_PUSH_MUTATIONS, MAX_PUSH_VALUES, decode_push};
use crate::apply_fixtures::upsert;
use crate::server::server_tests::{http, push_body, serve};
use clio_types::{ErrorCode, json_value_bound};
use serde_json::{Value, json};

/// A body that is not JSON is refused as an argument error, before any bank or
/// mutation is read.
#[test]
fn a_push_body_that_is_not_json_is_refused_locally() {
    let err = decode_push("{ not json").expect_err("the body does not parse");
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    assert!(
        err.message.contains("bad push body"),
        "the refusal names the body: {}",
        err.message
    );
}

/// A body whose mutation does not decode is refused as an argument error, so a
/// malformed row never reaches the apply path.
#[test]
fn a_push_mutation_that_does_not_decode_is_refused_locally() {
    let err =
        decode_push(r#"{"bank":"b-a","mutations":[7]}"#).expect_err("a number is not a mutation");
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    assert!(
        err.message.contains("bad mutation"),
        "the refusal names the mutation: {}",
        err.message
    );
}

/// A body of many small values is refused on its bytes, before the parse can
/// build a tree many times the body's size.
#[test]
fn a_push_body_past_the_value_bound_is_refused_before_the_parse() {
    let zeros = vec!["0"; MAX_PUSH_VALUES].join(",");
    let body = format!(r#"{{"bank":"b-a","mutations":[{zeros}]}}"#);
    let err = decode_push(&body).expect_err("the body is past the value bound");
    assert_eq!(err.code, ErrorCode::OutOfRange);
    assert!(err.message.contains("JSON values"), "{}", err.message);
}

/// A push of more rows than one batch of every kind is refused before any row
/// decodes.
#[test]
fn a_push_past_the_mutation_bound_is_refused() {
    let rows = vec!["{}"; MAX_PUSH_MUTATIONS + 1].join(",");
    let body = format!(r#"{{"bank":"b-a","mutations":[{rows}]}}"#);
    let err = decode_push(&body).expect_err("the push is past the mutation bound");
    assert_eq!(err.code, ErrorCode::OutOfRange);
    assert!(err.message.contains("mutations"), "{}", err.message);
}

/// The largest batch a client sends, a full page of plaintext item rows for
/// every kind, decodes under both bounds.
#[test]
fn the_largest_client_batch_decodes() {
    let mutations: Vec<_> = (0..MAX_PUSH_MUTATIONS)
        .map(|n| {
            upsert(
                &format!("m-{n}"),
                "b-a",
                "2026-01-01T00:00:00Z",
                "dev-a",
                "gist",
            )
        })
        .collect();
    let body = push_body("b-a", &mutations).to_string();
    assert!(
        json_value_bound(body.as_bytes()) * 2 < MAX_PUSH_VALUES,
        "a full batch keeps half the value bound free"
    );
    let (bank, decoded) = decode_push(&body).expect("the largest batch decodes");
    assert_eq!(bank, "b-a");
    assert_eq!(decoded, mutations);
}

/// The route answers a body past the value bound with 413 and the out-of-range
/// code, so the sender learns the cap.
#[test]
fn the_push_route_answers_a_body_past_the_value_bound_with_413() {
    let (server, _store) = serve(&["b-a"], Some("t1"), false, None, None);
    let body = json!({ "bank": "b-a", "mutations": vec![Value::from(0); MAX_PUSH_VALUES] });
    let (status, value) = http(server.addr(), "POST", "/sync/push", Some("t1"), Some(&body));
    assert_eq!(status, 413, "{value}");
    assert_eq!(value["code"], ErrorCode::OutOfRange.as_str(), "{value}");
    server.stop();
}
