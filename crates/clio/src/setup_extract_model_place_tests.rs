// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the last step of a transfer: the
//! rename of this run's temporary file into place, and the check that the entry
//! now at the destination is the file that was written and checked (#1095).
//!
//! ## Owns
//! - `place_checked` behaviour under test
//!
//! ## Does not own
//! - The streaming write and the length and digest checks (see
//!   `setup_extract_model_stream_tests`)
//!
//! ## Boundary
//!
//! Changes to what lands at the destination after the checks should normally
//! update tests here. Changes to how bytes are written should not.

use super::*;
use crate::compose_assets::GGUF_FILE_NAME;
use crate::setup_support_tests::temp_dir;

/// Writes `body` into this run's temporary file for `dest` and returns the
/// open handle, the way `stream_to_file` holds it until the rename.
fn written_part(dest: &Path, body: &[u8]) -> (std::fs::File, PathBuf) {
    let part = part_path(dest);
    let mut file = std::fs::File::create_new(&part).expect("create the temporary file");
    file.write_all(body).expect("write the checked bytes");
    (file, part)
}

/// Another file renamed over the temporary name after the checks lands at the
/// destination through the rename; the download sees it is not the file it
/// wrote, removes it and refuses (#1095).
#[test]
fn a_file_swapped_in_at_the_temporary_name_is_removed_not_placed() {
    let dir = temp_dir("stream-swapped-file");
    let dest = dir.join(GGUF_FILE_NAME);
    let (held, part) = written_part(&dest, b"the checked model");
    let other = dir.join("other.gguf");
    std::fs::write(&other, b"not the checked model").expect("write the other file");
    std::fs::rename(&other, &part).expect("swap the other file in");

    let err = place_checked(&held, &part, &dest).expect_err("a swapped file must not be placed");

    assert!(err.contains("not the download that was checked"), "{err}");
    assert!(
        std::fs::symlink_metadata(&dest).is_err(),
        "the swapped-in file was left as the model"
    );
}

/// A link put at the temporary name is never left as the model either.
#[test]
fn a_link_swapped_in_at_the_temporary_name_is_removed_not_placed() {
    let dir = temp_dir("stream-swapped-link");
    let dest = dir.join(GGUF_FILE_NAME);
    let (held, part) = written_part(&dest, b"the checked model");
    let target = dir.join("elsewhere.gguf");
    std::fs::write(&target, b"not the checked model").expect("write the link target");
    std::fs::remove_file(&part).expect("unlink the written file");
    std::os::unix::fs::symlink(&target, &part).expect("plant the link");

    let err = place_checked(&held, &part, &dest).expect_err("a link must not be placed");

    assert!(err.contains("not the download that was checked"), "{err}");
    assert!(
        std::fs::symlink_metadata(&dest).is_err(),
        "the link was left as the model"
    );
    assert_eq!(
        std::fs::read(&target).expect("the link target is untouched"),
        b"not the checked model"
    );
}

/// The file that was written and checked is placed, and the check passes.
#[test]
fn the_written_file_is_placed_and_confirmed() {
    let dir = temp_dir("stream-placed");
    let dest = dir.join(GGUF_FILE_NAME);
    let (held, part) = written_part(&dest, b"the checked model");

    place_checked(&held, &part, &dest).expect("the written file is placed");

    assert_eq!(
        std::fs::read(&dest).expect("the model"),
        b"the checked model"
    );
    assert!(!part.exists(), "the temporary file was renamed away");
}

/// An entry that cannot be removed (a directory) is refused, and the error says
/// it is still there instead of claiming it was removed.
#[test]
fn an_entry_that_cannot_be_removed_is_named_not_claimed_removed() {
    let dir = temp_dir("stream-swapped-dir");
    let dest = dir.join(GGUF_FILE_NAME);
    let (held, part) = written_part(&dest, b"the checked model");
    std::fs::remove_file(&part).expect("unlink the written file");
    std::fs::create_dir(&part).expect("plant a directory");

    let err = place_checked(&held, &part, &dest).expect_err("a directory must not be placed");

    assert!(err.contains("not the download that was checked"), "{err}");
    assert!(dest.is_dir(), "the directory is still at the destination");
    assert!(!err.contains("so it was removed"), "{err}");
    assert!(err.contains("could not be removed"), "{err}");
}
