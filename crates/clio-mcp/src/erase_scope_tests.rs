// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving which banks one erasure call may reach
//! when banks hold a subject under key slots of their own, on both backends.
//!
//! ## Owns
//! - A bound caller, its own slot, and the banks outside its grant
//! - An unbound caller, every slot, and the banks the answer lists
//! - The answer of an erasure that stopped or that erased nothing
//!
//! ## Does not own
//! - The refusals of banks on one shared slot
//!   (`subject_request_tools_grant_tests`)
//! - The erasure of the slots (`clio-compliance`, `clio-store`)
//!
//! ## Boundary
//!
//! Tests here break when an erasure reaches, or tells of, a bank outside a grant.
//!
//! Test-only. Never compiled into production builds. The erasing tests share
//! `erase_journal_serial`, because each writes the deployment's erasure journal.

use super::ERASE_SCOPE_REFUSAL;
use crate::principal::Principal;
use crate::runtime::{McpOpenOptions, McpState};
use crate::subject_request_tools::subject_request_tools_scenario_tests::{call, store_item};
use crate::subject_request_tools::subject_request_tools_tests::erase_journal_serial;
use clio_store::shared_slot_test_support::on_shared_slot;
use clio_store::{
    DekProvider, ERASED_SYNC_PAYLOAD, PostgresStore, ScopedSchema, SqliteStore, SyncJournalRow,
    SyncStore, composite_row_id, lock_pg_test, subject_bank_slot,
};
use clio_types::Actor;
use serde_json::{Value, json};
use std::sync::Arc;

const MINE: &str = "erase-scope-mine";
const OTHER: &str = "erase-scope-other";
const THIRD: &str = "erase-scope-third";
const STAMP: &str = "2026-01-01T00:00:00Z";

/// A second handle on the store of a state, for rows no tool writes yet.
trait Raw: SyncStore {
    fn sql(&self, statement: &str);
}

impl Raw for SqliteStore {
    fn sql(&self, statement: &str) {
        self.test_execute(statement).unwrap();
    }
}

impl Raw for PostgresStore {
    fn sql(&self, statement: &str) {
        self.test_execute(statement).unwrap();
    }
}

struct Case {
    state: Arc<McpState>,
    raw: Box<dyn Raw>,
    /// Part of every id, so no two runs meet in the shared erasure journal.
    run: String,
}

impl Case {
    fn subject(&self, name: &str) -> String {
        format!("{name}-{}", self.run)
    }

    /// Store one item of the subject in each bank, each under a slot of its own.
    fn own_slots(&self, subject: &str, banks: &[&str]) {
        for bank in banks {
            let slot = subject_bank_slot(self.state.kms.as_ref(), bank, subject).unwrap();
            self.state.kms.ensure_dek(&slot).unwrap();
            self.raw.sql(&format!(
                "INSERT INTO subject_bank_keys (bank_id, subject_id, slot, dek_ref, created_at)
                 VALUES ('{bank}', '{subject}', '{slot}', 'unset', 't0')"
            ));
            store_item(&self.state, &format!("{bank}-{subject}"), subject, bank);
        }
    }

    /// Whether the item [`Self::own_slots`] stored in `bank` still opens.
    fn readable(&self, bank: &str, subject: &str) -> bool {
        let id = format!("{bank}-{subject}");
        let got = call(&self.state, "get", json!({"bank": bank, "item_id": id}));
        got.to_string().contains("\"gist\":\"g\"")
    }

    /// The same state as a harness credential granted `MINE` alone sees it.
    fn bound(&self) -> McpState {
        let banks = vec![MINE.into()];
        self.state
            .with_principal(Principal::new("erase-scope".into(), Actor::Harness, banks))
    }

    fn erase(state: &McpState, subject: &str) -> Value {
        call(
            state,
            "erase_request",
            json!({"bank": MINE, "subject_id": subject, "legal_basis": "GDPR_ART_17",
                   "request_id": format!("request-{subject}"), "confirm": true}),
        )
    }

    /// Whether the copy in `OTHER` is blanked.
    fn copy_blanked(&self) -> bool {
        let rows = self.raw.journal_list_since(OTHER, 0, 10).unwrap();
        assert_eq!(rows.len(), 1);
        rows[0].content_sealed.as_deref() == Some(ERASED_SYNC_PAYLOAD)
    }
}

/// A bank on a slot of its own is erased alone by a caller bound to it.
fn a_bound_caller_erases_its_own_slot(case: &Case) {
    let subject = case.subject("both");
    case.own_slots(&subject, &[MINE, OTHER]);
    let erased = Case::erase(&case.bound(), &subject);
    assert_eq!(erased["ok"], json!(true), "{erased}");
    assert_eq!(erased["erased_banks"], json!([MINE]), "{erased}");
    assert!(!case.readable(MINE, &subject));
    assert!(case.readable(OTHER, &subject));
}

