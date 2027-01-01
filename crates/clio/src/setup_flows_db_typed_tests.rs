// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of the typed route into an existing
//! Postgres: the field defaults, the advanced settings, the password channels,
//! the blame step-back, and the attempt cap.
//!
//! ## Owns
//! - Typed-route behavior under test for `setup_flows_db_typed`
//!
//! ## Does not own
//! - Which database route is chosen (see `setup_flows_db_tests`)
//! - The routes that reach a plan (see `setup_flows_db_tests`)
//! - The field checks themselves (see `setup_validate_tests`)
//! - Production logic under test
//!
//! ## Boundary
//!
//! Changes to the typed route's fields or its connection loop should normally
//! update tests here. Changes to the route choice should not require changes
//! here.
//!
//! Keep this module focused on the typed route.

use crate::setup_preview_fixtures::{Harness, SERVICES, TYPED, TYPED_BY_FLAG};

#[test]
fn a_remote_host_defaults_to_verify_full_and_this_machine_to_prefer() {
    let remote = Harness::fresh()
        .with_secrets(&["pw"])
        .typing(TYPED)
        .typing(SERVICES)
        .run();
    let local = Harness::fresh()
        .with_secrets(&["pw"])
        .typing("3\n2\n127.0.0.1\n5432\nclio\n\n\nn\n")
        .typing(SERVICES)
        .run();
    let ssl_of = |run: &crate::setup_preview_fixtures::Run| {
        run.answers()
            .database
            .as_ref()
            .expect("a plan")
            .plan
            .ssl
            .as_str()
            .to_owned()
    };
    assert_eq!(ssl_of(&remote), "verify-full", "{}", remote.out);
    assert_eq!(ssl_of(&local), "prefer", "{}", local.out);
}

#[test]
fn the_database_name_defaults_to_the_username() {
    let run = Harness::fresh()
        .with_secrets(&["pw"])
        .typing(TYPED)
        .typing(SERVICES)
        .run();
    let plan = &run.answers().database.as_ref().expect("a plan").plan;
    assert!(plan.address.contains("/clio?"), "{}", plan.address);
}

#[test]
fn an_advanced_setting_the_flag_names_is_still_written() {
    // What the block collected is reachable by flag, and the flag is checked
    // against the same table the block used, so a value the driver would refuse
    // is refused here too — before anything is written, not after.
    let run = Harness::fresh()
        .with_secrets(&["pw"])
        .flags([
            ("database", "existing"),
            ("database-connect", "typed"),
            ("database-host", "db.example.com"),
            ("database-port", "5432"),
            ("database-name", "clio"),
            ("database-user", "clio"),
            ("database-password", "pw"),
            ("database-ssl", "prefer"),
            ("database-option", "options=-c%20k1"),
        ])
        .typing(SERVICES)
        .run();
    let plan = &run.answers().database.as_ref().expect("a plan").plan;
    assert_eq!(plan.extra.len(), 1, "{:?}", plan.extra);
    assert_eq!(plan.extra[0].name, "options");
    // The flag's value is already percent-encoded, and the address encodes it once
    // more — so the stored address carries `%2520` where the flag carried `%20`.
    // Asserted on the double-encoded form because that is what the driver reads
    // back, and a single round of encoding here would hand Postgres a value with a
    // literal `%20` in it.
    assert!(
        plan.address.contains("options=-c%2520k1"),
        "{}",
        plan.address
    );
}

#[test]
fn an_advanced_setting_the_driver_would_refuse_is_refused_by_flag() {
    // The same table, the same refusal, without the thirteen questions. An
    // operator who reaches for a flag is an operator who can be told why.
    let reason = Harness::fresh()
        .flags([
            ("database", "existing"),
            ("database-connect", "typed"),
            ("database-host", "db.example.com"),
            ("database-port", "5432"),
            ("database-name", "clio"),
            ("database-user", "clio"),
            ("database-password", "pw"),
            ("database-ssl", "prefer"),
            ("database-option", "target_session_attrs=sideways"),
        ])
        .typing(SERVICES)
        .expect_refusal();
    assert!(reason.contains("target_session_attrs"), "{reason}");
}

