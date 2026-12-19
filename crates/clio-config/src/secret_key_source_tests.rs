// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the recorded key-store choice: that it
//! round-trips, that it is read once and never rewritten, and that an absent
//! record means the recommended store rather than an error.
//!
//! ## Owns
//! - Every test of `KeySource` parsing, defaulting, recording, and reading
//!
//! ## Does not own
//! - The key bytes and the two stores (see `secret_key_tests`)
//! - The scaffolding these tests stand on (see `secret_key_support_tests`)
//!
//! ## Boundary
//!
//! A test here asserts one fact about the record, named for the fact it pins.
//! Adding a test means adding a case that would fail if that rule changed.
//!
//! Keep this module focused on the record of the choice.

use super::{
    KeySource, MARKER_NAME, SYNC_MARKER_NAME, marker_path, read, record, recorded,
    sync_marker_path, write,
};
use std::fs;
use std::path::{Path, PathBuf};

/// A directory that is unique per call and removed when the guard drops.
///
/// Self-cleaning so a test run leaves nothing behind, which is the one thing the
/// shared scaffolding cannot promise.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "clio-key-source-{label}-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("the temp directory can be created");
        Self(path)
    }

    fn marker(&self) -> PathBuf {
        self.0.join(MARKER_NAME)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn both_stores_round_trip_through_the_marker() {
    for source in KeySource::ALL {
        let dir = TempDir::new("round-trip");
        write(Some(&dir.marker()), source).expect("the record is written");
        let found = read(Some(&dir.marker())).expect("the record is readable");
        assert_eq!(found, Some(source), "after recording {source}");
    }
}

#[test]
fn the_record_holds_exactly_the_store_name_and_a_newline() {
    let dir = TempDir::new("contents");
    write(Some(&dir.marker()), KeySource::Keystore).expect("the record is written");
    let raw = fs::read_to_string(dir.marker()).expect("the record is readable");
    assert_eq!(raw, "keystore\n", "the record is a whole-word name");
}

#[test]
fn an_absent_record_reads_as_no_choice_rather_than_an_error() {
    let dir = TempDir::new("absent");
    let found = read(Some(&dir.marker())).expect("an absent record is not a failure");
    assert_eq!(found, None, "nothing recorded means nothing chosen");
}

#[test]
fn an_absent_marker_path_reads_as_no_choice() {
    let found = read(None).expect("no path is not a failure");
    assert_eq!(found, None, "nowhere to record means nothing chosen");
}

#[test]
fn a_record_naming_an_unknown_store_is_refused_rather_than_guessed() {
    let dir = TempDir::new("unknown");
    fs::write(dir.marker(), "smartcard\n").expect("the record is written");
    let error = read(Some(&dir.marker())).expect_err("an unknown store is refused");
    assert!(
        !error.message.contains("smartcard"),
        "the error never repeats what the file holds: {}",
        error.message
    );
    assert!(
        error.message.contains("file|keystore"),
        "the error lists what it accepts: {}",
        error.message
    );
}

#[test]
fn a_record_is_never_rewritten() {
    let dir = TempDir::new("once");
    write(Some(&dir.marker()), KeySource::File).expect("the first record is written");
    // `create_new` is what enforces this, so the second write has to fail rather
    // than replace what a run already decided.
    let error = write(Some(&dir.marker()), KeySource::Keystore)
        .expect_err("a recorded choice is not overwritten");
    assert!(
        error.message.contains("create"),
        "the error names the file it would have replaced: {}",
        error.message
    );
    let found = read(Some(&dir.marker())).expect("the original record still reads");
    assert_eq!(found, Some(KeySource::File), "the first choice stands");
}

#[test]
fn the_record_sits_beside_the_key_file() {
    let key_file = Path::new("/var/lib/clio/clio.key");
    let marker = marker_path(Some(key_file)).expect("a key file has a directory");
    assert_eq!(marker, Path::new("/var/lib/clio").join(MARKER_NAME));
}

#[test]
fn a_key_file_with_no_directory_has_no_marker_path() {
    assert_eq!(
        marker_path(Some(Path::new("clio.key"))),
        None,
        "a bare filename has nowhere to put a record"
    );
}

#[test]
fn the_recommended_store_is_the_one_that_works_without_an_os_secret_store() {
    assert_eq!(
        KeySource::recommended(),
        KeySource::File,
        "the default must be the store a headless machine can actually use"
    );
}

#[test]
fn every_store_name_parses_case_insensitively_and_tolerates_padding() {
    for source in KeySource::ALL {
        let name = source.as_str();
        assert_eq!(KeySource::parse(name), Some(source), "exact {name}");
        assert_eq!(
            KeySource::parse(&name.to_uppercase()),
            Some(source),
            "uppercase {name}"
        );
        assert_eq!(
            KeySource::parse(&format!("  {name}  ")),
            Some(source),
            "padded {name}"
        );
    }
}

#[test]
fn an_unknown_name_parses_to_nothing_rather_than_to_a_default() {
    assert_eq!(
        KeySource::parse("keychain"),
        None,
        "a Mac-only word is not a store name Clio records"
    );
}

#[test]
fn the_accepted_names_list_every_store() {
    assert_eq!(KeySource::accepted(), "file|keystore");
}

/// Regression for #940: the marker was read through any link at its path, and an
/// unknown value was repeated in the error, so a planted link printed the text
/// of any file this account can read.
#[cfg(unix)]
#[test]
fn a_link_at_the_marker_is_refused_and_its_target_is_never_repeated() {
    let dir = TempDir::new("link");
    let target = dir.0.join("victim.txt");
    fs::write(&target, "TOPSECRET_MARKER_CONTENT\n").expect("the target is written");
    std::os::unix::fs::symlink(&target, dir.marker()).expect("plant the link");
    let error = read(Some(&dir.marker())).expect_err("a link is refused");
    assert!(
        !error.message.contains("TOPSECRET"),
        "the error never repeats the target: {}",
        error.message
    );

    // A link to a valid record is refused too: the record is the file at the path.
    fs::write(&target, "keystore\n").expect("the target is rewritten");
    assert!(read(Some(&dir.marker())).is_err(), "a link is not followed");
}

/// Regression for #980: on Windows the marker was opened through a link.
#[cfg(windows)]
#[test]
fn a_reparse_point_at_the_marker_is_refused_and_its_target_is_never_repeated() {
    let dir = TempDir::new("reparse");
    let target = dir.0.join("victim.txt");
    fs::write(&target, "keystore\n").expect("the target is written");
    std::os::windows::fs::symlink_file(&target, dir.marker()).expect("plant the link");
    let error = read(Some(&dir.marker())).expect_err("a link is not followed");
    assert!(
        !error.message.contains("keystore\n"),
        "the error never repeats the target: {}",
        error.message
    );
}

/// A reparse point that is no link (a cloud placeholder, a deduplicated file)
/// is an ordinary file. A test tag with no filter behind it cannot be read, so
/// the normal open reports the system's error, never the link refusal.
#[cfg(windows)]
#[test]
fn a_reparse_point_that_is_no_link_is_not_refused_as_one() {
    let dir = TempDir::new("reparse-plain");
    fs::write(dir.marker(), "keystore\n").expect("the marker is written");
    let set = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            SET_PLAIN_REPARSE_TAG,
        ])
        .env("CLIO_TEST_REPARSE", dir.marker())
        .status()
        .expect("powershell runs");
    assert!(set.success(), "the test tag is set");
    let error = read(Some(&dir.marker())).expect_err("no filter serves the test tag");
    assert!(
        !error.message.contains("link or junction"),
        "not judged as a link: {}",
        error.message
    );
}

