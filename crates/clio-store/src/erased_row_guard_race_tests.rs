// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that an erasure and a writer of one item
//! that run at the same time on Postgres leave nothing of the item behind.
//!
//! ## Owns
//! - The opaque, vector, and lexical writers against an erasure, in both orders
//! - Running two operations so that both wait at the same time
//!
//! ## Does not own
//! - The same writers after an erasure ended (`erased_row_guard_tests`)
//! - The sessions and the waits between them (`postgres_subject_slot_lock_tests`)
//!
//! ## Boundary
//!
//! A new writer of item content or of an index row should add a case here.
//!
//! Test-only. Never compiled into production builds.

use crate::batch_model::BatchStore;
use crate::compliance_store::ComplianceStore;
use crate::erase_test_support::{link_hub, local_kms, opaque_write, seed_hub, spec};
use crate::index_store::IndexStore;
use crate::model::{EMBEDDING_DIMS, VectorSlot};
use crate::postgres::PostgresStore;
use crate::postgres_memory::lock_subject_write_tx;
use crate::postgres_subject_slot::postgres_subject_slot_lock_tests::{
    connect, session_of, waiter_for,
};
use crate::store::Store;
use crate::test_unique::unique;
use clio_types::{AmError, ErrorCode};
use std::sync::Arc;

/// A write of the item with this id and subject, under the bank given first.
type Writer = fn(&PostgresStore, &str, &str, &str) -> Result<(), AmError>;

const WRITERS: [(&str, Writer); 3] = [
    ("opaque", |store, bank, item, subject| {
        store.apply_batch(&[opaque_write(bank, item, subject, "text read before")])
    }),
    ("vector", |store, bank, item, _| {
        store.upsert_vector(&VectorSlot {
            item_id: item.into(),
            bank_id: bank.into(),
            model_id: crate::DEFAULT_EMBEDDING_MODEL.into(),
            embedding: vec![0.0; EMBEDDING_DIMS],
        })
    }),
    ("lexical", |store, bank, item, _| {
        store.put_lexical_doc(bank, item, "text read before")
    }),
];

/// What the erasure takes the item for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Erased {
    /// The item belongs to the erased subject.
    Own,
    /// The item was built from an item of the erased subject.
    Source,
}

/// Run `first` and `second` at the same time. A third session holds what both
/// need until both wait, so neither ends before the other starts, and the
/// database serves them in the order they came.
pub(crate) fn at_one_time<A: Send, B: Send>(
    hold: impl FnOnce(&mut postgres::Transaction<'_>),
    first: impl FnOnce() -> A + Send,
    second: impl FnOnce() -> B + Send,
) -> (A, B) {
    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    let holder = session_of(&mut tx);
    hold(&mut tx);
    std::thread::scope(|scope| {
        let first = scope.spawn(first);
        let ahead = waiter_for(holder, || first.is_finished());
        let second = scope.spawn(second);
        // The second one can queue behind the first one or behind the holder.
        let queued = ahead.is_some_and(|ahead| {
            let mut observer = connect();
            (0..3000).any(|_| {
                let waits: bool = observer
                    .query_one(
                        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE pid <> $2
                         AND pg_blocking_pids(pid) && ARRAY[$1, $2]::int[])",
                        &[&holder, &ahead],
                    )
                    .unwrap()
                    .get(0);
                let ended = second.is_finished();
                if !waits && !ended {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                waits || ended
            }) && !second.is_finished()
        });
        tx.commit().unwrap();
        let ended = (first.join().unwrap(), second.join().unwrap());
        assert!(queued, "both sessions wait at the same time");
        ended
    })
}

fn check(name: &str, write: Writer, erased: Erased, erasure_first: bool) {
    let case = format!("{name}, {erased:?}, erasure first: {erasure_first}");
    let kms = local_kms();
    let url = crate::db_url::postgres_url_from_env();
    let [erasing, writer] =
        [0, 1].map(|_| PostgresStore::open(url.as_str(), Arc::clone(&kms)).unwrap());
    let bank = unique("b-race");
    let subject = unique("s-item");
    let item = seed_hub(&writer, &bank, &subject);
    let source_subject = unique("s-source");
    let source = seed_hub(&writer, &bank, &source_subject);
    link_hub(&writer, &bank, &item, &source);
    let request = unique("req");
    let target = match erased {
        Erased::Own => &subject,
        Erased::Source => &source_subject,
    };

    let hold = |tx: &mut postgres::Transaction<'_>| match erased {
        Erased::Own => lock_subject_write_tx(tx, &subject).unwrap(),
        Erased::Source => {
            tx.query_one("SELECT 1 FROM items WHERE id = $1 FOR UPDATE", &[&item])
                .unwrap();
        }
    };
    let erase = || erasing.erase_subject(&spec(&bank, target, &request));
    let write = || write(&writer, &bank, &item, &subject);
    let (erasure, written) = if erasure_first {
        at_one_time(hold, erase, write)
    } else {
        let (written, erasure) = at_one_time(hold, write, erase);
        (erasure, written)
    };

    erasure.unwrap_or_else(|err| panic!("{case}: {err}"));
    let refusal = match (erasure_first, erased) {
        (false, _) => None,
        (true, Erased::Own) => Some(ErrorCode::ErasedSubject),
        (true, Erased::Source) => Some(ErrorCode::UnreadableContent),
    };
    assert_eq!(written.err().map(|err| err.code), refusal, "{case}");
    let content = erasing.inspect_content_ciphertext(&bank, &item).unwrap();
    if erased == Erased::Source {
        assert_eq!(content.unwrap_or_default(), "", "{case}: the content");
    }
    assert!(erasing.get_memory_item(&bank, &item).is_err(), "{case}");
    let document = erasing.delete_lexical_doc(&bank, &item).unwrap();
    let vector = erasing.delete_vector(&bank, &item).unwrap();
    assert!(!document && !vector, "{case}: {document} {vector}");
}

#[test]
fn postgres_an_erasure_and_a_writer_at_one_time_leave_nothing_of_the_item() {
    let _guard = crate::lock_pg_test();
    for (name, write) in WRITERS {
        for erased in [Erased::Own, Erased::Source] {
            for erasure_first in [true, false] {
                check(name, write, erased, erasure_first);
            }
        }
    }
}
