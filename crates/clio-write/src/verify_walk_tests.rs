// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that the unlisted-leaf walk lists a leaf exactly when its
//! whole path string is a declared path.
//!
//! ## Owns
//! - The built-path reference walk and the seeded comparison against it
//!
//! ## Does not own
//! - Failure shape and scope rules (`verify_tests.rs`)
//! - How the time grows (`verify_edge_tests.rs`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::schema::{ExtractiveKind, FieldSpec};
use crate::verify::{VerifyConfig, verify_snapshot};
use serde_json::{Value, json};

/// Pieces of names: the path separator, digits that collide with array
/// indices, and a character of more than one byte.
const PIECES: [&str; 6] = ["a", "b", ".", "0", "1", "é"];

/// A small seeded generator (xorshift), so every run draws the same documents.
struct Seeded(u64);

impl Seeded {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % bound as u64).expect("below a usize bound")
    }

    /// Up to three pieces, so empty names happen often.
    fn name(&mut self) -> String {
        (0..self.below(4))
            .map(|_| PIECES[self.below(PIECES.len())])
            .collect()
    }

    fn object(&mut self, depth: usize) -> Value {
        let members = (0..self.below(5)).map(|_| (self.name(), self.value(depth + 1)));
        Value::Object(members.collect())
    }

    fn value(&mut self, depth: usize) -> Value {
        match self.below(if depth < 4 { 8 } else { 4 }) {
            0 => Value::Null,
            1 => json!(" "),
            2 | 3 => json!(7),
            4 | 5 => self.object(depth),
            // Long enough for indices of two digits.
            _ => (0..self.below(13)).map(|_| self.value(depth + 2)).collect(),
        }
    }
}

/// Every path string below `value`, and whether it ends at a non-empty leaf.
fn built_paths(value: &Value, path: &str, out: &mut Vec<(String, bool)>) {
    let join = |name: &str| match path {
        "" => name.to_owned(),
        _ => format!("{path}.{name}"),
    };
    let children: Vec<(String, &Value)> = match value {
        Value::Object(map) => map.iter().map(|(k, v)| (join(k), v)).collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (join(&i.to_string()), v))
            .collect(),
        leaf => {
            let empty = leaf.is_null() || leaf.as_str().is_some_and(|s| s.trim().is_empty());
            out.push((path.to_owned(), !empty));
            return;
        }
    };
    for (child_path, child) in children {
        out.push((child_path.clone(), false));
        built_paths(child, &child_path, out);
    }
}

/// A real path, a start of one, one that goes further, or an unrelated name.
fn declared_path(random: &mut Seeded, paths: &[(String, bool)]) -> String {
    if paths.is_empty() {
        return random.name();
    }
    let mut path = paths[random.below(paths.len())].0.clone();
    match random.below(6) {
        0 => {
            let ends: Vec<usize> = path.char_indices().map(|(i, _)| i).collect();
            if !ends.is_empty() {
                path.truncate(ends[random.below(ends.len())]);
            }
        }
        1 => path.push_str(&random.name()),
        2 => path = format!("{path}.{}", random.name()),
        3 => path = random.name(),
        _ => {}
    }
    path
}

#[test]
fn the_walk_lists_the_same_leaves_as_whole_path_strings() {
    let mut random = Seeded(0x5EED);
    let (mut listed, mut unlisted) = (0, 0);
    for case in 0..4_000 {
        let snapshot = random.object(0);
        let mut paths = Vec::new();
        built_paths(&snapshot, "", &mut paths);
        let fields: Vec<FieldSpec> = (0..random.below(9))
            .map(|_| declared_path(&mut random, &paths))
            .map(|path| FieldSpec::new(path, ExtractiveKind::Number, false))
            .collect();

        let leaves = paths.iter().filter(|(_, leaf)| *leaf);
        let (known, unknown): (Vec<_>, Vec<_>) =
            leaves.partition(|(path, _)| fields.iter().any(|f| f.path == *path));
        let report = verify_snapshot("7", &snapshot, &fields, &VerifyConfig::default());
        let reported = report
            .failures
            .iter()
            .filter(|f| f.field.starts_with("<unlisted leaf #"))
            .count();

        assert_eq!(
            reported,
            unknown.len(),
            "case {case}: {snapshot} with {fields:?}"
        );
        listed += known.len();
        unlisted += unknown.len();
    }
    assert!(listed > 1_000 && unlisted > 1_000, "{listed} {unlisted}");
}
