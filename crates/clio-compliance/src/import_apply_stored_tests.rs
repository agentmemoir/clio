// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests an import of rows that reach a stored item whose content an
//! erasure took: each one is skipped and named, and the rest is imported.
//!
//! ## Owns
//! - Readable items, ciphertext items and edges over such an item, with and
//!   without `--force`, on both backends
//!
//! ## Does not own
//! - An import for an erased subject without a stored row (`import_erase_tests`)
//! - The force and skip rules of live items (`import_tests`)
//!
//! ## Boundary
//!
//! Tests here break when an import writes over an erasure.
//!
//! Test-only. Never compiled into production builds.

use crate::bundle::{ExportContentMode, ExportEntities};
use crate::import::{ImportArgs, import};
use crate::import_fixture::{Harness, write_bundle_for_bank};
use crate::inventory_pg_support_tests::{open_pg_ledger_fixture, pg_gate_or_panic};
use crate::test_unique::unique;
use clio_store::{
    AssocEdgeRecord, AssocKind, BatchStore, BeliefStore, ComplianceStore,
    HUB_DISTILL_EDGE_RELATIONSHIP, HistoryStore, PersonaStore, Store, SubjectEraseSpec,
    is_erased_content,
};

fn link(bank: &str, source: &str, target: &str, relationship: &str) -> AssocEdgeRecord {
    AssocEdgeRecord {
        id: unique("edge"),
        bank_id: bank.into(),
        source_id: source.into(),
        target_id: target.into(),
        assoc_kind: AssocKind::Explicit,
        relationship: Some(relationship.into()),
        weight: 0.5,
        last_updated_at: "2026-01-01T00:00:00Z".into(),
    }
}

/// The bank holds an item of an erased subject and an item derived from it. The
/// bundle holds both again, an edge to one of them, and one item of its own.
fn import_keeps_the_erasure<S>(store: &S)
where
    S: Store + BatchStore + PersonaStore + HistoryStore + BeliefStore + ComplianceStore,
{
    let h = Harness::new();
    let bank = h.bank.as_str();
    let mut items = h.bulk_entities(3).items;
    let mut opaque = h.opaque_entities().opaque_items;
    opaque[0].id.clone_from(&items[1].id);
    items[0].subject_id = unique("erased");
    // A row of the target bank keeps its id.
    for item in &mut items {
        item.bank_id = bank.into();
    }
    let [source, derived, fresh] = [0, 1, 2].map(|i| items[i].id.clone());
    for stored in &items[..2] {
        store.create_memory_item(stored, "test").unwrap();
    }
    store
        .put_assoc_edge(&link(
            bank,
            &derived,
            &source,
            HUB_DISTILL_EDGE_RELATIONSHIP,
        ))
        .unwrap();
    let edges = vec![link(bank, &fresh, &derived, "relates")];
    store
        .erase_subject(&SubjectEraseSpec {
            bank_id: bank,
            subject_id: &items[0].subject_id,
            request_id: "import-over-erasure",
            legal_basis: "GDPR_ART_17",
            reason_code: "COMPLIANCE_CRYPTO_SHRED",
            deleted_at: "2026-06-01T00:00:00Z",
            salt: &rand::random::<[u8; 16]>(),
            slot: None,
            banks: None,
        })
        .unwrap();
    let readable = ExportEntities {
        items,
        assoc_edges: edges.clone(),
        ..ExportEntities::default()
    };
    let sealed = ExportEntities {
        opaque_items: opaque,
        ..ExportEntities::default()
    };
    let ctx = h.ctx();
    for (entities, mode, skipped) in [
        (
            readable,
            ExportContentMode::DsarPlaintext,
            vec![&source, &derived, &edges[0].id],
        ),
        (sealed, ExportContentMode::CiphertextBackup, vec![&derived]),
    ] {
        let bundle = write_bundle_for_bank(&entities, mode, bank);
        for force in [false, true] {
            let outcome = import(&ImportArgs {
                store,
                batch: store,
                persona: store,
                history: store,
                belief: store,
                ..h.args(
                    &ctx,
                    h.policy(),
                    bundle.path(),
                    false,
                    force,
                    force.then_some("test"),
                )
            })
            .unwrap_or_else(|err| panic!("{mode:?} force={force}: {err}"));
            for id in &skipped {
                let named =
                    |note: &String| note.contains(*id) && note.contains("an erasure removed");
                assert!(
                    outcome.notes.iter().any(named),
                    "{mode:?} force={force}: {:?}",
                    outcome.notes
                );
            }
        }
    }
    for id in [&source, &derived] {
        let read = store.get_memory_item(bank, id).unwrap_err();
        assert!(is_erased_content(store, bank, id, &read).unwrap(), "{read}");
    }
    assert!(store.get_assoc_edge(bank, &edges[0].id).unwrap().is_none());
    assert!(store.get_memory_item(bank, &fresh).unwrap().is_some());
}

#[test]
fn sqlite_import_keeps_the_erasure_of_a_stored_item() {
    import_keeps_the_erasure(&Harness::new().store);
}

#[test]
fn postgres_import_keeps_the_erasure_of_a_stored_item() {
    let fixture = pg_gate_or_panic("import over an erasure", open_pg_ledger_fixture());
    let Some((_guard, fixture)) = fixture else {
        return;
    };
    import_keeps_the_erasure(&fixture.store);
}
