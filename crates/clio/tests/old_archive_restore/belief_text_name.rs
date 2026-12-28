// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for restoring an archive whose only trace of a
//! belief is a sync copy, after the text name of that belief was erased, on both
//! backends.
//!
//! ## Owns
//! - The scenario of a journal row and of a dead letter that a client sealed
//!
//! ## Does not own
//! - The store and deployment helpers (see `bank_slots`)
//! - The shared CLI fixtures (see `guard_fixtures`)
//!
//! ## Boundary
//!
//! Changes to what a sync copy records about the text name of a belief should
//! normally require changes here. Changes to a refusal's text should not.
//!
//! Keep this module focused on the text name of a belief.

use crate::bank_slots::{A, B, Site, deployment, on_postgres};
use crate::guard_fixtures::{assert_refused, run_restore};
use clio::store::{CopyOwner, CopyTable, DeadLetterStatus, SyncDeadLetterRow, SyncJournalRow};

const TEXT_NAME: &str = "belief:the user likes tea";
const SEALED: &str = "sealed by a client";

/// Store a copy of a belief change that only the client can open.
fn store_copy(source: &Site, table: CopyTable) {
    let copy_owner = Some(CopyOwner {
        subjects: vec!["belief:b-1".into()],
        items: Vec::new(),
        text_name: Some(TEXT_NAME.into()),
        partial: false,
    });
    let (sync_mutation_id, bank_id) = ("change-1".to_owned(), A.to_owned());
    let store = source.open();
    match table {
        CopyTable::Journal => {
            let row = SyncJournalRow {
                seq: 0,
                sync_mutation_id,
                bank_id,
                entity_kind: "belief".into(),
                entity_id: "b-1".into(),
                op: "upsert".into(),
                transaction_time: "t0".into(),
                device_id: "dev-1".into(),
                content_hash: "hash".into(),
                content_sealed: Some(SEALED.into()),
                client_encrypted: true,
                admission_receipt: None,
                created_at: "t0".into(),
                copy_owner,
            };
            store.journal_append(&row).expect("journal row");
        }
        CopyTable::DeadLetter => {
            let row = SyncDeadLetterRow {
                sync_mutation_id,
                bank_id,
                reason_code: "malformed".into(),
                detail: "refused".into(),
                envelope_json: SEALED.into(),
                status: DeadLetterStatus::Open,
                first_seen: "t0".into(),
                last_error: None,
                updated_at: None,
                copy_owner,
            };
            store.dead_letter_open(&row).expect("dead letter");
        }
    }
}

/// The archive restores after the erasure of another name, and after an erasure in
/// another bank. It is refused after the erasure of the name its copy holds.
fn an_archived_copy_follows_the_erasure_of_its_text_name(pg: Option<&str>) {
    for (tag, table) in [
        ("text-name-journal", CopyTable::Journal),
        ("text-name-letter", CopyTable::DeadLetter),
    ] {
        let (scratch, backups, journal) = deployment(tag);
        let source = Site::new(&scratch, "source", pg);
        source.write(B, "control");
        store_copy(&source, table);
        let archive = source.archive(&backups, &journal);
        let restore = |name: &str| {
            let target = Site::new(&scratch, name, pg);
            let (kms, url) = (&target.kms, target.target());
            run_restore(&journal, kms, &backups, url, &[&archive.id])
        };

        for (bank, name) in [(A, "belief:another"), (B, TEXT_NAME)] {
            source.write(bank, name);
            source.erase(&journal, bank, name);
        }
        let output = restore("allowed");
        assert_eq!(output.code, Some(0), "{tag}: {}", output.stderr);

        source.write(A, TEXT_NAME);
        source.erase(&journal, A, TEXT_NAME);
        assert_refused(&restore("refused"), "denied subject");
    }
}

#[test]
fn sqlite_archived_copy_follows_the_erasure_of_its_text_name() {
    an_archived_copy_follows_the_erasure_of_its_text_name(None);
}

#[test]
fn postgres_archived_copy_follows_the_erasure_of_its_text_name() {
    on_postgres(an_archived_copy_follows_the_erasure_of_its_text_name);
}
