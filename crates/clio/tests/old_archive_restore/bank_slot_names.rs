// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for driving the real `clio backup` commands over
//! stores with a key slot whose name alone tells whose key it is, and over a
//! store that keeps a sync copy no erasure can place, on both backends.
//!
//! ## Owns
//! - The scenario of a slot of a bank and subject that no row names
//! - The scenario of a row with the tag of another key store
//! - The scenario of an upgraded store with a subject id shaped like such a slot
//! - The scenario of a sync copy with no recorded owner after the erasure of one
//!   bank
//! - The scenario of sync copies that name an item no store ever held
//! - The scenario of refused changes that arrived sealed and name no subject
//!
//! ## Does not own
//! - The store fixture (see `bank_slots`)
//! - The shared CLI fixtures (see `guard_fixtures`)
//!
//! ## Boundary
//!
//! Changes to what a restore reads from the name of a slot should normally
//! require changes here. Changes to a refusal's text should not.
//!
//! Keep this module focused on what an archive names in no row.

use crate::bank_slots::{A, B, SUBJECT, Site, assert_verify, deployment, on_postgres};
use crate::guard_fixtures::{assert_refused, run_restore, subject_hash};
use crate::support::{Archive, Readback, Scratch};
use clio::store::shared_slot_test_support::{RELEASED_SCHEMA, as_released, on_shared_slot};
use clio::store::{DekProvider, LocalDevKms};
use clio_compliance::record_denial;
use clio_sync::prelude::{
    ApplyEngine, ApplyOutcome, SyncCipher, SyncContent, SyncMutation, apply_mutation,
};
use clio_types::subject_bank_key_slot;
use serde_json::{Value, json};
use std::path::PathBuf;

/// One scenario: its directories, its journal, and a source store that holds a
/// control item of bank B.
struct Case<'a> {
    pg: Option<&'a str>,
    scratch: Scratch,
    backups: PathBuf,
    journal: PathBuf,
    source: Site,
}

impl<'a> Case<'a> {
    fn new(tag: &str, pg: Option<&'a str>) -> Self {
        let (scratch, backups, journal) = deployment(tag);
        let source = Site::new(&scratch, "source", pg);
        source.write(B, "control");
        Self {
            pg,
            scratch,
            backups,
            journal,
            source,
        }
    }

    fn archive(&self) -> Archive {
        self.source.archive(&self.backups, &self.journal)
    }

    fn deny(&self, subject: &str, bank: &str) {
        let banks = [bank.to_owned()];
        record_denial(&self.journal, &subject_hash(subject), Some(bank), &banks)
            .expect("record the denial");
    }

    /// Restore `archive` into a new store `name`: it reads the control item back,
    /// or it is refused for a denied subject and places nothing.
    fn assert_restore(&self, name: &str, archive: &Archive, allowed: bool) {
        let target = Site::new(&self.scratch, name, self.pg);
        let output = run_restore(
            &self.journal,
            &target.kms,
            &self.backups,
            target.target(),
            &[&archive.id],
        );
        let control = target.read(B, "control");
        if allowed {
            assert_eq!(output.code, Some(0), "{name}: {}", output.stderr);
            assert_eq!(control, Readback::Readable, "{name}");
        } else {
            assert_refused(&output, "denied subject");
            assert_eq!(control, Readback::Absent, "{name}");
        }
    }
}

/// A live slot made for a bank and subject that no row names follows the denials
/// of that bank and subject.
fn a_slot_without_a_row_follows_the_denial_of_its_bank(pg: Option<&str>) {
    let case = Case::new("slot-names-no-row", pg);
    case.source.make_slot(A, SUBJECT);
    let archive = case.archive();

    let verify = |refusal| {
        let (backups, journal) = (&case.backups, &case.journal);
        assert_verify(&case.source, backups, journal, &archive, refusal);
    };

    case.deny(SUBJECT, B);
    verify(None);
    case.assert_restore("allowed", &archive, true);
    case.deny(SUBJECT, A);
    verify(Some("usable key material for a currently denied subject"));
    case.assert_restore("refused", &archive, false);
}

