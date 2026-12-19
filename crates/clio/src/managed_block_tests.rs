// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the managed text block: the marker lines it writes, the
//! byte rules around a block, the refusals for broken markers, and the write
//! through a symlink.
//!
//! ## Owns
//! - Every assertion over `apply`, `remove`, `Outcome`, and `ManagedBlockError`
//!
//! ## Does not own
//! - The block implementation under test (`managed_block`)
//!
//! ## Boundary
//!
//! Test-only. Every file is built in a fresh temp directory, and every
//! assertion compares bytes, so no assertion depends on a clock, a host path,
//! or a line-ending default.

use super::*;
use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const ID: &str = "clio-test";

fn begin_line() -> String {
    format!("<!-- clio:begin {ID} -->")
}

fn end_line() -> String {
    format!("<!-- clio:end {ID} -->")
}

fn block(body: &str) -> String {
    format!("{}\n{body}\n{}\n", begin_line(), end_line())
}

/// A directory unique per call, removed when the guard drops.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "clio-managed-block-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("the temp directory can be created");
        Self(path)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_fixture(path: &Path, text: &str) {
    fs::write(path, text).expect("the fixture can be written");
}

fn read_file(path: &Path) -> String {
    fs::read_to_string(path).expect("the file can be read")
}

fn mode_of(path: &Path) -> u32 {
    fs::metadata(path)
        .expect("the file has metadata")
        .permissions()
        .mode()
        & 0o777
}

#[test]
fn apply_with_same_body_twice_is_unchanged() {
    let dir = TempDir::new("same-body");
    let file = dir.file("AGENTS.md");

    assert_eq!(apply(&file, ID, "rule").unwrap(), Outcome::Created);
    let first = read_file(&file);
    assert_eq!(apply(&file, ID, "rule").unwrap(), Outcome::Unchanged);
    assert_eq!(read_file(&file), first);
}

#[test]
fn applied_len_matches_the_bytes_apply_writes_and_writes_nothing() {
    let dir = TempDir::new("applied-len");
    let cases = [
        ("missing.md", None),
        ("empty.md", Some("")),
        ("text.md", Some("# notes\n")),
        ("no-eol.md", Some("# notes")),
        ("crlf.md", Some("# notes\r\n")),
        (
            "old-block.md",
            Some("before\n\n<!-- clio:begin clio-test -->\nold\n<!-- clio:end clio-test -->\n"),
        ),
    ];
    for (name, original) in cases {
        let file = dir.file(name);
        if let Some(text) = original {
            write_fixture(&file, text);
        }
        let planned = applied_len(&file, ID, "rule").expect("the size can be planned");
        assert_eq!(
            fs::read(&file).ok(),
            original.map(|text| text.as_bytes().to_vec()),
            "{name}: nothing written"
        );
        apply(&file, ID, "rule").expect("apply works");
        let written = fs::metadata(&file).expect("the file exists").len();
        assert_eq!(planned, written, "{name}");
        assert_eq!(
            applied_len(&file, ID, "rule").expect("unchanged plan"),
            written,
            "{name}: unchanged"
        );
    }
}

#[test]
fn apply_with_new_body_replaces_only_the_block() {
    let dir = TempDir::new("replace");
    let file = dir.file("AGENTS.md");
    write_fixture(&file, &format!("before\n\n{}\nafter\n", block("old")));

    assert_eq!(apply(&file, ID, "new").unwrap(), Outcome::Updated);
    assert_eq!(
        read_file(&file),
        format!("before\n\n{}\nafter\n", block("new"))
    );
}

#[test]
fn apply_creates_missing_file_and_parent_directory() {
    let dir = TempDir::new("create");
    let file = dir.file("nested/deeper/AGENTS.md");

    assert_eq!(apply(&file, ID, "rule").unwrap(), Outcome::Created);
    assert_eq!(read_file(&file), block("rule"));
}

