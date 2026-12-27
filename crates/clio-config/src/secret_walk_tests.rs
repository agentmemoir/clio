// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that the masking walk judges a document exactly as if it
//! built the full path of every value and read each one from its start.
//!
//! ## Owns
//! - The built-path reference walk and the seeded comparison against it
//! - Exact outputs for keys whose text looks like path syntax, and for masked
//!   keys that collide
//!
//! ## Does not own
//! - Which names are secret (`secret_tests.rs`)
//! - How the time grows (the `linear_walks_test` target of `clio-mcp`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use rand::{RngExt, SeedableRng, rngs::StdRng};
use serde_json::{Map, json};

/// The same rules read off the full path of every value.
mod built_path {
    use super::super::*;

    fn has_marker(markers: &[&str], path: &str) -> bool {
        let tokens = name_tokens(path);
        markers.iter().any(|marker| {
            let marker = name_tokens(marker);
            tokens.windows(marker.len()).any(|run| run == marker)
        })
    }

    pub(super) fn is_secret(path: &str) -> bool {
        has_marker(SECRET_MARKERS, path)
    }

    fn join(path: &str, key: &str) -> String {
        if path.is_empty() {
            key.to_owned()
        } else {
            format!("{path}.{key}")
        }
    }

    pub(super) fn mask(path: &str, value: &mut Value) {
        match value {
            Value::Object(map) => {
                let mut rebuilt = serde_json::Map::new();
                for (key, mut child) in std::mem::take(map) {
                    member(&join(path, &key), &key, &mut child);
                    let mut name = key.clone();
                    if key_is_secret_data(&key) {
                        name = REDACTED.to_owned();
                        let mut n = 2;
                        while rebuilt.contains_key(&name) {
                            name = format!("{REDACTED}#{n}");
                            n += 1;
                        }
                    }
                    rebuilt.insert(name, child);
                }
                *map = rebuilt;
            }
            Value::Array(items) => {
                let key = path.rsplit('.').next().unwrap_or(path);
                let key = key.split('[').next().unwrap_or(key);
                for (i, item) in items.iter_mut().enumerate() {
                    member(&format!("{path}[{i}]"), key, item);
                }
            }
            _ => {}
        }
    }

    fn member(path: &str, key: &str, child: &mut Value) {
        match child {
            Value::Object(_) | Value::Array(_) => mask(path, child),
            Value::String(text)
                if key_is_secret_data(key)
                    || is_secret(path)
                    || is_secret(key)
                    || value_has_userinfo_credentials(text) =>
            {
                *text = REDACTED.to_owned();
            }
            Value::Number(_) | Value::Bool(_) if has_marker(STRONG_MARKERS, key) => {
                *child = Value::String(REDACTED.to_owned());
            }
            _ => {}
        }
    }
}

/// Key pieces that open, close, split or only resemble a marker.
const PIECES: &[&str] = &[
    "",
    "api",
    "key",
    "Key",
    "apiKey",
    "_key",
    "private",
    "database",
    "url",
    "secret",
    "token",
    "tokens",
    "auth",
    "author",
    "dek",
    "password",
    ".",
    "[",
    "]",
    "[0]",
    "0",
    "-",
    "é",
    "note",
    "sk-live-SECRET",
    "[REDACTED]",
    "[REDACTED]#2",
    "[REDACTED]#3",
];

fn piece(rng: &mut StdRng) -> &'static str {
    PIECES[rng.random_range(0..PIECES.len())]
}

fn key(rng: &mut StdRng) -> String {
    (0..rng.random_range(1..4)).map(|_| piece(rng)).collect()
}

fn document(rng: &mut StdRng, depth: usize) -> Value {
    match rng.random_range(0..if depth == 0 { 5 } else { 10 }) {
        0 => json!("words"),
        1 => json!("postgres://user:pw@example.com/db"),
        2 => json!(4821),
        3 => json!(true),
        4 => json!(null),
        5 | 6 => (0..rng.random_range(0..4))
            .map(|_| document(rng, depth - 1))
            .collect(),
        _ => Value::Object(
            (0..rng.random_range(0..5))
                .map(|_| (key(rng), document(rng, depth - 1)))
                .collect::<Map<_, _>>(),
        ),
    }
}

