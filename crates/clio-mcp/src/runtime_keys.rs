// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the key store of an opened runtime and for the
//! denial check that goes with it.
//!
//! ## Owns
//! - `open_keys`, the key store and the check the memory store asks before it
//!   gives a new subject a key
//!
//! ## Does not own
//! - The key store itself (`clio-store`) and the journal (`clio-compliance`)
//! - Opening the memory store (`runtime_open`)
//!
//! ## Boundary
//!
//! Changes to which key store a runtime uses should normally require changes
//! here. Changes to the store bootstrap should not.
//!
//! Keep this module focused on opening keys.

use crate::runtime::McpOpenOptions;
use clio_store::{DekProvider, DenialCheck, LocalDevKms};
use clio_types::AmError;
use std::path::PathBuf;
use std::sync::Arc;

/// Open the key store of `options` and the denial check of its journal.
///
/// Keys of the process alone outlive no erasure, and the journal of the host
/// says nothing about them, so such a runtime has no check.
///
/// # Errors
/// A key store that cannot be opened.
pub(crate) fn open_keys(
    options: &McpOpenOptions,
    journal_path: Option<PathBuf>,
) -> Result<(Arc<dyn DekProvider>, Option<DenialCheck>), AmError> {
    let Some(path) = &options.kms_path else {
        return Ok((Arc::new(LocalDevKms::new()), None));
    };
    let kms = Arc::new(LocalDevKms::open_persistent(path)?);
    let env = |key: &str| std::env::var(key).ok();
    let denial = clio_compliance::deployment_denial_check(journal_path, &env);
    Ok((kms, Some(denial)))
}

#[cfg(test)]
#[path = "runtime_keys_tests.rs"]
mod runtime_keys_tests;
