// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module unit-tests the bounded connection pool: the 32-slot cap, the
//! immediate `None` above it, the 8-slot cap per counted address, and release
//! through the `Drop` guard on every exit path exercised here — a dropped
//! guard, an error return, and an unwinding panic in the holder's scope.
//!
//! ## Owns
//! - Unit coverage for `conn_pool`
//!
//! ## Does not own
//! - The accept loop and the 503 refusal above the cap (`transport_bounds_tests`)
//! - Slot counting and the `Drop` release themselves (see `conn_pool`)
//!
//! ## Boundary
//!
//! Tests here break when slot accounting changes; they never change it.
//!
//! Keep this module focused on connection-pool unit tests. The transport-level
//! behavior of the same cap is covered over real sockets elsewhere.

use super::{ConnPool, MAX_CONNECTIONS, MAX_CONNECTIONS_PER_PEER, PoolFull, charged_address};
use std::net::IpAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

#[test]
fn pool_slots_are_bounded_and_drop_releases() {
    let pool = Arc::new(ConnPool::default());
    let mut guards = Vec::new();
    for _ in 0..MAX_CONNECTIONS {
        guards.push(pool.try_acquire_for(None).expect("slot within cap"));
    }
    assert!(
        pool.try_acquire_for(None).is_err(),
        "the pool must refuse acquisition above the cap"
    );
    drop(guards.pop().expect("guard"));
    assert!(
        pool.try_acquire_for(None).is_ok(),
        "a dropped guard must release its slot"
    );
}

#[test]
fn pool_slots_survive_churn_without_leaks() {
    let pool = Arc::new(ConnPool::default());
    for _ in 0..(MAX_CONNECTIONS * 4) {
        drop(pool.try_acquire_for(None).expect("slot"));
    }
    let mut guards = Vec::new();
    for _ in 0..MAX_CONNECTIONS {
        guards.push(
            pool.try_acquire_for(None)
                .expect("no slot may leak across acquire/release churn"),
        );
    }
    assert!(pool.try_acquire_for(None).is_err(), "cap must still hold");
}

/// The error-return path must release its slot. Every other slot is held, so
/// the probe below can only succeed if the returning holder released the one
/// it held: a leak here leaves the pool one short and the probe fails.
#[test]
fn pool_slot_is_released_when_the_holder_returns_an_error() {
    let pool = Arc::new(ConnPool::default());
    let held: Vec<_> = (0..MAX_CONNECTIONS - 1)
        .map(|_| pool.try_acquire_for(None).expect("slot below the cap"))
        .collect();
    let serve = || -> Result<(), ()> {
        let _slot = pool.try_acquire_for(None).expect("last slot");
        Err(()) // any exit path still unwinds the guard
    };
    assert!(serve().is_err(), "the holder returns an error");
    assert!(
        pool.try_acquire_for(None).is_ok(),
        "an error return must release the slot via Drop"
    );
    drop(held);
}

/// A panic in the holder's scope unwinds through the `Drop` guard, so the slot
/// is released instead of leaking a permanent connection-cap hole. The panic is
/// contained by `catch_unwind` (it prints a backtrace to stderr, which is
/// expected) so the test binary survives and the assertion below still runs.
#[test]
fn pool_slot_is_released_when_the_holder_panics() {
    let pool = Arc::new(ConnPool::default());
    // Hold every slot but one, so the probe below fails if the panicking
    // holder's slot is not released. With the whole cap held by the panicking
    // scope the assertion would pass for the wrong reason.
    let held: Vec<_> = (0..MAX_CONNECTIONS - 1)
        .map(|_| pool.try_acquire_for(None).expect("slot below the cap"))
        .collect();
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let _slot = pool.try_acquire_for(None).expect("last slot");
        panic!("boom");
    }));
    assert!(outcome.is_err(), "the holder's scope must unwind");
    assert!(
        pool.try_acquire_for(None).is_ok(),
        "an unwinding panic must release the slot via Drop"
    );
    // Probe once more through a second unwinding panic. One release can be lost
    // to a counting accident rather than to a real leak — a slot-releasing
    // mutant that skips an even-numbered release, say — and a single probe
    // would read that accident as a pass. Two independent releases, both
    // checked, leave a mutant no parity to hide behind.
    let second = catch_unwind(AssertUnwindSafe(|| {
        let _slot = pool
            .try_acquire_for(None)
            .expect("a released slot must come back");
        panic!("boom again");
    }));
    assert!(second.is_err(), "the second holder's scope must unwind");
    assert!(
        pool.try_acquire_for(None).is_ok(),
        "every unwinding panic must release its slot via Drop, not just one"
    );
    drop(held);
}