/// Sets reparse tag 0x100 (not Microsoft, not a name surrogate) on a file.
#[cfg(windows)]
const SET_PLAIN_REPARSE_TAG: &str = r#"
$ErrorActionPreference = 'Stop'
$sig = '[DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)] public static extern SafeFileHandle CreateFileW(string n, uint a, uint s, IntPtr p, uint d, uint f, IntPtr t); [DllImport("kernel32.dll", SetLastError = true)] public static extern bool DeviceIoControl(SafeFileHandle h, uint c, byte[] i, int il, IntPtr o, int ol, out int r, IntPtr ov);'
$k = Add-Type -MemberDefinition $sig -Name K -Namespace W -UsingNamespace Microsoft.Win32.SafeHandles -PassThru
$h = $k::CreateFileW($env:CLIO_TEST_REPARSE, 0x40000000, 0, [IntPtr]::Zero, 3, 0x02200000, [IntPtr]::Zero)
$b = New-Object byte[] 28
[BitConverter]::GetBytes([uint32]0x100).CopyTo($b, 0)
$b[4] = 4
[Guid]::NewGuid().ToByteArray().CopyTo($b, 8)
$r = 0
if (-not $k::DeviceIoControl($h, 0x900A4, $b, $b.Length, [IntPtr]::Zero, 0, [ref]$r, [IntPtr]::Zero)) { exit 1 }
$h.Close()
"#;

