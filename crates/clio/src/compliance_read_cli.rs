// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `clio compliance` list verbs: the tool call
//! each one makes and the text view of the page it returns.
//!
//! ## Owns
//! - `request-list`, `erasure-list`, `subject-list`, and `subject-banks`: flags to
//!   tool arguments, and one text line per row
//!
//! ## Does not own
//! - The command records (see `cli_command_registry_compliance`)
//! - Parsing, the store open, and the exit codes (see `compliance_request_cli`)
//! - What a list holds and who may read it (see `clio-compliance` and `clio-mcp`)
//!
//! ## Boundary
//!
//! Changes to a list verb's flags or text view should normally require changes here.
//! Changes to the rows of a list should not, beyond the line that prints them.
//!
//! Keep this module focused on the compliance list verbs.

use crate::cli_args::ParsedArgs;
use crate::cli_error::CliError;
use crate::cli_read::{base_args, flag, parse_u64};
use crate::compliance_request_cli::state_label;
use serde_json::Value;

/// The tool and arguments of a list verb, or `None` for any other verb.
///
/// # Errors
/// A usage error when a page bound is not a number.
pub(crate) fn list_call(
    sub: &str,
    parsed: &ParsedArgs,
) -> Result<Option<(&'static str, Value)>, CliError> {
    let tool = match sub {
        "request-list" => "subject_request_list",
        "erasure-list" => "erasure_list",
        "subject-list" => "subject_list",
        "subject-banks" => "subject_banks",
        _ => return Ok(None),
    };
    let mut args = base_args(parsed);
    if sub == "subject-banks" {
        args.insert("subject_id".into(), flag(parsed, "subject-id").into());
    }
    for bound in ["limit", "offset"] {
        if let Some(raw) = parsed.value(bound) {
            args.insert(bound.into(), parse_u64(bound, raw)?.into());
        }
    }
    Ok(Some((tool, Value::Object(args))))
}

/// The text view of a list page: the count line, then one line per row. `None`
/// for any other verb.
pub(crate) fn render_list(sub: &str, payload: &Value) -> Option<String> {
    let (key, line): (&str, fn(&Value) -> String) = match sub {
        "request-list" => ("requests", request_line),
        "erasure-list" => ("erasures", erasure_line),
        "subject-list" => ("subjects", |row| {
            format!("{} items={}", text(row, "subject_id"), row["item_count"])
        }),
        "subject-banks" => ("banks", |row| row.as_str().unwrap_or("?").to_owned()),
        _ => return None,
    };
    let rows = payload[key].as_array().map_or(&[][..], Vec::as_slice);
    let mut lines = vec![format!(
        "{key}: {} of {} (offset {})",
        rows.len(),
        payload["total"],
        payload["offset"]
    )];
    lines.extend(rows.iter().map(|row| format!("  {}", line(row))));
    Some(lines.join("\n"))
}

fn request_line(row: &Value) -> String {
    format!(
        "{} kind={} state={} opened_at={} finished_at={}",
        text(row, "request_id"),
        text(row, "kind"),
        state_label(&row["state"]),
        text(row, "opened_at"),
        text(row, "finished_at"),
    )
}

fn erasure_line(row: &Value) -> String {
    let categories: Vec<&str> = row["categories"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    format!(
        "{} request={} subject_hash={} legal_basis={} reason_code={} items={} categories={}",
        text(row, "erased_at"),
        text(row, "request_id"),
        text(row, "subject_hash"),
        text(row, "legal_basis"),
        text(row, "reason_code"),
        row["item_count"],
        if categories.is_empty() {
            "none".to_owned()
        } else {
            categories.join(",")
        },
    )
}

/// A string field of a row; a field that is null reads `none`.
fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or("none")
}

#[cfg(test)]
#[path = "compliance_read_cli_tests.rs"]
mod compliance_read_cli_tests;
