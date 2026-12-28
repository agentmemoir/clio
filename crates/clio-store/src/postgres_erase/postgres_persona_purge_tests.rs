// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Postgres persona purge of the sync copies: what it blanks, what a blanked copy keeps, and which rows still count as persona content.
//!
//! ## Owns
//! - Postgres coverage for `bank_has_persona_context` and `purge_sync_persona_copies` over journal rows and dead letters
//!
//! ## Does not own
//! - The SQLite twin (`sqlite_erase_purge`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{bank_has_persona_context, purge_sync_persona_copies};
use crate::copy_owner_fixtures::{dead_letter, journal, owned_by};
use crate::embedding_space::embedding_space_pg_space_tests::base_url;
use crate::erase_test_support::unique;
use crate::migrate::IntoAmError;
use crate::pg_scoped_schema::ScopedSchema;
use crate::postgres::PostgresStore;
use crate::sync_store::{DeadLetterStatus, SyncStore};

/// Run the presence check, the purge, and the check again in one transaction.
fn purge(store: &PostgresStore, bank: &str) -> (bool, usize, bool) {
    store
        .with_client(|client| {
            let mut tx = client.transaction().am("tx")?;
            let before = bank_has_persona_context(&mut tx, bank)?;
            let purged = purge_sync_persona_copies(&mut tx, bank)?;
            let after = bank_has_persona_context(&mut tx, bank)?;
            tx.commit().am("commit")?;
            Ok((before, purged, after))
        })
        .expect("purge")
}

#[test]
fn pg_a_persona_purge_blanks_the_copy_and_what_names_it() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    let [bank, other] = ["persona-purge", "persona-kept"].map(unique);
    let owner = Some(owned_by("subject"));
    for (bank, id, kind) in [
        (&bank, "persona", "persona"),
        (&bank, "item", "item"),
        (&other, "persona", "persona"),
    ] {
        store
            .journal_append(&journal(bank, id, kind, owner.clone()))
            .expect("journal");
        store
            .dead_letter_open(&dead_letter(bank, id, kind, owner.clone()))
            .expect("dead letter");
    }
    let row = |bank: &str, id: &str| {
        store
            .journal_get(bank, &format!("{bank}-{id}"))
            .expect("read")
            .expect("row")
    };
    let letter = |bank: &str, id: &str| {
        store
            .dead_letter_list(bank, DeadLetterStatus::Open, 10)
            .expect("dead letters")
            .into_iter()
            .find(|letter| letter.sync_mutation_id == format!("{bank}-{id}"))
            .expect("letter")
    };
    let kept = [row(&bank, "item"), row(&other, "persona")];
    let kept_letters = [letter(&bank, "item"), letter(&other, "persona")];

    assert_eq!(purge(&store, &bank), (true, 2, false));

    let blanked = row(&bank, "persona");
    assert_eq!(
        blanked.content_sealed.as_deref(),
        Some(crate::ERASED_SYNC_PAYLOAD)
    );
    assert!(!blanked.client_encrypted);
    assert_eq!(blanked.copy_owner, None);
    assert_eq!(blanked.entity_id, "", "a persona key can hold caller text");
    let blanked = letter(&bank, "persona");
    assert_eq!(blanked.envelope_json, crate::ERASED_SYNC_PAYLOAD);
    assert_eq!(blanked.copy_owner, None);
    assert_eq!(blanked.detail, "content erased");
    assert_eq!(blanked.last_error, None);
    assert_eq!([row(&bank, "item"), row(&other, "persona")], kept);
    assert_eq!(
        [letter(&bank, "item"), letter(&other, "persona")],
        kept_letters
    );
    assert_eq!(purge(&store, &bank), (false, 0, false), "nothing is left");
}

#[test]
fn pg_a_persona_row_without_content_is_not_persona_content() {
    let _guard = crate::lock_pg_test();
    let schema = ScopedSchema::new(&base_url());
    let store = schema.open();
    let bank = unique("persona-empty");
    let mut empty = journal(&bank, "empty", "persona", None);
    empty.content_sealed = None;
    empty.client_encrypted = false;
    store.journal_append(&empty).expect("journal");

    assert_eq!(purge(&store, &bank), (false, 0, false));
    let row = store
        .journal_get(&bank, &empty.sync_mutation_id)
        .expect("read")
        .expect("row");
    assert_eq!(row.entity_id, "", "the key goes all the same");
    assert_eq!(
        row.content_sealed.as_deref(),
        Some(crate::ERASED_SYNC_PAYLOAD)
    );
}
