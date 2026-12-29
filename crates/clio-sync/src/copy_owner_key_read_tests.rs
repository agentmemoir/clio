// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for what the pass before an erasure does with a
//! journal row it cannot open: a key store that cannot be read stops it, and a row
//! this node can never open does not.
//!
//! ## Owns
//! - A key store read error while the pass looks for an owner and for a text name,
//!   on both backends
//! - A damaged row and a row of another key store
//!
//! ## Does not own
//! - What an erasure leaves of a copy it finds (`copy_owner_erase_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::copy_owner_erase_tests::{on_postgres, readable};
use super::copy_owner_tests::earlier_row;
use super::record_owners_before_erasure;
use crate::apply_fixtures::fixture;
use crate::copy_owner_fixtures::Subject;
use crate::copy_text_name::copy_text_name_tests::{owned_copies, text_name};
use crate::protocol::ENTITY_KIND_ASSOC;
use clio_store::{
    CiphertextEnvelope, ComplianceStore, CopyTable, DekProvider, LocalDevKms, Store, SyncStore,
};
use clio_types::{AmError, ErrorCode};
use zeroize::Zeroizing;

/// The key store `0` while no journal content can be opened with it.
struct UnreadableKeys<'a>(&'a dyn DekProvider);

impl DekProvider for UnreadableKeys<'_> {
    fn decrypt(
        &self,
        field: &str,
        row_id: &str,
        envelope: &CiphertextEnvelope,
    ) -> Result<Vec<u8>, AmError> {
        if field == "journal.content" {
            return Err(AmError::new(ErrorCode::Internal, "key store read failed"));
        }
        self.0.decrypt(field, row_id, envelope)
    }
    fn ensure_dek(&self, subject_id: &str) -> Result<String, AmError> {
        self.0.ensure_dek(subject_id)
    }
    fn dek_destroyed(&self, subject_id: &str) -> Result<bool, AmError> {
        self.0.dek_destroyed(subject_id)
    }
    fn dek_held(&self, subject_id: &str) -> Result<bool, AmError> {
        self.0.dek_held(subject_id)
    }
    fn blind_index_key(&self) -> Result<Zeroizing<[u8; 32]>, AmError> {
        self.0.blind_index_key()
    }
    fn ensure_blind_index_key(&self) -> Result<Zeroizing<[u8; 32]>, AmError> {
        self.0.ensure_blind_index_key()
    }
    fn bank_slot_tag(&self) -> Result<Option<String>, AmError> {
        self.0.bank_slot_tag()
    }
    fn ensure_bank_slot_tag(&self) -> Result<String, AmError> {
        self.0.ensure_bank_slot_tag()
    }
    fn encrypt(
        &self,
        field: &str,
        row_id: &str,
        subject_id: &str,
        plaintext: &[u8],
    ) -> Result<CiphertextEnvelope, AmError> {
        self.0.encrypt(field, row_id, subject_id, plaintext)
    }
    fn destroy_dek(&self, subject_id: &str) -> Result<(), AmError> {
        self.0.destroy_dek(subject_id)
    }
    fn diagnose_masked(&self, subject_id: &str) -> String {
        self.0.diagnose_masked(subject_id)
    }
}

/// The erasure of `subject` does not start while its journal row cannot be read, and
/// takes the row once it can.
fn a_key_read_error_stops_the_pass(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
    subject: &Subject,
) {
    let holds_text = || {
        let rows = readable(store, kms, CopyTable::Journal, &subject.bank);
        assert_eq!(rows.len(), 1);
        rows[0].contains(&subject.marker)
    };
    assert!(holds_text());
    let no_sync_keys = || Ok(Vec::new());
    let unreadable = UnreadableKeys(kms);
    let err = record_owners_before_erasure(store, &unreadable, &subject.id, no_sync_keys)
        .expect_err("the key store cannot be read");
    assert_eq!(err.code, ErrorCode::Internal);

    record_owners_before_erasure(store, kms, &subject.id, no_sync_keys).expect("owners");
    subject.erase(store);
    assert!(!holds_text());
}

/// A link this node never applied, stored before a row recorded its owner. Only its
/// payload names the items of the subject.
fn a_link_without_an_owner(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let subject = Subject::seed(store);
    let row = earlier_row(store, kms, &subject, ENTITY_KIND_ASSOC, false);
    store.journal_append(&row).expect("journal");
    a_key_read_error_stops_the_pass(store, kms, &subject);
}

/// A belief copy that records the keyed owner alone. Only its payload holds the text
/// name the erasure is asked for.
fn a_belief_with_the_keyed_owner(
    store: &(impl Store + SyncStore + ComplianceStore),
    kms: &dyn DekProvider,
) {
    let subject = text_name(store);
    owned_copies(store, kms, &subject, false);
    a_key_read_error_stops_the_pass(store, kms, &subject);
}

#[test]
fn a_key_read_error_stops_the_pass_at_a_link_without_an_owner() {
    let (store, kms) = fixture();
    a_link_without_an_owner(store.as_ref(), kms.as_ref());
}

#[test]
fn postgres_a_key_read_error_stops_the_pass_at_a_link_without_an_owner() {
    on_postgres(|store, kms| a_link_without_an_owner(store, kms));
}

#[test]
fn a_key_read_error_stops_the_pass_at_a_belief_with_the_keyed_owner() {
    let (store, kms) = fixture();
    a_belief_with_the_keyed_owner(store.as_ref(), kms.as_ref());
}

#[test]
fn postgres_a_key_read_error_stops_the_pass_at_a_belief_with_the_keyed_owner() {
    on_postgres(|store, kms| a_belief_with_the_keyed_owner(store, kms));
}

/// A row that no retry can open must not block every later erasure.
#[test]
fn a_row_this_node_can_never_open_does_not_stop_the_pass() {
    let (store, kms) = fixture();
    let (store, kms) = (store.as_ref(), kms.as_ref());
    let subject = Subject::seed(store);
    let row = earlier_row(store, kms, &subject, ENTITY_KIND_ASSOC, false);
    store.journal_append(&row).expect("journal");
    let other_keys = LocalDevKms::new();
    record_owners_before_erasure(store, &other_keys, &subject.id, || Ok(Vec::new()))
        .expect("a row of another key store");

    let damaged = Subject::seed(store);
    let mut row = earlier_row(store, kms, &damaged, ENTITY_KIND_ASSOC, false);
    row.content_sealed = Some("not an envelope".into());
    store.journal_append(&row).expect("journal");
    record_owners_before_erasure(store, kms, &damaged.id, || Ok(Vec::new())).expect("damaged row");
}