/// A subject only another bank holds, and one nobody holds, get one answer.
fn another_bank_is_not_told(case: &Case) {
    let subject = case.subject("other");
    case.own_slots(&subject, &[OTHER]);
    let held = Case::erase(&case.bound(), &subject);
    let unknown = Case::erase(&case.bound(), &case.subject("nobody"));
    assert_eq!(held["message"], json!(ERASE_SCOPE_REFUSAL), "{held}");
    assert_eq!(held.to_string(), unknown.to_string());
    assert!(case.readable(OTHER, &subject));
}

/// Both banks use the shared slot and the grant covers one: the caller gets the
/// answer for an unknown subject, and both banks keep the value.
fn a_shared_slot_outside_the_grant_is_kept(case: &Case) {
    let subject = case.subject("shared");
    case.raw.sql(&on_shared_slot(&[MINE, OTHER], &subject));
    for bank in [MINE, OTHER] {
        store_item(&case.state, &format!("{bank}-{subject}"), &subject, bank);
    }
    let held = Case::erase(&case.bound(), &subject);
    let unknown = Case::erase(&case.bound(), &case.subject("nobody"));
    assert_eq!(held["message"], json!(ERASE_SCOPE_REFUSAL), "{held}");
    assert_eq!(held.to_string(), unknown.to_string());
    assert!(case.readable(MINE, &subject) && case.readable(OTHER, &subject));
}

/// An unbound caller erases both slots, and the answer lists both banks.
fn an_unbound_caller_erases_every_slot(case: &Case) {
    let subject = case.subject("every");
    case.own_slots(&subject, &[MINE, OTHER]);
    let erased = Case::erase(&case.state, &subject);
    assert_eq!(erased["ok"], json!(true), "{erased}");
    assert_eq!(erased["erased_banks"], json!([MINE, OTHER]), "{erased}");
    assert!(!case.readable(MINE, &subject));
    assert!(!case.readable(OTHER, &subject));
}

/// A bank outside the grant holds nothing but a sync copy sealed under the shared
/// slot. The bound caller is refused and the copy stays; the unbound caller
/// erases, and the copy goes.
fn a_copy_outside_the_grant_stays(case: &Case) {
    let subject = case.subject("copy");
    case.raw.sql(&on_shared_slot(&[MINE], &subject));
    store_item(&case.state, &format!("item-{subject}"), &subject, MINE);
    let id = format!("change-{subject}");
    let row_id = composite_row_id(&[OTHER, &id]);
    let sealed = case
        .state
        .kms
        .encrypt("journal.content", &row_id, &subject, b"{}")
        .unwrap();
    case.raw
        .journal_append(&SyncJournalRow {
            seq: 0,
            sync_mutation_id: id.clone(),
            bank_id: OTHER.into(),
            entity_kind: "item".into(),
            entity_id: format!("entity-{subject}"),
            op: "upsert".into(),
            transaction_time: STAMP.into(),
            device_id: "device".into(),
            content_hash: id,
            content_sealed: Some(serde_json::to_string(&sealed).unwrap()),
            client_encrypted: false,
            admission_receipt: None,
            created_at: STAMP.into(),
            copy_owner: None,
        })
        .unwrap();

    let refused = Case::erase(&case.bound(), &subject);
    assert_eq!(refused["message"], json!(ERASE_SCOPE_REFUSAL), "{refused}");
    assert!(!case.copy_blanked());

    let erased = Case::erase(&case.state, &subject);
    assert_eq!(erased["ok"], json!(true), "{erased}");
    assert!(case.copy_blanked());
}

/// Store the first item of the subject in `THIRD`, with a credential for it.
fn first_write(case: &Case, subject: &str) -> Value {
    let banks = vec![THIRD.into()];
    let third = case
        .state
        .with_principal(Principal::new("third".into(), Actor::Harness, banks));
    let item = json!({"id": format!("late-{subject}"), "subject_id": subject, "gist": "g",
                      "snapshot": {"entity": "g", "amount": 1, "date": "2024-01-01"}});
    call(
        &third,
        "store",
        json!({"item": item, "category": "persona", "epistemic_kind": "fact", "bank": THIRD,
               "source_text": "The user has g (1 note since 2024-01-01)."}),
    )
}

/// An erasure that covers every holder also closes the shared slot, so the first
/// write of the subject in another bank is refused from then on. While a bank
/// outside the grant holds the subject, that slot stays open. The later write can
/// therefore tell the two apart, and the documentation says so; the answers to the
/// erasure do not.
fn a_later_write_tells_whether_the_shared_slot_closed(case: &Case) {
    let answer = |name: &str, holders: &[&str]| {
        let subject = case.subject(name);
        case.own_slots(&subject, holders);
        let mut erased = Case::erase(&case.bound(), &subject);
        erased.as_object_mut().unwrap().remove("request_id");
        erased["scope"] = Value::Null;
        (erased, first_write(case, &subject))
    };
    let (alone, refused) = answer("alone", &[MINE]);
    let (elsewhere, stored) = answer("elsewhere", &[MINE, OTHER]);
    assert_eq!(alone["ok"], json!(true), "{alone}");
    assert_eq!(alone, elsewhere);
    assert_eq!(refused["code"], json!("erased_subject"), "{refused}");
    assert_eq!(stored["ok"], json!(true), "{stored}");
}