#[test]
fn sqlite_slot_without_a_row_follows_the_denial_of_its_bank() {
    a_slot_without_a_row_follows_the_denial_of_its_bank(None);
}

#[test]
fn postgres_slot_without_a_row_follows_the_denial_of_its_bank() {
    on_postgres(a_slot_without_a_row_follows_the_denial_of_its_bank);
}

/// A database reached through two key stores keeps rows with the tag of the store
/// that made them. A backup with the other store restores while the slot of such a
/// row is absent, follows the denial of its bank while the slot is live, and
/// restores once it is destroyed.
fn a_row_with_the_tag_of_another_key_store_follows_the_denial_of_its_bank(pg: Option<&str>) {
    let mut case = Case::new("slot-names-other-store", pg);
    let other_keys = case.scratch.join("other.kms.json");
    let own_keys = std::mem::replace(&mut case.source.kms, other_keys);
    case.source.write(A, SUBJECT);
    let slot = case.source.make_slot(A, SUBJECT);
    case.source.kms = own_keys;
    case.assert_restore("absent", &case.archive(), true);

    LocalDevKms::open_persistent(&case.source.kms)
        .expect("open the key store")
        .ensure_dek(&slot)
        .expect("create the key");
    let live = case.archive();
    case.assert_restore("live", &live, true);
    case.source.erase(&case.journal, A, SUBJECT);
    case.assert_restore("refused", &live, false);
    case.assert_restore("destroyed", &case.archive(), true);
}

#[test]
fn sqlite_row_with_the_tag_of_another_key_store_follows_the_denial_of_its_bank() {
    a_row_with_the_tag_of_another_key_store_follows_the_denial_of_its_bank(None);
}

#[test]
fn postgres_row_with_the_tag_of_another_key_store_follows_the_denial_of_its_bank() {
    on_postgres(a_row_with_the_tag_of_another_key_store_follows_the_denial_of_its_bank);
}

/// Release 0.3.2 took a subject id shaped like the slot of a bank and subject,
/// and the upgrade adds the `subject_bank_keys` table next to it. A backup of
/// such a store restores before and after the erasure of that subject, and one
/// from before the erasure is refused after it.
fn an_upgraded_store_with_a_subject_id_shaped_like_a_slot_restores(pg: Option<&str>) {
    let case = Case::new("slot-names-upgraded", pg);
    let subject = subject_bank_key_slot("team", "eu", "alice");
    let source = &case.source;
    source.execute(&on_shared_slot(&[A], &subject));
    source.execute(&as_released(&subject));
    LocalDevKms::open_persistent(&source.kms)
        .expect("open the key store")
        .ensure_dek(&subject)
        .expect("create the key");
    source.execute(RELEASED_SCHEMA);
    source.write(B, "after-the-upgrade");

    let before = case.archive();
    case.assert_restore("before", &before, true);
    source.erase(&case.journal, A, &subject);
    let after = case.archive();
    case.assert_restore("after", &after, true);
    case.assert_restore("refused", &before, false);
}

#[test]
fn sqlite_upgraded_store_with_a_subject_id_shaped_like_a_slot_restores() {
    an_upgraded_store_with_a_subject_id_shaped_like_a_slot_restores(None);
}

#[test]
fn postgres_upgraded_store_with_a_subject_id_shaped_like_a_slot_restores() {
    on_postgres(an_upgraded_store_with_a_subject_id_shaped_like_a_slot_restores);
}

/// The erasure of one bank keeps a sync copy that records no owner, so a backup
/// taken after it is refused while another bank keeps the subject's key, and
/// restores once every key of the subject is destroyed.
fn an_unowned_copy_after_the_erasure_of_one_bank_blocks_a_new_backup(pg: Option<&str>) {
    let case = Case::new("slot-names-unowned", pg);
    let source = &case.source;
    for bank in [A, B] {
        source.write(bank, SUBJECT);
    }
    source.execute(&format!(
        "INSERT INTO sync_mutations (bank_id, seq, sync_mutation_id, entity_kind, entity_id, op,
           transaction_time, device_id, content_hash, content_sealed, encrypted, created_at)
         VALUES ('{A}', 900, 'unowned', 'item', 'elsewhere', 'upsert', 't0', 'peer', 'hash',
           '{{\"sealed\":true}}', 1, 't0')"
    ));

    source.erase(&case.journal, A, SUBJECT);
    case.assert_restore("one-bank", &case.archive(), false);
    source.erase(&case.journal, B, SUBJECT);
    case.assert_restore("every-bank", &case.archive(), true);
}

