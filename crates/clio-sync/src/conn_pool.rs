// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the bounded connection pool the HTTP servers
//! share: a counting semaphore over connection slots with a total cap and a cap
//! per counted peer address, where every slot is released on every exit path
//! through a `Drop` guard.
//!
//! ## Owns
//! - The slot counters and their acquire / release semantics
//! - How a peer address is charged ([`charged_address`]) and the text that
//!   names a reached cap ([`PoolFull`])
//! - The sync server's cap values: 8 connections, 4 per counted address
//!
//! ## Does not own
//! - The accept loops, which peer addresses are counted, and the 503 refusal a
//!   full pool produces (`server_conn` for the sync server)
//! - The cap values of another server that uses the pool
//! - How long one connection holds its slot (bounded by the request deadline,
//!   see `http` and `server_conn`)
//!
//! ## Boundary
//!
//! Changes to slot accounting or the sync cap values should normally require
//! changes here. Changes to refusal statuses should not.
//!
//! Keep this module focused on bounded connection-slot accounting.

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Maximum number of connections served at once. Protects the server from a
/// slow-client pile-up exhausting memory or threads: an accepted connection
/// above the cap is refused with a readable 503, never queued unbounded. A
/// slot is held from accept until the connection's handling finishes and is
/// released by a `Drop` guard on success, client error, server error, write
/// failure, timeout, or disconnect.
pub(crate) const MAX_CONNECTIONS: usize = 8;

/// Maximum slots one counted peer address holds at once. A slot is taken at
/// accept, before any byte or credential is read, so one address must not be
/// able to hold every slot.
pub(crate) const MAX_CONNECTIONS_PER_PEER: usize = 4;

/// The address a counted peer's slots are charged to: the canonical address,
/// and for IPv6 its /64 prefix. One IPv6 host usually holds a whole /64 and can
/// take a new address for every connection, so a count per full address would
/// not bound it.
pub fn charged_address(peer: IpAddr) -> IpAddr {
    match peer.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << 64))),
        IpAddr::V4(v4) => IpAddr::V4(v4),
    }
}

/// Which cap refused a slot, with its value. Displays as the refusal text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolFull {
    /// Every slot is held.
    Total(usize),
    /// The peer address holds its whole share.
    Peer(usize),
}

impl fmt::Display for PoolFull {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Total(max) => write!(f, "connection limit reached ({max})"),
            Self::Peer(max) => write!(f, "connection limit for this address reached ({max})"),
        }
    }
}

/// A bounded pool of connection slots. [`Self::try_acquire_for`] never blocks:
/// a full pool refuses immediately and the caller refuses the connection, so
/// the accept loop cannot be stalled by slow clients.
pub struct ConnectionPool {
    inner: Arc<PoolInner>,
}

struct PoolInner {
    max: usize,
    max_per_peer: usize,
    held: Mutex<Held>,
}

/// Slots held now.
#[derive(Default)]
struct Held {
    total: usize,
    /// Slots held per counted peer address. An entry is removed when its count
    /// reaches zero, so the map never holds more entries than the total cap.
    per_peer: HashMap<IpAddr, usize>,
}

impl PoolInner {
    /// The counts. A poisoned lock still holds valid counts, because nothing
    /// panics between the updates made under it.
    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One held connection slot. Released by `Drop`, which guarantees release on
/// every path (success, client error, server error, write failure, timeout,
/// panic) without manual bookkeeping at each call site.
pub struct PoolSlot {
    inner: Arc<PoolInner>,
    /// The counted peer address this slot is charged to, if any.
    peer: Option<IpAddr>,
}

impl ConnectionPool {
    /// A pool with `max` slots, at most `max_per_peer` of them for one counted
    /// peer address.
    pub fn new(max: usize, max_per_peer: usize) -> Self {
        Self {
            inner: Arc::new(PoolInner {
                max,
                max_per_peer,
                held: Mutex::default(),
            }),
        }
    }

    /// Take one slot, charged to `peer` as well as to the total cap.
    ///
    /// `None` is an address many clients share, such as loopback: only the total
    /// cap counts it. Pass a counted address through [`charged_address`].
    ///
    /// # Errors
    /// The cap that is reached. A refusal takes no slot.
    pub fn try_acquire_for(&self, peer: Option<IpAddr>) -> Result<PoolSlot, PoolFull> {
        let mut held = self.inner.held();
        if held.total >= self.inner.max {
            return Err(PoolFull::Total(self.inner.max));
        }
        if let Some(ip) = peer {
            let count = held.per_peer.entry(ip).or_insert(0);
            if *count >= self.inner.max_per_peer {
                return Err(PoolFull::Peer(self.inner.max_per_peer));
            }
            *count += 1;
        }
        held.total += 1;
        Ok(PoolSlot {
            inner: Arc::clone(&self.inner),
            peer,
        })
    }
}

impl Drop for PoolSlot {
    fn drop(&mut self) {
        let mut held = self.inner.held();
        held.total -= 1;
        if let Some(ip) = self.peer
            && let Some(count) = held.per_peer.get_mut(&ip)
        {
            *count -= 1;
            if *count == 0 {
                held.per_peer.remove(&ip);
            }
        }
    }
}

#[cfg(test)]
#[path = "conn_pool_tests.rs"]
mod conn_pool_tests;
