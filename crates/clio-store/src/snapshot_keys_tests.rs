// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the snapshot key-store member: the
//! subject count for a store with keys, the honest `None` for a store without
//! one, the refusal for a key store that is not a SQLite database, and the
//! guarantee that no key byte or subject identifier escapes.
//!
//! ## Owns
//! - The key-store fixtures and the member-resolution assertions
//!
//! ## Does not own
//! - The SQLite snapshot (see `sqlite_snapshot_tests`)
//! - Archive assembly (see `clio-backup`)
//!
//! ## Boundary
//!
//! Keep this file focused on `snapshot_keys` behavior.

use super::*;
use crate::kms_migrate::install_test_key;
use crate::local_kms_db::KmsDb;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

/// The snapshot of a key store whose rows record no slot of a bank.
fn snapshot(source: &Path, staged: &Path) -> Result<(u64, String, u64), AmError> {
    snapshot_key_store_into(source, staged, &crate::RecordedSlots::default())
}

/// A scratch directory removed when the guard drops.
///
/// Installing the shared process key here is what keeps these tests off the
/// machine's real key store: a file-backed key store seals what it writes.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        install_test_key();
        Self(crate::test_unique::scratch_dir(&format!(
            "clio-store-keys-{tag}"
        )))
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A key store holding `subjects` slots, created through the store's own
/// writer so the file is the real format.
fn key_store_with_subjects(path: &Path, subjects: &[&str]) {
    let mut store = KmsDb::open(path.to_path_buf()).expect("open a key store");
    for (index, subject) in subjects.iter().enumerate() {
        store
            .insert_if_absent(subject, 1, &format!("key-material-{index}"))
            .expect("insert a DEK slot");
    }
}

#[test]
fn a_bank_key_slot_is_not_counted_as_a_subject() {
    let scratch = Scratch::new("bank-slot");
    let path = scratch.join("clio.db.kms.json");
    let tag = KmsDb::open(path.clone()).and_then(|mut keys| keys.ensure_bank_tag());
    let bank_slot = clio_types::bank_key_slot(&tag.expect("the bank-slot tag"), "bank-a");
    key_store_with_subjects(&path, &["subject-a", &bank_slot]);

    let member = key_member_source(Some(&path))
        .expect("resolve the key member")
        .expect("a key store exists");

    assert_eq!(member.subjects, 1);
}

#[test]
fn a_store_with_two_subjects_reports_both() {
    let scratch = Scratch::new("two");
    let path = scratch.join("clio.db.kms.json");
    key_store_with_subjects(&path, &["subject-a", "subject-b"]);

    let member = key_member_source(Some(&path))
        .expect("resolve the key member")
        .expect("a key store exists");

    assert_eq!(member.path, path);
    assert_eq!(member.subjects, 2);
}

#[test]
fn a_key_store_with_no_file_reports_zero_subjects_through_its_own_accessor() {
    let scratch = Scratch::new("no-file");
    let path = scratch.join("clio.db.kms.json");
    // A store nothing has written to has no key-store file yet, so the
    // accessor reports zero rather than failing.
    let mut store = KmsDb::open(path).expect("open an absent key store");

    assert_eq!(store.subject_count().expect("count an absent key store"), 0);
}

#[test]
fn no_key_store_reports_none_and_never_true() {
    let scratch = Scratch::new("absent");

    // The target keeps its keys in process memory.
    assert_eq!(key_member_source(None).expect("in-memory target"), None);
    // A store nothing has been written to has no key store file yet.
    let missing = scratch.join("clio.db.kms.json");
    assert_eq!(
        key_member_source(Some(&missing)).expect("absent key store"),
        None
    );
}

#[test]
fn a_key_store_path_that_is_not_a_regular_file_is_refused_not_called_absent() {
    let scratch = Scratch::new("path-not-a-file");
    let path = scratch.join("clio.db.kms.json");
    // Something is sitting on the key-store path, so the operator has a key
    // store they expect to travel with the snapshot. Reporting "no key store"
    // here would write an archive that says its keys are in process memory
    // while the key store sits on disk, unread.
    std::fs::create_dir(&path).expect("a directory where the key store should be");

    let error = key_member_source(Some(&path))
        .expect_err("a path that exists but is not a key-store file is refused");

    assert_eq!(error.code, ErrorCode::ConfigCorrupt);
    assert!(
        error.message.contains("clio.db.kms.json"),
        "the message names the path: {}",
        error.message
    );
}

#[test]
fn a_shredded_subject_still_counts_as_a_slot() {
    let scratch = Scratch::new("shredded");
    let path = scratch.join("clio.db.kms.json");
    key_store_with_subjects(&path, &["subject-a", "subject-b"]);
    let mut store = KmsDb::open(path.clone()).expect("reopen");
    store.shred("subject-b").expect("shred one subject");

    let member = key_member_source(Some(&path))
        .expect("resolve")
        .expect("present");

    assert_eq!(member.subjects, 2, "the slot row survives the shred");
}

