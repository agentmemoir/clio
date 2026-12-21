// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that a run which stops while writing
//! key material or a config backup leaves no short file under the file's name.
//!
//! ## Owns
//! - The stopped-run tests of the sync key file, the key-store record, the sync
//!   key's creation record, the sync key archive, and the config backup
//! - The child run that stops mid-write
//!
//! ## Does not own
//! - The encryption key file's stopped-create test (see `secret_key_file_write_tests`)
//! - How the files are read back (see `sync_key_file_tests`, `secret_key_source_tests`)
//!
//! ## Boundary
//!
//! Test-only and Unix-only. Each test starts a child copy of this test binary
//! whose file-size limit is two bytes, so the write is cut off by the kernel the
//! way a crash or a full disk cuts it off, and the parent judges what the child
//! left behind.
//!
//! Keep this module focused on stopped writes of key material and config files.

use std::path::Path;
use std::process::Command;

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

use crate::secret_key::KEY_LEN;
use crate::secret_key_source::{self, KeySource};
use crate::sync_key_file::{SYNC_KEY_FILE_NAME, read_created, write_created, write_key};
use crate::sync_key_test_support::TempDir;

/// The variable naming the directory a child run writes into.
const CHILD_DIR_ENV: &str = "CLIO_TEST_STOPPED_WRITE_DIR";

/// The file a child run creates before its limit is lowered, proving it ran.
const RAN: &str = "child-ran";

/// Run `write` in a child copy of this test binary that cannot grow a file past
/// two bytes, and return the directory it wrote into.
fn after_a_stopped_write(test: &str, label: &str, write: impl FnOnce(&Path)) -> Option<TempDir> {
    after_a_stopped_write_past(test, label, |_| 2, write)
}

/// Run `write` in a child copy of this test binary that cannot grow a file past
/// the size `prepare` returns, and return the directory it wrote into.
///
/// In the child this runs `prepare`, lowers the limit, runs `write`, and returns
/// `None`; the kernel stops the child (`SIGXFSZ`) or fails the write (`EFBIG`)
/// at the first byte past the limit. The parent asserts the child ran, so a test
/// name the child does not match cannot pass with nothing written.
fn after_a_stopped_write_past(
    test: &str,
    label: &str,
    prepare: impl FnOnce(&Path) -> u64,
    write: impl FnOnce(&Path),
) -> Option<TempDir> {
    if let Some(dir) = std::env::var_os(CHILD_DIR_ENV) {
        let dir = Path::new(&dir);
        std::fs::write(dir.join(RAN), b"").expect("mark the child run");
        let limit = prepare(dir);
        let maximum = getrlimit(Resource::Fsize).maximum;
        setrlimit(
            Resource::Fsize,
            Rlimit {
                current: Some(limit),
                maximum,
            },
        )
        .expect("lower the file-size limit");
        write(dir);
        return None;
    }
    let dir = TempDir::new(label);
    let name = test.strip_prefix("clio_config::").unwrap_or(test);
    let out = Command::new(std::env::current_exe().expect("this test binary"))
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD_DIR_ENV, dir.path())
        .output()
        .expect("start the child run");
    assert!(
        dir.join(RAN).exists(),
        "the child run of {name} did not start;\nstdout:{}\nstderr:{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::remove_file(dir.join(RAN)).expect("clear the child-run mark");
    Some(dir)
}

/// The permission bits of `path`, without the file-type bits.
fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777
}

/// A run that stopped between creating the sync key file and writing it left a
/// short file under the key's name, which every later run refused as damaged.
#[test]
fn a_sync_key_write_that_stops_part_way_leaves_no_key_file() {
    let test = concat!(
        module_path!(),
        "::a_sync_key_write_that_stops_part_way_leaves_no_key_file"
    );
    let Some(dir) = after_a_stopped_write(test, "sync-key-stopped", |dir| {
        let _ = write_key(&dir.join(SYNC_KEY_FILE_NAME), &[7_u8; KEY_LEN]);
    }) else {
        return;
    };
    let key = dir.key();

    assert!(!key.exists(), "no short sync key file is left");
    write_key(&key, &[9_u8; KEY_LEN]).expect("a later run creates the key");
    assert_eq!(std::fs::read(&key).expect("the key"), vec![9_u8; KEY_LEN]);
    assert_eq!(mode_of(&key), 0o600, "the sync key file is 0600");
}

