// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `persona_get` read: the bounded persona
//! document for one bank, built under the persona token budget.
//!
//! ## Owns
//! - The `persona_get` answer: the document, the keys it dropped, and the note
//!   that persona-category items are read with `retrieve`
//!
//! ## Does not own
//! - Persona storage and document shaping (see `clio_persona`)
//! - Read routing and the shared argument reader (see `read_tools`)
//!
//! ## Boundary
//!
//! Changes to the `persona_get` answer should normally require changes here.
//! Changes to how the persona document is built should not.
//!
//! Keep this module focused on the `persona_get` answer.

use super::opt_usize;
use crate::runtime::McpState;
use clio_types::AmError;
use serde_json::{Value, json};

/// The note every `persona_get` answer carries: items stored under the persona
/// category are read with `retrieve`, not from this document.
const NOTE: &str = "Items with category persona are not in this document. Read them with retrieve.";

/// `persona_get()`: bounded persona document under the persona budget.
#[inline(never)]
pub(super) fn persona_get(state: &McpState, args: &Value) -> Result<Value, AmError> {
    let ctx = state.resolve_ctx(args)?;
    let timestamp = state.resolve_timestamp(args)?;
    let budget =
        opt_usize(args, "budget_tokens").unwrap_or(clio_persona::DEFAULT_PERSONA_TOKEN_BUDGET);
    let outcome = clio_persona::persona_get(&clio_persona::PersonaGetArgs {
        store: &*state.persona,
        ctx: &ctx,
        budget_tokens: budget,
        timestamp: &timestamp,
    })?;
    Ok(json!({
        "document": outcome.document,
        "dropped_keys": outcome.dropped_keys,
        "note": NOTE
    }))
}

#[cfg(test)]
#[path = "../persona_tests.rs"]
mod tests;
