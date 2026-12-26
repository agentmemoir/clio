// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the test that a salt sidecar is never visible
//! before it holds its whole salt.
//!
//! ## Owns
//! - The read of the sidecar while another thread provisions it
//!
//! ## Does not own
//! - The salt sources, the owner-only rule and the lost race (`salt_tests.rs`)
//! - The refusal for a swapped sidecar (`salt_swap_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when the sidecar's name appears before its content.
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the publication of the sidecar.

use super::{create_salt, read_salt};
use crate::salt_test_support::{Scratch, sidecar};

/// The interleaving is up to the scheduler, so the race is run many times, each
/// time on a sidecar that does not exist yet.
const ROUNDS: usize = 200;

#[test]
fn a_reader_never_sees_a_sidecar_without_its_whole_salt() {
    let scratch = Scratch::new();
    for round in 0..ROUNDS {
        let path = sidecar(&scratch.root.join(format!("journal-{round}.json")));
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| create_salt(&path).expect("provision the salt"));
            let seen = loop {
                let finished = writer.is_finished();
                if let Some(salt) = read_salt(&path).expect("a visible sidecar is complete") {
                    break salt;
                }
                assert!(!finished, "the writer finished and left no sidecar");
            };
            assert_eq!(seen, writer.join().expect("the writer does not panic"));
        });
    }
}