#[test]
fn a_repeatable_option_flag_appends_rather_than_replacing() {
    let run = Harness::fresh()
        .flags([
            ("database", "existing"),
            ("database-connect", "typed"),
            ("database-host", "db.example.com"),
            ("database-port", "5432"),
            ("database-name", "clio"),
            ("database-user", "clio"),
            ("database-password", "pw"),
            ("database-ssl", "prefer"),
            ("database-option", "options=-c%20k1\napplication_name=clio"),
        ])
        .typing(SERVICES)
        .run();
    let plan = &run.answers().database.as_ref().expect("a plan").plan;
    assert_eq!(plan.extra.len(), 2, "{:?}", plan.extra);
    assert!(
        plan.address.contains("application_name=clio"),
        "{}",
        plan.address
    );
}

#[test]
fn a_root_certificate_with_a_verifying_mode_is_written() {
    // The typed route's root certificate is a flag, and a verifying mode is the
    // only one that uses it. The flag reaches the address, percent-encoded the
    // way the rest of the value is.
    let run = Harness::fresh()
        .flags([
            ("database", "existing"),
            ("database-connect", "typed"),
            ("database-host", "db.example.com"),
            ("database-port", "5432"),
            ("database-name", "clio"),
            ("database-user", "clio"),
            ("database-password", "pw"),
            ("database-ssl", "verify-full"),
            ("database-ssl-rootcert", "/etc/ca.pem"),
        ])
        .typing(SERVICES)
        .run();
    let plan = &run.answers().database.as_ref().expect("a plan").plan;
    assert!(
        plan.address.contains("sslrootcert=%2Fetc%2Fca.pem"),
        "{}",
        plan.address
    );
}

#[test]
fn a_root_certificate_with_a_non_verifying_mode_is_refused() {
    // A mode that does not check the certificate cannot use a root, so the flag
    // is refused by name rather than carried into an address that ignores it.
    let reason = Harness::fresh()
        .flags([
            ("database", "existing"),
            ("database-connect", "typed"),
            ("database-host", "db.example.com"),
            ("database-port", "5432"),
            ("database-name", "clio"),
            ("database-user", "clio"),
            ("database-password", "pw"),
            ("database-ssl", "disable"),
            ("database-ssl-rootcert", "/etc/ca.pem"),
        ])
        .typing(SERVICES)
        .expect_refusal();
    assert!(reason.contains("--database-ssl-rootcert"), "{reason}");
    assert!(reason.contains("checks the certificate"), "{reason}");
}

#[test]
fn the_typed_password_never_reaches_the_output() {
    let secret = "correct horse battery staple";
    let run = Harness::fresh()
        .with_secrets(&[secret])
        .typing(TYPED)
        .typing(SERVICES)
        .run();
    assert!(
        !run.out.contains(secret),
        "the password leaked: {}",
        run.out
    );
    assert!(
        !run.err.contains(secret),
        "the password leaked: {}",
        run.err
    );
    assert!(run.out.contains("Password:"), "{}", run.out);
}

#[test]
fn a_failed_test_returns_to_the_blamed_field_and_says_which_one() {
    // The route is answered by flag, so the re-ask has nothing to ask and the test
    // is about the message and the single retry rather than about a rewind. The
    // probe fails once, so the second attempt is the success case.
    let run = Harness::fresh()
        .database_fails_times(1, "password authentication failed for user \"clio\"")
        .flags(TYPED_BY_FLAG)
        .typing(SERVICES)
        .run();
    assert!(
        run.out.contains("The server blamed Username or password."),
        "{}",
        run.out
    );
    assert!(
        run.out.contains("That question will be asked again"),
        "{}",
        run.out
    );
    assert_eq!(
        run.out.matches("Testing the connection").count(),
        2,
        "one failure and one retry, no more: {}",
        run.out
    );
}

