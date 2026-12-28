// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing an export whose scope holds a
//! derived item that the erasure of another subject purged, on SQLite and
//! Postgres.
//!
//! ## Owns
//! - The purged item left out and named in the manifest, for a bank and for one
//!   subject, in both content modes
//! - The damaged stored content that still fails the export
//!
//! ## Does not own
//! - The purge itself (`clio-store`)
//! - Rows of an erased subject (`export_tests.rs`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use crate::bundle::ExportContentMode;
use crate::export::{ExportArgs, ExportFilter, ExportOutcome, export};
use crate::export_dest_fixtures::{DestPath, dest_path};
use crate::export_subject::export_subject_scenarios_tests::{ExportViews, NOW, harness_ctx};
use crate::export_tests::{T, item, read_sealed, test_recipient};
use crate::inventory::{InventoryBackend, InventoryFacts};
use crate::inventory_fixture::SELECTED;
use crate::inventory_map_fixtures::MapFixture;
use crate::inventory_pg_support_tests::{
    PgLedgerFixture, open_pg_ledger_fixture, pg_gate_or_panic,
};
use crate::test_unique::unique;
use clio_store::{
    AssocEdgeRecord, AssocKind, HUB_DISTILL_EDGE_RELATIONSHIP, PgTestGuard, SubjectEraseSpec,
};
use clio_types::{AmError, ErrorCode, SemanticCategory};

const SOURCE_SUBJECT: &str = "subj-purge-source";
const DERIVED_GIST: &str = "text derived from the erased source";
const PURGED_NOTE: &str = "1 derived items left out: an erasure purged their stored content";
/// A bank export and a subject export, each in both content modes.
const SCOPES: [(Option<&str>, ExportContentMode); 4] = [
    (None, ExportContentMode::DsarPlaintext),
    (None, ExportContentMode::CiphertextBackup),
    (Some(SELECTED), ExportContentMode::DsarPlaintext),
    (Some(SELECTED), ExportContentMode::CiphertextBackup),
];

/// One backend's store and what a subject export measures about it.
struct Target<'a> {
    views: &'a dyn ExportViews,
    bank: &'a str,
    facts: InventoryFacts,
    backend: InventoryBackend,
}

impl Target<'_> {
    fn export(
        &self,
        (subject_id, content_mode): (Option<&str>, ExportContentMode),
    ) -> (DestPath, Result<ExportOutcome, AmError>) {
        let path = dest_path("purged");
        let outcome = export(&ExportArgs {
            store: self.views,
            compliance: self.views,
            persona: self.views,
            history: self.views,
            belief: self.views,
            ctx: &harness_ctx(self.bank),
            destination: path.as_str(),
            filter: ExportFilter::default(),
            content_mode,
            timestamp: NOW,
            subject_id,
            facts: Some(&self.facts),
            backend: Some(self.backend),
            delivery: None,
            readable_export_opt_in: true,
            recipient: Some(test_recipient()),
        });
        (path, outcome)
    }

    /// The items a successful export carries, with its manifest and its text.
    fn exported(&self, scope: (Option<&str>, ExportContentMode)) -> (usize, ExportOutcome, String) {
        let (path, outcome) = self.export(scope);
        let outcome = outcome.unwrap_or_else(|err| panic!("{scope:?}: {err}"));
        let counts = &outcome.manifest.counts_by_type;
        let items = counts.iter().find(|(name, _)| name == "items").unwrap().1;
        (items, outcome, read_sealed(path.as_path()))
    }

    /// A derived item of the selected subject over one source of another one.
    fn seed_derived(&self) -> String {
        let (source, derived) = (unique("purge-source"), unique("purge-derived"));
        for (id, subject, gist) in [
            (&source, SOURCE_SUBJECT, "source text"),
            (&derived, SELECTED, DERIVED_GIST),
        ] {
            let schema = Some(SemanticCategory::Schema);
            let mut row = item(id, self.bank, subject, schema, None, None);
            row.gist = Some(gist.to_owned());
            self.views.create_memory_item(&row, "tester").unwrap();
        }
        self.views
            .put_assoc_edge(&AssocEdgeRecord {
                id: unique("purge-edge"),
                bank_id: self.bank.to_owned(),
                source_id: derived.clone(),
                target_id: source,
                assoc_kind: AssocKind::Explicit,
                relationship: Some(HUB_DISTILL_EDGE_RELATIONSHIP.to_owned()),
                weight: 0.5,
                last_updated_at: T.to_owned(),
            })
            .unwrap();
        derived
    }

    fn erase_source(&self) {
        let outcome = self
            .views
            .erase_subject(&SubjectEraseSpec {
                bank_id: self.bank,
                subject_id: SOURCE_SUBJECT,
                request_id: "req-purge",
                legal_basis: "GDPR_ART_17",
                reason_code: "COMPLIANCE_CRYPTO_SHRED",
                deleted_at: T,
                // A fresh salt per run: no test asserts the tombstone hash value.
                salt: &rand::random::<[u8; 16]>(),
                slot: None,
                banks: None,
            })
            .unwrap();
        assert_eq!(outcome.derived_items_purged, 1);
    }
}

