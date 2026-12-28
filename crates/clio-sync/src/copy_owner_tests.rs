// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for how the owner of a sync copy is read out of a
//! change, and for recording it on the copies stored before one was.
//!
//! ## Owns
//! - The owner each kind of change names
//! - The backfill: what a node without a key leaves, what a node with one
//!   records, a subject erased meanwhile, and more rows than one batch
//! - That starting a server and starting a pull each run it
//!
//! ## Does not own
//! - What an erasure leaves of a copy (`copy_owner_erase_tests`)
//! - The recording SQL (`clio-store`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{OWNER_BATCH, copy_owner, record_copy_owners, record_owners_before_erasure};
use crate::apply::apply_freshness::test_engine;
use crate::apply_fixtures::{fixture, upsert};
use crate::client::client_tests::{cfg, paired_key};
use crate::copy_owner_fixtures::{CHANGES, EARLIER_TRIPLE, STAMP, Subject, wire};
use crate::journal_row::journal_row;
use crate::protocol::{
    ENTITY_KIND_ASSOC, ENTITY_KIND_BELIEF, ENTITY_KIND_FAILURE, ENTITY_KIND_ITEM,
    ENTITY_KIND_PERSONA, ENTITY_KIND_TASK, ENTITY_KIND_TRIPLE,
};
use clio_store::{
    CopyOwner, CopyOwnerStore, CopySet, DeadLetterStatus, DekProvider, SqliteStore, Store,
    SyncDeadLetterRow, SyncJournalRow, SyncStore,
};
use serde_json::json;

/// The owner a change of `subject` is stored with.
fn expected(subject: &Subject, change: &str) -> Option<CopyOwner> {
    let items: &[&str] = match change {
        ENTITY_KIND_ITEM => &["item"],
        ENTITY_KIND_TASK => &["task-carrier"],
        ENTITY_KIND_FAILURE => &["failure-carrier"],
        ENTITY_KIND_ASSOC => &["source", "target"],
        ENTITY_KIND_TRIPLE | EARLIER_TRIPLE => &["carrier"],
        ENTITY_KIND_BELIEF => &[],
        // The entry of the fixture names no subject.
        ENTITY_KIND_PERSONA => return Some(CopyOwner::default()),
        _ => return None,
    };
    Some(CopyOwner {
        subjects: vec![subject.id.clone()],
        items: items.iter().map(|id| subject.name(id)).collect(),
        ..CopyOwner::default()
    })
}

#[test]
fn each_kind_of_change_names_its_owner() {
    let (store, _kms) = fixture();
    let subject = Subject::seed(store.as_ref());
    for change in CHANGES {
        let opened = subject.change(change);
        assert_eq!(
            copy_owner(store.as_ref(), &subject.bank, &opened).expect("owner"),
            expected(&subject, change),
            "{change}"
        );
        assert_eq!(
            copy_owner(store.as_ref(), &subject.bank, &wire(&opened, true)).expect("owner"),
            None,
            "{change}: a sealed change names no one"
        );
    }
}

/// A change refused for its bank is kept by another one. Its owner is found
/// whichever of the two holds the records it names.
#[test]
fn a_change_another_bank_keeps_names_its_owner() {
    let (store, _kms) = fixture();
    let subject = Subject::seed(store.as_ref());
    for change in CHANGES {
        let kept_elsewhere = subject.change(change);
        let mut named_elsewhere = kept_elsewhere.clone();
        named_elsewhere.bank = "another-bank".into();
        for (row_bank, m) in [
            ("another-bank", &kept_elsewhere),
            (subject.bank.as_str(), &named_elsewhere),
        ] {
            assert_eq!(
                copy_owner(store.as_ref(), row_bank, m).expect("owner"),
                expected(&subject, change),
                "{change} kept by {row_bank}"
            );
        }
    }
}

