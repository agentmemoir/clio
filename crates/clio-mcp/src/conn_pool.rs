// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the connection caps of the HTTP transport: at
//! most 32 connections hold a slot at once, at most 8 of them for one counted
//! peer address (an IPv6 peer by its /64 prefix).
//!
//! ## Owns
//! - The 32-connection cap and the 8-per-address cap constants, and the pool
//!   built with them
//!
//! ## Does not own
//! - Slot counting, non-blocking acquisition, and Drop-guaranteed release (see
//!   `clio_sync::conn_pool`, which the sync server uses too)
//! - The accept loop and the 503 refusal above the cap (see `http`)
//! - Which peer addresses are counted (see `http_gate::shared_address`)
//! - Per-connection read/write timeouts and the request deadline (see `http`)
//!
//! ## Boundary
//!
//! Changes to the cap values should normally require changes here. Changes to
//! how slots are counted, or to HTTP parsing, routing, or responses, should not
//! require changes here.

use clio_sync::conn_pool::ConnectionPool;

/// Maximum concurrent HTTP connections the transport will serve at once.
///
/// Above the cap the accept loop answers a readable 503 and closes instead of
/// queueing unbounded work behind slow clients. The value is recorded and
/// pinned by a test; raising it silently is a defect.
pub(crate) const MAX_CONNECTIONS: usize = 32;

/// Maximum slots one counted peer address holds at once.
///
/// A slot is taken at accept, before any byte or credential is read, so one
/// address must not be able to hold every slot. Pinned by a test.
pub(crate) const MAX_CONNECTIONS_PER_PEER: usize = 8;

/// The transport's connection pool, with both caps set.
pub(crate) fn new_pool() -> ConnectionPool {
    ConnectionPool::new(MAX_CONNECTIONS, MAX_CONNECTIONS_PER_PEER)
}

#[cfg(test)]
#[path = "conn_pool_head_release_tests.rs"]
mod conn_pool_head_release_tests;
#[cfg(test)]
#[path = "conn_pool_tests.rs"]
mod conn_pool_tests;
#[cfg(test)]
#[path = "conn_pool_transport_bounds_tests.rs"]
mod conn_pool_transport_bounds_tests;
