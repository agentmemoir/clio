// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//!
//! Tests for the selection marker's replacement: a stopped write leaves the
//! previous marker whole, and a rewrite keeps the marker's mode and leaves no
//! staged file behind.
//!
//! The stopped write runs in a child copy of this test binary with a two-byte
//! file-size limit, so the kernel cuts the write off the way a crash or a full
//! disk does.

use super::*;
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use std::path::PathBuf;

const CHILD_DIR_ENV: &str = "CLIO_TEST_STOPPED_MARKER_DIR";

fn temp_root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("am-compose-marker-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp root");
    dir
}

#[cfg(unix)]
#[test]
fn an_interrupted_marker_write_keeps_the_previous_marker() {
    if let Some(dir) = std::env::var_os(CHILD_DIR_ENV) {
        let root = PathBuf::from(dir);
        std::fs::write(root.join("child-ran"), b"").expect("mark the child run");
        let maximum = getrlimit(Resource::Fsize).maximum;
        setrlimit(
            Resource::Fsize,
            Rlimit {
                current: Some(2),
                maximum,
            },
        )
        .expect("lower the file-size limit");
        let _ = write_marker(&root, "postgres");
        return;
    }
    let root = temp_root("stopped");
    std::fs::write(root.join(MARKER_FILE), "previous\n").expect("seed the previous marker");
    let test = concat!(
        module_path!(),
        "::an_interrupted_marker_write_keeps_the_previous_marker"
    );
    let name = test.split_once("::").map_or(test, |(_, rest)| rest);
    let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD_DIR_ENV, &root)
        .output()
        .expect("start the child run");
    assert!(
        root.join("child-ran").exists(),
        "the child run of {name} did not start;\nstdout:{}\nstderr:{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(root.join(MARKER_FILE)).expect("the marker is still there"),
        "previous\n",
        "a stopped write must leave the previous marker whole"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn a_marker_rewrite_keeps_the_mode_and_leaves_no_staged_file() {
    use std::os::unix::fs::PermissionsExt;
    let root = temp_root("mode");
    let marker = root.join(MARKER_FILE);
    std::fs::write(&marker, "old\n").expect("seed the marker");
    std::fs::set_permissions(&marker, std::fs::Permissions::from_mode(0o640))
        .expect("set the marker mode");

    write_marker(&root, "postgres").expect("the marker is written");

    assert_eq!(
        std::fs::read_to_string(&marker).expect("read the marker"),
        "postgres\n"
    );
    assert_eq!(
        std::fs::metadata(&marker)
            .expect("inspect the marker")
            .permissions()
            .mode()
            & 0o777,
        0o640,
        "an existing marker keeps its mode"
    );
    let names: Vec<std::ffi::OsString> = std::fs::read_dir(&root)
        .expect("list the root")
        .map(|entry| entry.expect("read an entry").file_name())
        .collect();
    assert_eq!(
        names,
        vec![std::ffi::OsString::from(MARKER_FILE)],
        "no staged file is left beside the marker"
    );
    let _ = std::fs::remove_dir_all(&root);
}