#[test]
fn a_triple_without_a_subject_is_no_ones_or_of_unknown_owner() {
    let (store, _kms) = fixture();
    let subject = Subject::seed(store.as_ref());
    let mut close = subject.change(ENTITY_KIND_TRIPLE);
    let mut owner = |content| {
        close.content = crate::protocol::SyncContent::Plain(content);
        copy_owner(store.as_ref(), &subject.bank, &close).expect("owner")
    };
    let triple = |object: &str| json!({"subject": "svc", "predicate": "uses", "object": object});
    let mut no_ones = triple(&subject.marker);
    no_ones["subject_id"] = json!(null);
    assert_eq!(owner(no_ones), Some(CopyOwner::default()));
    assert_eq!(owner(triple("no local triple")), None);
}

/// A journal row as a build before the owner column stored it.
pub(crate) fn earlier_row(
    store: &(impl Store + SyncStore),
    kms: &dyn DekProvider,
    subject: &Subject,
    change: &str,
    sealed: bool,
) -> SyncJournalRow {
    let opened = subject.change(change);
    let engine = test_engine(store, store, "node-1", Some(kms), STAMP);
    SyncJournalRow {
        copy_owner: None,
        ..journal_row(&engine, &opened, &wire(&opened, sealed)).expect("journal row")
    }
}

/// A dead letter as a build before the owner column stored it.
pub(crate) fn earlier_letter(bank: &str, id: &str, envelope_json: String) -> SyncDeadLetterRow {
    SyncDeadLetterRow {
        sync_mutation_id: id.into(),
        bank_id: bank.into(),
        reason_code: "malformed".into(),
        detail: "refused".into(),
        envelope_json,
        status: DeadLetterStatus::Open,
        first_seen: STAMP.into(),
        last_error: None,
        updated_at: None,
        copy_owner: None,
    }
}

/// Store every change of a new subject in both tables with no owner, and the
/// whole journal row of its item as a withheld pull row.
fn store_earlier_copies(store: &SqliteStore, kms: &dyn DekProvider, sealed: bool) -> Subject {
    let subject = Subject::seed(store);
    for change in CHANGES {
        let row = earlier_row(store, kms, &subject, change, sealed);
        store.journal_append(&row).expect("journal");
        let opened = subject.change(change);
        let envelope = if change == ENTITY_KIND_ITEM && !sealed {
            row.content_sealed.expect("content")
        } else {
            serde_json::to_string(&wire(&opened, sealed)).expect("envelope")
        };
        store
            .dead_letter_open(&earlier_letter(
                &subject.bank,
                &opened.sync_mutation_id,
                envelope,
            ))
            .expect("dead letter");
    }
    subject
}

/// The owner and the content each table holds for one change.
fn stored(
    store: &SqliteStore,
    subject: &Subject,
    change: &str,
) -> [(Option<CopyOwner>, Option<String>); 2] {
    let id = subject.change(change).sync_mutation_id;
    let row = store.journal_get(&subject.bank, &id).expect("journal");
    let row = row.expect("row");
    let letter = store
        .dead_letter_list(&subject.bank, DeadLetterStatus::Open, 50)
        .expect("dead letters")
        .into_iter()
        .find(|letter| letter.sync_mutation_id == id)
        .expect("letter");
    [
        (row.copy_owner, row.content_sealed),
        (letter.copy_owner, Some(letter.envelope_json)),
    ]
}

