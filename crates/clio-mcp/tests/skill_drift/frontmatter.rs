// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading the YAML frontmatter of the packaged
//! skills: the one reader every frontmatter check uses, and the check that every
//! shipped `SKILL.md` declares a frontmatter a YAML parser accepts as a mapping.
//!
//! ## Owns
//! - `mapping`, the frontmatter reader: the lines between the opening and the
//!   closing `---` fence, parsed as one YAML mapping
//! - `every_shipped_skill_frontmatter_parses_as_yaml`, which reads the
//!   `SKILL.md` of each skill directory in the packaged skills directory
//!
//! ## Does not own
//! - The values the router states (`router_policy`)
//! - The wording of the skill or the prose of its reference files
//!
//! ## Boundary
//!
//! A change to how frontmatter is read belongs here, so every check reads it the
//! same way. The packaged skills directory is resolved from `CARGO_MANIFEST_DIR`;
//! this module has no clock, network, or environment input of its own.

use std::fs;
use std::path::{Path, PathBuf};

use yaml_serde::{Mapping, Value};

/// The lines between the opening `---` fence of `text` and its closing fence.
///
/// A file that does not open with the fence, or never closes it, fails with a
/// message naming `label`, so no check reads the whole file as metadata.
fn block<'a>(label: &str, text: &'a str) -> &'a str {
    let rest = text.strip_prefix("---\n").unwrap_or_else(|| {
        panic!("{label} does not open with a --- frontmatter fence: start the file with the fence")
    });
    let end = rest.find("\n---\n").unwrap_or_else(|| {
        panic!("{label} has no closing --- frontmatter fence: close the frontmatter with one")
    });
    &rest[..end]
}

/// The parsed frontmatter mapping of `text`.
///
/// Panics, naming `label`, when the frontmatter is missing, unclosed, not one
/// YAML mapping, or not valid YAML.
pub(crate) fn mapping(label: &str, text: &str) -> Mapping {
    match yaml_serde::from_str::<Value>(block(label, text)) {
        Ok(Value::Mapping(mapping)) => mapping,
        Ok(_) => panic!("{label} frontmatter is not a YAML mapping: write it as key: value lines"),
        Err(error) => panic!(
            "{label} frontmatter is not valid YAML: {error}. Quote a value that holds a colon followed by a space"
        ),
    }
}

/// The SKILL.md path of each skill directory in the packaged skills directory,
/// as (directory name, path) pairs sorted by name.
fn shipped_skills() -> Vec<(String, PathBuf)> {
    let skills = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../skills"));
    let mut found: Vec<(String, PathBuf)> = fs::read_dir(skills)
        .unwrap_or_else(|error| {
            panic!(
                "cannot read the packaged skills at {}: {error}",
                skills.display()
            )
        })
        .map(|entry| entry.expect("the skills directory lists its entries"))
        .filter(|entry| entry.path().is_dir())
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, entry.path().join("SKILL.md"))
        })
        .collect();
    found.sort();
    found
}

#[test]
fn every_shipped_skill_frontmatter_parses_as_yaml() {
    let skills = shipped_skills();
    assert!(
        !skills.is_empty(),
        "the package ships no skill directory: restore the skills under the packaged skills directory"
    );
    for (name, path) in skills {
        let label = format!("the skill {name} SKILL.md");
        let text = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{label} cannot be read: {error}"));
        mapping(&label, &text);
    }
}
