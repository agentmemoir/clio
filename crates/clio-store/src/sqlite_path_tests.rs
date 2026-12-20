// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Tests for the SQLite file-path helpers: the owner-only create, the link
//! refusals, and the open that binds the link rule to SQLite's own open.

use super::*;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

#[test]
fn ensure_parent_noop_for_bare_filename() {
    assert!(ensure_parent(Path::new("bare.db")).is_ok());
}

#[test]
fn create_parent_dir_errors_when_path_is_a_file() {
    let base = std::env::temp_dir().join(format!("am-file-{}", std::process::id()));
    std::fs::write(&base, b"x").unwrap();
    let err = create_parent_dir(&base).unwrap_err();
    assert!(err.message.contains(&base.display().to_string()));
    let _ = std::fs::remove_file(&base);
}

/// The file's permission bits, on a host that has them.
#[cfg(unix)]
fn mode_of(path: &Path) -> u32 {
    std::fs::metadata(path)
        .expect("stat the database file")
        .permissions()
        .mode()
        & 0o777
}

/// A scratch directory removed when the guard drops.
struct Scratch(std::path::PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    Scratch(crate::test_unique::scratch_dir(&format!(
        "clio-store-owner-only-{tag}"
    )))
}

#[cfg(unix)]
#[test]
fn ensure_owner_only_creates_a_missing_file_at_0600() {
    let dir = scratch("missing");
    let path = dir.0.join("clio.db");
    ensure_owner_only(&path).expect("leave a missing file owner-only");
    assert!(path.exists(), "the missing file must be created");
    assert_eq!(mode_of(&path), 0o600, "a created file must be owner-only");
}

/// Regression for #916: the database path was opened and its mode changed
/// through a link, so a link at the path moved both to another file.
#[cfg(unix)]
#[test]
fn ensure_owner_only_refuses_a_link_and_leaves_its_target_alone() {
    let dir = scratch("link");
    let victim = dir.0.join("victim");
    std::fs::write(&victim, b"keep").expect("write the victim");
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o644)).expect("victim mode");
    let path = dir.0.join("clio.db");
    std::os::unix::fs::symlink(&victim, &path).expect("plant the link");
    assert!(ensure_owner_only(&path).is_err(), "a link is refused");
    assert_eq!(mode_of(&victim), 0o644, "the target's mode is unchanged");
    assert_eq!(std::fs::read(&victim).expect("read victim"), b"keep");
}

/// Regression for #980: on Windows the database path was opened through a
/// link, so a link at the path moved the create and the open to its target.
#[cfg(windows)]
#[test]
fn ensure_owner_only_refuses_a_reparse_point_and_leaves_its_target_alone() {
    let dir = scratch("reparse");
    let victim = dir.0.join("victim");
    std::fs::write(&victim, b"keep").expect("write the victim");
    let path = dir.0.join("clio.db");
    std::os::windows::fs::symlink_file(&victim, &path).expect("plant the link");
    assert!(ensure_owner_only(&path).is_err(), "a link is refused");
    assert_eq!(std::fs::read(&victim).expect("read victim"), b"keep");

    // A dangling link is refused too, and nothing is created at its target.
    let absent = dir.0.join("absent");
    let dangling = dir.0.join("dangling.db");
    std::os::windows::fs::symlink_file(&absent, &dangling).expect("plant the link");
    assert!(
        ensure_owner_only(&dangling).is_err(),
        "a dangling link is refused"
    );
    assert!(!absent.exists(), "nothing is created through the link");
}

/// Regression for #1000: the path was checked, closed, and opened again by
/// SQLite with the default follow behaviour, so a link swapped in between
/// the two carried SQLite's create and schema writes to its target.
#[cfg(unix)]
#[test]
fn a_link_swapped_in_after_the_check_is_refused_by_the_sqlite_open() {
    let dir = scratch("swap");
    let path = dir.0.join("clio.db");
    ensure_owner_only(&path).expect("the check passes on a regular file");
    let victim = dir.0.join("victim");
    std::fs::write(&victim, b"keep").expect("write the victim");
    std::fs::remove_file(&path).expect("remove the checked file");
    std::os::unix::fs::symlink(&victim, &path).expect("swap in a link");
    for flags in [OpenFlags::default(), OpenFlags::SQLITE_OPEN_READ_ONLY] {
        let conn = open_sqlite(&path, flags);
        assert!(conn.is_err(), "a link at the path is refused");
    }
    assert_eq!(std::fs::read(&victim).expect("read victim"), b"keep");

    // A dangling link is refused too, and nothing is created at its target.
    let absent = dir.0.join("absent");
    std::fs::remove_file(&path).expect("remove the link");
    std::os::unix::fs::symlink(&absent, &path).expect("swap in a dangling link");
    assert!(open_sqlite(&path, OpenFlags::default()).is_err());
    assert!(!absent.exists(), "nothing is created through the link");
}

