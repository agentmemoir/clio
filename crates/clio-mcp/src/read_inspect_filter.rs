// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for turning the `inspect` arguments into the
//! store's item filter.
//!
//! ## Owns
//! - The accepted filter keys, their types and values, and the page bounds
//!
//! ## Does not own
//! - Predicate compilation (`clio-store`) or the shaping of the listed rows
//!   (see `read_tools`)
//!
//! ## Boundary
//!
//! Changes to what an `inspect` filter accepts should normally require changes
//! here. Changes to how rows are answered should not.
//!
//! Keep this module focused on inspect argument parsing.

use crate::read_tools::{normalize_time_bound, opt_usize};
use crate::write_tools::strict_string;
use clio_store::{InspectValidity, ItemInspectFilter};
use clio_types::{AmError, ErrorCode};
use serde_json::Value;

const INSPECT_FILTER_KEYS: &[&str] = &[
    "category",
    "episodic_type",
    "epistemic_kind",
    "subject_id",
    "validity",
    "time_start",
    "time_end",
    "include_discarded",
];

/// The store filter for `inspect(filter?, limit?, offset?)` over `bank`.
///
/// A selector that cannot be read is refused: it never widens the listing.
pub(crate) fn parse(bank: &str, args: &Value) -> Result<ItemInspectFilter, AmError> {
    let scope = match args.get("filter") {
        None | Some(Value::Null) => None,
        Some(Value::Object(_)) => args.get("filter"),
        Some(_) => {
            return Err(AmError::new(
                ErrorCode::InvalidType,
                "filter must be an object",
            ));
        }
    };
    if let Some(fields) = scope.and_then(Value::as_object)
        && let Some(key) = fields
            .keys()
            .find(|key| !INSPECT_FILTER_KEYS.contains(&key.as_str()))
    {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!("unknown filter key `{key}`"),
        ));
    }
    let category = string(scope, "category")?;
    if let Some(value) = category {
        clio_types::SemanticCategory::parse(value)?;
    }
    let epistemic_kind = string(scope, "epistemic_kind")?;
    if let Some(value) = epistemic_kind {
        clio_types::EpistemicKind::parse(value)?;
    }
    let time_start = string(scope, "time_start")?
        .map(|value| normalize_time_bound("filter.time_start", value))
        .transpose()?;
    let time_end = string(scope, "time_end")?
        .map(|value| normalize_time_bound("filter.time_end", value))
        .transpose()?;
    let mut filter = ItemInspectFilter::new(bank);
    filter.category = category.map(str::to_owned);
    filter.epistemic_kind = epistemic_kind.map(str::to_owned);
    filter.episodic_type = string(scope, "episodic_type")?
        .map(clio_types::EpisodicType::parse)
        .transpose()?;
    filter.subject_id = string(scope, "subject_id")?.map(str::to_owned);
    if let Some(raw) = string(scope, "validity")? {
        filter.validity = InspectValidity::parse(raw)?;
    }
    filter.time_start = time_start;
    filter.time_end = time_end;
    filter.include_discarded = match scope.and_then(|value| value.get("include_discarded")) {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(AmError::new(
                ErrorCode::InvalidType,
                "filter.include_discarded must be a boolean",
            ));
        }
    };
    filter.limit = opt_usize(args, "limit").unwrap_or(50).min(200);
    filter.offset = opt_usize(args, "offset").unwrap_or(0);
    Ok(filter)
}

/// Read an optional non-empty string selector from an inspect filter.
fn string<'a>(filter: Option<&'a Value>, key: &str) -> Result<Option<&'a str>, AmError> {
    match filter.and_then(|value| value.get(key)) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => strict_string(value, &format!("filter.{key}")).map(Some),
    }
}

#[cfg(test)]
#[path = "read_inspect_filter_tests.rs"]
mod read_inspect_filter_tests;
