// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests the bounded connection pool: slot acquisition up to the
//! cap, immediate refusal above it, the cap per counted address, a pool of one behaving as a semaphore, and
//! release through the `Drop` guard on the exit paths exercised here: a
//! dropped guard, an early return of an error, and an unwinding panic in the
//! holder's scope.
//!
//! ## Owns
//! - Unit coverage for `conn_pool`
//!
//! ## Does not own
//! - The accept loop behavior that uses the pool (`server_conn_tests`)
//!
//! ## Boundary
//!
//! Tests here break when slot accounting changes; they never change it.
//!
//! Keep this module focused on connection-pool tests.

use super::{ConnectionPool, MAX_CONNECTIONS, MAX_CONNECTIONS_PER_PEER, PoolFull, charged_address};
use std::net::IpAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[test]
fn pool_refuses_above_the_cap_and_releases_on_drop() {
    let pool = ConnectionPool::new(MAX_CONNECTIONS, MAX_CONNECTIONS_PER_PEER);
    let mut slots = Vec::new();
    for _ in 0..MAX_CONNECTIONS {
        slots.push(pool.try_acquire_for(None).expect("slot under the cap"));
    }
    assert!(
        pool.try_acquire_for(None).is_err(),
        "a full pool must refuse immediately, never block"
    );
    // Release by dropping every guard: the freed slots are acquirable again.
    slots.clear();
    for _ in 0..MAX_CONNECTIONS {
        slots.push(
            pool.try_acquire_for(None)
                .expect("dropped guards release slots"),
        );
    }
    assert!(pool.try_acquire_for(None).is_err());
}

#[test]
fn pool_slot_is_released_when_the_holder_returns_an_error() {
    // A pool of one, so the single post-error probe fails if the error path
    // leaked its slot; with a pool of eight it would pass either way.
    let pool = ConnectionPool::new(1, 1);
    let serve = || -> Result<(), ()> {
        let _slot = pool.try_acquire_for(None).expect("slot");
        Err(()) // any exit path still unwinds the guard
    };
    assert!(serve().is_err(), "the holder returns an error");
    assert!(
        pool.try_acquire_for(None).is_ok(),
        "an error return must release the slot via Drop"
    );
}

/// A panic in the holder's scope unwinds through the `Drop` guard, so the slot
/// is released instead of leaking a permanent connection-cap hole. The panic
/// is contained by `catch_unwind` (it prints a backtrace to stderr, which is
/// expected) so the test binary survives and the assertion below still runs.
#[test]
fn pool_slot_is_released_when_the_holder_panics() {
    let pool = ConnectionPool::new(1, 1);
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let _slot = pool.try_acquire_for(None).expect("slot");
        panic!("boom");
    }));
    assert!(outcome.is_err(), "the holder's scope must unwind");
    assert!(
        pool.try_acquire_for(None).is_ok(),
        "an unwinding panic must release the slot via Drop"
    );
}

#[test]
fn a_pool_of_one_behaves_as_a_semaphore() {
    let pool = ConnectionPool::new(1, 1);
    let first = pool.try_acquire_for(None).expect("first slot");
    assert!(pool.try_acquire_for(None).is_err());
    drop(first);
    assert!(pool.try_acquire_for(None).is_ok());
}

fn addr(text: &str) -> IpAddr {
    text.parse().expect("an address")
}

/// A refusal by the address cap takes no slot, so repeated
/// refusals cannot drain the pool for everyone else.
#[test]
fn a_refused_address_keeps_no_global_slot() {
    let pool = ConnectionPool::new(MAX_CONNECTIONS, MAX_CONNECTIONS_PER_PEER);
    let held: Vec<_> = (0..MAX_CONNECTIONS_PER_PEER)
        .map(|_| {
            pool.try_acquire_for(Some(addr("192.0.2.10")))
                .expect("slot")
        })
        .collect();
    for _ in 0..MAX_CONNECTIONS * 4 {
        assert_eq!(
            pool.try_acquire_for(Some(addr("192.0.2.10"))).err(),
            Some(PoolFull::Peer(MAX_CONNECTIONS_PER_PEER))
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
        Some(PoolFull::Total(MAX_CONNECTIONS)),
        "the global cap still holds"
    );
    drop((held, rest));
    assert!(
        pool.inner.held().per_peer.is_empty(),
        "no count outlives its slots"
    );
}

/// An address many clients share is not counted per address: it can use every
/// slot, and both spellings of one address are one address.
#[test]
fn an_uncounted_address_is_held_only_by_the_global_cap() {
    let pool = ConnectionPool::new(MAX_CONNECTIONS, MAX_CONNECTIONS_PER_PEER);
    let held: Vec<_> = (0..MAX_CONNECTIONS)
        .map(|_| pool.try_acquire_for(None).expect("a slot below the cap"))
        .collect();
    assert_eq!(
        pool.try_acquire_for(None).err(),
        Some(PoolFull::Total(MAX_CONNECTIONS))
    );
    drop(held);
    assert!(pool.inner.held().per_peer.is_empty());
}

/// An IPv6 host can take a new address in its /64 for every connection, so the
/// addresses of one /64 share one count; another /64 and an IPv4 address keep
/// their own, and a mapped IPv4 address is that IPv4 address.
#[test]
fn the_addresses_of_one_ipv6_prefix_share_one_count() {
    let pool = ConnectionPool::new(MAX_CONNECTIONS, MAX_CONNECTIONS_PER_PEER);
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
        Some(PoolFull::Peer(MAX_CONNECTIONS_PER_PEER)),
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
