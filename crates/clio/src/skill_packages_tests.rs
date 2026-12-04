//! # Responsibility
//!
//! Tests for the skill package table: each router names its directory, the directory names are distinct, and one install and one uninstall touch every package in every Claude root.

use super::PACKAGES;
use crate::agent_harness;
use crate::agent_harness_targets::{DirectWriteEnv, OsLayout};
use crate::skill_install::{self, SkillOutcome};
use crate::skill_marker::SKILL_MARKER_FILE;
use crate::skill_uninstall::{self, RemovalOutcome};
use crate::skill_uninstall_test_support::Scratch;

#[test]
fn every_router_names_its_package_directory() {
    for (name, assets) in PACKAGES {
        let (router, text) = assets[0];
        assert_eq!(router, "SKILL.md", "{name} starts with its router file");
        assert!(
            text.contains(&format!("name: {name}\n")),
            "the router frontmatter of {name} names its directory"
        );
    }
}

#[test]
fn package_directory_names_are_distinct() {
    let mut names: Vec<&str> = PACKAGES.iter().map(|(name, _)| *name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), PACKAGES.len());
}

#[test]
fn one_install_and_one_uninstall_touch_every_package_in_each_claude_root() {
    let home = Scratch::new("skill-packages");
    let env = DirectWriteEnv::with(
        OsLayout::Linux,
        home.root.as_path().to_path_buf(),
        None,
        None,
        None,
    );
    let record = agent_harness::resolve("claude").expect("claude is a supported harness");
    let SkillOutcome::Written { roots } =
        skill_install::install(record, &env, false).expect("install into a fresh home")
    else {
        panic!("a fresh home writes every package");
    };
    // Two Claude roots, native and portable, each holding three packages.
    assert_eq!(roots.len(), 6);
    let dirs: Vec<_> = PACKAGES
        .iter()
        .flat_map(|(name, _)| {
            [".claude/skills", ".agents/skills"]
                .map(|root| home.root.as_path().join(root).join(name))
        })
        .collect();
    for dir in &dirs {
        assert!(
            dir.join("SKILL.md").is_file(),
            "{} holds its router",
            dir.display()
        );
        assert!(
            dir.join(SKILL_MARKER_FILE).is_file(),
            "{} holds its marker",
            dir.display()
        );
    }
    let removed =
        skill_uninstall::uninstall_skill_only(Some(record), &env).expect("uninstall the packages");
    assert_eq!(removed.len(), 6);
    assert!(
        removed
            .iter()
            .all(|outcome| matches!(outcome, RemovalOutcome::Removed { .. })),
        "every package is removed, none retained"
    );
    for dir in &dirs {
        assert!(!dir.exists(), "{} is gone", dir.display());
    }
}
