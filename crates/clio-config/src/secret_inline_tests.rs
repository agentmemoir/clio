// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0

use super::*;

const PW: &str = "Pw-VAL54-q7Z";

fn scrubbed(raw: &str) -> String {
    let out = scrub_inline_secrets(raw);
    assert!(!out.contains(PW), "the secret survived scrubbing");
    assert_eq!(
        scrub_inline_secrets(&out),
        out,
        "scrub is not a fixed point"
    );
    out
}

#[test]
fn a_url_password_in_prose_is_scrubbed() {
    let out = scrubbed(&format!("db is postgres://admin:{PW}@db.internal/prod ok"));
    assert_eq!(out, "db is postgres://***@db.internal/prod ok");
}

#[test]
fn the_words_after_an_address_in_prose_are_kept() {
    let out = scrubbed(&format!(
        "see https://example.com/r?password={PW} then call Bob"
    ));
    assert_eq!(
        out,
        "see https://example.com/r?password=[REDACTED] then call Bob"
    );
}

#[test]
fn a_json_quoted_key_is_scrubbed() {
    let out = scrubbed(&format!("config was {{\"password\": \"{PW}\"}}"));
    assert_eq!(out, "config was {\"password\": \"[REDACTED]\"}");
    scrubbed(&format!("{{'api_key':'{PW}'}}"));
}

#[test]
fn an_authorization_header_keeps_its_scheme_and_loses_the_credential() {
    let out = scrubbed(&format!("Authorization: Bearer {PW}"));
    assert_eq!(out, "Authorization: Bearer [REDACTED]");
    let out = scrubbed(&format!("authorization: Basic {PW}"));
    assert_eq!(out, "authorization: Basic [REDACTED]");
    let out = scrubbed(&format!("Authorization: {PW}"));
    assert_eq!(out, "Authorization: [REDACTED]");
}

#[test]
fn a_quoted_authorization_value_is_scrubbed_whole() {
    let out = scrubbed(&format!("{{\"Authorization\": \"Bearer {PW}\"}}"));
    assert_eq!(out, "{\"Authorization\": \"[REDACTED]\"}");
}

#[test]
fn a_space_before_the_separator_is_scrubbed() {
    assert_eq!(
        scrubbed(&format!("password : {PW}")),
        "password : [REDACTED]"
    );
    assert_eq!(scrubbed(&format!("token\t= {PW}")), "token\t= [REDACTED]");
}

#[test]
fn a_hyphenated_marker_is_scrubbed() {
    assert_eq!(scrubbed(&format!("API-KEY: {PW}")), "API-KEY: [REDACTED]");
    assert_eq!(
        scrubbed(&format!("private-key={PW}")),
        "private-key=[REDACTED]"
    );
}

#[test]
fn the_held_shapes_still_scrub_and_plain_prose_stays() {
    assert_eq!(scrubbed(&format!("password: {PW}")), "password: [REDACTED]");
    assert_eq!(scrubbed(&format!("API_KEY={PW}")), "API_KEY=[REDACTED]");
    assert_eq!(scrubbed(&format!("token:{PW}")), "token:[REDACTED]");
    let plain = "the bearer of news; passwordless login; https://example.com/a";
    assert_eq!(scrub_inline_secrets(plain), plain);
    let user_only = "see https://alice@example.com/x";
    assert_eq!(scrub_inline_secrets(user_only), user_only);
}

#[test]
fn an_unclosed_quote_masks_to_the_end_of_the_line() {
    let out = scrubbed(&format!("password: \"{PW} more\nnext line"));
    assert_eq!(out, "password: \"[REDACTED]\nnext line");
}

#[test]
fn an_escaped_quote_inside_a_quoted_value_does_not_end_it() {
    let out = scrubbed(&format!("password: \"ab\\\"cd-{PW}\""));
    assert_eq!(out, "password: \"[REDACTED]\"");
    let out = scrubbed(&format!("{{\"password\": \"ab\\\"cd-{PW}\"}}"));
    assert_eq!(out, "{\"password\": \"[REDACTED]\"}");
}

#[test]
fn json_escaped_inside_a_string_is_scrubbed() {
    let out = scrubbed(&format!("body={{\\\"password\\\":\\\"{PW}\\\"}}"));
    assert_eq!(out, "body={\\\"password\\\":\\\"[REDACTED]\\\"}");
}

/// Adjacent, nested, empty and multi-byte shapes, each with its exact output.
#[test]
fn crowded_text_scrubs_to_the_exact_output() {
    for (raw, want) in [
        (
            "Api-Key: a1 API_KEY=b2 apikey c3",
            "Api-Key: [REDACTED] API_KEY=[REDACTED] apikey c3",
        ),
        (
            "authorization: bearer  t1 token=x",
            "authorization: bearer  [REDACTED] token=[REDACTED]",
        ),
        (
            "authorization: \"bearer\" tail",
            "authorization: \"bearer\"[REDACTED]",
        ),
        ("authorization: bearer", "authorization: bearer"),
        (
            "token: [REDACTED] secret: [REDACTED]x",
            "token: [REDACTED] secret: [REDACTED]",
        ),
        ("token=password=token= b", "token=[REDACTED] b"),
        ("token=\"\" dek='' password:", "token=\"\" dek='' password:"),
        (
            "dek:\tdek:\n credential = é日 dek",
            "dek:\t[REDACTED]\n credential = [REDACTED] dek",
        ),
        (
            "tokentokensecret:v private-key-token=w",
            "tokentokensecret:[REDACTED] private-key-token=[REDACTED]",
        ),
        (
            "secret=\"a\\é\" password='it\\'s' z",
            "secret=\"[REDACTED]\" password='[REDACTED]' z",
        ),
        (
            "token: postgres://u:p@h.example.com/db, http://k:s@i.example.com",
            "token: [REDACTED] http://***@i.example.com",
        ),
    ] {
        assert_eq!(scrub_inline_secrets(raw), want, "from {raw:?}");
    }
}

/// The scan is linear in the text: 64 KiB of nothing but marker words, and a
/// text where each marker has a value to mask, both scrub quickly.
#[test]
fn a_long_text_of_marker_words_scrubs_quickly() {
    let words = "dek ".repeat(16 * 1024);
    let pairs = "dek:a ".repeat(8 * 1024);
    let started = std::time::Instant::now();
    assert_eq!(scrub_inline_secrets(&words), words);
    assert_eq!(
        scrub_inline_secrets(&pairs),
        "dek:[REDACTED] ".repeat(8 * 1024)
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "scrub took {:?}",
        started.elapsed()
    );
}

#[test]
fn a_backslash_at_the_end_of_a_line_does_not_carry_the_value_over() {
    let out = scrubbed(&format!("password: \"{PW}\\\nnext line"));
    assert_eq!(out, "password: \"[REDACTED]\nnext line");
}