#[cfg(unix)]
#[test]
fn a_fifo_at_the_marker_is_refused_without_waiting() {
    use std::sync::mpsc;
    use std::time::Duration;
    let dir = TempDir::new("fifo");
    let marker = dir.marker();
    let created = std::process::Command::new("mkfifo")
        .arg(&marker)
        .status()
        .is_ok_and(|status| status.success());
    if !created {
        eprintln!("skipping: mkfifo unavailable for {}", marker.display());
        return;
    }
    let (tx, rx) = mpsc::channel();
    let path = marker;
    std::thread::spawn(move || {
        let _ = tx.send(read(Some(&path)).is_err());
    });
    let refused = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the read returns instead of waiting on the FIFO");
    assert!(refused, "a FIFO is not a record");
}

#[test]
fn an_oversized_marker_is_refused() {
    let dir = TempDir::new("oversized");
    fs::write(dir.marker(), format!("keystore{}", " ".repeat(200))).expect("written");
    assert!(
        read(Some(&dir.marker())).is_err(),
        "a long file is not a record"
    );
}

#[test]
fn a_store_displays_as_the_word_its_record_holds() {
    for source in KeySource::ALL {
        assert_eq!(source.to_string(), source.as_str());
    }
}

#[test]
fn the_sync_record_sits_beside_the_sync_key_file() {
    let file = Path::new("/keys/sync.key");
    assert_eq!(
        sync_marker_path(Some(file)),
        Some(PathBuf::from("/keys").join(SYNC_MARKER_NAME))
    );
    assert_eq!(sync_marker_path(None), None);
}

#[test]
fn a_write_with_no_key_directory_is_refused() {
    let error = write(None, KeySource::File).expect_err("there is nowhere to write");
    assert_eq!(error.code, clio_types::ErrorCode::ConfigCorrupt);
}

#[test]
fn the_first_record_wins_and_is_read_back() {
    let dir = TempDir::new("record");
    let key_file = dir.0.join("clio.key").display().to_string();
    let get = |name: &str| (name == "CLIO_KEY_FILE").then(|| key_file.clone());
    assert_eq!(recorded(&get), None, "nothing is recorded yet");
    assert_eq!(
        record(&get, KeySource::Keystore).expect("recorded"),
        KeySource::Keystore
    );
    assert_eq!(
        record(&get, KeySource::File).expect("read back"),
        KeySource::Keystore,
        "a second choice does not replace the first"
    );
    assert_eq!(recorded(&get), Some(KeySource::Keystore));
}