#[test]
fn sqlite_unowned_copy_after_the_erasure_of_one_bank_blocks_a_new_backup() {
    an_unowned_copy_after_the_erasure_of_one_bank_blocks_a_new_backup(None);
}

#[test]
fn postgres_unowned_copy_after_the_erasure_of_one_bank_blocks_a_new_backup() {
    on_postgres(an_unowned_copy_after_the_erasure_of_one_bank_blocks_a_new_backup);
}

/// One change of bank A by a peer.
fn change(id: &str, kind: &str, op: &str, content: Value) -> SyncMutation {
    SyncMutation {
        sync_mutation_id: id.into(),
        bank: A.into(),
        entity_kind: kind.into(),
        entity_id: format!("{id}-never-stored"),
        op: op.into(),
        transaction_time: "2026-09-17T10:00:00Z".into(),
        device_id: "peer".into(),
        content: SyncContent::Plain(content),
        content_hash: format!("hash-{id}"),
        admission_receipt: None,
    }
}

/// The stored form of `change` when it arrives sealed under a sync key.
fn sealed_envelope(change: &SyncMutation) -> String {
    let sealed = SyncMutation {
        content: SyncContent::Cipher(SyncCipher {
            alg: "xchacha20poly1305".into(),
            key_id: None,
            nonce_b64: "nonce".into(),
            ciphertext_b64: "sealed".into(),
        }),
        ..change.clone()
    };
    serde_json::to_string(&sealed).expect("serialize the change")
}

/// Bank A receives one change from a peer, as a sync server applies it.
fn receive(site: &Site, id: &str, kind: &str, op: &str, content: Value) -> ApplyOutcome {
    let change = change(id, kind, op, content);
    let envelope = serde_json::to_string(&change).expect("serialize the change");
    apply(site, &change, &envelope)
}

/// Apply an opened change that arrived as `envelope`.
fn apply(site: &Site, change: &SyncMutation, envelope: &str) -> ApplyOutcome {
    let store = site.open();
    let kms = LocalDevKms::open_persistent(&site.kms).expect("open the key store");
    let engine = ApplyEngine {
        store: store.as_ref(),
        sync: store.as_ref(),
        device_id: "server".into(),
        kms: Some(&kms),
        clock: &|| 1_789_639_200,
        max_envelope_skew_secs: 0,
    };
    apply_mutation(&engine, change, envelope).expect("apply the change")
}

/// An item written and closed between two pushes reaches a peer as its close
/// alone, which names the item and no subject. Such a copy holds no content, so
/// after the erasure of one bank a new backup restores with it, applied or
/// refused. A refused link that the erasure found is blanked, and one that comes
/// after it blocks the next backup.
fn the_close_of_an_item_never_stored_leaves_a_new_backup_restorable(pg: Option<&str>) {
    let case = Case::new("slot-names-closes", pg);
    let source = &case.source;
    for bank in [A, B] {
        source.write(bank, SUBJECT);
    }
    let link = |id: &str| {
        let content = json!({
            "id": id, "bank_id": A, "source_id": "end-1", "target_id": "end-2",
            "assoc_kind": "explicit", "relationship": "text", "weight": 1.0,
            "last_updated_at": "2026-09-17T10:00:00Z",
        });
        let outcome = receive(source, id, "assoc_edge", "upsert", content);
        assert!(matches!(outcome, ApplyOutcome::DeadLettered { .. }));
    };
    for op in ["discard", "invalidate"] {
        let outcome = receive(source, op, "item", op, json!({}));
        assert_eq!(outcome, ApplyOutcome::Applied, "{op}");
    }
    let refused = receive(source, "archive", "item", "archive", json!({}));
    assert!(matches!(refused, ApplyOutcome::DeadLettered { .. }));
    link("before");

    source.erase(&case.journal, A, SUBJECT);
    let assert_backup = |name, refusal: Option<&str>| {
        let archive = case.archive();
        assert_verify(source, &case.backups, &case.journal, &archive, refusal);
        case.assert_restore(name, &archive, refusal.is_none());
    };
    assert_backup("closes", None);
    link("after");
    let denied = "usable key material for a currently denied subject";
    assert_backup("link", Some(denied));
}

