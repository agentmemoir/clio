// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Test-only units owned by `journal_row.rs`: the journal content identity
//! built by `journal_row` and opened by `open_journal_bytes`. The whole path
//! runs, so a row identity that falls back to the entity id fails here. Never
//! compiled into production builds.

use crate::apply_fixtures::{fixture, upsert};
use crate::journal_row::{journal_row, open_journal_bytes};
use crate::protocol::SyncContent;
use clio_store::{Store, journal_seal_slot};
use clio_types::ErrorCode;

/// Open one sealed row and parse its content, as the pull route does.
fn open_journal_content(
    row: &clio_store::SyncJournalRow,
    sealed: &str,
    kms: &dyn clio_store::DekProvider,
) -> Result<serde_json::Value, clio_types::AmError> {
    open_journal_bytes(row, sealed, kms)
        .map(|bytes| serde_json::from_slice(&bytes).expect("journal content is JSON"))
}

const STAMP: &str = "2026-01-01T00:00:00Z";

#[test]
fn journal_content_is_bound_to_one_mutation() {
    let (store, kms) = fixture();
    let engine =
        crate::apply::apply_freshness::test_engine(&*store, &*store, "node-1", Some(&*kms), STAMP);
    // Two mutations of one entity: only the mutation id tells them apart.
    let first = upsert("mutation-a", "bank-1", STAMP, "dev-a", "gist-a");
    let second = upsert("mutation-b", "bank-1", STAMP, "dev-a", "gist-b");
    let row_a = journal_row(&engine, &first, &first).expect("row a");
    let row_b = journal_row(&engine, &second, &second).expect("row b");
    let sealed_a = row_a.content_sealed.as_deref().expect("sealed a");
    let sealed_b = row_b.content_sealed.as_deref().expect("sealed b");

    let opened = open_journal_content(&row_a, sealed_a, &*kms).expect("open own body");
    assert_eq!(opened["gist"], "gist-a");
    assert_eq!(
        open_journal_content(&row_a, sealed_b, &*kms)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
        "a mutation must not open another mutation's body"
    );
}

