// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that each incomplete or refused state
//! closes nothing unsafe: an unknown family link, an open copy action, a changed
//! request scope, a damaged journal, and an offline local peer each return their
//! named state instead of a full closure or an unsafe restore.
//!
//! ## Owns
//! - The five incomplete or refused states and their named returns
//! - The assertions that no full closure and no unsafe restore follows
//! - The concurrent two-local-peer closure refusal on both backends
//!
//! ## Does not own
//! - The request ledger and journal state model (see `clio-compliance`)
//! - The shared request environment and the refusal assertions (see
//!   `refusals_test_support`)
//! - The CLI driver and the Postgres gate (see `cli_test_support` and `support_pg_test_support`)
//!
//! ## Boundary
//!
//! Changes to which incomplete states this claim proves should normally require
//! changes here. Changes to the request ledger should not.
//!
//! Keep this module focused on the refused-and-incomplete claim.

use crate::case_fixtures::{
    BANK, CONTROL_ITEM, CONTROL_MARKER, CONTROL_SUBJECT, DENIED_ITEM, DENIED_MARKER,
    DENIED_SUBJECT, open_pg, open_sqlite, seed_pg, seed_sqlite, write_item,
};
use crate::peer_process_test_support::{Peer, live_then_offline};
use crate::peer_test_support::{assert_no_peer_named, assert_peer_slots};
use crate::refusals_test_support::{
    Env, assert_damaged_journal_refusal, assert_forbidden, assert_open_copy,
    assert_scope_change_refusal, ok, seed_done_path,
};
use crate::scenario_all_bank_peer::install_key;
use crate::support_pg_test_support::{lock_pg, pg_url, postgres_reachable, require_postgres};
use crate::support_test_support::{
    Readback, archive_sqlite_with_authority, current_authority, readback,
};
use clio::store::{DurableRequestStore, PeerActionStore, ScopedSchema, Store};
use clio_compliance::subject_request_store_wiring::record_to_row;
use clio_compliance::{
    PeerEnablement, RegisterOutcome, RequestCommand, RequestKind, RequestScope,
    SubjectRequestLedger, initialize_new_empty, snapshot_peers,
};
use serde_json::json;

const DENIED: [(&str, &str, &str); 1] = [(DENIED_ITEM, DENIED_SUBJECT, DENIED_MARKER)];
const CONTROL: [(&str, &str, &str); 1] = [(CONTROL_ITEM, CONTROL_SUBJECT, CONTROL_MARKER)];
const DAMAGED: &[u8] = b"{\"schema_version\":1,\"deployment_id\":\"truncated\"}";
/// The bank a CLI request command binds to when the caller names none, so a
/// request opened by `request-start` without `--bank` lives here.
const DEFAULT_CLI_BANK: &str = "default";
/// The store surface the two-peer arm drives on either backend.
trait PeerStore: Store + DurableRequestStore + PeerActionStore {}
impl<T: Store + DurableRequestStore + PeerActionStore> PeerStore for T {}

