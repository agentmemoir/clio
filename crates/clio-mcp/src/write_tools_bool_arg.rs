// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading one optional boolean tool argument:
//! an absent or null value takes the caller's default, and a present value of
//! any other JSON type is refused.
//!
//! ## Owns
//! - `opt_bool`, the optional boolean argument reader
//!
//! ## Does not own
//! - The optional string, number, and context readers (see `write_tools`)
//! - Which tools default each flag (see `schema_read_defs` and `schema_write_defs`)
//!
//! ## Boundary
//!
//! Changes to how a boolean argument is typed should normally require changes
//! here. Changes to the string, number, or context readers should not.
//!
//! Keep this module focused on the optional boolean argument reader.

use clio_types::{AmError, ErrorCode};
use serde_json::Value;

#[cfg(test)]
use crate::write_tools::dispatch;

/// Optional boolean argument (absent/null -> `default`).
///
/// A present value of the wrong JSON type is an error, not a silent fallback to
/// the default: a caller that asked for `false` must not receive `true`.
pub(crate) fn opt_bool(args: &Value, key: &str, default: bool) -> Result<bool, AmError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(AmError::new(
            ErrorCode::InvalidType,
            format!("{key} must be a boolean"),
        )),
    }
}

#[cfg(test)]
#[path = "write_tools_bool_arg_tests.rs"]
mod write_tools_bool_arg_tests;
