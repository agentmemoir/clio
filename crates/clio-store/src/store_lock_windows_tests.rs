// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! The store lock's link refusal on Windows.

use super::*;

/// Regression for #1001: on Windows the lock file was opened through a
/// link, so the hold and the pid record reached the link's target.
#[test]
fn a_reparse_point_at_the_lock_path_is_refused_and_its_target_is_unchanged() {
    let dir = crate::test_unique::scratch_dir("clio-store-lock-reparse");
    let store = dir.join("clio.db");
    let victim = dir.join("victim");
    std::fs::write(&victim, b"victim").expect("write the victim file");
    let lock_path = lock_file_path(&store);
    std::os::windows::fs::symlink_file(&victim, &lock_path).expect("plant the link");
    let shared = SharedHold::acquire(&store).expect_err("a linked lock is refused");
    assert!(shared.message.contains("store lock"), "{}", shared.message);
    ExclusiveHold::acquire(&store).expect_err("a linked lock is refused");
    assert_eq!(std::fs::read(&victim).expect("read the victim"), b"victim");
    let _ = std::fs::remove_dir_all(&dir);
}