#[test]
fn apply_creates_new_file_with_mode_0600() {
    let dir = TempDir::new("new-mode");
    let file = dir.file("AGENTS.md");

    apply(&file, ID, "rule").unwrap();
    assert_eq!(mode_of(&file), 0o600);
}

#[test]
fn apply_keeps_existing_file_mode() {
    let dir = TempDir::new("keep-mode");
    let file = dir.file("AGENTS.md");
    write_fixture(&file, "keep me\n");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();

    assert_eq!(apply(&file, ID, "rule").unwrap(), Outcome::Updated);
    assert_eq!(mode_of(&file), 0o644);
}

#[test]
fn apply_appends_block_after_one_blank_line_and_keeps_other_bytes() {
    let dir = TempDir::new("append");
    let file = dir.file("AGENTS.md");
    write_fixture(&file, "# Notes\n\nkeep me\n");

    assert_eq!(apply(&file, ID, "rule").unwrap(), Outcome::Updated);
    assert_eq!(
        read_file(&file),
        format!("# Notes\n\nkeep me\n\n{}", block("rule"))
    );
}

#[test]
fn apply_to_file_without_trailing_newline_leaves_block_unterminated() {
    let dir = TempDir::new("append-unterminated");
    let file = dir.file("AGENTS.md");
    write_fixture(&file, "keep me");

    assert_eq!(apply(&file, ID, "rule").unwrap(), Outcome::Updated);
    assert_eq!(
        read_file(&file),
        format!("keep me\n\n{}\nrule\n{}", begin_line(), end_line())
    );
}

#[test]
fn remove_deletes_block_and_its_blank_line_and_keeps_other_bytes() {
    let dir = TempDir::new("remove");
    let file = dir.file("AGENTS.md");
    write_fixture(&file, &format!("# Notes\n\nkeep me\n\n{}", block("rule")));

    assert_eq!(remove(&file, ID).unwrap(), Outcome::Removed);
    assert_eq!(read_file(&file), "# Notes\n\nkeep me\n");
}

#[test]
fn remove_without_block_is_not_present_and_leaves_file_untouched() {
    let dir = TempDir::new("remove-absent");
    let file = dir.file("AGENTS.md");
    write_fixture(&file, "keep me\n");

    assert_eq!(remove(&file, ID).unwrap(), Outcome::NotPresent);
    assert_eq!(read_file(&file), "keep me\n");

    let missing = dir.file("missing.md");
    assert_eq!(remove(&missing, ID).unwrap(), Outcome::NotPresent);
    assert!(!missing.exists(), "remove must not create a missing file");
}

#[test]
fn remove_of_block_only_file_leaves_empty_file() {
    let dir = TempDir::new("remove-only-block");
    let file = dir.file("AGENTS.md");
    apply(&file, ID, "rule").unwrap();

    assert_eq!(remove(&file, ID).unwrap(), Outcome::Removed);
    assert_eq!(read_file(&file), "");
}

#[test]
fn broken_markers_are_refused_and_file_is_unchanged() {
    type IsExpected = fn(&ManagedBlockError) -> bool;
    let cases: [(String, IsExpected); 5] = [
        (format!("keep\n{}\nbody\n", begin_line()), |e| {
            matches!(e, ManagedBlockError::BeginWithoutEnd { .. })
        }),
        (format!("keep\n{}\n", end_line()), |e| {
            matches!(e, ManagedBlockError::EndWithoutBegin { .. })
        }),
        (
            format!("{}\nbody\n{}\n{}\n", begin_line(), begin_line(), end_line()),
            |e| matches!(e, ManagedBlockError::DuplicateBegin { .. }),
        ),
        (format!("{}\nbody\n{}\n", end_line(), begin_line()), |e| {
            matches!(e, ManagedBlockError::EndBeforeBegin { .. })
        }),
        (
            format!("{}\nbody\n{}\n{}\n", begin_line(), end_line(), end_line()),
            |e| matches!(e, ManagedBlockError::DuplicateEnd { .. }),
        ),
    ];
    for (content, is_expected) in cases {
        let dir = TempDir::new("broken");
        let file = dir.file("AGENTS.md");
        write_fixture(&file, &content);

        let applied = apply(&file, ID, "rule").expect_err("apply must refuse broken markers");
        assert!(
            is_expected(&applied),
            "apply gave {applied:?} for {content:?}"
        );
        let removed = remove(&file, ID).expect_err("remove must refuse broken markers");
        assert!(
            is_expected(&removed),
            "remove gave {removed:?} for {content:?}"
        );
        assert_eq!(read_file(&file), content);
    }
}