#[test]
fn a_backfill_records_the_owner_of_every_copy_the_node_opens() {
    let (store, kms) = fixture();
    let key = paired_key();
    for sealed in [true, false] {
        let subject = store_earlier_copies(&store, kms.as_ref(), sealed);
        let other_key = crate::crypto::SyncCipherKey::from_secret(
            &crate::credential_fixtures::secret("another-key"),
        );
        record_copy_owners(store.as_ref(), &[&other_key], None).expect("backfill");
        for change in CHANGES {
            let [(journal, _), (letter, _)] = stored(&store, &subject, change);
            assert_eq!(journal, None, "{change}: no key of this node opens it");
            if sealed || change == ENTITY_KIND_ITEM {
                assert_eq!(letter, None, "{change}: no key of this node opens it");
            }
        }

        record_copy_owners(store.as_ref(), &[&key], Some(kms.as_ref())).expect("backfill");
        for change in CHANGES {
            for (owner, _) in stored(&store, &subject, change) {
                assert_eq!(
                    owner,
                    expected(&subject, change),
                    "{change}, sealed: {sealed}"
                );
            }
        }
    }
}

/// The erasure ran while no copy named an owner, so the sealed ones it could not
/// tell apart are still there. The backfill blanks each one it can open.
#[test]
fn a_backfill_blanks_the_copies_of_a_subject_erased_before_it() {
    let (store, kms) = fixture();
    let subject = store_earlier_copies(&store, kms.as_ref(), true);
    subject.erase(store.as_ref());
    let blank = |change: &str| {
        stored(&store, &subject, change)
            .map(|(_, content)| content.as_deref() == Some(clio_store::ERASED_SYNC_PAYLOAD))
    };
    assert_eq!(blank(ENTITY_KIND_TASK), [false; 2], "not reached by its id");

    record_copy_owners(store.as_ref(), &[&paired_key()], None).expect("backfill");
    for change in CHANGES {
        // The edge's items are gone with the subject, so nothing local names it, and
        // the persona entry names no subject.
        if change != ENTITY_KIND_ASSOC && change != ENTITY_KIND_PERSONA {
            assert_eq!(blank(change), [true; 2], "{change}");
        }
    }
}

/// A copy whose owner is marked as partial gets the items its payload names beside the
/// owner it records, once a pass opens it.
#[test]
fn a_backfill_completes_a_partial_owner() {
    let (store, kms) = fixture();
    let recorded = CopyOwner {
        subjects: vec!["recorded".into()],
        items: vec!["recorded-item".into()],
        partial: true,
        ..CopyOwner::default()
    };
    let subject = Subject::seed(store.as_ref());
    let change = ENTITY_KIND_TASK;
    let mut row = earlier_row(store.as_ref(), kms.as_ref(), &subject, change, true);
    row.copy_owner = Some(recorded.clone());
    store.journal_append(&row).expect("journal");
    let opened = subject.change(change);
    let envelope = serde_json::to_string(&wire(&opened, true)).expect("envelope");
    let mut letter = earlier_letter(&subject.bank, &opened.sync_mutation_id, envelope);
    letter.copy_owner = Some(recorded.clone());
    store.dead_letter_open(&letter).expect("dead letter");
    let owners = || stored(&store, &subject, change).map(|(owner, _)| owner.expect("an owner"));

    record_copy_owners(store.as_ref(), &[], Some(kms.as_ref())).expect("backfill");
    assert_eq!(owners(), [recorded.clone(), recorded], "no key opens it");

    record_copy_owners(store.as_ref(), &[&paired_key()], Some(kms.as_ref())).expect("backfill");
    let mut subjects = vec!["recorded".to_owned(), subject.id.clone()];
    subjects.sort_unstable();
    let complete = CopyOwner {
        subjects,
        items: vec![subject.name("task-carrier"), "recorded-item".into()],
        ..CopyOwner::default()
    };
    assert_eq!(owners(), [complete.clone(), complete]);
}

