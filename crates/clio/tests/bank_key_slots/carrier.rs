// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for a peer that receives the denial of one bank
//! while the shared key stays alive: it can finish that erasure alone, and its
//! backups restore the other bank.
//!
//! ## Owns
//! - The delivery of a denial to a served deployment
//! - The scenarios of a bank that shared its key, and of both arrival orders
//!
//! ## Does not own
//! - The rules of one denial (`denial_carrier_tests` in `clio-sync`)
//! - The delivery client itself (`clio-sync`)
//!
//! ## Boundary
//!
//! Changes to what a denial does to the key of a bank should normally require
//! changes here.
//!
//! Keep this module focused on the peer that receives a denial.

use crate::site::{A, B, Backend, SUBJECT, on_postgres};
use crate::sync_wire_support::peer::ServedPeer;
use crate::sync_wire_support::{TOKEN, harness_salt, sync_cipher};
use clio::store::{LocalDevKms, SqliteStore, Store, SyncStore};
use clio_sync::client::SyncClientConfig;
use clio_sync::delivery::{DeliveryOutcome, DenialTarget, deliver_denial};
use serde_json::json;
use std::sync::Arc;

/// Deliver the denial of the subject in bank A to `peer`.
fn deny_a(peer: &ServedPeer, shared_slot_live: bool) -> DeliveryOutcome {
    let store = SqliteStore::open_in_memory(Arc::new(LocalDevKms::new())).expect("open a store");
    let store = Arc::new(store);
    let config = SyncClientConfig {
        device_id: "bank-key-slots-driver".to_owned(),
        store: Arc::clone(&store) as Arc<dyn Store>,
        sync: store as Arc<dyn SyncStore>,
        remote: Some(peer.remote().to_owned()),
        token: Some(TOKEN.to_owned()),
        cipher: sync_cipher(),
        allow_plaintext: false,
        max_envelope_skew_secs: clio_sync::ENVELOPE_SKEW_DEFAULT_SECS,
        trust_erasure_carriers: true,
        tls_ca: None,
    };
    let target = DenialTarget {
        request_ref: "request-1",
        peer_id: peer.device_id(),
        bank: A,
        subject_id: SUBJECT,
        covering: &[A],
        shared_slot_live,
        salt_fingerprint: &clio_compliance::tombstone_salt_fingerprint_of(&harness_salt()),
    };
    deliver_denial(&config, &target).expect("a delivery attempt")
}

fn assert_delivered(peer: &ServedPeer) {
    let outcome = deny_a(peer, true);
    let delivered = matches!(outcome, DeliveryOutcome::Delivered { .. });
    assert!(delivered, "{outcome:?}: {}", peer.logs());
}

/// The denied bank leaves the shared key, so the peer erases it alone. A second
/// delivery that says the shared key is gone changes nothing.
fn a_bank_on_the_shared_key_is_erased_alone(backend: Backend) {
    let site = backend.released_site("carrier-shared", &[A, B]);
    let peer = site.serve(&[A, B]);
    assert_delivered(&peer);
    assert!(!site.sealing_slots(A).contains(SUBJECT));
    assert!(site.sealing_slots(B).iter().eq([SUBJECT]));

    let changed = deny_a(&peer, false);
    let refused = matches!(changed, DeliveryOutcome::Refused { .. });
    assert!(refused, "{changed:?}: {}", peer.logs());

    let erased = site.erase_bound_to(A);
    assert_eq!(erased["erased_banks"], json!([A]), "{erased}");
    assert!(!site.reads(A) && site.reads(B));
    assert!(site.refuses(A) && !site.refuses(B));

    let target = backend.site("carrier-shared-target");
    site.back_up_into(&target);
    assert!(!target.reads(A) && target.reads(B));
}

/// The first record of bank B gives the same result before and after the denial
/// of bank A.
fn the_order_of_a_denial_and_a_first_write_does_not_matter(backend: Backend) {
    for write_first in [true, false] {
        let site = backend.site("carrier-order");
        site.write(A);
        let peer = site.serve(&[A, B]);
        if write_first {
            site.write(B);
        }
        assert_delivered(&peer);
        if !write_first {
            site.write(B);
        }
        let slots = site.slots();
        assert!(site.sealing_slots(B).iter().eq([&slots[B]]));
        assert_ne!(slots[B], SUBJECT);

        site.erase_bound_to(A);
        assert!(site.refuses(A) && !site.refuses(B), "first: {write_first}");
        let target = backend.site("carrier-order-target");
        site.back_up_into(&target);
        assert!(!target.reads(A) && target.reads(B), "first: {write_first}");
    }
}

#[test]
fn sqlite_a_bank_on_the_shared_key_is_erased_alone() {
    a_bank_on_the_shared_key_is_erased_alone(Backend::Sqlite);
}

#[test]
fn postgres_a_bank_on_the_shared_key_is_erased_alone() {
    on_postgres(a_bank_on_the_shared_key_is_erased_alone);
}

#[test]
fn sqlite_the_order_of_a_denial_and_a_first_write_does_not_matter() {
    the_order_of_a_denial_and_a_first_write_does_not_matter(Backend::Sqlite);
}

#[test]
fn postgres_the_order_of_a_denial_and_a_first_write_does_not_matter() {
    on_postgres(the_order_of_a_denial_and_a_first_write_does_not_matter);
}