#[test]
fn body_with_marker_line_is_refused_without_writing() {
    let dir = TempDir::new("body-marker");
    let file = dir.file("AGENTS.md");
    write_fixture(&file, "keep\n");

    let body = format!("rule\n{}", end_line());
    let err = apply(&file, ID, &body).expect_err("a marker line in the body must be refused");
    assert!(matches!(err, ManagedBlockError::BodyHasMarker), "{err:?}");
    assert_eq!(read_file(&file), "keep\n");

    let missing = dir.file("missing.md");
    apply(&missing, ID, &body).expect_err("a marker line in the body must be refused");
    assert!(
        !missing.exists(),
        "a refused apply must not create the file"
    );
}

#[test]
fn invalid_block_id_is_refused_without_writing() {
    let dir = TempDir::new("invalid-id");
    let file = dir.file("AGENTS.md");

    for id in ["", "a b", "a-->b", "x\ny"] {
        let err = apply(&file, id, "rule").expect_err("an invalid id must be refused");
        assert!(
            matches!(err, ManagedBlockError::InvalidBlockId { .. }),
            "{err:?}"
        );
        let err = remove(&file, id).expect_err("an invalid id must be refused");
        assert!(
            matches!(err, ManagedBlockError::InvalidBlockId { .. }),
            "{err:?}"
        );
    }
    assert!(!file.exists());
}

#[test]
fn crlf_file_keeps_crlf_line_endings() {
    let crlf = |text: &str| text.replace('\n', "\r\n");
    let dir = TempDir::new("crlf");
    let file = dir.file("AGENTS.md");
    write_fixture(&file, "a\r\nb\r\n");

    assert_eq!(apply(&file, ID, "rule").unwrap(), Outcome::Updated);
    assert_eq!(
        read_file(&file),
        crlf(&format!("a\nb\n\n{}", block("rule")))
    );

    assert_eq!(apply(&file, ID, "new").unwrap(), Outcome::Updated);
    assert_eq!(read_file(&file), crlf(&format!("a\nb\n\n{}", block("new"))));

    assert_eq!(remove(&file, ID).unwrap(), Outcome::Removed);
    assert_eq!(read_file(&file), "a\r\nb\r\n");
}

#[test]
fn symlink_target_is_written_through_the_link() {
    let dir = TempDir::new("symlink");
    let real = dir.file("real.md");
    let link = dir.file("AGENTS.md");
    write_fixture(&real, "keep\n");
    symlink("real.md", &link).expect("the symlink can be created");

    assert_eq!(apply(&link, ID, "rule").unwrap(), Outcome::Updated);
    let link_meta = fs::symlink_metadata(&link).expect("the link still exists");
    assert!(link_meta.file_type().is_symlink(), "the link was replaced");
    assert_eq!(read_file(&real), format!("keep\n\n{}", block("rule")));
}

#[test]
fn apply_then_remove_restores_original_bytes() {
    let originals = [
        "",
        "x",
        "x\n",
        "x\n\n",
        "# H\n\ntext\n",
        "x\r\n",
        "x\r\ny",
        "x\r\ny\r\n",
    ];
    for original in originals {
        let dir = TempDir::new("round-trip");
        let file = dir.file("AGENTS.md");
        write_fixture(&file, original);

        apply(&file, ID, "one").unwrap();
        apply(&file, ID, "two").unwrap();
        assert_eq!(remove(&file, ID).unwrap(), Outcome::Removed);
        assert_eq!(read_file(&file), original, "round trip for {original:?}");
    }
}

