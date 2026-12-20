// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! The Unix side of the link rule: `open_entry` is the caller's open, so the
//! caller's `O_NOFOLLOW` refuses a link, `is_link_refusal` recognises that
//! refusal and no other open error, and `open_read_no_follow` passes it itself.

use super::*;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

/// A scratch directory removed when the guard drops.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "clio-config-link-open-unix-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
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
fn a_link_opened_with_o_nofollow_is_a_link_refusal_and_a_missing_file_is_not() {
    let dir = Scratch::new("nofollow");
    let victim = dir.0.join("victim");
    fs::write(&victim, b"secret").expect("write the victim");
    let link = dir.0.join("link");
    std::os::unix::fs::symlink(&victim, &link).expect("plant the link");
    let mut options = fs::OpenOptions::new();
    options.read(true).custom_flags(libc::O_NOFOLLOW);

    let err = open_entry(&mut options, &link).expect_err("a link is refused");
    assert!(is_link_refusal(&err), "{err}");

    open_entry(&mut options, &victim).expect("a regular file opens");
    let err = open_entry(&mut options, &dir.0.join("missing")).expect_err("a missing file");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert!(!is_link_refusal(&err), "{err}");
}

#[test]
fn the_read_no_follow_open_refuses_a_link_and_reads_a_regular_file() {
    let dir = Scratch::new("read-no-follow");
    let victim = dir.0.join("victim");
    fs::write(&victim, b"secret").expect("write the victim");
    let link = dir.0.join("link");
    std::os::unix::fs::symlink(&victim, &link).expect("plant the link");

    let err = open_read_no_follow(&link).expect_err("a link is refused");
    assert!(is_link_refusal(&err), "{err}");

    let mut bytes = Vec::new();
    let mut file = open_read_no_follow(&victim).expect("a regular file opens");
    io::Read::read_to_end(&mut file, &mut bytes).expect("read the file");
    assert_eq!(bytes, b"secret");
}