#[test]
fn a_credentials_failure_re_asks_the_username_as_well_as_the_password() {
    // A server that refuses a login does not say which half was wrong and cannot,
    // so the wizard asks for both. Re-asking only the password would send an
    // operator whose username was the typo to fix the one thing that was right.
    let run = Harness::fresh()
        .database_fails_times(1, "password authentication failed for user \"clio\"")
        .with_secrets(&["pw", "pw"])
        .typing(TYPED)
        .typing("clio\n\n")
        .typing(SERVICES)
        .run();
    assert!(
        run.out.contains("The server blamed Username or password."),
        "{}",
        run.out
    );
    // Counted on the prompt, not on the word, so the blame message that names
    // the field does not make a re-ask look like it happened.
    assert_eq!(
        run.out.matches("Username: ").count(),
        2,
        "the username must be asked again, not kept: {}",
        run.out
    );
}

#[test]
fn a_failed_test_keeps_the_fields_below_the_blamed_one_as_defaults() {
    // The port is blamed, so the host, the username, and the name keep their
    // answers and the run finishes on the second attempt with a new port. The
    // route is answered by flag precisely so the re-ask needs no input here.
    let run = Harness::fresh()
        .database_fails_times(1, "connection refused")
        .flags(TYPED_BY_FLAG)
        .flag("database-port", "5555")
        // The advanced question is still asked, because this is an interactive
        // run with the fields answered by flag rather than by keyboard.
        .typing(format!("n\n{SERVICES}"))
        .run();
    let plan = &run.answers().database.as_ref().expect("a plan").plan;
    assert!(
        plan.address.contains("@db.example.com:5555"),
        "the address should carry the new port: {}",
        plan.address
    );
    assert!(run.out.contains("The server blamed Port."), "{}", run.out);
}

#[test]
fn three_failures_produce_the_refusal_and_name_the_field() {
    let reason = Harness::fresh()
        .database_fails("name or service not known")
        // The advanced block is still asked because this is an interactive run, so
        // its question is answered and the three service questions follow it.
        .flags(TYPED_BY_FLAG)
        .typing(format!("n\n{SERVICES}"))
        .expect_refusal();
    assert!(reason.contains("the connection failed 3 times"), "{reason}");
    assert!(reason.contains("blaming Host"), "{reason}");
    assert!(reason.contains("nothing was written"), "{reason}");
}

#[test]
fn a_typed_password_comes_from_the_environment_when_the_flag_is_absent() {
    let secret = "sk-db-env-secret-0123456789";
    let run = Harness::fresh()
        .non_interactive()
        .with_env("CLIO_DATABASE_PASSWORD", secret)
        .flags([
            ("database", "existing"),
            ("database-connect", "typed"),
            ("database-host", "db.example.com"),
            ("database-port", "5432"),
            ("database-name", "clio"),
            ("database-user", "clio"),
            ("database-ssl", "prefer"),
            ("embed", "local"),
            ("rerank", "skip"),
            ("extract", "skip"),
        ])
        .run();
    let plan = &run.answers().database.as_ref().expect("a plan").plan;
    assert!(plan.address.contains(secret), "{}", plan.address);
    assert!(
        !run.out.contains(secret),
        "the password leaked: {}",
        run.out
    );
}

#[test]
fn a_typed_password_flag_wins_over_the_environment() {
    let run = Harness::fresh()
        .non_interactive()
        .with_env("CLIO_DATABASE_PASSWORD", "sk-db-env-secret-0123456789")
        .flags([
            ("database", "existing"),
            ("database-connect", "typed"),
            ("database-host", "db.example.com"),
            ("database-port", "5432"),
            ("database-name", "clio"),
            ("database-user", "clio"),
            ("database-password", "sk-db-flag-secret-0123456789"),
            ("database-ssl", "prefer"),
            ("embed", "local"),
            ("rerank", "skip"),
            ("extract", "skip"),
        ])
        .run();
    let plan = &run.answers().database.as_ref().expect("a plan").plan;
    assert!(plan.address.contains("sk-db-flag-secret-0123456789"));
    assert!(!plan.address.contains("sk-db-env-secret-0123456789"));
}
