// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests import-source confinement: a source inside the export
//! root resolves to its canonical path, and an absolute path, a `..` climb, or
//! a symlink that leaves the root is refused.
//!
//! ## Owns
//! - Coverage for `confine_import_source`
//!
//! ## Does not own
//! - The `import` tool's wiring (`portability_tools_import_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::confine_import_source;
use clio_types::ErrorCode;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// A unique scratch directory with a `root` inside it, removed on drop.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "am-mcp-import-source-{tag}-{}-{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(dir.join("root")).expect("scratch root");
        Self { dir }
    }

    fn root(&self) -> PathBuf {
        self.dir.join("root")
    }

    fn file(&self, relative: &str) -> PathBuf {
        let path = self.dir.join(relative);
        std::fs::write(&path, "{}").expect("write a bundle file");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn refused_outside(root: &Path, source: &str) {
    let err = confine_import_source(root, true, source).expect_err("the source is refused");
    assert_eq!(
        err.code,
        ErrorCode::InvalidArgument,
        "{source}: {}",
        err.message
    );
    assert!(
        err.message.contains("outside the export root"),
        "{source}: {}",
        err.message
    );
}

#[test]
fn a_source_inside_the_root_resolves_to_its_canonical_path() {
    let scratch = Scratch::new("inside");
    let inside = scratch.file("root/bundle.json");
    let expected = inside.canonicalize().expect("canonical");
    let root = scratch.root();
    assert_eq!(
        confine_import_source(&root, true, "bundle.json").expect("relative"),
        expected
    );
    assert_eq!(
        confine_import_source(&root, true, &inside.to_string_lossy()).expect("absolute"),
        expected
    );
}

#[test]
fn a_source_outside_the_root_is_refused() {
    let scratch = Scratch::new("outside");
    let outside = scratch.file("outside.json");
    let root = scratch.root();
    refused_outside(&root, &outside.to_string_lossy());
    refused_outside(&root, "../outside.json");
    refused_outside(&root, "/etc/hosts");
}

#[cfg(unix)]
#[test]
fn a_symlink_out_of_the_root_is_refused() {
    let scratch = Scratch::new("symlink");
    let outside = scratch.file("outside.json");
    let root = scratch.root();
    std::os::unix::fs::symlink(&outside, root.join("link.json")).expect("symlink");
    refused_outside(&root, "link.json");
}

/// An export root reached through a symlink accepts its files by their real path.
#[cfg(unix)]
#[test]
fn a_real_path_under_a_symlinked_root_is_accepted() {
    let scratch = Scratch::new("symlinked-root");
    let inside = scratch.file("root/bundle.json");
    let expected = inside.canonicalize().expect("canonical");
    let link = scratch.dir.join("link");
    std::os::unix::fs::symlink(scratch.root(), &link).expect("symlink");
    assert_eq!(
        confine_import_source(&link, true, &expected.to_string_lossy()).expect("real path"),
        expected
    );
}

#[test]
fn an_untrusted_root_and_an_empty_source_are_refused() {
    let scratch = Scratch::new("untrusted");
    scratch.file("root/bundle.json");
    let root = scratch.root();
    let err = confine_import_source(&root, false, "bundle.json").expect_err("untrusted");
    assert_eq!(err.code, ErrorCode::Internal, "{}", err.message);
    let err = confine_import_source(&root, true, "  ").expect_err("empty");
    assert_eq!(err.code, ErrorCode::InvalidArgument, "{}", err.message);
    let err = confine_import_source(&root, true, "missing.json").expect_err("missing");
    assert_eq!(err.code, ErrorCode::InvalidArgument, "{}", err.message);
}