#[test]
fn sqlite_close_of_an_item_never_stored_leaves_a_new_backup_restorable() {
    the_close_of_an_item_never_stored_leaves_a_new_backup_restorable(None);
}

#[test]
fn postgres_close_of_an_item_never_stored_leaves_a_new_backup_restorable() {
    on_postgres(the_close_of_an_item_never_stored_leaves_a_new_backup_restorable);
}

/// A refused change of an item never stored that arrived sealed and holds nothing
/// leaves a new backup restorable, received before the erasure of one bank or after
/// it.
fn a_sealed_change_without_content_leaves_a_new_backup_restorable(pg: Option<&str>) {
    let case = Case::new("slot-names-sealed", pg);
    let source = &case.source;
    for bank in [A, B] {
        source.write(bank, SUBJECT);
    }
    let refuse = |when: &str| {
        for op in ["discard", "invalidate", "archive"] {
            let mut change = change(&format!("{when}-{op}"), "item", op, json!({}));
            // A change without a stamp is refused.
            change.transaction_time.clear();
            let outcome = apply(source, &change, &sealed_envelope(&change));
            assert!(matches!(outcome, ApplyOutcome::DeadLettered { .. }), "{op}");
        }
    };

    refuse("before");
    source.erase(&case.journal, A, SUBJECT);
    refuse("after");

    let archive = case.archive();
    assert_verify(source, &case.backups, &case.journal, &archive, None);
    case.assert_restore("sealed", &archive, true);
}

#[test]
fn sqlite_sealed_change_without_content_leaves_a_new_backup_restorable() {
    a_sealed_change_without_content_leaves_a_new_backup_restorable(None);
}

#[test]
fn postgres_sealed_change_without_content_leaves_a_new_backup_restorable() {
    on_postgres(a_sealed_change_without_content_leaves_a_new_backup_restorable);
}

/// Sealed dead letters already in the store after the erasure of one bank, with an
/// owner that has no subject: the close of an item leaves a new backup restorable,
/// and a write of one blocks it.
fn a_stored_sealed_close_leaves_a_new_backup_restorable(pg: Option<&str>) {
    let case = Case::new("slot-names-stored", pg);
    let source = &case.source;
    for bank in [A, B] {
        source.write(bank, SUBJECT);
    }
    source.erase(&case.journal, A, SUBJECT);
    let store = |op: &str| {
        let envelope = sealed_envelope(&change(op, "item", op, json!({})));
        source.execute(&format!(
            "INSERT INTO sync_dead_letter (sync_mutation_id, bank_id, reason_code, detail,
               envelope_json, status, first_seen, copy_owner)
             VALUES ('{op}', '{A}', 'malformed', 'refused', '{envelope}', 'open', 't0',
               '{{\"subjects\":[],\"items\":[\"{op}-never-stored\"]}}')"
        ));
    };

    store("discard");
    store("invalidate");
    case.assert_restore("closes", &case.archive(), true);
    store("upsert");
    case.assert_restore("write", &case.archive(), false);
}

#[test]
fn sqlite_stored_sealed_close_leaves_a_new_backup_restorable() {
    a_stored_sealed_close_leaves_a_new_backup_restorable(None);
}

#[test]
fn postgres_stored_sealed_close_leaves_a_new_backup_restorable() {
    on_postgres(a_stored_sealed_close_leaves_a_new_backup_restorable);
}
