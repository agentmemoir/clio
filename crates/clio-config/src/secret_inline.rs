// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for scrubbing secrets written inline in prose:
//! `key: secret` pairs, quoted JSON keys, `Authorization` headers with their
//! scheme, and the password inside a `scheme://user:password@host` address.
//!
//! ## Owns
//! - The inline marker list and the auth schemes whose next word is the secret
//! - The value span rules: a quoted value ends at its quote, a bare one at a gap
//!
//! ## Does not own
//! - The mask literal and masking by field name (see `secret`)
//! - Finding the userinfo of an address (see `clio-types`'s `net`)
//!
//! ## Boundary
//!
//! Changes to which prose shapes carry a secret should normally require changes
//! here. Changes to masking JSON trees by name should not.
//!
//! Keep this module focused on inline prose scrubbing.

use super::{REDACTED, mask_secret};
use clio_types::net::redact_url_credentials;

/// Names that start a `name: value` or `name=value` secret. Matching ignores
/// case and reads `-` as `_`, so `API-KEY` is `api_key`.
const INLINE_MARKERS: &[&str] = &[
    "authorization",
    "api_key",
    "apikey",
    "secret",
    "password",
    "token",
    "dek",
    "credential",
    "private_key",
];

/// Auth schemes that an `Authorization` value can open with; the word after the
/// scheme is the credential, so the scheme stays and the credential goes.
const AUTH_SCHEMES: &[&str] = &["bearer", "basic", "digest", "token"];

/// Scrub every inline secret in prose (all occurrences of every shape).
///
/// A credentialed address loses its `user:password` first. Then every marker
/// followed by `:` or `=` masks its value; a closing quote and spaces may sit
/// between the marker and the separator, and a quoted value is masked up to its
/// closing quote. An `Authorization` value keeps its scheme word (`Bearer`,
/// `Basic`) and loses the credential after it.
///
/// Idempotent: a value that is already [`REDACTED`] is left alone, so passing
/// an exported bundle back through the scrubber cannot mangle the masks the
/// export already applied. Indexes advance by whole characters so multi-byte
/// Unicode never splits a code point. The time is linear in the text: one pass
/// for the addresses, then one for each marker.
#[must_use]
pub fn scrub_inline_secrets(text: &str) -> String {
    INLINE_MARKERS
        .iter()
        .fold(redact_url_credentials(text), |out, marker| {
            mask_marker(&out, marker)
        })
}

/// `text` with the value after every `marker` masked, ignoring case and reading
/// `-` as `_`.
fn mask_marker(text: &str, marker: &str) -> String {
    // Both rewrites keep every byte offset, so a position here is one in `text`.
    let haystack = text.to_ascii_lowercase().replace('-', "_");
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut from = 0;
    while let Some(found) = haystack[from..].find(marker) {
        from += found + marker.len();
        let Some(start) = value_start(text, from) else {
            continue;
        };
        let (begin, end) = secret_span(text, start, marker == "authorization");
        let value = &text[begin..end];
        if !value.is_empty() && value != REDACTED {
            out.push_str(&text[copied..begin]);
            out.push_str(&mask_secret(value));
            copied = end;
        }
        from = end;
    }
    out.push_str(&text[copied..]);
    out
}

/// Where the value after a marker starts: past an optional closing quote, any
/// gap, the `:` or `=` separator, and the gap after it. `None` when no
/// separator follows the marker.
fn value_start(out: &str, mut index: usize) -> Option<usize> {
    index += quote_len(out, index);
    index = skip_gaps(out, index);
    matches!(next_char(out, index), Some(':' | '=')).then(|| skip_gaps(out, index + 1))
}

/// The byte span of the secret in the value at `start`.
///
/// With `scheme_first`, a value that is only an auth scheme word is not the
/// secret; the credential after it is.
fn secret_span(out: &str, start: usize, scheme_first: bool) -> (usize, usize) {
    let (begin, end) = value_span(out, start);
    let value = &out[begin..end];
    if scheme_first && AUTH_SCHEMES.iter().any(|s| value.eq_ignore_ascii_case(s)) {
        return value_span(out, skip_gaps(out, end));
    }
    (begin, end)
}

/// The byte length of the quote at `index`: 1 for `"` or `'`, 2 for a quote
/// escaped with a backslash, as in JSON written inside a string, 0 for none.
fn quote_len(out: &str, index: usize) -> usize {
    match out.as_bytes().get(index..).unwrap_or_default() {
        [b'"' | b'\'', ..] => 1,
        [b'\\', b'"' | b'\'', ..] => 2,
        _ => 0,
    }
}

/// The value's byte span: inside its quotes for a quoted value (to the end of
/// the line when the quote never closes), else up to the next gap or line end.
///
/// A plain quote ends at the same quote not escaped with a backslash, so an
/// escaped quote inside the value does not end it. An escaped quote ends at the
/// same escaped quote. The scan stops only on ASCII bytes, which are always
/// character boundaries.
fn value_span(out: &str, start: usize) -> (usize, usize) {
    let open = quote_len(out, start);
    if open == 0 {
        return (start, skip_value(out, start));
    }
    let bytes = out.as_bytes();
    let begin = start + open;
    let quote = bytes[begin - 1];
    let mut end = begin;
    while let Some(&byte) = bytes.get(end) {
        match byte {
            b'\n' => break,
            b'\\' if open == 2 && bytes.get(end + 1) == Some(&quote) => break,
            b'\\' if open == 1 && bytes.get(end + 1) != Some(&b'\n') => end += 1,
            _ if open == 1 && byte == quote => break,
            _ => {}
        }
        end += 1;
    }
    (begin, end.min(bytes.len()))
}

fn next_char(out: &str, index: usize) -> Option<char> {
    out.get(index..).and_then(|s| s.chars().next())
}

fn skip_gaps(out: &str, mut index: usize) -> usize {
    while let Some(ch) = next_char(out, index) {
        if ch == ' ' || ch == '\t' {
            index += ch.len_utf8();
        } else {
            break;
        }
    }
    index
}

fn skip_value(out: &str, mut index: usize) -> usize {
    while let Some(ch) = next_char(out, index) {
        if ch == ' ' || ch == '\t' || ch == '\n' {
            break;
        }
        index += ch.len_utf8();
    }
    index
}

#[cfg(test)]
#[path = "secret_inline_tests.rs"]
mod tests;
