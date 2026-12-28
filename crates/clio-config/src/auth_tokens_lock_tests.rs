// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the token store's writer lock: that the lock file lands
//! where the item store's rule puts it, that a second writer refuses inside a
//! bounded wait, and that the hold is released on drop.
//!
//! ## Owns
//! - Behavior tests for `auth_tokens_lock`
//!
//! ## Does not own
//! - The lock implementation under test
//! - Record validation tests (they live in `auth_tokens_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

/// Unique scratch store path per call, so parallel tests never share a lock.
fn tmp(name: &str) -> PathBuf {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    std::env::temp_dir().join(format!("am-auth-lock-{name}-{n}.json"))
}

#[test]
fn the_lock_file_is_the_store_path_plus_a_dot_lock_suffix() {
    assert_eq!(
        lock_file_path(Path::new("/etc/clio/auth_tokens.json")),
        PathBuf::from("/etc/clio/auth_tokens.json.lock")
    );
}

#[test]
fn a_second_holder_refuses_inside_the_wait_it_was_given() {
    // A process-local test cannot demonstrate a cross-process guarantee, so
    // this proves the bounded refusal itself: two descriptors of one store,
    // the second refused with the wait it was handed rather than the
    // production duration. The cross-process side is covered by the real
    // binary harness (`crates/clio/tests/auth_token_harness.rs`).
    let store = tmp("contend");
    let first = ExclusiveHold::acquire_with_wait(&store, Duration::from_millis(50))
        .expect("the first writer takes the hold");
    let err = ExclusiveHold::acquire_with_wait(&store, Duration::from_millis(50))
        .expect_err("a second writer refuses");
    assert_eq!(err.code, crate::error::ErrorCode::InvalidArgument);
    assert!(err.is_refusal(), "a held lock is a refusal: {err}");
    assert!(err.message.contains("another writer holds it"), "{err}");
    assert!(
        err.message
            .contains(&lock_file_path(&store).display().to_string()),
        "the refusal names the lock file: {err}"
    );
    // The refusal happened inside its own bound, not the production 5s wait.
    let started = Instant::now();
    let _ = ExclusiveHold::acquire_with_wait(&store, Duration::from_millis(50));
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the wait is the one the caller passed"
    );
    drop(first);
    // With the hold dropped, the next writer takes it.
    ExclusiveHold::acquire_with_wait(&store, Duration::from_millis(50))
        .expect("the released hold is available");
    let _ = std::fs::remove_file(lock_file_path(&store));
}

#[test]
fn the_lock_file_is_created_owner_only_and_beside_the_store() {
    let store = tmp("perms");
    let hold = ExclusiveHold::acquire(&store).expect("hold");
    assert_eq!(hold.lock_path(), lock_file_path(&store));
    assert!(hold.lock_path().is_file(), "the lock file exists");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(hold.lock_path())
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o77, 0, "not owner-only: {mode:o}");
    }
    drop(hold);
    let _ = std::fs::remove_file(lock_file_path(&store));
}

#[test]
fn a_lock_file_that_cannot_be_opened_is_an_internal_refusal_naming_it() {
    // The hold cannot be taken when its lock file cannot be created. Making
    // the store's directory a regular file puts the lock path inside it, which
    // is a refusal the operator can act on rather than a panic.
    let blocker = tmp("blocked");
    std::fs::write(&blocker, b"not a directory").expect("write the blocking file");
    let store = blocker.join("auth_tokens.json");
    let err = ExclusiveHold::acquire(&store).expect_err("no lock file is reachable");
    assert_eq!(err.code, crate::error::ErrorCode::Internal);
    assert!(!err.is_refusal(), "nobody holds the lock: {err}");
    assert!(
        err.message.contains("failed to open the token store lock")
            && err
                .message
                .contains(&lock_file_path(&store).display().to_string()),
        "{err}"
    );
    let _ = std::fs::remove_file(&blocker);
}

#[cfg(unix)]
#[test]
fn a_symlink_at_the_lock_path_is_refused_and_its_target_is_unchanged() {
    // A link at the lock path must not hand the hold to whatever it points at.
    // The open refuses the link, and the file it points at keeps its bytes.
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("am-auth-lock-symlink-{n}"));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let store = dir.join("auth_tokens.json");
    let victim = dir.join("victim.json");
    std::fs::write(&victim, b"unchanged").expect("write the victim");
    let lock_path = lock_file_path(&store);
    std::os::unix::fs::symlink(&victim, &lock_path).expect("plant the link at the lock path");

    let err = ExclusiveHold::acquire(&store).expect_err("a link at the lock path is refused");
    assert_eq!(err.code, crate::error::ErrorCode::Internal);
    assert!(
        err.message.contains("failed to open the token store lock")
            && err.message.contains(&lock_path.display().to_string()),
        "the refusal names the lock file: {err}"
    );
    assert_eq!(
        std::fs::read(&victim).expect("the victim is still readable"),
        b"unchanged",
        "the refused open must not write through the link"
    );

    let _ = std::fs::remove_file(&lock_path);
    let _ = std::fs::remove_file(&victim);
    let _ = std::fs::remove_dir(&dir);
}