/// A run that stopped while recording the key store left a partial record, which
/// every later run refused as naming no known store.
#[test]
fn a_key_store_record_that_stops_part_way_leaves_no_record() {
    let test = concat!(
        module_path!(),
        "::a_key_store_record_that_stops_part_way_leaves_no_record"
    );
    let Some(dir) = after_a_stopped_write(test, "key-source-stopped", |dir| {
        let _ = secret_key_source::write(Some(&dir.join("key-source")), KeySource::Keystore);
    }) else {
        return;
    };
    let marker = dir.join("key-source");

    assert!(!marker.exists(), "no partial record is left");
    assert_eq!(
        secret_key_source::read(Some(&marker)).expect("readable"),
        None
    );
    secret_key_source::write(Some(&marker), KeySource::Keystore).expect("a later run records");
    assert_eq!(
        secret_key_source::read(Some(&marker)).expect("readable"),
        Some(KeySource::Keystore)
    );
    assert_eq!(mode_of(&marker), 0o600, "the record is 0600");
}

/// A run that stopped while stamping a new sync key's creation time left a
/// partial stamp, which was read back as the key's creation time.
#[test]
fn a_creation_record_that_stops_part_way_leaves_no_stamp() {
    let test = concat!(
        module_path!(),
        "::a_creation_record_that_stops_part_way_leaves_no_stamp"
    );
    let Some(dir) = after_a_stopped_write(test, "sync-key-created-stopped", |dir| {
        let _ = write_created(Some(&dir.join(SYNC_KEY_FILE_NAME)), "2026-12-01T00:00:00Z");
    }) else {
        return;
    };
    let key = dir.key();

    assert_eq!(
        read_created(Some(&key)).expect("readable"),
        None,
        "no partial stamp"
    );
    write_created(Some(&key), "2026-12-02T00:00:00Z").expect("a later run records");
    assert_eq!(
        read_created(Some(&key)).expect("readable").as_deref(),
        Some("2026-12-02T00:00:00Z")
    );
    let sidecar = crate::sync_key_file::sidecar_path(Some(&key)).expect("a sidecar path");
    assert_eq!(mode_of(&sidecar), 0o600, "the creation record is 0600");
}

/// A run that stopped while appending to the sync key archive left a torn last
/// line, and every later read refused the whole archive as damaged, so every
/// archived key became unreadable.
#[test]
fn an_archive_append_that_stops_part_way_keeps_the_archived_keys() {
    use crate::sync_key_rotation::{ARCHIVE_NAME, ArchivedSyncKey, append_entry, read_entries};
    let test = concat!(
        module_path!(),
        "::an_archive_append_that_stops_part_way_keeps_the_archived_keys"
    );
    let entry = |n: u8| ArchivedSyncKey {
        key_b64: format!("key-{n}"),
        created_at: Some(format!("2026-12-0{n}T00:00:00Z")),
    };
    let prepare = |dir: &Path| {
        append_entry(Some(&dir.join(SYNC_KEY_FILE_NAME)), &entry(1)).expect("the first archive");
        std::fs::metadata(dir.join(ARCHIVE_NAME))
            .expect("the archive")
            .len()
            + 2
    };
    let Some(dir) = after_a_stopped_write_past(test, "archive-stopped", prepare, |dir| {
        let _ = append_entry(Some(&dir.join(SYNC_KEY_FILE_NAME)), &entry(2));
    }) else {
        return;
    };
    let key = dir.key();

    assert_eq!(
        read_entries(Some(&key)).expect("the archive stays readable"),
        vec![entry(1)]
    );
    append_entry(Some(&key), &entry(3)).expect("a later run archives");
    assert_eq!(
        read_entries(Some(&key)).expect("readable"),
        vec![entry(1), entry(3)]
    );
    assert_eq!(
        mode_of(&dir.join(ARCHIVE_NAME)),
        0o600,
        "the archive is 0600"
    );
}

/// A run that stopped while writing the dated config backup left a partial
/// backup under its final name, which a later restore would read.
#[test]
fn a_config_backup_that_stops_part_way_leaves_no_backup() {
    use crate::backup_config_file;
    let test = concat!(
        module_path!(),
        "::a_config_backup_that_stops_part_way_leaves_no_backup"
    );
    let prepare = |dir: &Path| {
        std::fs::write(dir.join("clio.toml"), "[server]\nport = 8080\n").expect("a config");
        2
    };
    let Some(dir) = after_a_stopped_write_past(test, "backup-stopped", prepare, |dir| {
        let _ = backup_config_file(&dir.join("clio.toml"));
    }) else {
        return;
    };
    let backups = dir.join("backups");

    let names: Vec<String> = std::fs::read_dir(&backups)
        .expect("the backups directory")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.rsplit('.').next() != Some("new"))
        .collect();
    assert!(names.is_empty(), "no partial backup is left: {names:?}");
    let backup = backup_config_file(&dir.join("clio.toml"))
        .expect("a later run backs up")
        .expect("a backup path");
    assert_eq!(
        std::fs::read_to_string(&backup).expect("the backup"),
        "[server]\nport = 8080\n"
    );
    assert_eq!(mode_of(&backup), 0o600, "the backup is 0600");
}