/// The shared key is destroyed already and the key of the slot that is left is
/// missing: the answer is an unfinished request with the error that stopped it.
fn a_stopped_erasure_gives_its_reason(case: &Case) {
    let subject = case.subject("stopped");
    let kms = case.state.kms.as_ref();
    let slot = subject_bank_slot(kms, MINE, &subject).unwrap();
    case.raw.sql(&format!(
        "INSERT INTO subject_bank_keys (bank_id, subject_id, slot, dek_ref, created_at)
         VALUES ('{MINE}', '{subject}', '{slot}', 'elsewhere', 't0')"
    ));
    kms.ensure_dek(&subject).unwrap();
    kms.destroy_dek(&subject).unwrap();
    let stopped = Case::erase(&case.state, &subject);
    assert_eq!(
        stopped["technical_completion"],
        json!("pending"),
        "{stopped}"
    );
    let reason = stopped["unfinished_reason"].as_str().unwrap();
    assert!(reason.contains("this key store holds no key"), "{stopped}");
    assert_eq!(stopped["ok"], json!(false), "{stopped}");
    assert_eq!(stopped["code"], json!("internal"), "{stopped}");
    assert!(stopped["message"].as_str().unwrap().contains(reason));
}

/// The request covers a bank and names no subject. Its erasure of one subject is
/// done, so a retry for another subject erases nothing and says that it did not.
fn a_retry_for_another_subject_is_unfinished(case: &Case) {
    let [first, second] = [case.subject("first"), case.subject("second")];
    let request = case.subject("bank-request");
    case.own_slots(&first, &[MINE]);
    let started = call(
        &case.state,
        "subject_request_start",
        json!({"bank": MINE, "kind": "erasure", "request_id": request}),
    );
    assert_eq!(started["ok"], json!(true), "{started}");
    let retry = |subject: &str| {
        call(
            &case.state,
            "subject_request_retry",
            json!({"bank": MINE, "request_id": request, "subject_id": subject,
                   "legal_basis": "GDPR_ART_17", "confirm": true}),
        )
    };
    let erased = retry(&first);
    assert_eq!(erased["ok"], json!(true), "{erased}");
    assert!(!case.readable(MINE, &first));

    case.own_slots(&second, &[MINE]);
    let other = retry(&second);
    assert!(case.readable(MINE, &second));
    assert_eq!(other["ok"], json!(false), "{other}");
    let reason = other["unfinished_reason"].as_str().unwrap();
    assert!(reason.contains("another subject"), "{other}");
}

/// Run one scenario over a new state on `backend`.
fn run(
    backend: &str,
    url: &str,
    open: impl FnOnce(Arc<dyn DekProvider>) -> Box<dyn Raw>,
    scenario: fn(&Case),
) {
    let _serial = erase_journal_serial();
    let run = unique(backend);
    let kms_path = std::env::temp_dir().join(format!("clio-erase-scope-{run}.kms.json"));
    let state = McpState::open_with_effective(
        &McpOpenOptions {
            backend: backend.into(),
            database_url: url.into(),
            default_bank: MINE.into(),
            default_actor: Actor::Harness,
            kms_path: Some(kms_path.clone()),
            ..McpOpenOptions::default()
        },
        &json!({ "mcp": { "tool_profile": "all" } }),
    )
    .unwrap();
    let raw = open(Arc::clone(&state.kms));
    scenario(&Case { state, raw, run });
    let _ = std::fs::remove_file(kms_path);
}

fn unique(name: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!("{name}-{}-{nanos}", std::process::id())
}

const SCENARIOS: [fn(&Case); 8] = [
    a_shared_slot_outside_the_grant_is_kept,
    a_bound_caller_erases_its_own_slot,
    another_bank_is_not_told,
    an_unbound_caller_erases_every_slot,
    a_copy_outside_the_grant_stays,
    a_later_write_tells_whether_the_shared_slot_closed,
    a_stopped_erasure_gives_its_reason,
    a_retry_for_another_subject_is_unfinished,
];

#[test]
fn an_erasure_reaches_the_banks_of_the_grant_on_sqlite() {
    for scenario in SCENARIOS {
        let db = std::env::temp_dir().join(format!("clio-erase-scope-{}.db", unique("sqlite")));
        let open = |kms| -> Box<dyn Raw> { Box::new(SqliteStore::open(&db, kms).unwrap()) };
        run("sqlite", &db.to_string_lossy(), open, scenario);
        let _ = std::fs::remove_file(&db);
    }
}

#[test]
fn an_erasure_reaches_the_banks_of_the_grant_on_postgres() {
    let Some(url) = clio_store::pg_skip::pg_url_or_skip("the erasure scope test") else {
        return;
    };
    let _guard = lock_pg_test();
    for scenario in SCENARIOS {
        let schema = ScopedSchema::new(&url);
        let open =
            |kms| -> Box<dyn Raw> { Box::new(PostgresStore::open(schema.url(), kms).unwrap()) };
        run("postgres", schema.url(), open, scenario);
    }
}
