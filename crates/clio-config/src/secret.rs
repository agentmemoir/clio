// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//
//! # Responsibility
//!
//! This module is responsible for masking secret material in diagnostic output.
//!
//! ## Owns
//! - Secret path/key detection heuristics
//! - Full redaction of string secrets for scalars and JSON trees
//! - Char-boundary-safe inline `key: secret` scrubbing for prose telemetry
//!
//! ## Does not own
//! - Where secrets are stored or loaded
//! - Config merge order or tool handlers
//!
//! ## Boundary
//!
//! Changes to masking rules for config/log diagnostics should normally require changes here.
//! Changes to config schema fields should not require changes here unless new secret shapes appear.
//!
//! Keep this module focused on masking secrets in diagnostic output.

use serde_json::Value;

const SECRET_MARKERS: &[&str] = &[
    "api_key",
    "apikey",
    "secret",
    "password",
    "token",
    "dek",
    "database_url",
    "credential",
    "auth",
    "private_key",
];

/// Markers that name a secret and nothing else, so even a number or boolean
/// below one is masked. `secret` and `token` are deliberately absent: they also
/// name counts and weights that a read view must return unchanged.
const STRONG_MARKERS: &[&str] = &[
    "api_key",
    "apikey",
    "password",
    "private_key",
    "credential",
    "database_url",
    "auth",
    "dek",
];

/// True when a config path or field name should be treated as secret material.
///
/// Matching is token-based, not substring-based: a name is secret only when its
/// tokens contain a marker as a contiguous token sequence. `auth` matches
/// `user_auth` and `authToken`, but not `author`; `token` matches `auth_token`,
/// but not `tokens` or `lesson_max_tokens`.
#[must_use]
pub fn path_is_secret(path: &str) -> bool {
    Trail::default().enter(SECRET_MARKERS, path).matched
}

/// True when a value is a URL whose userinfo carries a password.
///
/// A URL field is not secret by name: an endpoint with no credentials is an
/// ordinary address. Only `scheme://user:password@host` puts a secret inside the
/// value, so only that shape is masked. The userinfo ends at the last `@`,
/// because an `@` is legal inside a password.
fn value_has_userinfo_credentials(value: &str) -> bool {
    let Some((_, rest)) = value.split_once("://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    let Some((userinfo, _)) = authority.rsplit_once('@') else {
        return false;
    };
    userinfo.contains(':')
}

/// True when a value must be masked at `path`: the path names a secret, or the
/// value itself carries URL userinfo credentials.
#[must_use]
pub fn value_is_secret(path: &str, value: &str) -> bool {
    path_is_secret(path) || value_has_userinfo_credentials(value)
}

/// Split a config path or field name into lowercase tokens.
///
/// Path separators (`.` and `[`) start a new segment, and inside a segment every
/// non-alphanumeric character and every camelCase boundary starts a new token.
fn name_tokens(name: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut after_lower_or_digit = false;
    for ch in name.chars() {
        if !ch.is_ascii_alphanumeric() {
            push_token(&mut tokens, &mut current);
            after_lower_or_digit = false;
            continue;
        }
        if ch.is_ascii_uppercase() && after_lower_or_digit {
            push_token(&mut tokens, &mut current);
        }
        after_lower_or_digit = !ch.is_ascii_uppercase();
        current.push(ch.to_ascii_lowercase());
    }
    push_token(&mut tokens, &mut current);
    tokens
}

fn push_token(tokens: &mut Vec<String>, current: &mut String) {
    if !current.is_empty() {
        tokens.push(std::mem::take(current));
    }
}

/// What a walk has to remember of the path above a value to judge the path
/// itself: a constant amount, however long the path is.
///
/// The tokens of a path are the tokens of its segments in order, so entering
/// each segment once gives the same verdict as reading the whole path.
#[derive(Debug, Clone, Copy, Default)]
struct Trail {
    /// A marker already appears in the path.
    matched: bool,
    /// The last token, when it is the first word of a two-word marker.
    opened: Option<&'static str>,
}