/// The changed-scope, open-copy, and unknown-family-link refusals: the request
/// closes nothing and its stored state stays open.
fn refuse_scope_copy_close(env: &Env, request: &str, store: &dyn DurableRequestStore) {
    ok(&env.start(request, DENIED_SUBJECT), "request-start");
    // The scope the request is bound to: the scope the refusal is measured
    // against.
    let bound = env.status(request);
    assert_eq!(
        bound["scope"]["Subject"]["subject_id"],
        json!(DENIED_SUBJECT),
        "the request is bound to the denied subject: {bound}"
    );
    assert_scope_change_refusal(&env.start(request, CONTROL_SUBJECT));
    let status = env.status(request);
    assert_eq!(status["state"], json!("InProgress"), "open");
    assert_eq!(
        status["scope"], bound["scope"],
        "the refused scope change left the stored scope alone: {status}"
    );
    seed_done_path(store, request, "erasure");
    let copy = env.command("request-copy", &copy_rest(request));
    ok(&copy, "request-copy");
    let close = env.command("request-close", &close_rest(request, DEFAULT_CLI_BANK));
    assert_forbidden(&close);
    assert_open_copy(&close);
    assert_eq!(env.status(request)["request_outcome"], json!("open"));
    let inventory = env.inventory();
    assert_eq!(inventory["complete"], json!(false), "incomplete scope");
    let rows = inventory["rows"].as_array().expect("the inventory rows");
    // The production's unknown case: a family with no subject link, the named
    // gap that says the link is unknown, and the open state that gap forces.
    let unknown = rows
        .iter()
        .find(|row| row["subject_link"].is_null() && !row["gap"].is_null())
        .expect("one family link is unknown");
    assert_eq!(
        unknown["open"],
        json!(true),
        "the unknown family link stays open: {unknown}"
    );
    // The link the ledger does know, so the unknown row above is a real
    // unknown and not a link the ledger never reports at all.
    let linked = rows
        .iter()
        .find(|row| row["family"] == json!("items"))
        .expect("the ledger names the items family");
    assert_eq!(
        linked["subject_link"],
        json!("items.subject_id"),
        "the items family carries its subject link: {linked}"
    );
}
fn copy_rest(request: &str) -> String {
    format!(
        "--actor harness --copy-id copy-{request} --request-id {request} --custody caller \
         --owner harness --required-action erase --state pending"
    )
}
fn close_rest(request: &str, bank: &str) -> String {
    format!("--actor harness --bank {bank} --request-id {request} --product-path erasure")
}
fn register_required_peers<S: DurableRequestStore + PeerActionStore>(
    store: &S,
    request: &str,
    peers: &[&str],
    bank: &str,
) {
    let mut ledger = SubjectRequestLedger::new();
    let scope = RequestScope::Subject {
        bank_id: BANK.to_owned(),
        subject_id: DENIED_SUBJECT.to_owned(),
    };
    let outcome = ledger
        .register_with_enablement(
            request,
            RequestKind::Erasure,
            &scope,
            PeerEnablement::Required,
            peers,
            &[bank],
        )
        .expect("register");
    assert_eq!(outcome, RegisterOutcome::Opened, "fresh opens");
    ledger
        .apply(request, &RequestCommand::Begin)
        .expect("start");
    let record = ledger.record(request).expect("record").clone();
    store.save(&record_to_row(&record)).expect("persist");
    snapshot_peers(store, &record).expect("snapshot peers");
}
/// T04 concurrent two-local-peer arm: two live serve peers both hold the bank
/// across the erasure, so closure waits for both, and the erased copy never
/// returns while both peers are present.
fn two_live_peers<S: PeerStore>(env: &Env, request: &str, open: impl Fn() -> S) {
    {
        let store = open();
        write_item(&store, DENIED_ITEM, DENIED_SUBJECT, DENIED_MARKER);
        write_item(&store, CONTROL_ITEM, CONTROL_SUBJECT, CONTROL_MARKER);
        register_required_peers(&store, request, &["peer-a", "peer-b"], BANK);
    }
    let _a = Peer::start(
        &env.scratch.join("peer-a"),
        &env.journal,
        &env.backups,
        &[BANK],
    );
    let _b = Peer::start(
        &env.scratch.join("peer-b"),
        &env.journal,
        &env.backups,
        &[BANK],
    );
    let tail = format!(
        "--request-id {request} --subject-id {DENIED_SUBJECT} --legal-basis GDPR_ART_17 \
         --confirm --actor harness --bank {BANK}"
    );
    let retried = env.command("request-retry", &tail);
    let answer = String::from_utf8_lossy(&retried.stderr);
    assert_eq!(retried.status.code(), Some(1), "{answer}");
    assert!(answer.contains("still open"), "{answer}");
    let held = format!("--request-id {request} --bank {BANK}");
    let first = env.value("request-status", &held);
    assert_eq!(first["technical_completion"], json!("pending"), "{first}");
    assert!(
        first["pending_operator_actions"]
            .as_array()
            .is_some_and(|actions| !actions.is_empty()),
        "{first}"
    );
    let peers = env.value("peer-status", &held);
    assert_peer_slots(&peers, &["peer-a", "peer-b"]);
    assert_eq!(peers["peer-a"], json!("pending"), "peer a holds a copy");
    assert_eq!(peers["peer-b"], json!("pending"), "peer b holds a copy");
    // The closure this arm is named for: the product path is done, so the two
    // live peers are what hold the closure open.
    {
        let store = open();
        seed_done_path(&store, request, "erasure");
    }
    let close = env.command("request-close", &close_rest(request, BANK));
    assert_forbidden(&close);
    assert_open_copy(&close);
    let status = env.value("request-status", &held);
    assert_eq!(
        status["request_outcome"],
        json!("open"),
        "the two live peers hold the closure open: {status}"
    );
    assert_eq!(
        status["state"],
        json!("InProgress"),
        "the request stays open"
    );
    let store = open();
    assert_eq!(
        readback(&store, CONTROL_ITEM),
        Readback::Readable,
        "control"
    );
    assert_ne!(readback(&store, DENIED_ITEM), Readback::Readable, "denied");
}
#[test]
fn scenario_refusals_incomplete_peers_disabled_sqlite() {
    let env = Env::new("refusals-core");
    seed_sqlite(env.path(), &env.kms, &DENIED);
    seed_sqlite(env.path(), &env.kms, &CONTROL);
    let store = open_sqlite(env.path(), &env.kms);
    refuse_scope_copy_close(&env, "req-core", &store);
    // A damaged journal refuses the restore route before any placement.
    let sdb = env.scratch.join("source/clio.db");
    let skms = env.scratch.join("source/clio.kms.json");
    seed_sqlite(&sdb, &skms, &DENIED);
    initialize_new_empty(&env.journal).expect("initialize the journal");
    let auth = Some(current_authority(&env.journal));
    let a = archive_sqlite_with_authority(&env.backups, &sdb, &skms, "dmg", auth);
    let tdb = env.scratch.join("target/clio.db");
    let tkms = env.scratch.join("target/clio.kms.json");
    seed_sqlite(&tdb, &tkms, &CONTROL);
    std::fs::write(&env.journal, DAMAGED).expect("plant the damaged journal");
    // The restore targets the store the assertions below read, so the refusal
    // is measured against the store the restore would have placed into.
    assert_damaged_journal_refusal(&env.restore(&tkms, &a.id, &tdb));
    let target = open_sqlite(&tdb, &tkms);
    assert_eq!(
        readback(&target, CONTROL_ITEM),
        Readback::Readable,
        "control readable"
    );
    assert_eq!(
        readback(&target, DENIED_ITEM),
        Readback::Absent,
        "no unsafe restore"
    );

    let peers = env.peer_status("req-core");
    assert_no_peer_named(&peers);
}
#[test]
fn scenario_refusals_incomplete_peers_disabled_postgres() {
    let base = pg_url();
    if !require_postgres(postgres_reachable(&base)) {
        return;
    }
    let _guard = lock_pg();
    let target = ScopedSchema::new(&base);
    let env = Env::postgres("refusals-core-pg", target.url());
    seed_pg(env.db(), &env.kms, &DENIED);
    seed_pg(env.db(), &env.kms, &CONTROL);
    let store = open_pg(env.db(), &env.kms);
    refuse_scope_copy_close(&env, "req-core-pg", &store);
    let peers = env.peer_status("req-core-pg");
    assert_no_peer_named(&peers);
}
/// The offline required peer stays pending, and the request closes nothing.
#[test]
fn scenario_refusals_incomplete_offline_peer() {
    let env = Env::new("refusals-peer");
    seed_sqlite(env.path(), &env.kms, &DENIED);
    let request = "req-offline-peer";
    let peer_label = "peer-offline-a";
    {
        let store = open_sqlite(env.path(), &env.kms);
        register_required_peers(&store, request, &[peer_label], BANK);
    }

    // A real local peer process, spawned and bound, then taken offline: the
    // offline window. The live peer answers the wire; once offline it refuses
    // it. No CLI verb enables a peer, so the frozen set is registered here over
    // the same durable store the CLI reads.
    let mut live = Peer::start(
        &env.scratch.join("peer"),
        &env.journal,
        &env.backups,
        &[BANK],
    );
    live_then_offline(&mut live, &env.scratch, BANK);
    let held = format!("--request-id {request} --bank {BANK}");
    assert_eq!(
        env.value("peer-status", &held)[peer_label],
        json!("pending"),
        "peer stays pending"
    );

    let store = open_sqlite(env.path(), &env.kms);
    seed_done_path(&store, request, "erasure");
    let close = env.command("request-close", &close_rest(request, BANK));
    assert_forbidden(&close);
    assert_open_copy(&close);

    let retry = format!("{held} --actor harness");
    ok(&env.command("peer-retry", &retry), "peer-retry");
    assert_eq!(
        env.value("peer-status", &held)[peer_label],
        json!("pending"),
        "still pending"
    );
}
/// The same refused request states on loopback Postgres.
#[test]
fn scenario_refusals_incomplete_postgres() {
    let base = pg_url();
    if !require_postgres(postgres_reachable(&base)) {
        return;
    }
    let _guard = lock_pg();
    let target = ScopedSchema::new(&base);
    let env = Env::postgres("refusals-pg", target.url());
    ok(&env.start("req-pg", DENIED_SUBJECT), "request-start");
    assert_scope_change_refusal(&env.start("req-pg", CONTROL_SUBJECT));
    assert_eq!(
        env.inventory()["complete"],
        json!(false),
        "the scope is incomplete"
    );
}
/// The concurrent two-local-peer closure refusal on SQLite.
#[test]
fn scenario_refusals_incomplete_two_live_peers_sqlite() {
    let mut env = Env::new("refusals-two-peer");
    let (key, _key_guard) = install_key(env.scratch.join("clio.key"));
    env.key = Some(key);
    two_live_peers(&env, "req-two-peer", || open_sqlite(env.path(), &env.kms));
}
/// The concurrent two-local-peer closure refusal on loopback Postgres.
#[test]
fn scenario_refusals_incomplete_two_live_peers_postgres() {
    let base = pg_url();
    if !require_postgres(postgres_reachable(&base)) {
        return;
    }
    let _guard = lock_pg();
    let target = ScopedSchema::new(&base);
    let mut env = Env::postgres("refusals-two-peer-pg", target.url());
    let (key, _key_guard) = install_key(env.scratch.join("clio.key"));
    env.key = Some(key);
    two_live_peers(&env, "req-two-peer-pg", || open_pg(env.db(), &env.kms));
}
