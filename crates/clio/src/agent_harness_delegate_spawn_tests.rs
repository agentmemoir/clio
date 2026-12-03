// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that a vendor command starts from the first runnable
//! `PATH` candidate, feeds its stdin, and returns its exit code and both output
//! streams. Every test runs a real program: `/bin/sh` or a plain file.
//!
//! ## Owns
//! - The no-candidate refusal, the stdin path, the exit code and output capture,
//!   and the skip of a non-executable earlier candidate
//!
//! ## Does not own
//! - Choosing the vendor argument list or judging its result (see
//!   `agent_harness_delegate`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;

const SH: &str = "/bin/sh";

fn shell_args(script: &str) -> Vec<OsString> {
    vec![OsString::from("-c"), OsString::from(script)]
}

#[test]
fn run_vendor_returns_the_exit_code_and_both_output_streams() {
    let (code, text) = run_vendor(
        &[PathBuf::from(SH)],
        &shell_args("echo out; echo err >&2; exit 3"),
        None,
    )
    .expect("the shell starts");
    assert_eq!(code, 3, "the vendor exit code is returned unchanged");
    assert_eq!(text, "out\nerr\n", "stdout then stderr are both captured");
}

#[test]
fn run_vendor_feeds_stdin_to_the_vendor_and_captures_its_reply() {
    let (code, text) = run_vendor(&[PathBuf::from(SH)], &shell_args("cat"), Some(b"hello"))
        .expect("the shell starts");
    assert_eq!(code, 0, "cat exits cleanly once its input ends");
    assert_eq!(
        text, "hello",
        "the bytes written to stdin come back on stdout"
    );
}

#[test]
fn run_vendor_with_no_openable_candidate_is_not_found() {
    let missing = PathBuf::from("/nonexistent/clio-spawn-test/vendor");
    let err = run_vendor(&[missing], &[], None).expect_err("no candidate can be held");
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn run_vendor_skips_a_non_executable_candidate_for_a_later_runnable_one() {
    use std::os::unix::fs::PermissionsExt;

    let dir = std::env::temp_dir().join(format!("clio-spawn-skip-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    let not_executable = dir.join("vendor");
    std::fs::write(&not_executable, b"not a program").expect("write candidate");
    std::fs::set_permissions(&not_executable, std::fs::Permissions::from_mode(0o644))
        .expect("clear the exec bit");

    let candidates = [not_executable, PathBuf::from(SH)];
    let result = run_vendor(&candidates, &shell_args("echo ran"), None);
    let _ = std::fs::remove_dir_all(&dir);

    let (code, text) = result.expect("the runnable candidate is used");
    assert_eq!(code, 0);
    assert_eq!(
        text, "ran\n",
        "the later candidate, not the file without an exec bit, ran"
    );
}

#[test]
fn run_vendor_returns_a_spawn_failure_that_is_not_a_busy_refusal() {
    // One argument longer than any kernel allows makes the spawn fail with
    // E2BIG on every platform, which is not a busy refusal and must not be retried.
    let oversized = OsString::from("x".repeat(4 * 1024 * 1024));
    let err = run_vendor(&[PathBuf::from(SH)], &[oversized], None)
        .expect_err("the kernel refuses an argument this long");
    assert_ne!(
        err.kind(),
        std::io::ErrorKind::ExecutableFileBusy,
        "only a busy refusal is retried; any other spawn failure is returned"
    );
}
