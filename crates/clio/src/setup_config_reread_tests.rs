// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that setup writes over the
//! deployment file as it is when setup writes, not as it was when setup read it.
//!
//! ## Owns
//! - The concurrent-edit test for `setup_config::write`
//! - The hold that write waits for, and the refusal that takes no hold
//!
//! ## Does not own
//! - Production persistence logic under test
//! - The other setup persistence tests (see `setup_config_tests`)
//!
//! ## Boundary
//!
//! Changes to when setup reads the file it replaces should update tests here.
//!
//! Keep this module focused on the re-read before setup's write.

use super::*;
use crate::setup_support_tests::{env_at, temp_dir};
use serde_json::json;

#[test]
fn write_keeps_an_edit_made_after_setup_read_the_file() {
    let dir = temp_dir("reread");
    let path = dir.join("deployment.json");
    // Setup reads the (absent) file when it starts.
    let mut rt = Runtime::with_env(&env_at(&path));
    // Another run sets an unwatched path while setup waits at its prompts.
    let mut other = clio_config::Runtime::with_deployment_file(&path);
    assert!(matches!(
        other.config_set("log.level", json!("debug"), ConfigScope::Deployment),
        ToolResult::Ok { .. }
    ));

    write(
        &mut rt,
        &path,
        &[("rerank.provider".to_owned(), json!("cohere"))],
    )
    .expect("write");

    let on_disk: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
    assert_eq!(on_disk["rerank.provider"], json!("cohere"));
    assert_eq!(
        on_disk["log.level"],
        json!("debug"),
        "the edit made after setup read the file is kept"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn write_waits_for_another_save_of_the_file() {
    let dir = temp_dir("reread-hold");
    let path = dir.join("deployment.json");
    let hold = lock_deployment_file(&path).expect("hold");
    let writer = std::thread::spawn({
        let path = path.clone();
        move || {
            let mut rt = Runtime::with_env(&env_at(&path));
            write(
                &mut rt,
                &path,
                &[("rerank.provider".to_owned(), json!("cohere"))],
            )
            .is_ok()
        }
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!path.exists(), "setup writes only once the other save ends");
    drop(hold);
    assert!(writer.join().expect("join"), "the write succeeds");
    assert!(path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_refused_value_takes_no_hold_and_creates_nothing() {
    let dir = temp_dir("reread-refused");
    let path = dir.join("nested").join("deployment.json");
    let mut rt = Runtime::with_env(&env_at(&path));
    let err = write(
        &mut rt,
        &path,
        &[("embed.provider".to_owned(), json!("bogus-provider"))],
    )
    .expect_err("refused");
    assert!(err.contains("embed.provider"), "{err}");
    assert!(
        !dir.join("nested").exists(),
        "nothing is created for a refusal"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
