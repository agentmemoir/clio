// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for bounding concurrent HTTP transport
//! connections with a fixed-size pool: at most 32 connections hold a slot at
//! once, at most 8 of them for one counted peer address (an IPv6 peer by its
//! /64 prefix), acquisition never
//! blocks, and every slot is released on every exit path.
//!
//! ## Owns
//! - The 32-connection cap and the 8-per-address cap constants
//! - Slot counting, non-blocking acquisition, and Drop-guaranteed release
//! - The readable refusal text for each cap
//!
//! ## Does not own
//! - The accept loop and the 503 refusal above the cap (see `http`)
//! - Which peer addresses are counted (see `http_gate::shared_address`)
//! - Per-connection read/write timeouts and the request deadline (see `http`)
//!
//! ## Boundary
//!
//! Changes to how connection slots are counted or released should normally
//! require changes here. Changes to HTTP parsing, routing, or responses
//! should not require changes here.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Maximum concurrent HTTP connections the transport will serve at once.
///
/// Above the cap the accept loop answers a readable 503 and closes instead of
/// queueing unbounded work behind slow clients. The value is recorded and
/// pinned by a test; raising it silently is a defect.
pub(crate) const MAX_CONNECTIONS: usize = 32;

/// Maximum slots one counted peer address holds at once.
///
/// A slot is taken at accept, before any byte or credential is read, so one
/// address must not be able to hold every slot. An IPv6 peer is counted by its
/// /64 prefix (see `charged_address`). Pinned by a test.
pub(crate) const MAX_CONNECTIONS_PER_PEER: usize = 8;

/// The address a counted peer's slots are charged to: the canonical address,
/// and for IPv6 its /64 prefix. One IPv6 host usually holds a whole /64 and can
/// take a new address for every connection, so a count per full address would
/// not bound it.
pub(crate) fn charged_address(peer: IpAddr) -> IpAddr {
    match peer.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << 64))),
        IpAddr::V4(v4) => IpAddr::V4(v4),
    }
}

/// Which cap refused a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PoolFull {
    /// Every slot is held.
    Total,
    /// The peer address holds its whole share.
    Peer,
}

impl PoolFull {
    /// The text of the 503 refusal for this cap.
    pub(crate) fn message(self) -> String {
        match self {
            Self::Total => format!("connection limit reached ({MAX_CONNECTIONS}); retry later"),
            Self::Peer => format!(
                "connection limit for this address reached ({MAX_CONNECTIONS_PER_PEER}); retry \
                 later"
            ),
        }
    }
}

/// Counting semaphore over an atomic counter (`std` has no semaphore type).
///
/// `try_acquire` never blocks: a full pool returns `None` immediately so the
/// accept loop can refuse the connection instead of waiting behind slow
/// clients.
pub(crate) struct ConnPool {
    /// Slots currently held; never exceeds `MAX_CONNECTIONS`.
    in_use: AtomicUsize,
    /// Slots held per counted peer address. An entry is removed when its count
    /// reaches zero, so the map never holds more than `MAX_CONNECTIONS` entries.
    per_peer: Mutex<HashMap<IpAddr, usize>>,
}

/// RAII slot guard.
///
/// Release happens on Drop, never by a manual call on each path: success, a
/// client error, a server error, a write failure, a timeout, or a panic all
/// unwind through this guard. A leaked slot would convert one slow client
/// into a permanent outage.
pub(crate) struct PoolGuard {
    pool: Arc<ConnPool>,
    /// The counted peer address this slot is charged to, if any.
    peer: Option<IpAddr>,
}

impl Default for ConnPool {
    fn default() -> Self {
        Self {
            in_use: AtomicUsize::new(0),
            per_peer: Mutex::new(HashMap::new()),
        }
    }
}

impl ConnPool {
    /// Take a slot charged to `peer` as well as to the global cap.
    ///
    /// `None` is an address many clients share (loopback or a trusted
    /// proxy): only the global cap counts it. A refusal by the per-address cap
    /// gives the global slot back before it returns.
    pub(crate) fn try_acquire_for(
        self: &Arc<Self>,
        peer: Option<IpAddr>,
    ) -> Result<PoolGuard, PoolFull> {
        self.in_use
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_CONNECTIONS).then_some(n + 1)
            })
            .map_err(|_| PoolFull::Total)?;
        let mut guard = PoolGuard {
            pool: Arc::clone(self),
            peer: None,
        };
        if let Some(ip) = peer {
            let mut held = self.peers();
            let count = held.entry(ip).or_insert(0);
            if *count >= MAX_CONNECTIONS_PER_PEER {
                return Err(PoolFull::Peer);
            }
            *count += 1;
            guard.peer = Some(ip);
        }
        Ok(guard)
    }

    /// The per-address counts; a poisoned lock still holds valid counts,
    /// because every update is one step.
    fn peers(&self) -> MutexGuard<'_, HashMap<IpAddr, usize>> {
        self.per_peer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn release(&self, peer: Option<IpAddr>) {
        if let Some(ip) = peer {
            let mut held = self.peers();
            if let Some(count) = held.get_mut(&ip) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    held.remove(&ip);
                }
            }
        }
        self.in_use.fetch_sub(1, Ordering::Release);
    }
}

impl Drop for PoolGuard {
    fn drop(&mut self) {
        self.pool.release(self.peer);
    }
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
