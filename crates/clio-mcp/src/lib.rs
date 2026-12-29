// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is the `clio-mcp` crate root: machine-readable `tool_schema` pack,
//! shared tool dispatcher, and MCP transport bindings (stdio + Streamable HTTP)
//! for the one stateless protocol revision this server implements.
//!
//! ## Owns
//! - Tool schema pack generation and export
//! - JSON-RPC message handling shared by both transports
//! - Stdio and Streamable HTTP transports
//! - Write/mutate and read/retrieve/compose tool registration and dispatch
//!
//! ## Does not own
//! - In-process tool semantics (domain crates own those)
//! - Gate logic; gates run inside the in-process tools
//! - Retrieval ranking or admission math (domain crates own those)
//!
//! ## Boundary
//!
//! Changes to MCP binding, schema publication, or transport behavior should
//! normally require changes here. Changes to admission, storage, or write-path
//! semantics should not require changes here.
//!
//! Keep this module focused on the MCP binding layer.

#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::missing_panics_doc)]
#![allow(clippy::module_name_repetitions)]

mod additive_shared_tools;
pub mod additive_tools;
mod arg_contract;
pub mod batch_preflight;
pub mod batch_preflight_records;
pub mod batch_tools;
pub mod call_accounting;
pub mod catalog_invoke;
mod catalog_search;
mod compliance_read_tools;
mod conditional_http;
pub mod config_tools;
mod conn_pool;
pub mod discovery_tool_defs;
mod discovery_tools;
mod erase_scope;
mod event_stream;
mod export_destination;
mod handshake;
pub mod http;
pub mod http_auth;
mod http_auth_throttle;
mod http_candidate;
mod http_gate;
mod http_guard;
mod http_post;
mod http_read;
pub mod hygiene_tools;
mod import_source;
pub mod index_drain;
mod leaf_attach;
pub mod maintenance_trigger;
mod method_guard;
pub mod mutator_record_tools;
pub mod mutator_tools;
mod ops_embedder;
pub mod ops_tools;
pub mod portability_tools;
mod pressure;
mod principal;
#[cfg(test)]
mod readme_tests;

/// The catalogue one dispatch is bounded by. A caller names the scope it
/// serves: an MCP client transport advertises, a command-line verb binds.
pub use tools_page::ToolScope;

/// The pressure block's archive-scan constants, re-exported so external
/// consumers (the measurement target) time the exact values the block runs.
pub use pressure::{
    ARCHIVE_BAND_MIN_SCORE, ARCHIVE_PAGE_SIZE, ARCHIVE_SCAN_BUDGET, DISCARD_BAND_MIN_SCORE,
};
pub mod protocol;
pub mod provider_adapter;
mod provider_credentials;
mod provider_destination;
mod provider_http;
mod read_compose;
pub mod read_explain;
mod read_history;
mod read_pending_warning;
mod saved_entries;
pub use read_pending_warning::QUEUE_WARNING_PREFIX;
mod read_read_policy;
mod read_retrieve;
pub mod read_tools;
pub mod retention_tools;
pub mod runtime;
mod runtime_context;
mod runtime_index;
mod runtime_keys;
mod runtime_open;
mod runtime_ranking;
mod runtime_repos;
mod runtime_retention;
mod runtime_sinks;
pub mod schema;
mod schema_additive_defs;
mod schema_config_defs;
mod schema_defs;
mod schema_hygiene_defs;
mod schema_ops_defs;
mod schema_output_defs;
mod schema_portability_defs;
mod schema_read_defs;
mod schema_read_props;
mod schema_record_defs;
mod schema_request_defs;
mod schema_retention_defs;
pub mod schema_shape;
mod schema_sync_defs;
pub mod skill_asset_names;
pub mod skill_assets;
mod stateless;
pub mod stdio;
pub mod store_write;
pub mod subject_request_tools;
mod summarize_tools;
mod sync_dead_letters;
pub mod sync_tls;
pub mod sync_tools;
mod tool_listen;
mod tool_signals;
mod tool_snapshot;
mod tools_page;
pub mod write_tools;
mod write_tools_bool_arg;
mod write_tools_handlers;

#[cfg(test)]
mod http_candidate_fixtures;
#[cfg(test)]
mod lib_tests;
#[cfg(test)]
mod stateless_fixtures;

/// The MCP specification revision this server implements.
///
/// Transport and tool rules come from this one revision, and it is the revision
/// the server advertises on every transport. The stateless transport rules are
/// this revision's rules. Over stdio only, a client that opens with
/// `initialize` is also served (see `handshake`).
pub const MCP_PROTOCOL_REVISION: &str = "2026-07-28";

/// Tool names bound over MCP in this build (the write/mutate set).
///
/// The list itself lives in `clio-types` so the config layer, which cannot
/// depend on this crate, reports the same set this crate advertises.
#[must_use]
pub fn bound_write_tools() -> &'static [&'static str] {
    clio_types::mcp_tools::BOUND_WRITE_TOOLS
}

/// Read/retrieve/compose tools bound over MCP in this build (read rows).
#[must_use]
pub fn bound_read_tools() -> &'static [&'static str] {
    clio_types::mcp_tools::BOUND_READ_TOOLS
}

/// Every tool name bound over MCP in this build (write set + read surface).
#[must_use]
pub fn bound_tools() -> Vec<&'static str> {
    clio_types::mcp_tools::bound_tools()
}
