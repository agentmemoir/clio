// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for choosing the banks that the SQLite
//! erasure's derived-structure purge fans out to.
//!
//! ## Owns
//! - The fan-out bank set: every other bank that holds the subject's items or
//!   beliefs under the slot being erased, each listed once
//!
//! ## Does not own
//! - Which banks use the slot (`sqlite_erase_slot`)
//! - The per-bank purge SQL (`sqlite_erase_purge`)
//! - The erasure transaction order (`sqlite_erase`)
//!
//! ## Boundary
//!
//! Changes to which banks an erasure visits should normally require changes
//! here. Changes to the purge SQL should not require changes here.
//!
//! Keep this module focused on the SQLite erasure fan-out bank set.

/// The banks other than the requesting one that the derived-structure purge
/// fans out to, once each. Both lists hold only banks on the erased slot.
pub(crate) fn fan_out_banks(
    requested: &str,
    item_banks: &[String],
    belief_banks: &[String],
) -> Vec<String> {
    let mut banks: Vec<String> = item_banks
        .iter()
        .chain(belief_banks)
        .filter(|bank| bank.as_str() != requested)
        .cloned()
        .collect();
    banks.sort();
    banks.dedup();
    banks
}

#[cfg(test)]
#[path = "sqlite_erase_fan_out_tests.rs"]
mod sqlite_erase_fan_out_tests;