impl Trail {
    /// The trail after one more segment (or a whole path) named `name`.
    fn enter(mut self, markers: &[&'static str], name: &str) -> Self {
        let two_words = || markers.iter().filter_map(|marker| marker.split_once('_'));
        for token in name_tokens(name) {
            self.matched |= markers.iter().any(|marker| token == *marker)
                || two_words().any(|(first, last)| self.opened == Some(first) && token == last);
            self.opened = two_words()
                .map(|(first, _)| first)
                .find(|first| token == *first);
        }
        self
    }

    /// The trail inside an array: an index is a token of its own, so a marker
    /// cannot span it.
    fn enter_index(self) -> Self {
        Self {
            opened: None,
            ..self
        }
    }
}

/// True when a field name is unambiguous enough to mask a non-string leaf.
///
/// `secret` and `token` are left out on purpose: they name both secrets and
/// plain config (`ranking.hygiene.secret` is a weight, `lesson_max_tokens` is a
/// count), so a number under them stays a number. A name that contains any of
/// these markers as a whole token (`auth_pin`, `user_api_key`) is secret.
fn name_is_strong_secret(name: &str) -> bool {
    Trail::default().enter(STRONG_MARKERS, name).matched
}

/// True when an object key is secret material rather than a field name.
///
/// A config field is a plain identifier (`api_key`, `author`, `credentials`,
/// `lesson_max_tokens`), and those keep their names so a path read still finds
/// them. A key that is not an identifier at all (`sk-live-SECRETKEY99`) can only
/// be data, so a marker anywhere in it means the key itself is the secret.
fn key_is_secret_data(key: &str) -> bool {
    !is_identifier(key) && contains_marker(key)
}

/// True for a plain field name: a letter or `_`, then letters, digits or `_`.
fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => {
            (first.is_ascii_alphabetic() || first == '_')
                && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        }
        None => false,
    }
}

/// True when any marker appears in `name` as a case-insensitive substring.
fn contains_marker(name: &str) -> bool {
    let lowered = name.to_ascii_lowercase();
    SECRET_MARKERS.iter().any(|marker| lowered.contains(marker))
}

/// Mask a secret string by replacing it with [`REDACTED`].
///
/// Every value gets the same literal, so no character of a secret survives.
/// The result is a fixed point: masking [`REDACTED`] again returns it unchanged.
#[must_use]
pub fn mask_secret(_raw: &str) -> String {
    REDACTED.to_owned()
}

/// Recursively mask secret-looking leaves in a JSON value (in place).
///
/// Field names are kept so a path read after masking still finds the field it
/// asked for. Only a key that is not an identifier — secret material stored as a
/// key name — is replaced. Leaves under an unambiguous secret name are masked
/// whatever their JSON type; elsewhere only strings are rewritten, so a count
/// keeps its number.
pub fn mask_value(path: &str, value: &mut Value) {
    mask_string_secrets(path, value);
}

/// Return a masked deep clone of `value`.
#[must_use]
pub fn masked_clone(value: &Value) -> Value {
    let mut out = value.clone();
    mask_value("", &mut out);
    out
}

/// Return a masked deep clone of `value` with inline secrets scrubbed from
/// every string leaf.
///
/// [`masked_clone`] judges a leaf by its name, so a secret written as prose
/// under an ordinary name (`"note": "api_key: sk-live-…"`) survives it. A copy
/// of memory content that leaves the process — a provider request, a log line —
/// goes through this instead.
#[must_use]
pub fn scrubbed_clone(value: &Value) -> Value {
    let mut out = masked_clone(value);
    scrub_string_leaves(&mut out);
    out
}

fn scrub_string_leaves(value: &mut Value) {
    match value {
        Value::String(text) => *text = scrub_inline_secrets(text),
        Value::Array(items) => items.iter_mut().for_each(scrub_string_leaves),
        Value::Object(map) => map.values_mut().for_each(scrub_string_leaves),
        _ => {}
    }
}

/// Mask a value that was selected out of a larger document at `path`.
///
/// A path lookup can land on a scalar (for example `credentials.api_key`),
/// which [`masked_clone`]'s object walk cannot reach; the path decides here
/// whether that scalar is masked before it leaves as a read view.
#[must_use]
pub(crate) fn masked_at_path(path: &str, value: &Value) -> Value {
    let mut out = value.clone();
    let key = path.rsplit('.').next().unwrap_or(path);
    mask_member(Trail::default().enter(SECRET_MARKERS, path), key, &mut out);
    out
}

/// Recursively mask secret-looking leaves in a JSON value (in place).
///
/// This is the walk [`mask_value`] delegates to. Callers that pass a domain
/// payload through a read view (history, audit) must not lose its shape: field
/// names stay, counters stay numbers. Only a key that cannot be a field name —
/// secret material stored as a key, `sk-live-SECRETKEY99` — is replaced.
///
/// A string leaf is masked when its key or full path looks secret, or when the
/// value itself carries URL userinfo credentials. A number or
/// boolean is masked only under an unambiguous secret name (`password`,
/// `api_key`, `auth_pin`), so counts such as `lesson_max_tokens` and the
/// `ranking.hygiene.secret` weight keep their value. Use [`scrub_inline_secrets`]
/// to remove secrets embedded in prose.
///
/// The time is linear in the document: a name is read once where the walk
/// enters it, and only a [`Trail`] of the path above is carried down.
pub fn mask_string_secrets(path: &str, value: &mut Value) {
    let trail = Trail::default().enter(SECRET_MARKERS, path);
    match value {
        Value::Object(map) => mask_object(trail, map),
        Value::Array(items) => mask_elements(trail, Name::of_elements(path), items),
        _ => {}
    }
}