/// A directory junction made with `mklink /J`, which needs no privilege.
#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    let done = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("run mklink");
    assert!(done.status.success(), "mklink /J failed: {done:?}");
}

/// On Windows the lock is opened as the entry at its path, so a file link
/// there is refused and the file it points at keeps its bytes.
#[cfg(windows)]
#[test]
fn a_file_link_reparse_point_at_the_lock_path_is_refused() {
    let store = tmp("win-link");
    let victim = store.with_extension("victim");
    std::fs::write(&victim, b"unchanged").expect("write the victim");
    let lock_path = lock_file_path(&store);
    std::os::windows::fs::symlink_file(&victim, &lock_path).expect("plant the link");

    let err = ExclusiveHold::acquire(&store).expect_err("a link at the lock path is refused");
    assert_eq!(err.code, crate::error::ErrorCode::Internal);
    assert!(err.message.contains("it is a link or junction"), "{err}");
    assert_eq!(std::fs::read(&victim).expect("the victim"), b"unchanged");

    let _ = std::fs::remove_file(&lock_path);
    let _ = std::fs::remove_file(&victim);
}

/// A directory junction at the lock path is refused as a link, not reported
/// as access denied, and nothing is created inside its target.
#[cfg(windows)]
#[test]
fn a_junction_reparse_point_at_the_lock_path_is_refused() {
    let store = tmp("win-junction");
    let target = store.with_extension("target");
    std::fs::create_dir_all(&target).expect("create the junction target");
    let lock_path = lock_file_path(&store);
    junction(&lock_path, &target);

    let err = ExclusiveHold::acquire(&store).expect_err("a junction is refused");
    assert!(err.message.contains("it is a link or junction"), "{err}");
    assert_eq!(
        std::fs::read_dir(&target).expect("read the target").count(),
        0
    );

    let _ = std::fs::remove_dir(&lock_path);
    let _ = std::fs::remove_dir(&target);
}

#[test]
fn a_contended_hold_still_reports_its_lock_path() {
    // The refusal path names the lock through the hold it could not take, so
    // the store's own accessor is exercised on the contended branch too.
    let store = tmp("contended-path");
    let first =
        ExclusiveHold::acquire_with_wait(&store, Duration::from_millis(50)).expect("first hold");
    assert_eq!(first.lock_path(), lock_file_path(&store));
    let err = ExclusiveHold::acquire_with_wait(&store, Duration::from_millis(50))
        .expect_err("a second writer refuses");
    assert!(err.message.contains("stayed exclusively held"), "{err}");
    drop(first);
    let _ = std::fs::remove_file(lock_file_path(&store));
}

#[test]
fn the_key_record_hold_creates_a_missing_key_directory() {
    let dir = tmp("key-record-dir");
    let record = dir.join("keys").join("keystore-record");

    let hold = ExclusiveHold::for_key_record(&record).expect("the hold is taken");

    assert!(
        record.parent().expect("parent").is_dir(),
        "the key directory exists"
    );
    assert_eq!(hold.lock_path(), lock_file_path(&record));
    drop(hold);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_keystore_entry_lock_sits_in_the_default_data_directory() {
    assert_eq!(keystore_record(None, "acct"), None, "no home, no lock");
    let record = keystore_record(Some(PathBuf::from("/home/someone")), "acct")
        .expect("an absolute home places the record");
    assert!(record.is_absolute());
    assert!(record.starts_with("/home/someone"), "{}", record.display());
    assert!(record.ends_with("keystore-acct"), "{}", record.display());
}

#[test]
fn the_keystore_entry_hold_is_taken_under_the_test_home() {
    let account = format!(
        "lock-test-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos()
    );
    let hold = ExclusiveHold::for_keystore_entry(&account)
        .expect("the hold is taken")
        .expect("the test home is set");

    assert!(
        hold.lock_path()
            .starts_with(std::env::temp_dir().join("clio-test-home")),
        "the keystore-entry lock sits under the test home"
    );
    let lock = hold.lock_path().to_path_buf();
    drop(hold);
    let _ = std::fs::remove_file(lock);
}
