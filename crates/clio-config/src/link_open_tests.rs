// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Regression tests for #992: on Windows the token store, the key files, the
//! lock files and the deployment config were opened through a link or
//! junction, so a link at one of these paths carried the read, the create or
//! the write to its target.

use super::*;
use std::path::PathBuf;

/// A scratch directory removed when the guard drops.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "clio-config-link-open-{tag}-{}",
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
fn a_reparse_point_is_refused_for_a_read_and_its_target_is_not_read() {
    let dir = Scratch::new("read");
    let victim = dir.0.join("victim");
    fs::write(&victim, b"secret").expect("write the victim");
    let link = dir.0.join("link");
    std::os::windows::fs::symlink_file(&victim, &link).expect("plant the link");
    let err = open_entry(fs::OpenOptions::new().read(true), &link).expect_err("a link is refused");
    assert!(is_link_refusal(&err), "{err}");
}

#[test]
fn a_dangling_reparse_point_is_refused_and_nothing_is_created_at_its_target() {
    let dir = Scratch::new("create");
    let absent = dir.0.join("absent");
    let link = dir.0.join("link");
    std::os::windows::fs::symlink_file(&absent, &link).expect("plant the link");
    let err = open_entry(fs::OpenOptions::new().write(true).create(true), &link)
        .expect_err("a dangling link is refused");
    assert!(
        is_link_refusal(&err),
        "a link refusal, not a missing file: {err}"
    );
    assert!(!absent.exists(), "nothing is created through the link");
    open_entry(fs::OpenOptions::new().write(true).create_new(true), &link)
        .expect_err("an exclusive create is refused too");
    assert!(!absent.exists(), "nothing is created through the link");
}

#[test]
fn a_regular_file_opens_and_a_missing_one_is_not_found() {
    let dir = Scratch::new("regular");
    let path = dir.0.join("file");
    fs::write(&path, b"ok").expect("write the file");
    open_entry(fs::OpenOptions::new().read(true), &path).expect("a regular file opens");
    let err = open_entry(fs::OpenOptions::new().read(true), &dir.0.join("missing"))
        .expect_err("a missing file is reported");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert!(!is_link_refusal(&err));
}

#[test]
fn a_reparse_point_at_the_token_store_is_refused() {
    let dir = Scratch::new("tokens");
    let victim = dir.0.join("victim.json");
    fs::write(&victim, b"[]").expect("write the victim");
    let store = dir.0.join("tokens.json");
    std::os::windows::fs::symlink_file(&victim, &store).expect("plant the link");
    crate::auth_tokens::load_auth_tokens(&store).expect_err("a linked token store is refused");
}

#[test]
fn a_reparse_point_at_a_sync_key_path_is_refused_for_read_and_append() {
    let dir = Scratch::new("sync-key");
    let victim = dir.0.join("victim");
    fs::write(&victim, b"key").expect("write the victim");
    let path = dir.0.join("sync.key");
    std::os::windows::fs::symlink_file(&victim, &path).expect("plant the link");
    let io_error = |err: &io::Error| {
        clio_types::AmError::new(clio_types::ErrorCode::Internal, err.to_string())
    };
    let read = crate::sync_key_gate::open_read_no_follow(&path, "sync key file", io_error)
        .expect_err("a linked key file is refused for a read");
    assert_eq!(
        read.code,
        clio_types::ErrorCode::Forbidden,
        "{}",
        read.message
    );
    let append = crate::sync_key_gate::open_append_no_follow(&path, "sync key file", io_error)
        .expect_err("a linked key file is refused for an append");
    assert_eq!(
        append.code,
        clio_types::ErrorCode::Forbidden,
        "{}",
        append.message
    );
    assert_eq!(fs::read(&victim).expect("read the victim"), b"key");
}
