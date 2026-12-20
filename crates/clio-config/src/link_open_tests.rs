// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Regression tests for #992: on Windows the token store, the key files, the
//! lock files and the deployment config were opened through a link or
//! junction, so a link at one of these paths carried the read, the create or
//! the write to its target.

use super::*;
use std::path::{Path, PathBuf};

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

/// A directory junction made with `mklink /J`, which needs no privilege.
fn junction(link: &Path, target: &Path) {
    let done = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("run mklink");
    assert!(done.status.success(), "mklink /J failed: {done:?}");
}

/// #1025: a junction at a file path is refused as a link, not reported as an
/// access-denied open, and a plain directory there is refused as a directory.
#[test]
fn a_junction_reparse_point_at_a_file_path_is_refused_as_a_link() {
    let dir = Scratch::new("junction");
    let target = dir.0.join("target");
    fs::create_dir(&target).expect("create the junction target");
    let link = dir.0.join("tokens.json");
    junction(&link, &target);
    let err =
        open_entry(fs::OpenOptions::new().read(true), &link).expect_err("a junction is refused");
    assert!(
        is_link_refusal(&err),
        "a link refusal, not access denied: {err}"
    );
    let err = open_entry(fs::OpenOptions::new().read(true), &target)
        .expect_err("a directory is not a file");
    assert_eq!(err.kind(), io::ErrorKind::IsADirectory, "{err}");
    assert!(!is_link_refusal(&err));
}

/// #1025: the token-store lock opens through `open_entry`, so a dangling link
/// at the lock path is refused and nothing is created at its target, and a
/// junction there is refused as a link, not as access denied.
#[test]
fn a_reparse_point_at_the_token_lock_is_refused_and_nothing_is_created() {
    let dir = Scratch::new("token-lock");
    let store = dir.0.join("tokens.json");
    let lock = crate::auth_tokens_lock::lock_file_path(&store);
    let absent = dir.0.join("absent");
    std::os::windows::fs::symlink_file(&absent, &lock).expect("plant the link");
    crate::auth_tokens_lock::ExclusiveHold::acquire(&store)
        .expect_err("a linked lock file is refused");
    assert!(!absent.exists(), "nothing is created through the link");

    fs::remove_file(&lock).expect("remove the link");
    let target = dir.0.join("target");
    fs::create_dir(&target).expect("create the junction target");
    junction(&lock, &target);
    let err = crate::auth_tokens_lock::ExclusiveHold::acquire(&store)
        .expect_err("a junction lock file is refused");
    assert!(err.message.contains("link or junction"), "{}", err.message);
}

/// #1025: the config backup opens its source through `open_entry`, so a link
/// or junction at the source is refused as forbidden, a directory there is
/// refused as forbidden too, and nothing is copied.
#[test]
fn a_reparse_point_at_a_backup_source_is_refused() {
    let dir = Scratch::new("backup-source");
    let victim = dir.0.join("victim.json");
    fs::write(&victim, b"{}").expect("write the victim");
    let source = dir.0.join("config.json");
    std::os::windows::fs::symlink_file(&victim, &source).expect("plant the link");
    let target = dir.0.join("target");
    fs::create_dir(&target).expect("create the junction target");
    let junctioned = dir.0.join("junction.json");
    junction(&junctioned, &target);
    for path in [&source, &junctioned, &target] {
        let err = crate::config::backup_config_file(path).expect_err("the source is refused");
        assert_eq!(
            err.code,
            clio_types::ErrorCode::Forbidden,
            "{}",
            err.message
        );
    }
    assert!(!dir.0.join("backups").exists(), "no backup is written");
}

/// #1025: the key-store record opens through `open_entry`, so a junction at
/// the record is refused as a link, not as access denied.
#[test]
fn a_junction_reparse_point_at_the_key_store_record_is_refused_as_a_link() {
    let dir = Scratch::new("key-record");
    let target = dir.0.join("target");
    fs::create_dir(&target).expect("create the junction target");
    let record = dir.0.join("keystore-record");
    junction(&record, &target);
    let err = crate::secret_key_source::read(Some(&record)).expect_err("a junction is refused");
    assert!(err.message.contains("link or junction"), "{}", err.message);
}

#[test]
fn a_reparse_point_is_refused_by_the_member_read_and_a_held_member_cannot_be_renamed() {
    let dir = Scratch::new("member-read");
    let victim = dir.0.join("victim");
    fs::write(&victim, b"secret").expect("write the victim");
    let link = dir.0.join("link");
    std::os::windows::fs::symlink_file(&victim, &link).expect("plant the link");
    let err = open_read_no_follow(&link).expect_err("a link is refused");
    assert!(is_link_refusal(&err), "{err}");

    // While the judged handle is held, the entry cannot be renamed away for a
    // link to take its name, and a second reader still opens it.
    let held = open_read_no_follow(&victim).expect("a regular file opens");
    let moved = dir.0.join("moved");
    fs::rename(&victim, &moved).expect_err("a held member cannot be renamed");
    fs::File::open(&victim).expect("a second reader opens the held member");
    drop(held);
    fs::rename(&victim, &moved).expect("the member renames once released");
}
