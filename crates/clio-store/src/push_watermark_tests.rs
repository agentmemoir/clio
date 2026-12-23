// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the push-watermark token: roundtrip, rejection, and the
//! token without its entity id.
//!
//! ## Owns
//! - Unit coverage for `push_watermark`
//!
//! ## Does not own
//! - What an erasure leaves of a stored watermark (`clio-sync`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{decode_watermark, encode_watermark, without_entity};
use base64::Engine;

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[test]
fn watermark_roundtrip_and_rejects() {
    let token = encode_watermark("bank-a", "2026-01-01T00:00:00Z");
    assert_eq!(
        decode_watermark("bank-a", &token).unwrap(),
        "2026-01-01T00:00:00Z"
    );
    assert!(decode_watermark("bank-b", &token).is_err());
    assert_eq!(
        decode_watermark("bank-a", "").unwrap(),
        "1970-01-01T00:00:00Z"
    );
    assert!(decode_watermark("bank-a", "junk").is_err());
}

#[test]
fn watermark_codec_rejects_every_malformed_shape() {
    // Not valid base64url.
    assert!(decode_watermark("b", "!!!").is_err());
    // No `wm:` prefix after decoding.
    assert!(decode_watermark("b", &b64(b"zzz")).is_err());
    // `wm:` prefix but no checksum separator.
    assert!(decode_watermark("b", &b64(b"wm:abc")).is_err());
    // Well-formed but with a mismatched checksum.
    assert!(decode_watermark("b", &b64(b"wm:2026-01-01T00:00:00Z:deadbeef")).is_err());
}

#[test]
fn a_watermark_without_its_entity_keeps_the_stamp() {
    let stamp = "2026-01-01T00:00:00Z";
    // An id may hold the separator itself.
    for entity in ["edge-1", "expl\u{1f}b\u{1f}lo\u{1f}hi\u{1f}text"] {
        let token = encode_watermark("b", &format!("{stamp}\u{1f}{entity}"));
        let stripped = without_entity("b", &token).expect("the token names an entity");
        assert_eq!(
            decode_watermark("b", &stripped).unwrap(),
            format!("{stamp}\u{1f}")
        );
        assert_eq!(without_entity("b", &stripped), None, "nothing left to drop");
    }
    for other in [
        encode_watermark("b", stamp),
        encode_watermark("other", &format!("{stamp}\u{1f}edge-1")),
        b64(b"1:deadbeef"),
        String::new(),
    ] {
        assert_eq!(without_entity("b", &other), None, "{other}");
    }
}
