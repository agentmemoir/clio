// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the exit code of a SQLite restore that stops
//! before it replaces anything: 2 when another run holds what it needs, 1 when
//! this host could not do the step.
//!
//! ## Owns
//! - The held key store and the held journal lock
//! - The journal lock file that cannot be opened, the restore intent that
//!   cannot be written, and the deployment salt that cannot be read
//! - The erasure journal that cannot be read, against the damaged one
//!
//! ## Does not own
//! - The Postgres half (see `backup_restore_postgres_refusal_tests`)
//! - The classifiers themselves (see `backup_restore_exit_class_tests`)
//! - The store lock held by a real second process (see
//!   `backup_restore_cli_lock_e2e_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on refusal against runtime failure.

use super::*;
use crate::backup_cli_fixtures::{Scratch, key_store_path, run_json_in, snapshot};
use crate::backup_restore_sqlite::RESTORE_EVENTS_FILE;
use std::path::PathBuf;

/// The erasure journal's lock file inside `scratch`.
fn journal_lock(scratch: &Scratch) -> PathBuf {
    scratch.join(&format!("{}.lock", clio_config::ERASURE_JOURNAL_FILE_NAME))
}

/// Restore `id`, assert the exit code and that the target's bytes did not
/// change, and return what the command wrote to stderr.
fn stopped_restore(scratch: &Scratch, id: &str, code: u8) -> String {
    let store = scratch.join("clio.db");
    let before = std::fs::read(&store).expect("read the target");
    let (exit, _, err) = run_json_in(scratch, &["restore", id, "--yes"]);
    assert_eq!(exit, ExitCode::from(code), "{err}");
    assert_eq!(
        std::fs::read(&store).expect("read the target"),
        before,
        "nothing is replaced"
    );
    err
}

#[test]
fn a_key_store_held_by_another_run_is_a_refusal() {
    let scratch = Scratch::new("restore-class-keys");
    let id = snapshot(&scratch, 1);
    let _held = clio_config::hold_directory_names(&key_store_path(&scratch.join("clio.db")))
        .expect("hold the key store's directory");

    let err = stopped_restore(&scratch, &id, 2);

    assert!(err.contains("another writer holds it"), "{err}");
}

/// The lock is taken on a descriptor of its own, so it contends with the
/// restore as another process's would.
#[test]
fn a_journal_lock_held_by_another_run_is_a_refusal() {
    let scratch = Scratch::new("restore-class-journal-held");
    let id = snapshot(&scratch, 1);
    let held = std::fs::File::create(journal_lock(&scratch)).expect("create the lock file");
    held.try_lock().expect("hold the journal lock");

    let err = stopped_restore(&scratch, &id, 2);

    assert!(err.contains("the journal lock could not be taken"), "{err}");
}

#[test]
fn a_journal_lock_file_that_cannot_be_opened_is_a_runtime_failure() {
    let scratch = Scratch::new("restore-class-journal-open");
    let id = snapshot(&scratch, 1);
    let lock = journal_lock(&scratch);
    std::fs::remove_file(&lock).expect("the create that took the snapshot left its lock file");
    std::fs::create_dir(&lock).expect("put a directory at the lock's name");

    let err = stopped_restore(&scratch, &id, 1);

    assert!(err.contains("the journal lock could not be taken"), "{err}");
}

#[test]
fn a_restore_intent_that_cannot_be_written_is_a_runtime_failure() {
    let scratch = Scratch::new("restore-class-intent");
    let id = snapshot(&scratch, 1);
    rusqlite::Connection::open(scratch.join(RESTORE_EVENTS_FILE))
        .expect("open the event store")
        .execute_batch(
            "CREATE TRIGGER no_intent BEFORE INSERT ON local_events
             BEGIN SELECT RAISE(ABORT, 'no write'); END;",
        )
        .expect("block event writes");

    let err = stopped_restore(&scratch, &id, 1);

    assert!(err.contains("restore event write failed"), "{err}");
}

/// A host that cannot read its journal does not know what the journal says.
#[cfg(unix)]
#[test]
fn an_erasure_journal_that_cannot_be_read_is_a_runtime_failure() {
    use std::os::unix::fs::PermissionsExt;
    if crate::backup_cli_fixtures_handmade::running_as_root() {
        return;
    }
    let scratch = Scratch::new("restore-class-journal-read");
    let id = snapshot(&scratch, 1);
    let journal = scratch.join(clio_config::ERASURE_JOURNAL_FILE_NAME);
    std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o000))
        .expect("make the journal unreadable");

    let err = stopped_restore(&scratch, &id, 1);

    assert!(
        err.contains("the erasure journal could not be read"),
        "{err}"
    );
    assert!(!err.contains("damaged"), "{err}");
}

#[test]
fn a_damaged_erasure_journal_is_a_refusal() {
    let scratch = Scratch::new("restore-class-journal-damaged");
    let id = snapshot(&scratch, 1);
    std::fs::write(
        scratch.join(clio_config::ERASURE_JOURNAL_FILE_NAME),
        b"not a journal",
    )
    .expect("damage the journal");

    let err = stopped_restore(&scratch, &id, 2);

    assert!(err.contains("the erasure journal is damaged"), "{err}");
}

/// A host that cannot read its own salt says nothing about the archive.
#[cfg(unix)]
#[test]
fn a_deployment_salt_that_cannot_be_read_does_not_blame_the_archive() {
    use std::os::unix::fs::PermissionsExt;
    if crate::backup_cli_fixtures_handmade::running_as_root() {
        return;
    }
    let scratch = Scratch::new("restore-class-salt");
    let id = snapshot(&scratch, 1);
    let salt = scratch.join(&format!("{}.salt", clio_config::ERASURE_JOURNAL_FILE_NAME));
    std::fs::set_permissions(&salt, std::fs::Permissions::from_mode(0o000))
        .expect("make the salt unreadable");

    let err = stopped_restore(&scratch, &id, 1);

    assert!(
        !err.contains(crate::backup_restore_flow::HINT_ARCHIVE_DAMAGED),
        "{err}"
    );
}
