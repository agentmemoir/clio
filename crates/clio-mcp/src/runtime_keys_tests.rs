// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing which runtimes ask the erasure journal
//! before they create a key.
//!
//! ## Owns
//! - The check of a runtime with a key store file and of one without
//!
//! ## Does not own
//! - The answers of the check (`clio_compliance::deployment_denial_check`)
//!
//! ## Boundary
//!
//! Changes to when a runtime asks the journal should normally require changes
//! here. Changes to the journal should not.
//!
//! Keep this module focused on the keys one runtime opens.

use super::open_keys;
use crate::runtime::McpOpenOptions;
use clio_store::DenialVerdict;

#[test]
fn only_keys_that_outlive_the_process_are_checked_against_the_journal() {
    clio_config::secret_seal::test_key::use_key([7; 32]);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock");
    let dir = std::env::temp_dir().join(format!("runtime-keys-{}", now.as_nanos()));
    std::fs::create_dir_all(&dir).expect("scratch");
    let journal = dir.join("journal.json");
    std::fs::write(&journal, "not a journal").expect("damaged journal");

    let (kms, check) = open_keys(&McpOpenOptions::default(), Some(journal.clone())).expect("keys");
    assert!(check.is_none());
    assert!(!kms.dek_held("s").expect("probe"));

    let options = McpOpenOptions {
        kms_path: Some(dir.join("keys")),
        ..McpOpenOptions::default()
    };
    let (_, check) = open_keys(&options, Some(journal)).expect("keys");
    let verdict = check.expect("a check")("s", None);
    assert_eq!(verdict, DenialVerdict::AuthorityUnavailable);
    let _ = std::fs::remove_dir_all(dir);
}
