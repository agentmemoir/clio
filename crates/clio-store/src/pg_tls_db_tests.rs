// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the store's connector against a
//! running Postgres: which modes connect, and which are refused.
//!
//! ## Owns
//! - `disable` and `prefer` reaching a server that offers no TLS
//! - `verify-full` and `encrypt-no-verify` being refused by such a server, and
//!   not retried
//! - A database without `vector` reporting a value rather than an error
//! - The failures that must not be retried, and the error text one produces
//!
//! The shared server uses trust authentication and has no password, so no test
//! here can provoke an authentication refusal. Refusals that the server still
//! names — a database that does not exist, a bad address, a client-side TLS
//! refusal — carry the same meaning to the code under test, because the driver
//! reports all of them as a database error or a client refusal.
//!
//! ## Does not own
//! - Reading a connection string (`pg_tls_tests` owns that)
//! - The probe's report against a healthy server (`pg_probe_tests` owns that)
//! - Store schema or query behavior
//! - The shared test-database guard (`pg_lock` owns it)
//!
//! ## Boundary
//!
//! Changes to the connector decision or the probe should normally require
//! changes here. Changes to the parse should not require changes here.

use crate::db_url::postgres_url_from_env;
use crate::pg_fixtures::{ScratchDatabase, url_for_database, url_with_query};
use crate::pg_lock::lock_pg_test;
use crate::pg_probe::{
    PROBE_ATTEMPTS, PROBE_RETRY_DELAY, probe, probe_once, probe_within, retry_until_ready,
};
use crate::pg_tls::connect;
use std::time::Duration;

#[test]
fn disable_and_prefer_both_reach_a_plain_server() {
    let _guard = lock_pg_test();
    for mode in ["disable", "prefer"] {
        let mut client = connect(&url_with_query(&format!("sslmode={mode}")))
            .unwrap_or_else(|e| panic!("sslmode={mode} must reach a plain server: {e}"));
        let one: i32 = client
            .query_one("SELECT 1", &[])
            .unwrap_or_else(|e| panic!("query after sslmode={mode}: {e}"))
            .get(0);
        assert_eq!(one, 1, "sslmode={mode}");
    }
}

#[test]
fn verify_full_against_a_plain_server_is_the_drivers_tls_refusal() {
    let _guard = lock_pg_test();
    let url = url_with_query("sslmode=verify-full");
    let text = match connect(&url) {
        Ok(_) => panic!("a plain server cannot satisfy verify-full"),
        Err(err) => err.to_string(),
    };
    // The server's own answer, not a timeout and not a failure to open the
    // socket: this is a decision the server made after the connection opened.
    assert!(
        text.contains("does not support TLS"),
        "expected the server's TLS refusal, got: {text}"
    );
    // A handshake failure is on the list of things not worth repeating, and the
    // attempt count is what proves the list still matches this driver's wording.
    let (_, report) = retry_until_ready(3, || probe_once(&url), || {})
        .expect_err("a plain server cannot satisfy verify-full");
    assert_eq!(report.made, 1, "a TLS refusal must not be retried");
}

#[test]
fn encrypt_no_verify_still_needs_a_server_that_offers_tls() {
    let _guard = lock_pg_test();
    // The mode skips the certificate check, not the encryption: a server that
    // refuses TLS cannot satisfy it either.
    let url = url_with_query("sslmode=encrypt-no-verify");
    let text = match connect(&url) {
        Ok(_) => panic!("a plain server cannot satisfy encrypt-no-verify"),
        Err(err) => err.to_string(),
    };
    assert!(
        text.contains("does not support TLS"),
        "expected the server's TLS refusal, got: {text}"
    );
}

#[test]
fn prefer_with_direct_negotiation_is_refused_by_the_driver() {
    let _guard = lock_pg_test();
    // The driver is the one that knows this combination is meaningless, so its
    // message is what the operator reads.
    let text = match connect(&url_with_query("sslmode=prefer&sslnegotiation=direct")) {
        Ok(_) => panic!("prefer and direct cannot be combined"),
        Err(err) => err.to_string(),
    };
    assert!(text.contains("sslnegotiation=direct"), "{text}");
    assert!(text.contains("prefer"), "{text}");
}

#[test]
fn a_refusal_the_server_names_says_why_and_is_not_retried() {
    let _guard = lock_pg_test();
    // A database that does not exist, not a wrong password. The managed database
    // uses trust authentication and has no password, so it can no longer refuse
    // a credential — and a test that still reached for a wrong password would
    // connect, not fail. This refusal is the same thing to the code under test:
    // the server answered, so the driver reports a database error, and an
    // answered refusal is never worth repeating.
    let url = url_for_database("no_such_database_for_this_test");

    let (reason, report) = retry_until_ready(3, || probe_once(&url), || {})
        .expect_err("a database that does not exist does not connect");

    // The server's own reason, not the driver's bare placeholder.
    assert!(
        reason.contains("does not exist"),
        "expected the server's reason"
    );
    assert!(
        !reason.contains("db error"),
        "the bare placeholder must not be what the operator reads"
    );
    // A server that answered is not a server that is still starting, so the
    // attempt count is read rather than inferred from elapsed time.
    assert_eq!(report.made, 1, "an answered refusal must not be retried");
}

