// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that sync goes on past copies whose key
//! an erasure destroyed, on both backends.
//!
//! ## Owns
//! - A pull page over a copy blanked by the erasure and over one stored after it
//! - A push pass over an item that no key opens
//!
//! ## Does not own
//! - Which copies an erasure blanks (`clio-store`)
//! - The withholding of over-bound rows
//!
//! ## Boundary
//!
//! Tests here break when one unreadable copy stops a sync pass.
//!
//! Test-only. Never compiled into production builds.

use super::assemble_page;
use crate::client::client_tests::{item, paired_cfg, serve, sqlite};
use crate::client::{SyncClientConfig, push};
use crate::credential_fixtures::unique_name;
use clio_store::shared_slot_test_support::on_shared_slot;
use clio_store::{
    ComplianceStore, DekProvider, ERASED_SYNC_PAYLOAD, LocalDevKms, PostgresStore, SqliteStore,
    Store, SubjectEraseSpec, SyncJournalRow, SyncStore, composite_row_id, subject_bank_slot,
};
use std::sync::Arc;

const STAMP: &str = "2026-01-01T00:00:00Z";

/// A server-sealed journal row of `(bank, id)` under `slot`.
fn sealed_row(kms: &dyn DekProvider, bank: &str, id: &str, slot: &str) -> SyncJournalRow {
    let envelope = kms
        .encrypt(
            "journal.content",
            &composite_row_id(&[bank, id]),
            slot,
            br#"{"gist":"g"}"#,
        )
        .expect("seal");
    SyncJournalRow {
        seq: 0,
        sync_mutation_id: id.into(),
        bank_id: bank.into(),
        entity_kind: "item".into(),
        entity_id: format!("i-{id}"),
        op: "upsert".into(),
        transaction_time: STAMP.into(),
        device_id: "dev-a".into(),
        content_hash: format!("h-{id}"),
        content_sealed: Some(serde_json::to_string(&envelope).expect("envelope")),
        client_encrypted: false,
        admission_receipt: None,
        created_at: STAMP.into(),
        copy_owner: None,
    }
}

/// Two banks share a key slot until the second gets its own. The erasure of the
/// shared slot leaves the second bank live, with an item and copies only the
/// destroyed key opens: one pull and one push pass serve what is left.
fn sync_goes_on_after_a_shared_erasure<S: Store + SyncStore + ComplianceStore + 'static>(
    store: &Arc<S>,
    kms: &dyn DekProvider,
    sql: impl Fn(&str),
) {
    let (erased, live, subject) = (
        unique_name("bank"),
        unique_name("bank"),
        unique_name("subject"),
    );
    let bank = live.as_str();
    let create = |bank: &str, id: &str| {
        let item = item(bank, &unique_name(id), &subject, STAMP, "g");
        store.create_memory_item(&item, "seed").expect("create");
        item.id
    };
    sql(&on_shared_slot(&[&erased, bank], &subject));
    create(&erased, "a-other");
    let old_item = create(bank, "z-old");
    let old = sealed_row(kms, bank, &unique_name("m-old"), &subject);
    let late = sealed_row(kms, bank, &unique_name("m-late"), &subject);
    store.journal_append(&old).expect("append");

    let slot = subject_bank_slot(kms, bank, &subject).expect("slot");
    kms.ensure_dek(&slot).expect("key");
    sql(&format!(
        "UPDATE subject_bank_keys SET slot = '{slot}'
         WHERE bank_id = '{bank}' AND subject_id = '{subject}'"
    ));
    let new_item = create(bank, "a-new");
    let kept = sealed_row(kms, bank, &unique_name("m-kept"), &slot);
    store
        .erase_subject(&SubjectEraseSpec {
            bank_id: &erased,
            subject_id: &subject,
            request_id: &unique_name("request"),
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: STAMP,
            salt: &rand::random::<[u8; 32]>(),
            slot: None,
            banks: None,
        })
        .expect("erase");
    // This copy was sealed before the erasure and is stored after it.
    store.journal_append(&late).expect("append");
    store.journal_append(&kept).expect("append");

    let journal = || store.journal_list_since(bank, 0, 10).expect("journal");
    let rows = journal();
    let page = assemble_page(store.as_ref(), kms, &rows, 0).expect("pull page");
    let answered: Vec<&str> = page
        .mutations
        .iter()
        .map(|m| m.sync_mutation_id.as_str())
        .collect();
    assert_eq!(answered, [kept.sync_mutation_id.as_str()]);
    assert_eq!((page.consumed, page.last_seq), (3, rows[2].seq));
    let blanked: Vec<bool> = journal()
        .iter()
        .map(|row| row.content_sealed.as_deref() == Some(ERASED_SYNC_PAYLOAD))
        .collect();
    assert_eq!(blanked, [true, true, false]);

    let (server, peer, _kms) = serve(&[bank]);
    let cfg = SyncClientConfig {
        store: store.clone(),
        sync: store.clone(),
        ..paired_cfg("dev-a", &sqlite(), server.addr())
    };
    let report = push(&cfg, &[bank.to_owned()]).expect("push");
    let sent = peer.journal_list_since(bank, 0, 10).expect("peer journal");
    let sent: Vec<&str> = sent.iter().map(|row| row.entity_id.as_str()).collect();
    assert_eq!(sent, [new_item.as_str()], "not {old_item}");
    assert_eq!(report[0].pending_push, 0, "the cursor moved on");
    server.stop();
}

#[test]
fn sync_goes_on_after_a_shared_erasure_on_sqlite() {
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = Arc::new(SqliteStore::open_in_memory(Arc::clone(&kms)).expect("sqlite"));
    sync_goes_on_after_a_shared_erasure(&store, kms.as_ref(), |statement| {
        store.test_execute(statement).expect("sql");
    });
}

#[test]
fn sync_goes_on_after_a_shared_erasure_on_postgres() {
    let _guard = clio_store::lock_pg_test();
    let url =
        std::env::var("CLIO_DATABASE_URL").expect("CLIO_DATABASE_URL names the test database");
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = Arc::new(PostgresStore::open(&url, Arc::clone(&kms)).expect("postgres"));
    sync_goes_on_after_a_shared_erasure(&store, kms.as_ref(), |statement| {
        store.test_execute(statement).expect("sql");
    });
}
