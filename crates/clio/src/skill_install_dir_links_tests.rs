// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the links a package walk from
//! the root crosses: a system link only root can change is crossed, and a link
//! the user made is refused.
//!
//! ## Owns
//! - The system-link and user-link assertions about a walk from the root
//!
//! ## Does not own
//! - The link refusals below the home (`skill_install_dir_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the links a walk from the root crosses.

use super::*;
use std::fs;
use std::os::unix::fs::MetadataExt;

/// One test's own directory, removed when the guard drops.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "clio-skill-links-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_nanos())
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

/// The root-owned links in `/` that lead to a directory: `/tmp`, `/var` and
/// `/etc` on macOS, `/bin` and `/lib` on a merged-usr Linux.
fn system_links() -> Vec<PathBuf> {
    fs::read_dir("/")
        .expect("list the root")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            fs::symlink_metadata(path)
                .is_ok_and(|meta| meta.file_type().is_symlink() && meta.uid() == 0)
                && path.is_dir()
        })
        .collect()
}

/// A configured directory outside the home whose path crosses a system link
/// opens, and the held directory is the link's target.
#[test]
fn a_walk_from_the_root_crosses_a_system_link() {
    let links = system_links();
    #[cfg(target_os = "macos")]
    assert!(
        !links.is_empty(),
        "macOS keeps /tmp, /var and /etc as links"
    );
    let root = rustix::process::geteuid().is_root();
    for link in links {
        let opened = PackageDir::open_existing(None, &link);
        if root {
            // Root controls every link, so none is crossed.
            assert!(opened.is_err(), "{}", link.display());
            continue;
        }
        let dir = opened
            .expect("a system link is crossed")
            .expect("its target exists");
        let held = fstat(&dir.fd).expect("inspect the held directory");
        let target = fs::metadata(&link).expect("inspect the link target");
        assert_eq!(held.st_ino, target.ino(), "{}", link.display());
    }
}

/// A link the user made is refused, above the configured directory and at its
/// skill root, and nothing is created through it.
#[test]
fn a_walk_from_the_root_refuses_a_user_link() {
    let scratch = Scratch::new("user-link");
    let config = scratch.0.join("claude");
    let package = config.join("skills/clio-mcp");
    if !rustix::process::geteuid().is_root() {
        // The scratch directory is under `/var` on macOS, a system link.
        let dir = PackageDir::open(None, &package).expect("the package opens from the root");
        dir.write_atomic("SKILL.md", b"router").expect("write");
        assert_eq!(fs::read(package.join("SKILL.md")).expect("read"), b"router");
    }

    let linked = scratch.0.join("linked-config");
    std::os::unix::fs::symlink(&config, &linked).expect("link the config");
    assert!(
        PackageDir::open_existing(None, &linked.join("skills/clio-mcp")).is_err(),
        "a user link above the configured directory is refused"
    );

    let victim = scratch.0.join("victim");
    fs::create_dir(&victim).expect("create the victim");
    let other = scratch.0.join("other");
    fs::create_dir(&other).expect("create the other config");
    std::os::unix::fs::symlink(&victim, other.join("skills")).expect("plant the link");
    assert!(PackageDir::open(None, &other.join("skills/clio-mcp")).is_err());
    assert_eq!(fs::read_dir(&victim).expect("read the victim").count(), 0);
}

/// The start of a walk is opened as it is: a missing start opens nothing and
/// creates nothing, a file there is refused, and the root opens as `/`.
#[test]
fn the_start_of_a_walk_is_opened_as_it_is() {
    let scratch = Scratch::new("start");
    let missing = scratch.0.join("missing-home");
    assert!(
        PackageDir::open_existing(Some(&missing), &missing.join("skills"))
            .expect("a missing start is not an error")
            .is_none()
    );
    assert!(PackageDir::open(Some(&missing), &missing.join("skills")).is_err());
    assert!(!missing.exists(), "nothing was created");
    let file = scratch.0.join("file-home");
    fs::write(&file, b"").expect("write a file");
    assert!(PackageDir::open_existing(Some(&file), &file.join("skills")).is_err());

    let root = PackageDir::root().expect("the root opens");
    let held = fstat(&root.fd).expect("inspect the root");
    assert_eq!(
        held.st_ino,
        fs::metadata("/").expect("inspect the root").ino()
    );
}
