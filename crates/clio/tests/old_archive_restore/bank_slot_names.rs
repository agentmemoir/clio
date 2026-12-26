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
use clio_types::subject_bank_key_slot;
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