/// The pass before an erasure reads the sync keys only for a copy that needs
/// one, tries every key, and fails when they cannot be read.
#[test]
fn the_pass_before_an_erasure_reads_the_sync_keys_only_when_a_copy_needs_one() {
    let (store, kms) = fixture();
    let locked = || {
        Err(clio_types::AmError::new(
            clio_types::ErrorCode::ConfigCorrupt,
            "the key store is locked",
        ))
    };
    let plain = store_earlier_copies(&store, kms.as_ref(), false);
    record_owners_before_erasure(store.as_ref(), kms.as_ref(), "s", locked).expect("no key needed");
    let [journal, _] = stored(&store, &plain, ENTITY_KIND_TASK);
    assert_eq!(journal.0, expected(&plain, ENTITY_KIND_TASK));

    let sealed = store_earlier_copies(&store, kms.as_ref(), true);
    record_owners_before_erasure(store.as_ref(), kms.as_ref(), "s", locked)
        .expect_err("a copy is left that needs a key");
    let newest = crate::crypto::SyncCipherKey::from_secret(&crate::credential_fixtures::secret(
        "newest-key",
    ));
    record_owners_before_erasure(store.as_ref(), kms.as_ref(), "s", || {
        Ok(vec![newest, paired_key()])
    })
    .expect("record");
    for change in CHANGES {
        for (owner, _) in stored(&store, &sealed, change) {
            assert_eq!(owner, expected(&sealed, change), "{change}");
        }
    }
}

#[test]
fn a_backfill_reads_past_its_first_batch() {
    let (store, kms) = fixture();
    let engine = test_engine(&*store, &*store, "node-1", Some(kms.as_ref()), STAMP);
    let ids: Vec<String> = (0..=OWNER_BATCH).map(|n| format!("m-{n:04}")).collect();
    for id in &ids {
        let change = upsert(id, "b1", STAMP, "dev-a", "gist");
        let row = journal_row(&engine, &change, &change).expect("row");
        store
            .journal_append(&SyncJournalRow {
                copy_owner: None,
                ..row
            })
            .expect("journal");
        let envelope = serde_json::to_string(&change).expect("envelope");
        store
            .dead_letter_open(&earlier_letter("b1", id, envelope))
            .expect("dead letter");
    }
    record_copy_owners(store.as_ref(), &[], Some(kms.as_ref())).expect("backfill");
    let left = (
        store
            .journal_copies(CopySet::NoOwner, ("", ""), 10, true)
            .expect("journal"),
        store
            .dead_letter_copies(CopySet::NoOwner, ("", ""), 10)
            .expect("letters"),
    );
    assert_eq!(left, (Vec::new(), Vec::new()));
}

/// A pull records the owners before it connects, with the keys it opens rows
/// with; a server does it before it serves.
#[test]
fn a_pull_and_a_server_start_record_the_missing_owners() {
    let (store, kms) = fixture();
    let subject = store_earlier_copies(&store, kms.as_ref(), true);
    let config = cfg("dev-a", &store, "127.0.0.1:1", vec![paired_key()]);
    crate::client::pull(&config, std::slice::from_ref(&subject.bank))
        .expect_err("nothing listens there");
    let [journal, letter] = stored(&store, &subject, ENTITY_KIND_TASK);
    assert_eq!(journal.0, expected(&subject, ENTITY_KIND_TASK));
    assert_eq!(letter.0, expected(&subject, ENTITY_KIND_TASK));

    let subject = store_earlier_copies(&store, kms.as_ref(), false);
    let server = crate::server::sync_serve(crate::server::SyncServerOptions {
        bind: "127.0.0.1:0".into(),
        store: store.clone(),
        sync: store.clone(),
        kms,
        banks: vec![subject.bank.clone()],
        token_file: None,
        dev_mode: true,
        allow_public_bind: false,
        ttl_secs: None,
        deadline_secs: None,
        max_envelope_skew_secs: None,
        device_id: "srv-1".into(),
        sync_key: None,
        tls: None,
    })
    .expect("serve");
    server.stop();
    let [journal, letter] = stored(&store, &subject, ENTITY_KIND_TASK);
    assert_eq!(journal.0, expected(&subject, ENTITY_KIND_TASK));
    assert_eq!(letter.0, expected(&subject, ENTITY_KIND_TASK));
}