fn check_a_purged_item_is_left_out_and_named(target: &Target<'_>) {
    let derived = target.seed_derived();
    let sealed = target
        .views
        .inspect_content_ciphertext(target.bank, &derived)
        .unwrap()
        .unwrap();
    let before = SCOPES.map(|scope| {
        let (items, outcome, text) = target.exported(scope);
        let omissions = outcome.manifest.omissions;
        assert!(text.contains(&derived), "{scope:?}");
        assert!(!omissions.iter().any(|o| o == PURGED_NOTE), "{scope:?}");
        (items, omissions)
    });

    target.erase_source();

    for (scope, (items_before, mut expected)) in SCOPES.into_iter().zip(before) {
        let (items, outcome, text) = target.exported(scope);
        // The bank also loses the erased source itself.
        let lost = if scope.0.is_none() { 2 } else { 1 };
        assert_eq!(items, items_before - lost, "{scope:?}");
        expected.push(PURGED_NOTE.to_owned());
        assert_eq!(outcome.manifest.omissions, expected, "{scope:?}");
        assert!(!outcome.manifest.complete, "{scope:?}");
        for gone in [derived.as_str(), DERIVED_GIST, sealed.as_str()] {
            assert!(!text.contains(gone), "{scope:?} holds {gone}");
        }
    }
}

/// The erased subject's own item is no derived item, also where the erasure
/// cleared its content: only the one derived item is counted.
fn check_a_cleared_item_of_the_erased_subject_is_not_counted(
    target: &Target<'_>,
    execute: impl Fn(&str) -> Result<(), AmError>,
) {
    target.seed_derived();
    target.erase_source();
    execute(&format!(
        "UPDATE items SET content_ciphertext = NULL \
         WHERE bank_id = '{}' AND subject_id = '{SOURCE_SUBJECT}'",
        target.bank
    ))
    .unwrap();
    for scope in SCOPES {
        let omissions = target.exported(scope).1.manifest.omissions;
        assert!(
            omissions.iter().any(|o| o == PURGED_NOTE),
            "{scope:?}: {omissions:?}"
        );
    }
}

/// An erasure leaves no stored content at all, so any stored text that does not
/// open, an empty one included, is damage.
fn check_damaged_content_fails_the_export(
    target: &Target<'_>,
    execute: impl Fn(&str) -> Result<(), AmError>,
) {
    let derived = target.seed_derived();
    for damage in ["not an envelope", ""] {
        execute(&format!(
            "UPDATE items SET content_ciphertext = '{damage}' WHERE id = '{derived}'"
        ))
        .unwrap();
        for scope in SCOPES {
            let (path, outcome) = target.export(scope);
            let err = outcome.expect_err("damaged content must fail the export");
            assert_eq!(err.code, ErrorCode::UnreadableContent, "{scope:?}: {err}");
            assert!(!path.as_path().exists(), "{scope:?} wrote a file");
        }
    }
}

fn sqlite_target(fixture: &MapFixture) -> Target<'_> {
    Target {
        views: &fixture.store,
        bank: &fixture.bank,
        facts: fixture.facts(),
        backend: InventoryBackend::Sqlite,
    }
}

fn postgres_fixture() -> Option<(PgTestGuard, PgLedgerFixture)> {
    pg_gate_or_panic(
        "purged item export Postgres tests",
        open_pg_ledger_fixture(),
    )
}

fn postgres_target(fixture: &PgLedgerFixture) -> Target<'_> {
    Target {
        views: &fixture.store,
        bank: &fixture.bank,
        facts: InventoryFacts::Postgres(fixture.target_state()),
        backend: InventoryBackend::Postgres,
    }
}

#[test]
fn export_leaves_out_and_names_a_purged_derived_item() {
    check_a_purged_item_is_left_out_and_named(&sqlite_target(&MapFixture::create()));
}

#[test]
fn export_fails_on_stored_content_that_cannot_be_opened() {
    let fixture = MapFixture::create();
    check_damaged_content_fails_the_export(&sqlite_target(&fixture), |sql| {
        fixture.store.test_execute(sql)
    });
}

#[test]
fn export_does_not_count_a_cleared_item_of_the_erased_subject() {
    let fixture = MapFixture::create();
    check_a_cleared_item_of_the_erased_subject_is_not_counted(&sqlite_target(&fixture), |sql| {
        fixture.store.test_execute(sql)
    });
}

#[test]
fn postgres_export_does_not_count_a_cleared_item_of_the_erased_subject() {
    let Some((_guard, fixture)) = postgres_fixture() else {
        return;
    };
    check_a_cleared_item_of_the_erased_subject_is_not_counted(&postgres_target(&fixture), |sql| {
        fixture.store.test_execute(sql)
    });
}

#[test]
fn postgres_export_leaves_out_and_names_a_purged_derived_item() {
    let Some((_guard, fixture)) = postgres_fixture() else {
        return;
    };
    check_a_purged_item_is_left_out_and_named(&postgres_target(&fixture));
}

#[test]
fn postgres_export_fails_on_stored_content_that_cannot_be_opened() {
    let Some((_guard, fixture)) = postgres_fixture() else {
        return;
    };
    check_damaged_content_fails_the_export(&postgres_target(&fixture), |sql| {
        fixture.store.test_execute(sql)
    });
}