/// A link in a parent directory, such as a home directory on another disk,
/// still opens: only the final name must not be a link.
#[cfg(unix)]
#[test]
fn a_linked_parent_directory_still_opens() {
    let dir = scratch("parent-link");
    let real = dir.0.join("real");
    std::fs::create_dir(&real).expect("create the real directory");
    let linked = dir.0.join("linked");
    std::os::unix::fs::symlink(&real, &linked).expect("link the directory");
    let conn =
        open_sqlite(&linked.join("clio.db"), OpenFlags::default()).expect("a linked parent opens");
    conn.execute_batch("CREATE TABLE t (x)")
        .expect("write through the open");
    assert!(
        real.join("clio.db").is_file(),
        "the store is in the real directory"
    );
}

/// Regression for #1000 on Windows: SQLite opened the path with the
/// default follow behaviour after the link check had closed its handle.
#[cfg(windows)]
#[test]
fn open_sqlite_refuses_a_reparse_point_and_leaves_its_target_alone() {
    let dir = scratch("reparse-open");
    let victim = dir.0.join("victim");
    std::fs::write(&victim, b"keep").expect("write the victim");
    let path = dir.0.join("clio.db");
    std::os::windows::fs::symlink_file(&victim, &path).expect("plant the link");
    for flags in [OpenFlags::default(), OpenFlags::SQLITE_OPEN_READ_ONLY] {
        assert!(open_sqlite(&path, flags).is_err(), "a link is refused");
    }
    assert_eq!(std::fs::read(&victim).expect("read victim"), b"keep");
}

/// The handle held across the SQLite open on Windows shares no delete
/// access, so the checked entry cannot be renamed away while it is held.
#[cfg(windows)]
#[test]
fn the_held_handle_stops_a_rename_of_the_checked_entry_reparse_point_guard() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = scratch("reparse-held");
    let path = dir.0.join("clio.db");
    ensure_owner_only(&path).expect("create the file");
    let held = no_follow_options()
        .read(true)
        .share_mode(0x1 | 0x2)
        .open(&path)
        .expect("hold the entry");
    assert!(
        std::fs::rename(&path, dir.0.join("moved")).is_err(),
        "the entry cannot be renamed while held"
    );
    drop(held);
    let conn = open_sqlite(&path, OpenFlags::default()).expect("a regular file opens");
    conn.execute_batch("CREATE TABLE t (x)")
        .expect("write through the open");
}

/// Regression for #916: a new store directory took the umask's 0755.
#[cfg(unix)]
#[test]
fn a_new_parent_directory_is_owner_only() {
    // A restrictive umask would give 0700 without the explicit mode, so the
    // assertion runs in a child process with a known umask.
    const CHILD: &str = "CLIO_TEST_UMASK_SET";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new("sh")
            .args(["-c", "umask 022 && exec \"$0\" \"$@\""])
            .arg(std::env::current_exe().expect("this test binary"))
            .args([
                "--exact",
                "sqlite_path::tests::a_new_parent_directory_is_owner_only",
            ])
            .env(CHILD, "1")
            .status()
            .expect("run the child");
        assert!(status.success(), "the check under umask 022 failed");
        return;
    }
    let dir = scratch("parent");
    let parent = dir.0.join("data").join("clio");
    ensure_parent(&parent.join("clio.db")).expect("create the parent");
    assert_eq!(mode_of(&parent), 0o700);
    assert_eq!(mode_of(&dir.0.join("data")), 0o700);
}

/// Regression for #912: SQLite reads a `file:` name as a URI and opens a
/// different file than the one the lock, the mode and the key store guard.
#[test]
fn a_file_uri_is_refused() {
    for path in ["file:/tmp/clio.db", "FILE:clio.db", "file:clio.db?mode=rwc"] {
        let err = refuse_uri(Path::new(path)).expect_err(path);
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{path}");
    }
    for path in ["/tmp/clio.db", "clio.db", "./file:clio.db", "files/clio.db"] {
        assert!(refuse_uri(Path::new(path)).is_ok(), "{path}");
    }
}

#[cfg(unix)]
#[test]
fn ensure_owner_only_tightens_an_existing_world_readable_file() {
    let dir = scratch("tighten");
    let path = dir.0.join("clio.db");
    std::fs::write(&path, b"").expect("write the database file");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
        .expect("make the file world-readable");
    ensure_owner_only(&path).expect("tighten the existing file");
    assert_eq!(mode_of(&path), 0o600, "an existing file must be tightened");
}
