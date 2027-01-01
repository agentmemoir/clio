// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the database questions: the three
//! routes and the two hand-over routes.
//!
//! ## Owns
//! - Database-flow behavior under test for `setup_flows_db`
//!
//! ## Does not own
//! - The typed route's fields, advanced settings, and connection retries (see
//!   `setup_flows_db_typed_tests`)
//! - The field defaults and the managed password rules (see
//!   `setup_flows_db_settings_tests`)
//! - Navigation (see `setup_steps_tests`)
//! - The preview (see `setup_review_tests`)
//! - Production logic under test
//!
//! ## Boundary
//!
//! Changes to which database questions are asked should normally update tests
//! here. Changes to navigation should not require changes here.
//!
//! Keep this module focused on the database group.

use crate::setup_preview_fixtures::{Harness, MANAGED, SERVICES, SQLITE, TYPED_BY_FLAG};
use crate::setup_steps::Answers;
use serde_json::Value;

fn entries_of(answers: &Answers) -> Vec<(String, Value)> {
    crate::setup_preview::planned_entries(answers)
}

#[test]
fn the_managed_route_writes_the_backend_and_the_address_together() {
    let run = Harness::fresh().typing(MANAGED).typing(SERVICES).run();
    let entries = entries_of(run.answers());
    let paths: Vec<&str> = entries.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(paths[..2], ["backend", "store.database_url"]);
    assert_eq!(entries[0].1, serde_json::json!("postgres"));
    // The host, the port, the user, and the name are all Clio's to pick on this
    // route, so the address is asserted on the shape of the choice rather than on
    // a value. The port in particular is picked at run time from the range that is
    // actually free, so pinning it would fail on any machine whose preferred port is
    // taken — and the host is this machine's loopback either way.
    //
    // The userinfo is the user name alone: the managed database has no password.
    let address = entries[1].1.as_str().expect("an address");
    assert!(
        address.starts_with("postgres://clio@127.0.0.1:"),
        "a managed address names a host and a port Clio picked, with no password: {address}"
    );
    assert!(
        address.contains("/clio?") && address.contains("sslmode="),
        "the name and the SSL mode travel with the address: {address}"
    );
    // A managed run starts the database container, and only it for local models.
    assert!(run.view().will_start.contains(&"postgres"), "{}", run.out);
}

#[test]
fn the_sqlite_route_writes_the_file_as_the_address_and_names_it_separately() {
    // `store.database_url` is the address for both backends — for SQLite the
    // address is the file — so it is written either way. `store.sqlite_path` is
    // the second copy, and it exists so switching back to Postgres has a path to
    // remove rather than leaving a stale one behind.
    let run = Harness::fresh().typing(SQLITE).typing(SERVICES).run();
    let entries = entries_of(run.answers());
    let paths: Vec<&str> = entries.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        paths[..3],
        ["backend", "store.database_url", "store.sqlite_path"],
        "{entries:?}"
    );
    assert_eq!(entries[0].1, serde_json::json!("sqlite"));
    assert_eq!(entries[1].1, entries[2].1, "the two copies must agree");
    // A file needs no container at all. The local model sidecars are a separate
    // decision this run made, so the invariant is about the database and not
    // about the whole list.
    assert!(
        !run.view().will_start.contains(&"postgres"),
        "a SQLite install must not start a database container: {:?}",
        run.view().will_start
    );
}
#[test]
fn both_hand_over_routes_reach_the_same_entries_for_the_same_server() {
    // The typed route is answered by flag, with `prefer` spelled out so it agrees
    // with the pasted string rather than defaulting to `require` for a remote
    // host. Same server, same mode, same config.
    let pasted = Harness::fresh()
        .with_secrets(&["postgres://clio:pw@db.example.com:5432/clio?sslmode=prefer"])
        .typing("3\n1\n")
        .typing(SERVICES)
        .run();
    let typed = Harness::fresh()
        .flags(TYPED_BY_FLAG)
        .typing(format!("n\n{SERVICES}"))
        .run();
    let database_of = |run: &crate::setup_preview_fixtures::Run| {
        entries_of(run.answers())
            .into_iter()
            .filter(|(path, _)| path.starts_with("backend") || path.starts_with("store."))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        database_of(&pasted),
        database_of(&typed),
        "the two routes must not produce different configs for the same server\n--- pasted ---\n{}\n--- typed ---\n{}",
        pasted.out,
        typed.out
    );
}

#[test]
fn a_managed_run_asks_nothing_about_a_password() {
    // The script is six lines because the managed route has no password
    // question at all — there is no password to ask about. A script with a
    // seventh would be a different wizard.
    let run = Harness::fresh()
        .with_secrets(&["pw"])
        .typing(MANAGED)
        .typing(SERVICES)
        .run();
    assert!(!run.out.contains("Password:"), "{}", run.out);
}
