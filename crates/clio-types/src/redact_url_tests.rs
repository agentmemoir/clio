// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing that every way to write a password
//! into an address or a connection string is masked.
//!
//! ## Owns
//! - The userinfo, query parameter, and `key=value` keyword forms
//! - The exact output around a mask, and the linear running time
//!
//! ## Does not own
//! - Which surfaces call the redactor
//!
//! ## Boundary
//!
//! A new password form should normally require a case here.

use super::redact_url_credentials;

#[test]
fn a_password_parameter_is_masked_and_the_others_are_kept() {
    assert_eq!(
        redact_url_credentials(
            "postgres://u@h:5432/db?sslmode=verify-full&password=s3cr3t&connect_timeout=5"
        ),
        "postgres://u@h:5432/db?sslmode=verify-full&password=***&connect_timeout=5"
    );
    assert_eq!(
        redact_url_credentials("postgresql:///db?host=h&password=s3cr3t"),
        "postgresql:///db?host=h&password=***"
    );
}

#[test]
fn every_spelling_of_the_parameter_name_is_masked() {
    for name in [
        "password",
        "PassWord",
        "pass%77ord",
        "%70%61%73%73%77%6F%72%64",
        "sslpassword",
    ] {
        assert_eq!(
            redact_url_credentials(&format!("postgres://h/db?{name}=s3cr3t")),
            format!("postgres://h/db?{name}=***")
        );
    }
}

#[test]
fn a_delimiter_inside_a_password_parameter_does_not_end_it() {
    for password in [
        "pa ss", "pa\"ss", "pa'ss", "pa#ss", "pa?ss", "pa@ss", "p/a@ss",
    ] {
        assert_eq!(
            redact_url_credentials(&format!("postgres://h/db?password={password}")),
            "postgres://h/db?password=***",
            "{password}"
        );
    }
    // With a port, the `@` also reads as the end of a userinfo: one wider mask.
    assert_eq!(
        redact_url_credentials("postgres://h:5432/db?password=pa@ss"),
        "postgres://***"
    );
}

#[test]
fn a_userinfo_password_and_a_parameter_password_are_both_masked() {
    assert_eq!(
        redact_url_credentials("postgres://u:one@h/db?password=two"),
        "postgres://***@h/db?password=***"
    );
    assert_eq!(
        redact_url_credentials("postgres://u:pa&password=ss@h/db"),
        "postgres://***"
    );
}

#[test]
fn every_address_in_a_message_loses_its_parameter_password() {
    assert_eq!(
        redact_url_credentials(
            "from `postgres://h1/x?password=one&a=1`\nto postgres://h2/y?password=two"
        ),
        "from `postgres://h1/x?password=***&a=1`\nto postgres://h2/y?password=***"
    );
}

#[test]
fn a_keyword_connection_string_loses_its_password() {
    for (raw, want) in [
        (
            "host=h password=s3cr3t user=u",
            "host=h password=*** user=u",
        ),
        ("password=s3cr3t", "password=***"),
        ("host=h PASSWORD = s3cr3t", "host=h PASSWORD = ***"),
        ("host=h\tpassword\t=\ns3cr3t", "host=h\tpassword\t=\n***"),
        ("password='s3 cr3t' host=h", "password='***' host=h"),
        ("password='s3\\' cr3t' host=h", "password='***' host=h"),
        ("password=\"s3 cr3t\" host=h", "password=\"***\" host=h"),
        (
            "password=\\\"s3 cr3t\\\" host=h",
            "password=\\\"***\\\" host=h",
        ),
        ("password=s3\\ cr3t host=h", "password=*** host=h"),
        ("host=h password='s3 cr3t", "host=h password='***"),
        ("sslpassword=s3cr3t", "sslpassword=***"),
        ("host='h'password=s3cr3t", "host='h'password=***"),
        ("--db=password=s3cr3t", "--db=password=***"),
    ] {
        assert_eq!(redact_url_credentials(raw), want, "from {raw:?}");
    }
}