#[test]
fn a_key_store_file_that_is_not_a_sqlite_database_is_refused_rather_than_copied() {
    let scratch = Scratch::new("not-sqlite");
    let path = scratch.join("clio.db.kms.json");
    std::fs::write(&path, br#"{"version":1,"slots":{}}"#)
        .expect("write a file that is not a SQLite key store");

    let error = key_member_source(Some(&path))
        .expect_err("a key store that is not a SQLite database is refused");

    assert_eq!(error.code, ErrorCode::ConfigCorrupt);
    assert!(
        error.message.contains("clio.db.kms.json"),
        "the message names the path: {}",
        error.message
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        br#"{"version":1,"slots":{}}"#.to_vec(),
        "the refusal does not rewrite the key store"
    );
}

#[test]
fn a_truncated_key_store_is_refused() {
    let scratch = Scratch::new("short");
    let path = scratch.join("clio.db.kms.json");
    std::fs::write(&path, b"SQLite").expect("write a short header");

    let error = key_member_source(Some(&path)).expect_err("a short header is refused");

    assert_eq!(error.code, ErrorCode::ConfigCorrupt);
}

#[test]
fn a_damaged_key_store_reports_a_read_failure() {
    let scratch = Scratch::new("damaged");
    let path = scratch.join("clio.db.kms.json");
    key_store_with_subjects(&path, &["subject-a"]);
    // A valid header over bytes that are not a database: the header check
    // passes, the store's own format gate does not.
    let mut bytes = std::fs::read(&path).expect("read the key store");
    bytes.truncate(bytes.len() / 2);
    let truncated = scratch.join("truncated.kms.json");
    let mut header = SQLITE_MAGIC.to_vec();
    header.extend(bytes);
    std::fs::write(&truncated, header).expect("write a damaged key store");

    let error = key_member_source(Some(&truncated)).expect_err("a damaged key store is refused");
    assert!(matches!(
        error.code,
        ErrorCode::Internal | ErrorCode::ConfigCorrupt
    ));
}

#[cfg(unix)]
#[test]
fn an_unreadable_key_store_is_refused_rather_than_counted() {
    let scratch = Scratch::new("unreadable");
    let path = scratch.join("clio.db.kms.json");
    key_store_with_subjects(&path, &["subject-a"]);
    // Root ignores mode bits, so the assertion only runs for a normal user.
    if std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("Uid:"))
                .map(|uids| uids.split_whitespace().next() == Some("0"))
        })
        .unwrap_or(false)
    {
        return;
    }
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");

    let error = key_member_source(Some(&path)).expect_err("an unreadable key store is refused");

    assert_eq!(error.code, ErrorCode::Internal);
    assert!(
        error.message.contains("key store header"),
        "the message names the step that failed: {}",
        error.message
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("restore");
}

#[test]
fn no_key_byte_or_subject_identifier_escapes_the_reported_facts() {
    let scratch = Scratch::new("no-leak");
    let path = scratch.join("clio.db.kms.json");
    key_store_with_subjects(&path, &["subject-a", "subject-b"]);

    let member = key_member_source(Some(&path))
        .expect("resolve")
        .expect("present");
    let rendered = format!("{member:?}");

    for secret in ["subject-a", "subject-b", "key-material-0", "key-material-1"] {
        assert!(!rendered.contains(secret), "the reported facts leaked");
    }
}

/// The number of rows in table `t`, or `None` when the copy cannot be read
/// as one sound database.
fn committed_rows(path: &Path) -> Option<i64> {
    if crate::sqlite_integrity::integrity_failure(path).is_some() {
        return None;
    }
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
    let conn = rusqlite::Connection::open_with_flags(path, flags).ok()?;
    conn.query_row("SELECT COUNT(*) FROM t", [], |row| row.get(0))
        .ok()
}

/// A key store in the middle of a commit has pages from the open transaction
/// in its file. A byte copy at that instant is torn; the snapshot waits for the
/// writer and copies the last committed state.
#[test]
fn a_key_store_mid_commit_is_copied_as_its_last_committed_state() {
    let scratch = Scratch::new("mid-commit");
    let source = scratch.join("clio.db.kms.json");
    let writer = rusqlite::Connection::open(&source).expect("open the key store");
    crate::local_kms_schema::init_schema(&writer).expect("the key store's own schema and mode");
    // With a small cache the open transaction spills pages into the file early.
    writer
        .execute_batch(
            "PRAGMA cache_size = 2;
             CREATE TABLE t (id INTEGER PRIMARY KEY, body BLOB NOT NULL);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 50)
             INSERT INTO t (body) SELECT randomblob(200) FROM n;",
        )
        .expect("seed 50 committed rows");
    writer
        .execute_batch(
            "BEGIN IMMEDIATE;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 4000)
             INSERT INTO t (body) SELECT randomblob(200) FROM n;",
        )
        .expect("write an open transaction");

    // The premise: a byte copy now does not hold the 50 committed rows.
    let raw = scratch.join("raw-copy.db");
    std::fs::copy(&source, &raw).expect("byte-copy the key store");
    assert_ne!(
        committed_rows(&raw),
        Some(50),
        "the open transaction must have reached the file, or this test proves nothing"
    );

    // The writer gives up its transaction while the snapshot waits for it.
    let rollback = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        writer.execute_batch("ROLLBACK;").expect("roll back");
    });
    let staged = scratch.join("staged-keys.tmp");
    let (bytes, sha256, _) = snapshot(&source, &staged).expect("snapshot the key store");
    rollback.join().expect("the writer thread finished");

    assert_eq!(
        committed_rows(&staged),
        Some(50),
        "the copy is the committed state"
    );
    let copied = std::fs::metadata(&staged).expect("stat the copy").len();
    assert_eq!(bytes, copied);
    assert_eq!(sha256.len(), 64);
}

