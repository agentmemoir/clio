// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Regression tests for #996: the link check ran while the install was
//! planned, and the write resolved the package path again, so a link swapped
//! in between sent the assets to its target.
//!
//! Keep this file focused on the held package directory.

use super::*;
use std::fs;

/// One test's own directory, removed when the guard drops.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "clio-skill-dir-{tag}-{}-{}",
            std::process::id(),
            temp_name("x")
        ));
        fs::create_dir_all(&dir).expect("create the scratch directory");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_link_below_home_is_refused_when_the_package_is_opened_and_its_target_stays_empty() {
    let home = Scratch::new("swap");
    let victim = home.0.join("victim");
    fs::create_dir(&victim).expect("create the victim");
    // The plan saw a real directory here; a link takes its place before the write.
    fs::create_dir_all(home.0.join(".agents")).expect("create the agents directory");
    std::os::unix::fs::symlink(&victim, home.0.join(".agents/skills")).expect("swap in a link");
    let package = home.0.join(".agents/skills/clio-mcp");
    assert!(PackageDir::open(Some(&home.0), &package).is_err());
    assert_eq!(fs::read_dir(&victim).expect("read the victim").count(), 0);
}

#[test]
fn a_link_at_the_package_or_a_reference_directory_is_refused() {
    let home = Scratch::new("package-link");
    let victim = home.0.join("victim");
    fs::create_dir(&victim).expect("create the victim");
    let root = home.0.join(".agents/skills");
    fs::create_dir_all(&root).expect("create the skill root");
    std::os::unix::fs::symlink(&victim, root.join("clio-mcp")).expect("plant the link");
    assert!(PackageDir::open(Some(&home.0), &root.join("clio-mcp")).is_err());

    fs::remove_file(root.join("clio-mcp")).expect("remove the link");
    let dir = PackageDir::open(Some(&home.0), &root.join("clio-mcp")).expect("a real package");
    std::os::unix::fs::symlink(&victim, root.join("clio-mcp/references")).expect("plant the link");
    assert!(dir.subdir(OsStr::new("references")).is_err());
    assert_eq!(fs::read_dir(&victim).expect("read the victim").count(), 0);
}

#[test]
fn a_write_replaces_the_file_in_the_held_directory_and_a_linked_home_still_opens() {
    let scratch = Scratch::new("write");
    let real_home = scratch.0.join("real-home");
    fs::create_dir(&real_home).expect("create the home");
    let home = scratch.0.join("home");
    std::os::unix::fs::symlink(&real_home, &home).expect("link the home");
    let package = home.join(".agents/skills/clio-mcp");
    let dir = PackageDir::open(Some(&home), &package).expect("the package opens");
    dir.write_atomic("SKILL.md", b"one").expect("write");
    dir.write_atomic("SKILL.md", b"two").expect("replace");
    assert_eq!(dir.read("SKILL.md").as_deref(), Some(&b"two"[..]));
    let written = real_home.join(".agents/skills/clio-mcp/SKILL.md");
    assert_eq!(fs::read(written).expect("read the asset"), b"two");
}

#[test]
fn a_link_at_the_marker_is_not_read() {
    let home = Scratch::new("marker");
    let package = home.0.join("clio-mcp");
    let dir = PackageDir::open(Some(&home.0), &package).expect("the package opens");
    let victim = home.0.join("victim");
    fs::write(&victim, b"secret").expect("write the victim");
    std::os::unix::fs::symlink(&victim, package.join("marker")).expect("plant the link");
    assert_eq!(dir.read("marker"), None);
}
