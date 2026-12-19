// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module proves the failed-attempt accounting at its own layer: the
//! lockout after `MAX_FAILURES`, its end with the window, the reset a valid
//! credential makes, and the bound on tracked addresses.
//!
//! ## Owns
//! - The lockout truth table of `AuthThrottle`, driven with explicit instants
//!
//! ## Does not own
//! - The 429 answer on the wire (see `http_gate_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{AuthThrottle, MAX_FAILURES, MAX_TRACKED, WINDOW};
use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

const PEER: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10));
const OTHER: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 11));

#[test]
fn the_failure_past_the_limit_locks_the_address_out() {
    let throttle = AuthThrottle::default();
    let now = Instant::now();
    for _ in 0..MAX_FAILURES - 1 {
        throttle.record_failure(PEER, now);
    }
    assert!(throttle.check(PEER, now).is_ok(), "below the limit");
    throttle.record_failure(PEER, now);
    let wait = throttle.check(PEER, now).expect_err("at the limit");
    assert_eq!(wait, WINDOW.as_secs(), "the whole window is left");
    assert!(throttle.check(OTHER, now).is_ok(), "only that address");
}

#[test]
fn a_lockout_ends_with_its_window() {
    let throttle = AuthThrottle::default();
    let now = Instant::now();
    for _ in 0..MAX_FAILURES {
        throttle.record_failure(PEER, now);
    }
    let later = now + WINDOW.saturating_sub(Duration::from_millis(1500));
    assert_eq!(
        throttle.check(PEER, later),
        Err(1),
        "seconds left, floored at one"
    );
    assert!(
        throttle.check(PEER, now + WINDOW).is_ok(),
        "the window ended"
    );
    throttle.record_failure(PEER, now + WINDOW);
    assert!(
        throttle.check(PEER, now + WINDOW).is_ok(),
        "a failure after the window starts a new count"
    );
}

#[test]
fn a_valid_credential_resets_the_count() {
    let throttle = AuthThrottle::default();
    let now = Instant::now();
    for _ in 0..MAX_FAILURES - 1 {
        throttle.record_failure(PEER, now);
    }
    throttle.record_success(PEER);
    throttle.record_failure(PEER, now);
    assert!(throttle.check(PEER, now).is_ok(), "the count restarted");
}

#[test]
fn the_table_never_tracks_more_than_its_bound() {
    let throttle = AuthThrottle::default();
    let now = Instant::now();
    for n in 0..=u32::try_from(MAX_TRACKED).expect("a small bound") {
        throttle.record_failure(IpAddr::V4(Ipv4Addr::from(n)), now);
    }
    assert_eq!(throttle.peers().len(), MAX_TRACKED, "the bound holds");
    let later = now + WINDOW;
    throttle.record_failure(PEER, later);
    assert_eq!(
        throttle.peers().len(),
        1,
        "ended windows are dropped to make room"
    );
}
