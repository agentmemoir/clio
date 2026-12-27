// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the mode Clio leaves on the directory
//! that holds the encryption key file: owner-only after a write into a directory
//! it had to create, and owner-only after a write into one that already existed
//! with a looser mode.
//!
//! ## Owns
//! - The directory mode after `write_key_file` creates a missing parent
//! - The directory mode after `write_key_file` writes into an existing parent
//!
//! ## Does not own
//! - The gate that refuses a link or a foreign owner at a key path (see
//!   `sync_key_gate_tests`)
//! - Where the key file lives and whether the keystore may be read (see the
//!   tests declared by `secret_key_file`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds. Every path here comes from a
//! unique temp directory removed when the guard drops, and no test here reaches
//! the machine's real key material.
//!
//! Each case asserts the mode the code sets, not what the host umask happened to
//! produce, so the result is the same on every machine.
//!
//! Keep this module focused on the directory mode the key file's write leaves.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use clio_types::{AmError, ErrorCode};
use zeroize::Zeroizing;

use crate::place_new;
use crate::secret_key::{KEY_FILE_ENV, KEY_FILE_ONLY_ENV, KEY_LEN};
use crate::secret_key_file::{
    io_error, keystore_is_bypassed, publish_new, read_or_create, write_key_file,
};
use crate::sync_key_test_support::TempDir;

/// The permission bits of `path`, without the file-type bits.
fn mode_of(path: &Path) -> u32 {
    fs::symlink_metadata(path)
        .expect("the path exists")
        .permissions()
        .mode()
        & 0o777
}

#[test]
fn writing_into_a_missing_directory_leaves_it_owner_only() {
    let root = TempDir::new("secret-key-missing-dir");
    let key_dir = root.join("keystore");
    assert!(!key_dir.exists(), "the directory starts missing");
    let key_path = key_dir.join("clio.key");

    write_key_file(&key_path, &[7_u8; KEY_LEN]).expect("the key file is written");

    assert_eq!(mode_of(&key_dir), 0o700, "the created directory is 0700");
    assert_eq!(mode_of(&key_path), 0o600, "the key file is 0600");
    assert_eq!(
        fs::read(&key_path).expect("the key file is read"),
        vec![7_u8; KEY_LEN],
    );
}

#[test]
fn writing_into_a_loose_existing_directory_tightens_it() {
    let root = TempDir::new("secret-key-loose-dir");
    let key_dir = root.join("keystore");
    fs::create_dir_all(&key_dir).expect("the directory is created");
    fs::set_permissions(&key_dir, fs::Permissions::from_mode(0o755))
        .expect("the directory mode is set");
    assert_eq!(mode_of(&key_dir), 0o755, "the directory starts loose");

    write_key_file(&key_dir.join("clio.key"), &[9_u8; KEY_LEN]).expect("the key file is written");

    assert_eq!(mode_of(&key_dir), 0o700, "the existing directory is 0700");
}

/// A run that died between creating the key file and writing it left an empty
/// file under the key's name, and every later run refused it as a damaged key.
/// The bytes now go to a file beside it, linked in under the key's name only
/// once they are synced, so a run that dies mid-write leaves no key file.
#[test]
fn a_run_that_dies_before_its_key_is_written_leaves_no_key_file() {
    let dir = TempDir::new("secret-key-dies-mid-write");
    let key_path = dir.join("clio.key");

    let died = std::panic::catch_unwind(|| {
        publish_new(
            &key_path,
            |_| panic!("the run dies before its key is written"),
            io_error,
        )
    });

    assert!(died.is_err(), "the run died");
    assert!(!key_path.exists(), "no half-written key file is left");
    write_key_file(&key_path, &[5_u8; KEY_LEN]).expect("a later run creates the key");
    assert_eq!(fs::read(&key_path).expect("the key"), vec![5_u8; KEY_LEN]);
    assert_eq!(mode_of(&key_path), 0o600, "the key file is 0600");
}

/// A write that fails, rather than dies, removes its staged file too, so the
/// directory holds neither a key file nor a stray copy of the key.
#[test]
fn a_write_that_fails_leaves_neither_the_key_file_nor_its_staged_copy() {
    let dir = TempDir::new("secret-key-write-fails");
    let key_path = dir.join("clio.key");

    let err = publish_new(
        &key_path,
        |_| Err(std::io::Error::other("the disk is full")),
        io_error,
    )
    .expect_err("the write fails");

    assert!(err.message.contains("cannot write"), "{}", err.message);
    let left: Vec<_> = fs::read_dir(dir.path()).expect("list").collect();
    assert!(left.is_empty(), "nothing is left: {left:?}");
}

