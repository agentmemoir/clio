// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests push body decoding: a body that is not JSON or a row that
//! does not decode is an argument error, a body past the value bound, a push
//! past the mutation bound or a sealed payload past the value bound is out of
//! range, and the largest batch a client sends decodes.
//!
//! ## Owns
//! - Behavior coverage for `decode_push` and its bounds, sealed rows included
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

use super::{MAX_PUSH_MUTATIONS, MAX_PUSH_ROW_BYTES, MAX_PUSH_VALUES, decode_push};
use crate::apply_fixtures::upsert;
use crate::client::client_tests::paired_key;
use crate::crypto::SyncCipherKey;
use crate::protocol::{SyncContent, SyncMutation};
use crate::server::server_tests::{http, push_body, serve};
use clio_types::{ErrorCode, json_value_bound};
use serde_json::{Value, json};

/// A body that is not JSON is refused as an argument error, before any bank or
/// mutation is read.
#[test]
fn a_push_body_that_is_not_json_is_refused_locally() {
    let err = decode_push("{ not json", None).expect_err("the body does not parse");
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
    let err = decode_push(r#"{"bank":"b-a","mutations":[7]}"#, None)
        .expect_err("a number is not a mutation");
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    assert!(
        err.message.contains("bad mutation"),
        "the refusal names the mutation: {}",
        err.message
    );
}

/// A body of many small values is refused on its bytes, before the parse can
/// build a tree many times the body's size. The body is cut short, so only a
/// refusal made before the parse answers out of range rather than bad body.
#[test]
fn a_push_body_past_the_value_bound_is_refused_before_the_parse() {
    let zeros = vec!["0"; MAX_PUSH_VALUES].join(",");
    let body = format!(r#"{{"bank":"b-a","mutations":[{zeros}"#);
    let err = decode_push(&body, None).expect_err("the body is past the value bound");
    assert_eq!(err.code, ErrorCode::OutOfRange);
    assert!(err.message.contains("JSON values"), "{}", err.message);
}

/// A push of more rows than one batch of every kind is refused before any row
/// decodes.
#[test]
fn a_push_past_the_mutation_bound_is_refused() {
    let rows = vec!["{}"; MAX_PUSH_MUTATIONS + 1].join(",");
    let body = format!(r#"{{"bank":"b-a","mutations":[{rows}]}}"#);
    let err = decode_push(&body, None).expect_err("the push is past the mutation bound");
    assert_eq!(err.code, ErrorCode::OutOfRange);
    assert!(err.message.contains("mutations"), "{}", err.message);
}

/// As many plaintext item rows as the largest batch holds decode under both
/// bounds. The sealed page-full push of every kind is measured with the body
/// cap (`server_push_payload_measurement_tests`).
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
    let (bank, decoded) = decode_push(&body, None).expect("the largest batch decodes");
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

/// One item row sealed under `key` with `plaintext` as its payload.
fn sealed(key: &SyncCipherKey, plaintext: &[u8]) -> SyncMutation {
    let mut m = upsert("m-s", "b-a", "2026-01-01T00:00:00Z", "dev-a", "gist");
    let cipher = key
        .seal(plaintext, &m.execution_view().aad())
        .expect("seal the row");
    m.content = SyncContent::Cipher(cipher);
    m
}

/// A sealed row is one string on the wire, so its payload is judged once the
/// serving peer's key opens it: a payload of many small values is refused
/// before the subject guard or the apply path parses it.
#[test]
fn a_sealed_payload_past_the_value_bound_is_refused_when_the_key_opens_it() {
    let key = paired_key();
    let zeros = format!("[{}]", vec!["0"; MAX_PUSH_VALUES].join(","));
    let body = push_body("b-a", &[sealed(&key, zeros.as_bytes())]).to_string();
    let err = decode_push(&body, Some(&key)).expect_err("the sealed payload is past the bound");
    assert_eq!(err.code, ErrorCode::OutOfRange);
    assert!(err.message.contains("sealed payload"), "{}", err.message);
    // A peer with no key never opens the row, so it builds no tree from it.
    decode_push(&body, None).expect("a peer with no key relays the row");
}

/// A sealed row of ordinary size decodes under the key.
#[test]
fn an_ordinary_sealed_row_decodes_under_the_key() {
    let key = paired_key();
    let body = push_body("b-a", &[sealed(&key, br#"{"subject_id":"s1"}"#)]).to_string();
    let (_, decoded) = decode_push(&body, Some(&key)).expect("an ordinary sealed row decodes");
    assert_eq!(decoded.len(), 1);
}

/// A push body that carries one mutation with `gist` as its whole content.
fn one_row_body(gist: &str) -> String {
    let mut m = upsert("m-1", "b-a", "2026-01-01T00:00:00Z", "dev-a", "g");
    m.content = SyncContent::Plain(json!(gist));
    serde_json::to_string(&push_body("b-a", &[m])).expect("body")
}

/// A mutation past the row byte bound is refused before it is stored, so no
/// stored row is larger than the pull page that serves it. A row just within
/// the bound still decodes.
#[test]
fn a_push_mutation_past_the_row_byte_bound_is_refused() {
    let err = decode_push(&one_row_body(&"x".repeat(MAX_PUSH_ROW_BYTES)), None)
        .expect_err("the row is past the byte bound");
    assert_eq!(err.code, ErrorCode::OutOfRange);
    assert!(err.message.contains("bytes"), "{}", err.message);
    let (_, rows) = decode_push(&one_row_body(&"x".repeat(MAX_PUSH_ROW_BYTES - 4096)), None)
        .expect("a row within the bound decodes");
    assert_eq!(rows.len(), 1);
}
