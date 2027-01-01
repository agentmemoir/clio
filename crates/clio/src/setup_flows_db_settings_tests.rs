// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the connection settings a route
//! still asks or refuses: the SSL choice warning, the advanced block staying
//! off, and the managed route's password rules.
//!
//! ## Owns
//! - The connection settings under test for `setup_flows_db`
//!
//! ## Does not own
//! - The typed route's fields, advanced settings, and connection retries (see
//!   `setup_flows_db_typed_tests`)
//! - The routes that reach a plan (see `setup_flows_db_tests`)
//! - The refusals and the attempt cap (see `setup_flows_db_refusal_tests`)
//! - Production logic under test
//!
//! ## Boundary
//!
//! Changes to the settings left on the route questions should normally update
//! tests here. Changes to which route is chosen should not require changes here.
//!
//! Keep this module focused on the settings inside one connection string.

use crate::setup_preview_fixtures::{Harness, SERVICES, TYPED};
use serde_json::json;

#[test]
fn choosing_encrypt_no_verify_warns_at_the_choice_and_is_recorded() {
    // Option 4 at the SSL question is the deliberate no-check mode. The run must
    // say, at the point of choice, what it does and does not protect against, and
    // the plan must carry the mode so status can report it afterwards.
    let run = Harness::fresh()
        .with_secrets(&["pw"])
        .typing("3\n2\ndb.example.com\n5432\nclio\n\n4\n")
        .typing(SERVICES)
        .run();
    assert!(
        run.out.contains("does not check the server certificate"),
        "the warning is printed at the choice: {}",
        run.out
    );
    let plan = &run.answers().database.as_ref().expect("a plan").plan;
    assert_eq!(plan.ssl.as_str(), "encrypt-no-verify");
}

#[test]
fn the_advanced_block_is_off_by_default() {
    let run = Harness::fresh()
        .with_secrets(&["pw"])
        .typing(TYPED)
        .typing(SERVICES)
        .run();
    let plan = &run.answers().database.as_ref().expect("a plan").plan;
    assert!(plan.extra.is_empty(), "{:?}", plan.extra);
    assert!(
        !plan.address.contains("application_name"),
        "{}",
        plan.address
    );
}

#[test]
fn a_typed_run_asks_no_advanced_questions() {
    // The block was thirteen questions between the operator and a working
    // install, and everything it collected is reachable by flag. This pins the
    // absence: the typed route is the six fields and the connection test, and a
    // block that came back would put thirteen questions back in front of
    // everyone to serve the rare operator who wants them.
    let run = Harness::fresh()
        .with_secrets(&["pw"])
        .typing(TYPED)
        .typing(SERVICES)
        .run();
    let plan = &run.answers().database.as_ref().expect("a plan").plan;
    assert!(
        plan.extra.is_empty(),
        "no block was asked: {:?}",
        plan.extra
    );
    assert!(
        !run.out.contains("target_session_attrs"),
        "the block's own field names must not appear: {}",
        run.out
    );
}

#[test]
fn a_managed_run_writes_an_address_with_no_password() {
    // The managed route asks nothing about a password any more, so a stored
    // address that used to carry one changes nothing: the new plan is
    // passwordless whatever the config held before. That is what stops a later
    // run from invalidating a database that is already working.
    let run = Harness::fresh()
        .with_effective(json!({
            "store": { "database_url": "postgres://clio:stored-value@127.0.0.1:5432/clio?sslmode=prefer" }
        }))
        .typing(crate::setup_preview_fixtures::MANAGED)
        .typing(SERVICES)
        .run();
    let plan = &run.answers().database.as_ref().expect("a plan").plan;
    assert!(
        !plan.address.contains("stored-value"),
        "the managed address carries no password: {}",
        plan.address
    );
    assert!(
        !plan.address.contains("stored-value"),
        "the stored password does not survive into the new address: {}",
        plan.address
    );
    assert!(
        plan.address.starts_with("postgres://clio@"),
        "{}",
        plan.address
    );
}

#[test]
fn the_managed_route_refuses_a_password_flag() {
    let reason = Harness::fresh()
        .flag("database-password", "settings-password-0123456789")
        .typing(crate::setup_preview_fixtures::MANAGED)
        .typing(SERVICES)
        .expect_refusal();
    assert!(
        reason.contains("--database-password"),
        "the refusal has to name the flag: {reason}"
    );
    assert!(
        reason.contains("managed"),
        "the refusal has to name the route it does not apply to: {reason}"
    );
}
