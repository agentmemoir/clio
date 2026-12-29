// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for compiling [`ItemInspectFilter`] into a
//! bank-scoped, parameterized `WHERE` fragment shared by both storage backends.
//!
//! ## Owns
//! - Filter validation, placeholder numbering, and predicate ordering
//! - The select-list expression that names a row's task
//!
//! ## Does not own
//! - Row mapping or `LIMIT`/`OFFSET` binding (each backend binds those itself)
//!
//! ## Boundary
//!
//! Changes to inspector filter semantics should normally require changes here.
//! Changes to one backend's SQL should not require changes here.
//!
//! Keep this module focused on the shared inspector predicate compiler.

use crate::model::{InspectValidity, ItemInspectFilter};
use clio_types::{AmError, ErrorCode};

/// The task a task or failure item records, for a select list over `items`.
pub(crate) const TASK_ID_COLUMN: &str = "CASE items.episodic_type
    WHEN 'task' THEN (SELECT r.task_id FROM task_records r
        WHERE r.bank_id = items.bank_id AND r.item_id = items.id LIMIT 1)
    WHEN 'failure' THEN (SELECT r.task_id FROM failure_records r
        WHERE r.bank_id = items.bank_id AND r.item_id = items.id LIMIT 1)
    END";

/// A compiled `WHERE` fragment plus the string parameters it references.
pub(crate) struct CompiledInspect {
    /// Predicates joined with `AND` (always non-empty: bank is required).
    pub where_sql: String,
    /// String parameter values in placeholder order.
    pub params: Vec<String>,
}

/// Compile a filter into predicates for `placeholder` (`'?'` or `'$'`).
///
/// # Errors
/// Empty bank, zero limit, or an unknown `epistemic_kind`.
pub(crate) fn compile_inspect(
    filter: &ItemInspectFilter,
    placeholder: char,
) -> Result<CompiledInspect, AmError> {
    if filter.bank_id.is_empty() {
        return Err(AmError::new(
            ErrorCode::MissingBank,
            "inspect requires a non-empty bank",
        ));
    }
    if filter.limit == 0 {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "inspect limit must be positive",
        ));
    }
    if let Some(kind) = &filter.epistemic_kind
        && kind != "fact"
        && kind != "belief"
    {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!("epistemic_kind must be fact|belief, got `{kind}`"),
        ));
    }
    if filter.limit > 200 {
        return Err(AmError::new(
            ErrorCode::OutOfRange,
            format!("inspect limit is capped at 200, got {}", filter.limit),
        ));
    }
    let mut params: Vec<String> = Vec::new();
    let mut clauses: Vec<String> = Vec::new();
    let bind = |params: &mut Vec<String>, value: String| {
        params.push(value);
        format!("{placeholder}{}", params.len())
    };
    clauses.push(format!(
        "bank_id = {}",
        bind(&mut params, filter.bank_id.clone())
    ));
    let equals = [
        ("category", filter.category.clone()),
        (
            "episodic_type",
            filter.episodic_type.map(|kind| kind.as_str().to_owned()),
        ),
        ("subject_id", filter.subject_id.clone()),
        ("epistemic_kind", filter.epistemic_kind.clone()),
    ];
    for (column, value) in equals {
        if let Some(value) = value {
            clauses.push(format!("{column} = {}", bind(&mut params, value)));
        }
    }
    if let Some(source) = filter.source_type {
        match source.as_str() {
            // The fact rung is exactly the `source_type IS NULL` population,
            // so it needs no bound parameter; the other rungs bind equality.
            Some(value) => clauses.push(format!(
                "source_type = {}",
                bind(&mut params, value.to_owned())
            )),
            None => clauses.push("source_type IS NULL".to_owned()),
        }
    }
    match filter.validity {
        InspectValidity::All => {}
        InspectValidity::Active => clauses.push("tx_until IS NULL".to_owned()),
        InspectValidity::Invalidated => clauses.push("tx_until IS NOT NULL".to_owned()),
        InspectValidity::Discarded => clauses.push("discarded_at IS NOT NULL".to_owned()),
    }
    if let Some(start) = &filter.time_start {
        reject_epoch_bound(start)?;
        clauses.push(format!(
            "created_at >= {}",
            bind(&mut params, start.clone())
        ));
    }
    if let Some(end) = &filter.time_end {
        reject_epoch_bound(end)?;
        let (operator, value) = match next_day(end)? {
            Some(next_day) => ("<", next_day),
            None => ("<=", end.clone()),
        };
        clauses.push(format!(
            "created_at {operator} {}",
            bind(&mut params, value)
        ));
    }
    if !filter.include_discarded && filter.validity != InspectValidity::Discarded {
        clauses.push("discarded_at IS NULL".to_owned());
    }
    Ok(CompiledInspect {
        where_sql: clauses.join(" AND "),
        params,
    })
}

/// Refuse a bound written as epoch millis.
///
/// `created_at` holds canonical RFC 3339 only, and the bound is compared as the
/// same text. An all-digit bound would therefore compare against every row as a
/// date string, which silently selects everything or nothing, so it is refused
/// here rather than answered wrongly.
fn reject_epoch_bound(value: &str) -> Result<(), AmError> {
    if !crate::migrate::is_epoch_stamp(value) {
        return Ok(());
    }
    Err(AmError::new(
        ErrorCode::InvalidArgument,
        format!("time bound `{value}` must be an RFC 3339 timestamp or YYYY-MM-DD date"),
    ))
}

/// Return the day after an ISO date bound, or `None` for a timestamp bound.
fn next_day(value: &str) -> Result<Option<String>, AmError> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Ok(None);
    }
    if !bytes
        .iter()
        .enumerate()
        .all(|(index, byte)| matches!(index, 4 | 7) || byte.is_ascii_digit())
    {
        return Err(invalid_date_error());
    }
    let year = value[..4]
        .parse::<i64>()
        .map_err(|_| invalid_date_error())?;
    let month = value[5..7]
        .parse::<u32>()
        .map_err(|_| invalid_date_error())?;
    let day = value[8..10]
        .parse::<u32>()
        .map_err(|_| invalid_date_error())?;
    if month == 0 || day == 0 || day > clio_types::days_in_month(year, month) {
        return Err(invalid_date_error());
    }
    let (year, month, day) =
        clio_types::civil_from_days(clio_types::days_from_civil(year, month, day) + 1);
    Ok(Some(format!("{year:04}-{month:02}-{day:02}")))
}

fn invalid_date_error() -> AmError {
    AmError::new(
        ErrorCode::InvalidArgument,
        "time_end must be a valid RFC 3339 timestamp or YYYY-MM-DD date",
    )
}

#[cfg(test)]
#[path = "inspect_query_tests.rs"]
mod inspect_query_tests;