#[test]
fn random_documents_mask_as_their_built_paths_say() {
    const SEED: u64 = 0x5EED;
    let mut rng = StdRng::seed_from_u64(SEED);
    let mut changed = 0;
    for round in 0..4000 {
        let path = key(&mut rng);
        let source = document(&mut rng, 4);
        let (mut got, mut want) = (source.clone(), source.clone());
        mask_value(&path, &mut got);
        built_path::mask(&path, &mut want);
        assert_eq!(
            got.to_string(),
            want.to_string(),
            "seed {SEED:#x} round {round}: {path:?} over {source}"
        );
        changed += usize::from(got != source);
    }
    assert!(changed > 1000, "only {changed} documents held a secret");
}

#[test]
fn the_carried_trail_agrees_with_the_built_path() {
    const SEED: u64 = 0x5EED;
    let mut rng = StdRng::seed_from_u64(SEED);
    let mut matched = 0;
    for round in 0..20_000 {
        let mut trail = Trail::default();
        let mut path = String::new();
        for _ in 0..rng.random_range(1..6) {
            if rng.random_range(0..4) == 0 {
                trail = trail.enter_index();
                path.push_str("[7]");
            } else {
                let key = key(&mut rng);
                trail = trail.enter(SECRET_MARKERS, &key);
                path = format!("{path}.{key}");
            }
            let want = built_path::is_secret(&path);
            assert_eq!(
                trail.matched, want,
                "seed {SEED:#x} round {round}: {path:?}"
            );
            assert_eq!(
                path_is_secret(&path),
                want,
                "seed {SEED:#x} round {round}: {path:?}"
            );
            matched += usize::from(want);
        }
    }
    assert!(matched > 1000, "only {matched} paths were secret");
}

/// The trail remembers one token, which is enough for two-word markers only.
#[test]
fn every_marker_has_at_most_two_words() {
    for marker in SECRET_MARKERS.iter().chain(STRONG_MARKERS) {
        assert!(name_tokens(marker).len() <= 2, "{marker}");
    }
}

#[test]
fn keys_that_look_like_path_syntax_mask_to_the_exact_output() {
    for (source, want) in [
        // A marker that spans two segments, an empty key between them included.
        (
            json!({"api": {"key": "v", "": {"key": "v", "id": "v"}}}),
            json!({"api": {"key": "[REDACTED]", "": {"key": "[REDACTED]", "id": "v"}}}),
        ),
        // An index between the two words breaks the marker.
        (
            json!({"api": [{"key": "v"}, [{"key": "v"}]]}),
            json!({"api": [{"key": "v"}, [{"key": "v"}]]}),
        ),
        // Dots and brackets inside a key split it as they split a path.
        (
            json!({"x.api": {"key.y": "v"}, "api[0]": {"key": "v"}}),
            json!({"x.api": {"key.y": "[REDACTED]"}, "api[0]": {"key": "v"}}),
        ),
        // An array element is named by the last dotted part before a bracket.
        (
            json!({"a.pin[password": [1, "v"], "password": [[1], {"n": 1, "s": "v"}]}),
            json!({"[REDACTED]": [1, "[REDACTED]"],
                "password": [["[REDACTED]"], {"n": 1, "s": "[REDACTED]"}]}),
        ),
    ] {
        assert_eq!(masked_clone(&source), want, "from {source}");
    }
}

#[test]
fn masked_keys_take_the_smallest_free_suffix() {
    let source = json!({
        "#secret": 1, "+secret": 2, "-secret": 3,
        "[REDACTED]#2": "kept",
        "~secret": 4
    });
    let mut want = source.clone();
    built_path::mask("", &mut want);
    let masked = masked_clone(&source);
    assert_eq!(masked, want);
    assert_eq!(masked["[REDACTED]"], json!(1), "{masked}");
    assert_eq!(masked["[REDACTED]#3"], json!(3), "{masked}");
    assert_eq!(masked["[REDACTED]#4"], json!(4), "{masked}");
}
