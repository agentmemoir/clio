// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the MCP binding of the bank-wide compliance
//! reads: the request, erasure, and data-subject lists of one bank, and the banks
//! that hold one data subject.
//!
//! ## Owns
//! - `dispatch_inner`, the name route of the four list tools
//! - Their paging arguments and list envelope
//! - The grant filter of the bank list
//!
//! ## Does not own
//! - The reads themselves, their order, and their actor gate (`clio-compliance`)
//! - The status and event reads of one request (`subject_request_tools`)
//! - The published schemas (`schema_request_defs`)
//!
//! ## Boundary
//!
//! Changes to a list tool's arguments or envelope should normally require
//! changes here. Changes to what a row holds should not.
//!
//! Keep this module focused on the MCP binding of the compliance lists.

use crate::read_tools::opt_usize;
use crate::runtime::McpState;
use crate::write_tools::req_str;
use clio_types::AmError;
use serde::Serialize;
use serde_json::{Value, json};

/// The page size a caller gets when it does not choose one.
const DEFAULT_LIMIT: usize = 50;

/// The largest page a caller gets.
const MAX_LIMIT: usize = 200;

/// Route one compliance list tool to its read.
///
/// The bank catalog is not consulted: a bank whose only row is a request is not
/// in it, and its requests must still be listed.
#[inline(never)]
pub(crate) fn dispatch_inner(state: &McpState, name: &str, args: &Value) -> Result<Value, AmError> {
    let ctx = state.resolve_ctx(args)?;
    let limit = opt_usize(args, "limit")
        .unwrap_or(DEFAULT_LIMIT)
        .min(MAX_LIMIT);
    let offset = opt_usize(args, "offset").unwrap_or(0);
    match name {
        "subject_request_list" => {
            let page = clio_compliance::list_requests(&*state.durable, &ctx, limit, offset)?;
            Ok(listed("requests", page, limit, offset))
        }
        "erasure_list" => {
            let page = clio_compliance::list_erasures(&*state.compliance, &ctx, limit, offset)?;
            Ok(listed("erasures", page, limit, offset))
        }
        "subject_list" => {
            let (rows, total) =
                clio_compliance::list_subjects(&*state.bank_scope, &ctx, limit, offset)?;
            let rows: Vec<Value> = rows
                .into_iter()
                .map(|row| json!({"subject_id": row.subject_id, "item_count": row.items}))
                .collect();
            Ok(listed("subjects", (rows, total), limit, offset))
        }
        "subject_banks" => {
            let principal = state.principal.as_deref();
            let page = clio_compliance::list_subject_banks(
                &*state.bank_scope,
                &*state.sync,
                &ctx,
                req_str(args, "subject_id")?,
                &|bank| principal.is_none_or(|principal| principal.covers_bank(bank)),
                limit,
                offset,
            )?;
            Ok(listed("banks", page, limit, offset))
        }
        other => Err(AmError::not_implemented(other)),
    }
}

/// The list envelope: the page under `key`, the rows before paging, and the page
/// bounds in force.
fn listed<T: Serialize>(
    key: &str,
    (rows, total): (Vec<T>, usize),
    limit: usize,
    offset: usize,
) -> Value {
    json!({key: rows, "total": total, "limit": limit, "offset": offset})
}

#[cfg(test)]
#[path = "compliance_read_tools_tests.rs"]
mod compliance_read_tools_tests;
