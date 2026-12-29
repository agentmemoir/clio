// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is the `clio-sync` crate root: the multi-host sync protocol
//! — wire contract, durable journal plumbing, idempotent
//! apply engine, authenticated server, and client push/pull/status.
//!
//! ## Owns
//! - Sync wire types, opaque cursors, and the default LWW rule (`protocol`)
//! - Optional client-side sync encryption (`crypto`)
//! - Idempotent apply matrix, conflict journal, dead-letter policy (`apply`)
//! - HTTP sync server with auth and bank authorization (`server`)
//! - Client push / pull / bidirectional modes and masked status (`client`)
//!
//! ## Does not own
//! - Sync persistence SQL (`clio-store` `SyncStore` owns the durable state)
//! - Admission scoring or gating (see `clio-admission`)
//! - Subject DEKs / KMS (see `clio-store` `dek`)
//! - MCP tool binding (see `clio-mcp`)
//!
//! ## Boundary
//!
//! Changes to sync protocol semantics should normally require changes here.
//! Changes to single-host behavior should not require changes here — the
//! crate is additive and may be omitted entirely on single-host profiles.
//!
//! Keep this crate focused on the multi-host sync protocol.
//!
//! ## Single-host omission
//!
//! Deployments that are single-host MAY omit this crate and its tools
//! entirely. If omitted, the deployment docs must state the omission plainly;
//! nothing on the single-host path depends on sync. The coding-agent profile
//! gates the five sync tools (`sync_serve`, `sync_push`, `sync_pull`,
//! `sync_status`, `sync_ack_skip`) behind the profile's sync omission flag.
//!
//! ## Serve exposure notes (operator hygiene)
//!
//! - `sync_serve` prefers ephemeral high ports (`bind = "127.0.0.1:0"`);
//!   do not default to a well-known privileged port.
//! - Opening the bind may require an explicit firewall / OS permission —
//!   this is an operator decision, never automatic.
//! - Interactive serve defaults to a 30-minute auto-stop TTL; opt into a
//!   long-running service unit explicitly via `ttl_secs`.
//! - Pushing does NOT require a local `sync_serve` on the pushing host:
//!   `sync_push` talks directly to the remote endpoint.
//! - Outside loopback the server refuses to bind without a credential store,
//!   in every mode, dev included.
//! - A bind outside loopback needs both the operator setting
//!   `sync.allow_public_bind` and a credential store, and an admitted one warns
//!   about what crosses the network in the clear.
//! - `sync_status` and logs never carry tokens or DEK material (masked).

#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![allow(clippy::missing_errors_doc)]
#![allow(clippy::missing_panics_doc)]
#![allow(clippy::must_use_candidate)]
#![allow(clippy::module_name_repetitions)]

pub mod apply;
mod apply_belief_merge;
mod apply_belief_subject;
mod apply_history;
mod apply_records;
mod bind_admission;
mod bind_warning;
pub mod client;
mod client_feed;
mod client_refusal;
pub mod clock;
pub mod conn_pool;
mod copy_owner;
mod copy_text_name;
mod credential;
pub mod crypto;
pub mod delivery;
pub mod denial;
pub(crate) mod denial_carrier;
pub(crate) mod denial_guard;
mod envelope;
mod handle_resolution;
pub(crate) mod http;
mod journal_row;
pub(crate) mod keyed_roles;
pub mod protocol;
pub mod server;
mod server_conn;
mod tls;

/// The pass an erasure runs first, for the caller that holds the sync keys.
pub use crate::copy_owner::record_owners_before_erasure;
/// The published plaintext-mode wire labels a caller outside the crate reads to
/// recompute the unkeyed content digest and idempotency key.
pub use crate::keyed_roles::{published_digest_salt, published_mutation_id_salt};

#[cfg(test)]
mod apply_fixtures;
#[cfg(test)]
mod bank_marker_fixtures;
#[cfg(test)]
mod client_feed_package_fixtures;
#[cfg(test)]
mod client_feed_queue_fixtures;
#[cfg(test)]
mod client_wire_fixtures;
#[cfg(test)]
mod copy_owner_fixtures;
#[cfg(test)]
mod credential_fixtures;
#[cfg(test)]
mod denial_fixtures;
#[cfg(test)]
mod envelope_fixtures;
#[cfg(test)]
mod field_documentation_test_support;
#[cfg(test)]
#[path = "lib_tests.rs"]
mod lib_tests;

/// Re-exports of the surfaces consumers (MCP bindings, CLI) need.
pub mod prelude {
    pub use crate::apply::{
        ApplyEngine, ApplyOutcome, ApplyResult, apply_mutation, apply_mutation_guarded,
    };
    pub use crate::client::{SyncClientConfig, ack_skip, bidirectional, pull, push, sync_status};
    pub use crate::crypto::{SyncCipher, SyncCipherKey};
    pub use crate::delivery::{DeliveryOutcome, DenialTarget, deliver_denial};
    pub use crate::denial::{
        DenialAck, DenialCarrier, DenialProof, DenialProofBinding, denial_mutation_id,
    };
    pub use crate::protocol::{
        BankSyncStatus, PullRequest, PullResponse, PushAck, SyncContent, SyncMutation, SyncPayload,
        SyncStatusReport, decode_cursor, encode_cursor, lww_compare, reason_code_for,
    };
    pub use crate::server::{SyncServer, SyncServerOptions, sync_serve, sync_serve_with_denial};
    pub use crate::tls::ServerTls;
}

/// Default and maximum page size for pull batches (never unbounded result
/// sets). The server clamps every pull request's `limit` into
/// `1..=PULL_PAGE_LIMIT`.
pub const PULL_PAGE_LIMIT: usize = 200;

/// Byte budget for one pull page. The response is serialized whole, so the row
/// cap alone cannot bound memory when a row carries a large payload: assembly
/// stops before this many serialized row bytes and always keeps one row.
pub const PULL_RESPONSE_BYTE_BUDGET: usize = 4 * 1024 * 1024;

/// Page cap for one client pull of one bank: how many pages a single
/// `pull_bank` call may fetch before it stops with an error. [`PULL_PAGE_LIMIT`]
/// only bounds rows per page, and [`PULL_RESPONSE_BYTE_BUDGET`] only bounds the
/// server's assembly of one page, so without this a peer that always answers
/// `has_more` keeps the client loop fetching forever. The cap is the client's
/// own runaway guard, not a limit on a bank's backlog. Only an applied page
/// stores its cursor: a refused or frozen page, and the cap exit, save none.
pub const PULL_MAX_PAGES: usize = 1000;

/// Byte cap for one pull cursor: a cursor is a short opaque token, so this pull
/// refuses and never stores a larger one.
pub const PULL_MAX_CURSOR_BYTES: usize = 4096;

/// Default auto-stop TTL for interactive `sync_serve`.
pub const SERVE_TTL_DEFAULT_SECS: u64 = 30 * 60;

/// Default age bound for an applied envelope, in seconds: how far in the past a
/// writer stamp may sit before this node refuses it.
///
/// `0` disables the age bound, and that is the shipped default on purpose; the
/// future allowance and the refusal of a writer stamp this build cannot place
/// still apply.
/// A sync log is store-and-forward, so a legitimate backlog outlives any
/// wall-clock window: a node offline for a day, a restored backup, and a new
/// device replaying a whole journal all arrive older than five minutes. An age
/// bound cannot tell those rows from a replay, so it would drop them. An
/// always-online fleet that wants one sets `sync.max_envelope_skew_secs` to a
/// positive value.
pub const ENVELOPE_SKEW_DEFAULT_SECS: u64 = 0;
