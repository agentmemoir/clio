// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the encryption-key store question:
//! the recorded choice, the flag that answers it, the recommended store on a
//! non-interactive run, the typed answer, and the preview line.
//!
//! ## Owns
//! - Question behavior under test for `setup_key_source`
//!
//! ## Does not own
//! - Where the step sits in the plan and its wording on screen (see
//!   `setup_steps_tests`)
//! - The sync key's question (see `setup_sync_key_source_tests`)
//!
//! ## Boundary
//!
//! Changes to what the question asks should normally update tests here. Changes
//! to the step order should not require changes here.
//!
//! Keep this module focused on the one question.

use super::*;
use crate::setup_preview_fixtures::{Harness, SERVICES, SQLITE};
use crate::setup_support_tests::temp_dir;

const QUESTION: &str = "Where should Clio keep its encryption key?";

/// The path in the file line comes from the host, so only its frame is pinned.
#[test]
fn the_summary_names_each_store() {
    let file = summary(KeySource::File);
    assert!(file.starts_with("a key file at `"), "{file}");
    assert!(file.contains("(recommended"), "{file}");
    assert_eq!(
        summary(KeySource::Keystore),
        "the operating system's secret store (more secure)"
    );
}

#[test]
fn an_unknown_store_flag_is_a_usage_refusal() {
    let run = Harness::fresh()
        .flag(FLAG, "smartcard")
        .typing(SQLITE)
        .typing(SERVICES)
        .drive();

    assert!(
        matches!(
            run.signal(),
            Some(Signal::Usage(reason))
                if reason.contains("--key-store must be file|keystore, got `smartcard`")
        ),
        "expected a usage refusal, got {:?}",
        run.signal()
    );
}

#[test]
fn a_flag_answers_the_question_without_asking_it() {
    let dir = temp_dir("key-store-flag");
    let run = Harness::fresh()
        .with_key_file(dir.join("clio.key"))
        .flag(FLAG, "keystore")
        .typing(SQLITE)
        .typing(SERVICES)
        .run();

    assert_eq!(run.answers().key_source, Some(KeySource::Keystore));
    assert!(!run.out.contains(QUESTION), "{}", run.out);
}

#[test]
fn the_typed_answer_picks_the_keystore() {
    let dir = temp_dir("key-store-typed");
    let run = Harness::fresh()
        .asking_the_key_store()
        .with_key_file(dir.join("clio.key"))
        .typing("2\n")
        .typing(SQLITE)
        .typing(SERVICES)
        .run();

    assert_eq!(run.answers().key_source, Some(KeySource::Keystore));
    assert!(run.out.contains(QUESTION), "{}", run.out);
}

#[test]
fn a_non_interactive_run_takes_the_recommended_store() {
    let dir = temp_dir("key-store-non-interactive");
    let run = Harness::fresh()
        .asking_the_key_store()
        .with_key_file(dir.join("clio.key"))
        .non_interactive()
        .flag("database", "sqlite")
        .flag("embed", "local")
        .flag("rerank", "skip")
        .flag("extract", "skip")
        .run();

    assert_eq!(run.answers().key_source, Some(KeySource::File));
    assert!(!run.out.contains(QUESTION), "{}", run.out);
}

/// The record beside the key is the answer, so a second run adopts it.
#[test]
fn a_recorded_store_is_adopted_and_not_asked_again() {
    let dir = temp_dir("key-store-recorded");
    let key_file = dir.join("clio.key");
    let path = key_file.to_string_lossy().into_owned();
    clio_config::secret_key_source::record(
        &|key| (key == clio_config::KEY_FILE_ENV).then(|| path.clone()),
        KeySource::Keystore,
    )
    .expect("the key store is recorded");

    let run = Harness::fresh()
        .asking_the_key_store()
        .with_key_file(&key_file)
        .typing(SQLITE)
        .typing(SERVICES)
        .run();

    assert_eq!(run.answers().key_source, Some(KeySource::Keystore));
    assert!(!run.out.contains(QUESTION), "{}", run.out);
}
