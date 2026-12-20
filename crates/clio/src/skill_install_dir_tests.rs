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

/// #1028: a missing package opens as `None` and nothing is created; a link on
/// the way is refused.
#[test]
fn an_existing_open_creates_nothing_and_refuses_a_link() {
    let home = Scratch::new("existing");
    let package = home.0.join(".agents/skills/clio-mcp");
    assert!(
        PackageDir::open_existing(Some(&home.0), &package)
            .expect("a missing package is not an error")
            .is_none()
    );
    assert!(!home.0.join(".agents").exists(), "nothing was created");

    let victim = home.0.join("victim");
    fs::create_dir_all(victim.join("clio-mcp")).expect("create the victim");
    fs::create_dir(home.0.join(".agents")).expect("create the agents directory");
    std::os::unix::fs::symlink(&victim, home.0.join(".agents/skills")).expect("plant the link");
    assert!(PackageDir::open_existing(Some(&home.0), &package).is_err());
}

/// #1028: reads, removals and listings name entries in the held directory and
/// never follow a link, so a directory swapped for a link after the open is
/// not reached.
#[test]
fn reads_and_removals_stay_in_the_held_directory() {
    let home = Scratch::new("held");
    let package = home.0.join("clio-mcp");
    let dir = PackageDir::open(Some(&home.0), &package).expect("the package opens");
    dir.write_nested("references/a.md", b"a")
        .expect("write a reference");
    dir.write_atomic("SKILL.md", b"router")
        .expect("write the router");
    let victim = home.0.join("victim");
    fs::create_dir(&victim).expect("create the victim");
    fs::write(victim.join("b.md"), b"keep").expect("write the victim file");
    std::os::unix::fs::symlink(&victim, package.join("linked")).expect("plant a directory link");
    std::os::unix::fs::symlink(victim.join("b.md"), package.join("file-link"))
        .expect("plant a file link");

    assert_eq!(
        dir.read_file("references/a.md").expect("read"),
        FileRead::Bytes(b"a".to_vec())
    );
    assert_eq!(
        dir.read_file("references/none.md").expect("read"),
        FileRead::Missing
    );
    assert_eq!(dir.read_file("none/a.md").expect("read"), FileRead::Missing);
    assert_eq!(dir.read_file("file-link").expect("read"), FileRead::Link);
    assert!(
        dir.read_file("linked/b.md").is_err(),
        "a linked directory is refused"
    );
    let kinds: Vec<(String, FileType)> = dir
        .entries()
        .expect("list")
        .into_iter()
        .map(|(name, kind)| (name.to_string_lossy().into_owned(), kind))
        .collect();
    assert!(
        kinds.contains(&("linked".to_owned(), FileType::Symlink)),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&("references".to_owned(), FileType::Directory)),
        "{kinds:?}"
    );

    assert!(dir.remove_file("linked/b.md").is_err());
    assert!(dir.remove_file("none/b.md").is_err());
    assert!(
        !dir.remove_empty_dir("linked")
            .expect("a link is left in place"),
        "a link is not removed as a directory"
    );
    assert!(
        !dir.remove_empty_dir("none/x")
            .expect("a missing parent removes nothing")
    );
    assert_eq!(
        fs::read(victim.join("b.md")).expect("the victim file stays"),
        b"keep"
    );
    assert!(
        !dir.remove_empty_dir("references")
            .expect("a directory with a file stays")
    );
    dir.remove_file("references/a.md")
        .expect("remove the reference");
    assert!(
        dir.remove_empty_dir("references")
            .expect("the empty directory goes")
    );
    assert!(!package.join("references").exists());
}

/// #1028: the plan's scan records a link instead of reading through it, and a
/// marker that is a link is not this installation's record.
#[test]
fn the_scan_records_a_link_and_a_linked_marker_is_absent() {
    use crate::skill_install::{InstalledMarker, installed_marker};
    use crate::skill_install_plan::{LINK_DIGEST, scan_package_dir};
    use crate::skill_marker::SKILL_MARKER_FILE;
    let home = Scratch::new("scan-link");
    let package = home.0.join("clio-mcp");
    let dir = PackageDir::open(Some(&home.0), &package).expect("the package opens");
    let elsewhere = home.0.join("elsewhere");
    fs::create_dir(&elsewhere).expect("create the link target");
    fs::write(elsewhere.join("01.md"), b"retrieval").expect("write the target file");
    fs::write(elsewhere.join("marker"), b"{}").expect("write a marker stand-in");
    std::os::unix::fs::symlink(&elsewhere, package.join("references")).expect("link a directory");
    std::os::unix::fs::symlink(elsewhere.join("marker"), package.join(SKILL_MARKER_FILE))
        .expect("link the marker");

    let disk = scan_package_dir(Some(&dir)).expect("the package scans");

    assert_eq!(
        disk.get("references").map(String::as_str),
        Some(LINK_DIGEST)
    );
    assert!(!disk.contains_key("references/01.md"), "{disk:?}");
    assert!(matches!(
        installed_marker(&dir),
        Ok(InstalledMarker::Absent)
    ));
    assert!(scan_package_dir(None).expect("no directory").is_empty());
}
