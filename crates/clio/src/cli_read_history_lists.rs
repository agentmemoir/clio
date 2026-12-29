// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the bank-wide history lists: `task list`, and
//! `failure list` without a task id.
//!
//! ## Owns
//! - Their page flags, their tool calls, and their human text view
//!
//! ## Does not own
//! - The per-task history commands (see `cli_read_history`)
//!
//! ## Boundary
//!
//! Changes to how a bank-wide list is asked for or printed should normally
//! require changes here. Changes to a per-task view should not.
//!
//! Keep this module focused on the bank-wide history lists.

use crate::cli_args::ParsedArgs;
use crate::cli_error::CliError;
use crate::cli_read::{page_limit, parse_u64, read_args};
use serde_json::{Value, json};

/// The arguments of one page of a bank-wide list. An omitted `--limit` or
/// `--offset` keeps the tool's default.
pub(crate) fn page_args(parsed: &ParsedArgs) -> Result<Value, CliError> {
    let mut args = read_args(parsed);
    if let Some(limit) = parsed.value("limit") {
        let served = page_limit("limit", Some(parse_u64("limit", limit)?))?;
        args.insert("limit".into(), json!(served));
    }
    if let Some(offset) = parsed.value("offset") {
        args.insert("offset".into(), json!(parse_u64("offset", offset)?));
    }
    Ok(Value::Object(args))
}

/// The text view of one page under `key` (`tasks` or `failures`): the counts,
/// then one line per row.
pub(crate) fn render_page(payload: &Value, key: &str) -> String {
    let rows = payload.get(key).and_then(Value::as_array);
    let count = |name: &str| payload.get(name).and_then(Value::as_u64).unwrap_or(0);
    let mut header = format!(
        "{key}: {} of {} (offset {})",
        rows.map_or(0, Vec::len),
        count("total"),
        count("offset")
    );
    if let Some(requested) = payload.get("requested_limit").and_then(Value::as_u64) {
        use std::fmt::Write as _;
        let _ = write!(
            header,
            " (limit {}, lowered from {requested})",
            count("limit")
        );
    }
    let mut lines = vec![header];
    for row in rows.into_iter().flatten() {
        let text = |name: &str| row.get(name).and_then(Value::as_str).unwrap_or("?");
        let number = |name: &str| row.get(name).and_then(Value::as_i64).unwrap_or(0);
        lines.push(if key == "tasks" {
            format!(
                "{} v{} {}",
                text("task_id"),
                number("version"),
                text("status")
            )
        } else {
            format!("{} attempt {}", text("task_id"), number("attempt_n"))
        });
    }
    lines.join("\n")
}

#[cfg(test)]
#[path = "cli_read_history_lists_tests.rs"]
mod cli_read_history_lists_tests;