#[test]
fn error_messages_name_the_file_and_the_problem() {
    let path = PathBuf::from("AGENTS.md");
    let cases = [
        (
            ManagedBlockError::InvalidBlockId {
                id: "a b".to_owned(),
            },
            "a b",
        ),
        (ManagedBlockError::BodyHasMarker, "marker line"),
        (
            ManagedBlockError::BeginWithoutEnd { path: path.clone() },
            "begin marker without an end marker",
        ),
        (
            ManagedBlockError::EndWithoutBegin { path: path.clone() },
            "end marker without a begin marker",
        ),
        (
            ManagedBlockError::DuplicateBegin { path: path.clone() },
            "more than one begin marker",
        ),
        (
            ManagedBlockError::DuplicateEnd { path: path.clone() },
            "more than one end marker",
        ),
        (
            ManagedBlockError::EndBeforeBegin { path: path.clone() },
            "end marker before its begin marker",
        ),
        (
            ManagedBlockError::Io {
                path,
                source: io::Error::other("disk full"),
            },
            "disk full",
        ),
    ];
    for (error, expected) in cases {
        let message = error.to_string();
        assert!(message.contains(expected), "{message:?} lacks {expected:?}");
    }
}

#[test]
fn only_an_io_error_has_a_source() {
    let io_failure = ManagedBlockError::Io {
        path: PathBuf::from("AGENTS.md"),
        source: io::Error::other("disk full"),
    };
    assert!(std::error::Error::source(&io_failure).is_some());
    assert!(std::error::Error::source(&ManagedBlockError::BodyHasMarker).is_none());
}

#[test]
fn symlink_loop_is_refused_with_an_io_error() {
    let dir = TempDir::new("symlink-loop");
    let first = dir.file("first.md");
    let second = dir.file("second.md");
    symlink("second.md", &first).expect("the symlink can be created");
    symlink("first.md", &second).expect("the symlink can be created");

    let err = apply(&first, ID, "rule").expect_err("a symlink loop must be refused");
    assert!(matches!(err, ManagedBlockError::Io { .. }), "{err:?}");
    let err = remove(&first, ID).expect_err("a symlink loop must be refused");
    assert!(matches!(err, ManagedBlockError::Io { .. }), "{err:?}");
}

#[test]
fn absolute_symlink_target_is_written_through_the_link() {
    let dir = TempDir::new("absolute-link");
    let real = dir.file("real.md");
    let link = dir.file("AGENTS.md");
    write_fixture(&real, "keep\n");
    symlink(&real, &link).expect("the symlink can be created");

    assert_eq!(apply(&link, ID, "rule").unwrap(), Outcome::Updated);
    assert_eq!(read_file(&real), format!("keep\n\n{}", block("rule")));
}

#[test]
fn path_below_a_regular_file_is_refused_with_an_io_error() {
    let dir = TempDir::new("below-file");
    let plain = dir.file("plain");
    write_fixture(&plain, "not a directory\n");
    let below = plain.join("AGENTS.md");

    let err = apply(&below, ID, "rule").expect_err("a path below a file must be refused");
    assert!(matches!(err, ManagedBlockError::Io { .. }), "{err:?}");
    let err = remove(&below, ID).expect_err("a path below a file must be refused");
    assert!(matches!(err, ManagedBlockError::Io { .. }), "{err:?}");
}

#[test]
fn directory_as_target_is_refused_with_an_io_error() {
    let dir = TempDir::new("directory-target");
    let target = dir.file("AGENTS.md");
    fs::create_dir(&target).expect("the directory can be created");

    let err = apply(&target, ID, "rule").expect_err("a directory target must be refused");
    assert!(matches!(err, ManagedBlockError::Io { .. }), "{err:?}");
    let err = remove(&target, ID).expect_err("a directory target must be refused");
    assert!(matches!(err, ManagedBlockError::Io { .. }), "{err:?}");
}
