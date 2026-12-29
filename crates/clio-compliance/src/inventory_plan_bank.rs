// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the scope ledger rows of the tables that
//! describe a bank and its attributes.
//!
//! ## Owns
//! - The row of the bank catalog, the attribute declarations, and the settings
//! - The row of the stored values of continuous attributes
//!
//! ## Does not own
//! - The `RowPlan` schema and plan-to-store matching (`inventory_rows`)
//! - The report order (`inventory_plan`)
//!
//! ## Boundary
//!
//! Changes to what is known about a bank table should normally require changes
//! here. Changes to the row schema should not.
//!
//! Keep this module focused on the bank rows.

use super::super::RowPlan;
use crate::inventory::{Custody, Owner, Readability, RetentionAction, RowSource};

pub(crate) const BANK_STRUCTURES: RowPlan = RowPlan {
    family: "bank_structures",
    tables: &["banks", "attribute_schemas", "schema_settings"],
    source: RowSource::Tables,
    link: None,
    gap: Some("no subject column: bank structures key on (bank_id, attr_key)"),
    owner: Owner::Clio,
    custody: Custody::Clio,
    readability: Readability::Plaintext,
    key_path: None,
    action: RetentionAction::Retain,
    proof: "sql/001_core.sql",
};

pub(crate) const CONTINUOUS_ATTRIBUTES: RowPlan = RowPlan {
    family: "continuous_attributes",
    tables: &["continuous_state", "continuous_observations"],
    source: RowSource::Tables,
    link: None,
    gap: Some("no subject column: attribute values are bank-scoped, not per subject"),
    owner: Owner::Clio,
    custody: Custody::Clio,
    readability: Readability::Plaintext,
    key_path: None,
    action: RetentionAction::Erase,
    proof: "sql/001_core.sql",
};
