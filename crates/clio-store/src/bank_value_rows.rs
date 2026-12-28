// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for telling which stored rows hold persona content or
//! an attribute value of a bank, for a caller that reads them outside a live store.
//!
//! ## Owns
//! - The tables that can hold such a row, and the columns that tell
//! - The answer for one row of them
//!
//! ## Does not own
//! - The deletion of these rows (`sqlite_erase_purge`, `postgres_erase`)
//! - What a restore does with an archive that holds one (`clio-compliance`)
//!
//! ## Boundary
//!
//! A new place that keeps persona content or an attribute value should add a table
//! here. Changes to how such content is erased should not.
//!
//! Keep this module focused on one stored row.

use crate::erase_notes::{CONTINUOUS_TABLES, ERASED_NOTE, holds_value};
use crate::erase_sync_copies::ERASED_SYNC_PAYLOAD;
use crate::refused_push::REFUSED_SYNC_PAYLOAD;
use crate::sqlite_erase_purge::envelope_entity_kind;

/// The tables with rows that can hold persona content or an attribute value of their
/// bank, and the columns [`holds_bank_value`] reads. In the first four every row does.
pub const BANK_VALUE_COLUMNS: [(&str, [&str; 3]); 8] = [
    ("persona_stable_entries", ["bank_id"; 3]),
    ("persona_preferences", ["bank_id"; 3]),
    (CONTINUOUS_TABLES[0], ["bank_id"; 3]),
    (CONTINUOUS_TABLES[1], ["bank_id"; 3]),
    (
        "sync_mutations",
        ["entity_kind", "bank_id", "content_sealed"],
    ),
    ("sync_dead_letter", ["bank_id", "bank_id", "envelope_json"]),
    ("sync_conflicts", ["entity_kind", "bank_id", "entity_id"]),
    ("audit_events", ["operation", "item_id", "detail_json"]),
];

/// Whether a row of `table` holds persona content or an attribute value of its bank.
/// `row` holds the columns [`BANK_VALUE_COLUMNS`] names for the table. A row an
/// erasure blanked holds none.
#[must_use]
pub fn holds_bank_value(table: &str, [kind, item, content]: [Option<&str>; 3]) -> bool {
    let content = content.unwrap_or_default();
    match table {
        "sync_mutations" => {
            kind == Some("persona")
                && !["", ERASED_SYNC_PAYLOAD, REFUSED_SYNC_PAYLOAD].contains(&content)
        }
        "sync_dead_letter" => envelope_entity_kind(content).as_deref() == Some("persona"),
        "sync_conflicts" => kind == Some("persona") && content != ERASED_NOTE,
        "audit_events" => {
            item.is_none()
                && matches!(kind, Some("continuous_observe" | "correct"))
                && holds_value(content)
        }
        _ => true,
    }
}

#[cfg(test)]
#[path = "bank_value_rows_tests.rs"]
mod bank_value_rows_tests;