#[test]
fn journal_content_is_bound_to_its_bank() {
    let (store, kms) = fixture();
    let engine =
        crate::apply::apply_freshness::test_engine(&*store, &*store, "node-1", Some(&*kms), STAMP);
    let first = upsert("mutation-a", "bank-1", STAMP, "dev-a", "gist-a");
    let mut second = first.clone();
    second.bank = "bank-2".into();
    let row_a = journal_row(&engine, &first, &first).expect("row a");
    let row_b = journal_row(&engine, &second, &second).expect("row b");
    let sealed_b = row_b.content_sealed.as_deref().expect("sealed b");

    assert_eq!(
        open_journal_content(&row_a, sealed_b, &*kms)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
}

#[test]
fn a_nested_carrier_subject_names_the_sealing_dek() {
    let (store, kms) = fixture();
    let slot = |content| journal_seal_slot(&*kms, &*store, "bank-1", content).unwrap();
    let own = |subject| clio_store::subject_bank_slot(&*kms, "bank-1", subject).unwrap();
    let task = serde_json::json!({"item": {"subject_id": "subj-t"}, "task": {"task_id": "t"}});
    assert_eq!(slot(&task), own("subj-t"));
    let top = serde_json::json!({"subject_id": "subj-b", "item": {"subject_id": "other"}});
    assert_eq!(slot(&top), own("subj-b"), "the payload's own subject wins");
}

/// A payload that names no subject is sealed under the bank's own slot, which
/// no subject id can name, so no subject's erasure reaches it. It was sealed
/// under the fixed `sync-journal` slot, which a subject of that name shares.
#[test]
fn a_payload_without_a_subject_is_sealed_under_the_bank_slot() {
    let (store, kms) = fixture();
    let engine =
        crate::apply::apply_freshness::test_engine(&*store, &*store, "node-1", Some(&*kms), STAMP);
    let mut persona = upsert("mutation-p", "bank-1", STAMP, "dev-a", "gist-p");
    persona.content = SyncContent::Plain(serde_json::json!({"attr_key": "tone", "value": "dry"}));
    let row = journal_row(&engine, &persona, &persona).expect("row");
    let sealed = row.content_sealed.as_deref().expect("sealed");
    let envelope = clio_store::CiphertextEnvelope::from_storage_string(sealed).expect("envelope");
    assert_eq!(
        envelope.subject_id,
        clio_store::bank_slot(&*kms, "bank-1").unwrap()
    );
    assert!(clio_types::validate_subject_id(&envelope.subject_id).is_err());

    kms.destroy_dek("sync-journal")
        .expect("erase a subject named sync-journal");
    let opened = open_journal_content(&row, sealed, &*kms).expect("still opens");
    assert_eq!(opened["value"], "dry");
}

#[test]
fn a_task_journal_copy_is_shredded_with_its_subject() {
    let (store, kms) = fixture();
    let engine =
        crate::apply::apply_freshness::test_engine(&*store, &*store, "node-1", Some(&*kms), STAMP);
    let mut m = upsert("mutation-t", "bank-1", STAMP, "dev-a", "gist-t");
    m.entity_kind = "task".into();
    m.content = SyncContent::Plain(serde_json::json!({
        "item": {"subject_id": "subj-task", "gist": "task secret"},
        "task": {"task_id": "t"},
    }));
    let row = journal_row(&engine, &m, &m).expect("row");
    let sealed = row.content_sealed.as_deref().expect("sealed");
    assert!(open_journal_content(&row, sealed, &*kms).is_ok());

    let slot = clio_store::subject_bank_slot(&*kms, "bank-1", "subj-task").expect("slot");
    kms.destroy_dek(&slot).expect("destroy");
    assert_eq!(
        open_journal_content(&row, sealed, &*kms).unwrap_err().code,
        ErrorCode::ErasedSubject,
        "the copy must not outlive the subject's DEK"
    );
}

/// A sealed row says nothing about its owner, so the row takes the owner of the
/// change this node opened.
#[test]
fn a_sealed_row_records_the_owner_of_the_opened_change() {
    let (store, kms) = fixture();
    let engine =
        crate::apply::apply_freshness::test_engine(&*store, &*store, "node-1", Some(&*kms), STAMP);
    let opened = upsert("mutation-s", "bank-1", STAMP, "dev-a", "gist-s");
    let sealed = crate::copy_owner_fixtures::wire(&opened, true);
    let owner = |opened, row| journal_row(&engine, opened, row).expect("row").copy_owner;
    let expected = clio_store::CopyOwner {
        subjects: vec!["s1".into()],
        items: vec!["i-1".into()],
        ..clio_store::CopyOwner::default()
    };
    assert_eq!(owner(&opened, &sealed), Some(expected));
    assert_eq!(owner(&sealed, &sealed), None, "this node could not open it");
}

/// The store resolves the slot, so its erased marker refuses the seal while the
/// key is still live.
#[test]
fn a_subject_the_store_marks_erased_is_not_sealed() {
    let (store, kms) = fixture();
    let engine =
        crate::apply::apply_freshness::test_engine(&*store, &*store, "node-1", Some(&*kms), STAMP);
    let mut m = upsert("mutation-e", "bank-1", STAMP, "dev-a", "gist-e");
    m.content = SyncContent::Plain(serde_json::json!({"subject_id": "subj-marked"}));
    let dek_ref = kms.ensure_dek("subj-marked").expect("key");
    store
        .upsert_subject_key_ref("bank-1", "subj-marked", &dek_ref, "shredded")
        .expect("mark erased");
    let refused = journal_row(&engine, &m, &m).unwrap_err();
    assert_eq!(refused.code, ErrorCode::ErasedSubject);
}