/// The copy is a key store this build reads like the original, and owner-only.
#[test]
fn a_snapshot_of_a_key_store_reads_back_as_the_same_key_store() {
    let scratch = Scratch::new("snapshot-reads");
    let source = scratch.join("clio.db.kms.json");
    key_store_with_subjects(&source, &["subject-a", "subject-b"]);
    let staged = scratch.join("staged-keys.tmp");

    snapshot(&source, &staged).expect("snapshot the key store");

    let copy = key_member_source(Some(&staged))
        .expect("the copy is a key store")
        .expect("the copy exists");
    assert_eq!(copy.subjects, 2);
    #[cfg(unix)]
    assert_eq!(
        std::fs::metadata(&staged)
            .expect("stat the copy")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

/// A staged path that already holds bytes is refused and left as it was.
#[test]
fn a_snapshot_refuses_a_staged_path_that_holds_bytes() {
    let scratch = Scratch::new("snapshot-occupied");
    let source = scratch.join("clio.db.kms.json");
    key_store_with_subjects(&source, &["subject-a"]);
    let staged = scratch.join("staged-keys.tmp");
    std::fs::write(&staged, b"someone else's file").expect("occupy the staged path");

    snapshot(&source, &staged).expect_err("an occupied target is refused");

    assert_eq!(
        std::fs::read(&staged).expect("the file survived"),
        b"someone else's file"
    );
}

/// Open `path` as a rollback-journal database whose open transaction has
/// spilled into the file, so a reader waits until the writer rolls back.
fn spilled_writer_keys(path: &Path) -> rusqlite::Connection {
    let writer = rusqlite::Connection::open(path).expect("open the database");
    writer
        .execute_batch(
            "PRAGMA journal_mode = DELETE;
             PRAGMA cache_size = 2;
             CREATE TABLE IF NOT EXISTS pad (body BLOB NOT NULL);
             BEGIN IMMEDIATE;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 4000)
             INSERT INTO pad (body) SELECT randomblob(200) FROM n;",
        )
        .expect("hold a spilled write transaction");
    writer
}

/// Run `snapshot` while a writer holds `source`, and return the staged
/// path's mode as seen while the copy waits, or `None` when nothing is there.
#[cfg(unix)]
fn staged_mode_while_waiting_keys(
    source: &Path,
    staged: &Path,
    snapshot: fn(&Path, &Path) -> bool,
) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt as _;
    let writer = spilled_writer_keys(source);
    let (source_path, staged_path) = (source.to_path_buf(), staged.to_path_buf());
    let copy = std::thread::spawn(move || snapshot(&source_path, &staged_path));
    std::thread::sleep(std::time::Duration::from_millis(400));
    let mode = std::fs::metadata(staged)
        .ok()
        .map(|meta| meta.permissions().mode() & 0o777);
    writer.execute_batch("ROLLBACK;").expect("roll back");
    assert!(
        copy.join().expect("the copy thread finished"),
        "the copy succeeded"
    );
    mode
}

/// The staged copy is owner-only from its creation: it exists at mode 0600
/// before `VACUUM INTO` writes any key-store page into it.
#[cfg(unix)]
#[test]
fn the_staged_key_store_is_owner_only_while_the_copy_runs() {
    let scratch = Scratch::new("snapshot-mode-window");
    let source = scratch.join("clio.db.kms.json");
    key_store_with_subjects(&source, &["subject-a"]);
    let staged = scratch.join("staged-keys.tmp");

    let mode = staged_mode_while_waiting_keys(&source, &staged, |source, staged| {
        snapshot(source, staged).is_ok()
    });

    assert_eq!(mode, Some(0o600), "the staged path while the copy waits");
}

/// A symlink planted at the staged path is refused, and nothing is written
/// where it points.
#[cfg(unix)]
#[test]
fn a_symlink_at_the_staged_key_path_is_refused() {
    let scratch = Scratch::new("snapshot-symlink");
    let source = scratch.join("clio.db.kms.json");
    key_store_with_subjects(&source, &["subject-a"]);
    let elsewhere = scratch.join("elsewhere.db");
    let staged = scratch.join("staged-keys.tmp");
    std::os::unix::fs::symlink(&elsewhere, &staged).expect("plant a symlink");

    snapshot(&source, &staged).expect_err("a symlink is refused");

    assert!(!elsewhere.exists(), "nothing was written through the link");
    assert!(
        std::fs::symlink_metadata(&staged)
            .expect("the link survived")
            .is_symlink(),
        "the planted link is left as it was"
    );
}
