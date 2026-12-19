// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for bounding how often one peer address may
//! present a wrong credential to the Streamable HTTP transport.
//!
//! ## Owns
//! - The per-address count of failed credential checks inside one window
//! - The lockout decision and the seconds a locked-out peer is told to wait
//! - The bound on how many addresses the count tracks at once
//!
//! ## Does not own
//! - Resolving a presented secret (see `http_auth`)
//! - The 429 answer and its headers (see `http_gate`)
//!
//! ## Boundary
//!
//! Changes to how failed credential checks are counted or locked out should
//! normally require changes here. Changes to what a credential grants should
//! not require changes here.
//!
//! Keep this module focused on failed-attempt accounting.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Wrong credentials one address may present inside one window before it is
/// locked out for the rest of that window.
pub(crate) const MAX_FAILURES: u32 = 10;

/// Length of one counting window, which is also the longest lockout.
pub(crate) const WINDOW: Duration = Duration::from_secs(60);

/// Most addresses counted at once. A flood from many addresses cannot grow
/// the table past this; past it, a new address is not counted until an old
/// window ends.
const MAX_TRACKED: usize = 4096;

/// Failed credential checks of one address since its window began.
#[derive(Debug, Clone, Copy)]
struct Failures {
    count: u32,
    since: Instant,
}

/// Failed-attempt accounting shared by every connection of one listener.
#[derive(Debug, Default)]
pub(crate) struct AuthThrottle {
    peers: Mutex<HashMap<IpAddr, Failures>>,
    turn: Mutex<()>,
}

impl AuthThrottle {
    /// Held by one caller from [`Self::check`] until it has recorded the
    /// outcome, so no other check runs between the two.
    pub(crate) fn turn(&self) -> std::sync::MutexGuard<'_, ()> {
        self.turn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `Err(seconds)` while `ip` is locked out, naming how long it must wait.
    ///
    /// A locked-out address is refused before its secret is hashed or the
    /// store is read, so a flood of guesses costs the server one table look-up
    /// each. A valid secret from that address waits out the window too: a
    /// lockout that let a right guess through would not limit guessing.
    ///
    /// # Errors
    /// The whole seconds left in the window, at least one.
    pub(crate) fn check(&self, ip: IpAddr, now: Instant) -> Result<(), u64> {
        let peers = self.peers();
        match peers.get(&ip) {
            Some(f) if f.count >= MAX_FAILURES && now < f.since + WINDOW => {
                let left = (f.since + WINDOW).saturating_duration_since(now);
                Err(left.as_secs().max(1))
            }
            _ => Ok(()),
        }
    }

    /// Count one wrong credential from `ip`, opening a new window when the
    /// last one ended.
    pub(crate) fn record_failure(&self, ip: IpAddr, now: Instant) {
        let mut peers = self.peers();
        if peers.len() >= MAX_TRACKED && !peers.contains_key(&ip) {
            peers.retain(|_, f| now < f.since + WINDOW);
            if peers.len() >= MAX_TRACKED {
                return;
            }
        }
        let entry = peers.entry(ip).or_insert(Failures {
            count: 0,
            since: now,
        });
        if now >= entry.since + WINDOW {
            *entry = Failures {
                count: 0,
                since: now,
            };
        }
        entry.count = entry.count.saturating_add(1);
    }

    /// Forget the count of `ip` after it presented a valid credential.
    pub(crate) fn record_success(&self, ip: IpAddr) {
        self.peers().remove(&ip);
    }

    fn peers(&self) -> std::sync::MutexGuard<'_, HashMap<IpAddr, Failures>> {
        self.peers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
#[path = "http_auth_throttle_tests.rs"]
mod http_auth_throttle_tests;