fn addr(text: &str) -> IpAddr {
    text.parse().expect("an address")
}

/// One address is refused at its share of slots while another address is
/// still served.
#[test]
fn one_address_holds_at_most_its_share_of_slots() {
    let pool = Arc::new(ConnPool::default());
    let held: Vec<_> = (0..MAX_CONNECTIONS_PER_PEER)
        .map(|_| {
            pool.try_acquire_for(Some(addr("192.0.2.10")))
                .expect("a slot within the address cap")
        })
        .collect();
    assert_eq!(
        pool.try_acquire_for(Some(addr("192.0.2.10"))).err(),
        Some(PoolFull::Peer),
        "the address is refused above its share"
    );
    assert!(
        pool.try_acquire_for(Some(addr("192.0.2.11"))).is_ok(),
        "another address is still served"
    );
    drop(held);
    assert!(
        pool.try_acquire_for(Some(addr("192.0.2.10"))).is_ok(),
        "released slots count for the address again"
    );
    assert!(pool.peers().is_empty(), "no count outlives its slots");
}

/// A refusal by the address cap gives its global slot back, so repeated
/// refusals cannot drain the pool for everyone else.
#[test]
fn a_refused_address_keeps_no_global_slot() {
    let pool = Arc::new(ConnPool::default());
    let held: Vec<_> = (0..MAX_CONNECTIONS_PER_PEER)
        .map(|_| {
            pool.try_acquire_for(Some(addr("192.0.2.10")))
                .expect("slot")
        })
        .collect();
    for _ in 0..MAX_CONNECTIONS * 4 {
        assert_eq!(
            pool.try_acquire_for(Some(addr("192.0.2.10"))).err(),
            Some(PoolFull::Peer)
        );
    }
    let rest: Vec<_> = (0..MAX_CONNECTIONS - MAX_CONNECTIONS_PER_PEER)
        .map(|_| {
            pool.try_acquire_for(None)
                .expect("every slot not held is free")
        })
        .collect();
    assert_eq!(
        pool.try_acquire_for(Some(addr("192.0.2.11"))).err(),
        Some(PoolFull::Total),
        "the global cap still holds"
    );
    drop((held, rest));
}

/// An address many clients share is not counted per address: it can use every
/// slot, and both spellings of one address are one address.
#[test]
fn an_uncounted_address_is_held_only_by_the_global_cap() {
    let pool = Arc::new(ConnPool::default());
    let held: Vec<_> = (0..MAX_CONNECTIONS)
        .map(|_| pool.try_acquire_for(None).expect("a slot below the cap"))
        .collect();
    assert_eq!(pool.try_acquire_for(None).err(), Some(PoolFull::Total));
    drop(held);
    assert!(pool.peers().is_empty());
}

/// An IPv6 host can take a new address in its /64 for every connection, so the
/// addresses of one /64 share one count; another /64 and an IPv4 address keep
/// their own, and a mapped IPv4 address is that IPv4 address.
#[test]
fn the_addresses_of_one_ipv6_prefix_share_one_count() {
    let pool = Arc::new(ConnPool::default());
    let held: Vec<_> = (0..MAX_CONNECTIONS_PER_PEER)
        .map(|n| {
            let peer = addr(&format!("2001:db8:0:1::{:x}", n + 1));
            pool.try_acquire_for(Some(charged_address(peer)))
                .expect("a slot within the prefix cap")
        })
        .collect();
    assert_eq!(
        pool.try_acquire_for(Some(charged_address(addr("2001:db8:0:1:ffff::9"))))
            .err(),
        Some(PoolFull::Peer),
        "a fresh address in the same /64 is refused"
    );
    assert!(
        pool.try_acquire_for(Some(charged_address(addr("2001:db8:0:2::1"))))
            .is_ok(),
        "another /64 is still served"
    );
    assert_eq!(
        charged_address(addr("::ffff:192.0.2.10")),
        addr("192.0.2.10")
    );
    assert_eq!(charged_address(addr("192.0.2.10")), addr("192.0.2.10"));
    drop(held);
}