#[test]
fn a_server_refusal_for_a_hidden_address_gives_the_code_alone() {
    let _guard = lock_pg_test();
    // The `@` in the query hides the address; the server's reason quotes the
    // database name, which in such a string can be a piece of a password.
    let url = url_for_database("no_such_database_for_this_test");
    let mark = if url.contains('?') { '&' } else { '?' };
    let reason = match connect(&format!("{url}{mark}application_name=a@b")) {
        Ok(_) => panic!("a database that does not exist does not connect"),
        Err(err) => err.to_string(),
    };
    assert!(reason.contains("SQLSTATE 3D000"), "{reason}");
    assert!(!reason.contains("no_such_database"), "{reason}");
}

#[test]
fn a_missing_host_is_a_configuration_failure_and_is_not_retried() {
    let _guard = lock_pg_test();
    let (reason, report) = retry_until_ready(3, || probe_once("postgres://u@/clio"), || {})
        .expect_err("no host is not a connection");
    // The driver's own wording, and the reason under it: an operator reading
    // "invalid configuration: both host and hostaddr are missing" knows what to
    // type next, and reading only the first half would not tell them.
    assert!(
        reason.contains("invalid configuration"),
        "the driver must name the invalid configuration"
    );
    assert!(
        reason.contains("missing"),
        "the reason must name what is missing"
    );
    assert_eq!(report.made, 1, "a bad address must not be retried");
}

#[test]
fn a_database_without_the_extension_is_a_value_not_an_error() {
    let _guard = lock_pg_test();
    let mut admin = connect(&postgres_url_from_env()).expect("admin connect");
    let scratch = ScratchDatabase::create(&mut admin, "novector");
    drop(admin);

    let report = probe(&url_for_database(&scratch.name))
        .expect("a database without pgvector still connects");
    assert!(!report.has_vector, "the fresh database has no extension");
    assert!(
        !report.server_version.is_empty(),
        "{:?}",
        report.server_version
    );
}

#[test]
fn a_refused_socket_is_retried_and_the_last_reason_is_reported() {
    let _guard = lock_pg_test();
    // A port nothing is listening on is the failure the retry window exists for:
    // a container that has just started refuses the socket for a while and
    // accepts it a moment later.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a closed port");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    let url = format!("postgres://clio:clio@127.0.0.1:{port}/clio?connect_timeout=2");

    // The attempt count is read, not measured: this drives the real loop with a
    // pause that does not pause, so the number of tries is a fact rather than
    // something inferred from how long the call took.
    let (reason, report) = retry_until_ready(3, || probe_once(&url), || {})
        .expect_err("nothing is listening, so no attempt can succeed");

    assert_eq!(report.made, 3, "a refused socket must be retried");
    assert_eq!(report.last, reason, "the last reason is the one reported");
    // The reason is the one an operator can act on: the server is not there.
    assert!(
        reason.contains("postgres connect"),
        "the reason must name the postgres connect failure"
    );
}

#[test]
fn a_url_the_driver_refuses_never_opens_a_socket() {
    let _guard = lock_pg_test();
    // The driver rejects the string before any address is resolved, so this is a
    // parse failure rather than a connection failure. It is reported, and it is
    // not retried: nothing about it can change between attempts.
    for bad in [
        "postgres://clio:clio@127.0.0.1:notaport/clio",
        "postgres://clio:clio@[::1/clio",
        "not a connection string at all",
    ] {
        let (reason, report) =
            retry_until_ready(3, || probe_once(bad), || {}).expect_err("the driver refuses it");
        assert!(
            reason.contains("postgres url is not usable"),
            "the driver must reject the url"
        );
        assert_eq!(report.made, 1, "{bad} must fail on the first attempt");
    }
}

#[test]
fn a_refused_socket_reaches_the_operator_with_the_attempt_count() {
    let _guard = lock_pg_test();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a closed port");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    let url = format!("postgres://clio:clio@127.0.0.1:{port}/clio?connect_timeout=2");

    // Three attempts and no pause, so the retry path runs without a test that
    // sits out the shipped fifteen-second window.
    let reason = probe_within(&url, 3, Duration::ZERO)
        .expect_err("nothing is listening, so no attempt can succeed");

    // An operator who waited on a container that never answered needs to be told
    // the probe tried and gave up, not left reading a bare refusal.
    assert!(
        reason.contains("gave up after 3 attempts"),
        "the wait must say how hard the probe tried: {reason}"
    );
    assert!(
        reason.contains("postgres connect"),
        "the reason must name the postgres connect failure"
    );
}

#[test]
fn a_settled_failure_is_reported_without_an_attempt_count() {
    let _guard = lock_pg_test();
    // A missing host is refused before a socket is opened, so the probe gives up
    // on the first try. There is no wait to account for, and claiming one would
    // send the operator looking for a container that was never involved.
    let reason = probe_within("postgres://u@/clio", 3, Duration::ZERO)
        .expect_err("no host is not a connection");
    assert!(
        !reason.contains("gave up after"),
        "a first-attempt failure has no wait to report: {reason}"
    );
    assert!(
        reason.contains("invalid configuration"),
        "the driver must name the invalid configuration"
    );
}

#[test]
fn the_retry_window_is_bounded() {
    // Nothing here connects: this is the arithmetic of the loop, so a future
    // edit that widened the window or dropped the bound would show up.
    // A constant, so the guard is decided when the crate is built rather than
    // when the test runs: changing the window fails the build, not one run.
    const {
        assert!(PROBE_ATTEMPTS > 1, "one attempt is not a retry");
    }
    let window = PROBE_RETRY_DELAY * (PROBE_ATTEMPTS - 1);
    assert!(
        window <= Duration::from_secs(30),
        "the setup wait must stay under half a minute, got {window:?}"
    );
}
