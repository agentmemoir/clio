// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for masking the passwords of an address or a
//! connection string, alone or inside a longer text.
//!
//! ## Owns
//! - The password of a `scheme://user:password@host` address
//! - The `password` and `sslpassword` parameters in the query of an address
//! - The same two keywords of a `key=value` connection string
//!
//! ## Does not own
//! - Reading a host out of an address (see `net`)
//! - Secrets written in prose, and masking by field name (`clio-config`)
//!
//! ## Boundary
//!
//! A new way to write a password into a connection string should normally
//! require changes here only. Every printed address goes through this module.
//!
//! Keep this module focused on finding passwords and masking them.

use std::ops::Range;

use crate::net::is_scheme_char;

/// The longest parameter name that can spell a password key, with every byte
/// percent-encoded, and the `=` after it.
const MAX_KEY_BYTES: usize = 34;

/// `text` with every password of every address and connection string in it
/// replaced by `***`, in time linear in the text.
///
/// Where the text cannot be told apart from a password it is redacted: a wider
/// mask loses part of a message, a narrower one prints a secret. A userinfo
/// carrying only a user name is left alone: that address holds no password.
#[must_use]
pub fn redact_url_credentials(text: &str) -> String {
    let mut spans = userinfo_spans(text);
    spans.extend(query_spans(text));
    spans.extend(keyword_spans(text));
    mask(text, spans)
}

/// `text` with each span, or each run of overlapping spans, replaced by `***`.
fn mask(text: &str, mut spans: Vec<Range<usize>>) -> String {
    spans.sort_unstable_by_key(|span| span.start);
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(spans.len());
    for span in spans {
        match merged.last_mut() {
            Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
            _ => merged.push(span),
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for span in merged {
        out.push_str(&text[copied..span.start]);
        out.push_str("***");
        copied = span.end;
    }
    out.push_str(&text[copied..]);
    out
}

/// The `user:password` userinfo of every `scheme://` address.
///
/// The userinfo ends at the last `@` of the address: an `@`, `/`, `?`, `#`
/// or quote may sit inside a password, so none of them ends it.
fn userinfo_spans(text: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut listed = listed_address_commas(text);
    // Where the address list entry being read ends, and the last `@` before it.
    let (mut limit, mut last_at) = (0, None);
    let mut from = 0;
    while let Some(sep) = text[from..].find("://") {
        let start = from + sep + 3;
        if limit < start {
            limit = listed.find(|comma| *comma >= start).unwrap_or(text.len());
            last_at = text[start..limit].rfind('@').map(|at| start + at);
        }
        let end = text[start..limit]
            .find(|c: char| c.is_whitespace() || "`\"<>".contains(c))
            .map_or(limit, |at| start + at);
        let token = &text[start..end];
        let userinfo_end = match token.rfind('@') {
            Some(at) => Some(start + at),
            None if is_cut_password(token) => last_at.filter(|at| *at >= start),
            None => None,
        };
        from = match userinfo_end {
            Some(at) if text[start..at].contains(':') => {
                spans.push(start..at);
                at
            }
            _ => end,
        };
    }
    spans
}

/// The value of every password parameter in the query of an address.
///
/// The driver decodes a parameter name and reads its value up to the next
/// `&`, so a space, quote, or `@` in the value does not end it.
fn query_spans(text: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if let Some(address) = line.find("://") {
            let mut taken = address;
            for (mark, _) in line[address..].match_indices(['?', '&']) {
                let key = address + mark + 1;
                let mut head = line[key..].bytes().take(MAX_KEY_BYTES);
                let Some(length) = head.position(|byte| byte == b'=') else {
                    continue;
                };
                if key <= taken || !is_password_key(&line[key..key + length]) {
                    continue;
                }
                let start = key + length + 1;
                let end = line[start..]
                    .find(['&', '\r', '\n'])
                    .map_or(line.len(), |at| start + at);
                if start < end {
                    spans.push(offset + start..offset + end);
                }
                taken = end;
            }
        }
        offset += line.len();
    }
    spans
}

/// Whether the percent-encoded parameter name `key` names a password.
fn is_password_key(key: &str) -> bool {
    let mut name = String::with_capacity(key.len());
    let mut rest = key;
    while let Some(first) = rest.chars().next() {
        let escaped = rest
            .strip_prefix('%')
            .and_then(|hex| u8::from_str_radix(hex.get(..2)?, 16).ok());
        name.push(escaped.map_or(first, char::from));
        rest = &rest[escaped.map_or(first.len_utf8(), |_| 3)..];
    }
    name.eq_ignore_ascii_case("password") || name.eq_ignore_ascii_case("sslpassword")
}

/// The value of every `password` keyword of a `key=value` connection string.
///
/// A keyword after `?` or `&` belongs to a query, which `query_spans` reads.
fn keyword_spans(text: &str) -> Vec<Range<usize>> {
    let lower = text.to_ascii_lowercase();
    let mut spans: Vec<Range<usize>> = Vec::new();
    for (at, word) in lower.match_indices("password") {
        let key = if lower[..at].ends_with("ssl") {
            at - 3
        } else {
            at
        };
        let inside_a_word = text[..key]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '?' | '&'));
        if inside_a_word || spans.last().is_some_and(|taken| at < taken.end) {
            continue;
        }
        let after = text[at + word.len()..].trim_start();
        let Some(value) = after.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let inner = value_span(value);
        if !inner.is_empty() {
            let start = text.len() - value.len();
            spans.push(start + inner.start..start + inner.end);
        }
    }
    spans
}

/// The secret part of the keyword value that opens `value`: inside its quotes,
/// plain or backslash-escaped, else up to the next gap. A backslash keeps the
/// character after it inside the value, as the driver reads it.
fn value_span(value: &str) -> Range<usize> {
    let quote = ["\\\"", "\\'", "\"", "'"]
        .into_iter()
        .find(|quote| value.starts_with(quote));
    let begin = quote.map_or(0, str::len);
    let mut chars = value[begin..].char_indices();
    while let Some((at, c)) = chars.next() {
        let closes = match quote {
            Some(quote) => c == '\n' || value[begin + at..].starts_with(quote),
            None => c.is_whitespace(),
        };
        if closes {
            return begin..begin + at;
        }
        if c == '\\' {
            chars.next();
        }
    }
    begin..value.len()
}

/// The position of every comma in `text` that an address of a comma-separated
/// list follows, in order.
///
/// Each `://` is read back over its scheme and the space before it, and no
/// `://` is read past, so the whole text is walked once.
fn listed_address_commas(text: &str) -> impl Iterator<Item = usize> {
    text.match_indices("://").filter_map(|(sep, _)| {
        let before = text[..sep].trim_end_matches(is_scheme_char);
        if before.len() == sep {
            return None;
        }
        before.trim_end().strip_suffix(',').map(str::len)
    })
}

/// Whether `token` is `user:something` where the something is not a port, so
/// the space or quote that ended it sat inside a password.
fn is_cut_password(token: &str) -> bool {
    let authority = token.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.starts_with('[')
        && authority
            .rsplit_once(':')
            .is_some_and(|(_, port)| !port.bytes().all(|byte| byte.is_ascii_digit()))
}

#[cfg(test)]
#[path = "redact_url_tests.rs"]
mod tests;