#[test]
fn text_with_no_password_passes_through() {
    for plain in [
        "password authentication failed for user \"clio\"",
        "new_password=kept",
        "host=h password=",
        "postgres://h/db?password=",
        "postgres://h/db?sslmode=disable",
        "a password",
    ] {
        assert_eq!(redact_url_credentials(plain), plain);
    }
}

#[test]
fn repeated_password_parameters_and_keywords_redact_quickly() {
    let query = format!("a://h/{}", "?password=x".repeat(8 * 1024));
    let keywords = "password='".repeat(8 * 1024);
    let started = std::time::Instant::now();
    assert_eq!(redact_url_credentials(&query), "a://h/?password=***");
    assert!(redact_url_credentials(&keywords).starts_with("password='***'"));
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(2), "took {took:?}");
}

#[test]
fn every_address_password_is_redacted_whole() {
    // An `@` inside the password ends the userinfo only at the last `@`.
    assert_eq!(
        redact_url_credentials("postgres://user:pa@ss@host/db"),
        "postgres://***@host/db"
    );
    // Every address in one message is redacted, not just the first.
    assert_eq!(
        redact_url_credentials("from `mysql://a:one@h1/x` to postgres://b:two@h2:5432/y?s=1"),
        "from `mysql://***@h1/x` to postgres://***@h2:5432/y?s=1"
    );
    // A user name alone and text with no address pass through.
    for plain in [
        "postgres://clio@host/db",
        "no address here",
        "https://h/p@x:y",
    ] {
        assert_eq!(redact_url_credentials(plain), plain);
    }
}

/// A password may hold a delimiter a parser would stop at; none of it may show.
#[test]
fn a_password_holding_a_delimiter_is_redacted() {
    for password in [
        "pa?ss",
        "p/ssword",
        "pa#ss",
        "p@ss/word",
        "pa'ss",
        "pa\"ss",
        "pa ss",
        "pa<ss",
    ] {
        let url = format!("postgres://ops:{password}@db/am");
        assert_eq!(
            redact_url_credentials(&url),
            "postgres://***@db/am",
            "the password in the address must be redacted"
        );
    }
    assert_eq!(
        redact_url_credentials("postgres://a.example,postgres://ops:secret@db/am"),
        "postgres://a.example,postgres://***@db/am"
    );
    let plain = "cannot reach postgres://db:5432 for admin@a.example";
    assert_eq!(redact_url_credentials(plain), plain);
}

/// Listed, nested and cut addresses, each with its exact output.
#[test]
fn crowded_addresses_redact_to_the_exact_output() {
    for (raw, want) in [
        (
            "a://u:p@h,b://v:q@i, c://w@j",
            "a://***@h,b://***@i, c://w@j",
        ),
        ("a://u:p x@h , b://v:q@i", "a://***@h , b://***@i"),
        ("a://u:99 x@h", "a://u:99 x@h"),
        ("a://b://u:p@h", "a://***@h"),
        ("://u:p@h,://v:q@i", "://***@i"),
        ("a://u:p,,b,://c@d", "a://***@d"),
        (
            "a://[::1]:x y@h `b://u:p\"q@h>",
            "a://[::1]:x y@h `b://***@h>",
        ),
        ("a://é:日@h,\nb://u:p", "a://***@h,\nb://u:p"),
    ] {
        assert_eq!(redact_url_credentials(raw), want, "from {raw:?}");
    }
}

/// The scan is linear in the text: commas with no address after them, and
/// addresses whose password is cut with no `@` after it, both read quickly.
#[test]
fn a_long_text_of_commas_or_cut_addresses_redacts_quickly() {
    let commas = format!("a://{}", ",".repeat(64 * 1024));
    let cut = "a://u:x ".repeat(8 * 1024);
    let started = std::time::Instant::now();
    assert_eq!(redact_url_credentials(&commas), commas);
    assert_eq!(redact_url_credentials(&cut), cut);
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(2), "took {took:?}");
}