/// A key file read the way the key loader reads one: absent, whole, or damaged.
fn read_whole(path: &Path) -> Result<Option<Zeroizing<[u8; KEY_LEN]>>, AmError> {
    match fs::read(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(AmError::new(ErrorCode::Internal, err.to_string())),
        Ok(raw) => {
            let key: [u8; KEY_LEN] = raw
                .try_into()
                .map_err(|_| AmError::new(ErrorCode::ConfigCorrupt, "short key file"))?;
            Ok(Some(Zeroizing::new(key)))
        }
    }
}

fn ones() -> Zeroizing<[u8; KEY_LEN]> {
    Zeroizing::new([1_u8; KEY_LEN])
}

fn twos() -> Zeroizing<[u8; KEY_LEN]> {
    Zeroizing::new([2_u8; KEY_LEN])
}

#[test]
fn the_first_run_creates_the_key_and_later_runs_read_it() {
    let dir = TempDir::new("secret-key-read-or-create");
    let key_path = dir.join("clio.key");

    let first = read_or_create(&key_path, read_whole, ones).expect("the key is created");
    let later = read_or_create(&key_path, read_whole, twos).expect("the key is read");

    assert_eq!(*first, [1_u8; KEY_LEN]);
    assert_eq!(
        *later, [1_u8; KEY_LEN],
        "a later run never generates a second key"
    );
    assert_eq!(mode_of(&key_path), 0o600, "the key file is 0600");
}

#[test]
fn a_short_key_file_is_refused_under_the_hold_and_never_replaced() {
    let dir = TempDir::new("secret-key-short-under-hold");
    let key_path = dir.join("clio.key");
    fs::write(&key_path, [4_u8; 5]).expect("seed a short key file");

    let err = read_or_create(&key_path, read_whole, ones).expect_err("a short key is refused");

    assert_eq!(err.code, ErrorCode::ConfigCorrupt);
    assert_eq!(
        fs::read(&key_path).expect("the file"),
        vec![4_u8; 5],
        "never replaced"
    );
}

#[test]
fn a_filesystem_without_hard_links_gets_the_staged_key_itself() {
    let dir = TempDir::new("secret-key-no-hard-links");
    let staged = dir.join("clio.key.staged");
    let key_path = dir.join("clio.key");
    let no_links = |_: &Path, _: &Path| Err(std::io::ErrorKind::Unsupported.into());
    fs::write(&staged, [3_u8; KEY_LEN]).expect("the staged key");
    let written = fs::metadata(&staged).expect("the staged key").ino();

    place_new(&staged, &key_path, no_links).expect("the key takes its name");

    assert_eq!(fs::read(&key_path).expect("the key"), vec![3_u8; KEY_LEN]);
    assert_eq!(
        fs::metadata(&key_path).expect("the key").ino(),
        written,
        "the synced file takes the name, so no short file has it"
    );
    fs::write(&staged, [4_u8; KEY_LEN]).expect("a second staged key");
    let err = place_new(&staged, &key_path, no_links).expect_err("the name is taken");
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&key_path).expect("the key"), vec![3_u8; KEY_LEN]);
}

#[test]
fn a_blocked_directory_is_reported_as_a_key_file_failure() {
    let dir = TempDir::new("blocked-parent");
    let blocker = dir.path().join("not-a-dir");
    fs::write(&blocker, b"x").expect("the blocker is written");

    let err = write_key_file(&blocker.join("clio.key"), &[7u8; KEY_LEN])
        .expect_err("a file where the directory goes is refused");

    assert!(
        err.message
            .contains("cannot create the directory for the Clio encryption key file"),
        "{}",
        err.message
    );
}

#[test]
fn key_file_only_bypasses_the_keystore_only_when_a_key_file_path_resolves() {
    let dir = TempDir::new("bypass");
    let key = dir.path().join("clio.key").to_string_lossy().into_owned();
    let with_path = |name: &str| match name {
        n if n == KEY_FILE_ENV => Some(key.clone()),
        n if n == KEY_FILE_ONLY_ENV => Some("1".to_owned()),
        _ => None,
    };
    assert!(
        keystore_is_bypassed(&with_path),
        "a resolved path honours the setting"
    );

    let no_choice = |name: &str| (name == KEY_FILE_ENV).then(|| key.clone());
    assert!(
        !keystore_is_bypassed(&no_choice),
        "without the setting or a recorded file choice the keystore is read"
    );
}