/// What a leaf's own name says about it, whatever the path above it.
#[derive(Debug, Clone, Copy)]
struct Name {
    /// The name is secret data itself, see [`key_is_secret_data`].
    data: bool,
    /// The name masks a leaf of any type, see [`name_is_strong_secret`].
    strong: bool,
}

impl Name {
    fn of(key: &str) -> Self {
        Self {
            data: key_is_secret_data(key),
            strong: name_is_strong_secret(key),
        }
    }

    /// The name every element of the array at `path` is judged by: a list
    /// under `api_key` holds secrets exactly as one value there would.
    fn of_elements(path: &str) -> Self {
        let key = path.rsplit('.').next().unwrap_or(path);
        Self::of(key.split('[').next().unwrap_or(key))
    }
}

fn mask_object(trail: Trail, map: &mut serde_json::Map<String, Value>) {
    if map.keys().any(|key| key_is_secret_data(key)) {
        mask_data_keys(trail, map);
        return;
    }
    for (key, child) in map.iter_mut() {
        mask_member(trail.enter(SECRET_MARKERS, key), key, child);
    }
}

/// Mask array elements in place. `trail` covers the path of the array, and
/// `name` is the verdict all its elements share, nested arrays included.
fn mask_elements(trail: Trail, name: Name, items: &mut [Value]) {
    let trail = trail.enter_index();
    for item in items {
        match item {
            Value::Object(map) => mask_object(trail, map),
            Value::Array(nested) => mask_elements(trail, name, nested),
            leaf => mask_leaf(trail, name, leaf),
        }
    }
}

/// Mask one object member in place. `trail` covers its path, `key` included.
fn mask_member(trail: Trail, key: &str, child: &mut Value) {
    match child {
        Value::Object(map) => mask_object(trail, map),
        Value::Array(items) => mask_elements(trail, Name::of_elements(key), items),
        leaf => mask_leaf(trail, Name::of(key), leaf),
    }
}

/// Mask a leaf when its name or path makes it secret.
fn mask_leaf(trail: Trail, name: Name, leaf: &mut Value) {
    match leaf {
        Value::String(text)
            if trail.matched || name.data || value_has_userinfo_credentials(text) =>
        {
            *text = mask_secret(text);
        }
        // A masked number is the whole literal, so no digit of a PIN survives.
        // Counts never reach this arm, see `name_is_strong_secret`.
        Value::Number(_) | Value::Bool(_) if name.strong => {
            *leaf = Value::String(REDACTED.to_owned());
        }
        _ => {}
    }
}

/// Rebuild `map`, replacing each key that is secret data with its mask.
///
/// Every entry is kept: a masked key that another entry already owns gets a
/// numbered suffix instead of overwriting it.
fn mask_data_keys(trail: Trail, map: &mut serde_json::Map<String, Value>) {
    let entries = std::mem::take(map);
    let mut next_suffix = 1;
    for (key, mut child) in entries {
        mask_member(trail.enter(SECRET_MARKERS, &key), &key, &mut child);
        let name = if key_is_secret_data(&key) {
            masked_key(&mut next_suffix, map)
        } else {
            key
        };
        map.insert(name, child);
    }
}

/// The masked key no earlier entry owns: the mask alone, else the mask with
/// the smallest free suffix from 2 up. Entries are only ever added to `taken`,
/// so one `next` cursor per map never has to go back.
fn masked_key(next: &mut usize, taken: &serde_json::Map<String, Value>) -> String {
    loop {
        let attempt = match *next {
            1 => REDACTED.to_owned(),
            n => format!("{REDACTED}#{n}"),
        };
        *next += 1;
        if !taken.contains_key(&attempt) {
            return attempt;
        }
    }
}

/// The literal [`mask_secret`] emits for every value.
///
/// Masking is a fixed point on this literal: [`mask_secret`] returns it
/// unchanged, and [`scrub_inline_secrets`] short-circuits it. Without that, a
/// second masking pass over an already-masked document would rewrite the
/// ten-character literal and corrupt the mask.
const REDACTED: &str = "[REDACTED]";

/// Inline prose scrubbing lives beside this module; see `secret_inline`.
#[path = "secret_inline.rs"]
mod inline;

pub use inline::scrub_inline_secrets;

#[cfg(test)]
#[path = "secret_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "secret_walk_tests.rs"]
mod walk_tests;
