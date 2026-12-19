// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//! Number span matcher: token boundaries, signs, locales, and linear work on long input.

use super::match_number;
use crate::verify::VerifyConfig;
use serde_json::json;
use std::time::{Duration, Instant};

fn cfg() -> VerifyConfig {
    VerifyConfig::default()
}

#[test]
fn range_operands_ground_both_ends_and_the_signed_form() {
    assert_eq!(
        match_number("took 10-15 min", &json!(10), &cfg()),
        Ok((5, 7))
    );
    assert_eq!(
        match_number("took 10-15 min", &json!(15), &cfg()),
        Ok((8, 10))
    );
    assert_eq!(
        match_number("took 10-15 min", &json!(-15), &cfg()),
        Ok((7, 10))
    );
}

#[test]
fn currency_and_sign_prefixes_keep_the_earliest_start() {
    assert_eq!(match_number("cost $42", &json!(42), &cfg()), Ok((5, 8)));
    assert_eq!(
        match_number("down -$5 today", &json!(-5), &cfg()),
        Ok((5, 8))
    );
    assert_eq!(
        match_number("down -$5 today", &json!(5), &cfg()),
        Ok((6, 8))
    );
    assert_eq!(match_number("$$-$7", &json!(7), &cfg()), Ok((3, 5)));
}

#[test]
fn a_digit_run_suffix_is_not_a_separate_number() {
    assert!(match_number("in 2026", &json!(26), &cfg()).is_err());
    assert!(match_number("ran 10 laps", &json!(0), &cfg()).is_err());
    assert!(match_number("1,234 users", &json!(234), &cfg()).is_err());
    assert_eq!(
        match_number("1,234 users", &json!(1234), &cfg()),
        Ok((0, 5))
    );
}

/// Master grounded each later number of a separated list by rescanning from
/// every char. Linear scanning must keep that: a run that is not one
/// well-formed number is a list, and each group grounds its own value.
#[test]
fn each_number_of_a_separated_list_grounds() {
    let eu = VerifyConfig {
        comma_grouping: false,
        ..VerifyConfig::default()
    };
    for config in [cfg(), eu] {
        assert_eq!(
            match_number("on 19.12.2026 we", &json!(2026), &config),
            Ok((9, 13))
        );
        assert_eq!(
            match_number("on 19.12.2026 we", &json!(12), &config),
            Ok((6, 8))
        );
    }
    assert_eq!(
        match_number("host 10.0.0.5 up", &json!(5), &cfg()),
        Ok((12, 13))
    );
    assert_eq!(match_number("v1.2.3 out", &json!(3), &cfg()), Ok((5, 6)));
    assert_eq!(match_number("1.5,2.5", &json!(2.5), &cfg()), Ok((4, 7)));
    assert_eq!(match_number("10..15", &json!(15), &cfg()), Ok((4, 6)));
    assert_eq!(match_number("1,2,3", &json!(3), &cfg()), Ok((4, 5)));
    assert_eq!(
        match_number("scores 3,7,9", &json!(9), &cfg()),
        Ok((11, 12))
    );
    assert_eq!(match_number("down -5,6 now", &json!(6), &cfg()), Ok((8, 9)));
}

/// A well-formed number is one value: its groups and its fraction ground
/// nothing, also before a sentence stop.
#[test]
fn groups_of_a_well_formed_number_do_not_ground() {
    assert!(match_number("price 3.50", &json!(50), &cfg()).is_err());
    assert!(match_number("1,234,567 rows.", &json!(567), &cfg()).is_err());
    assert!(match_number("total 1,234.5.", &json!(234), &cfg()).is_err());
    let eu = VerifyConfig {
        comma_grouping: false,
        ..VerifyConfig::default()
    };
    assert!(match_number("1.234,56 €", &json!(56), &eu).is_err());
    assert_eq!(match_number("1,2,3", &json!(3), &eu), Ok((4, 5)));
}

#[test]
fn locale_and_string_snapshot_values() {
    let eu = VerifyConfig {
        comma_grouping: false,
        ..VerifyConfig::default()
    };
    assert_eq!(
        match_number("price 1.234,56 €", &json!("1234.56"), &eu),
        Ok((6, 14))
    );
    assert_eq!(
        match_number("about 2.5 kg", &json!(" 2.5 "), &cfg()),
        Ok((6, 9))
    );
    let loose = VerifyConfig {
        number_tolerance: 0.1,
        ..VerifyConfig::default()
    };
    assert_eq!(
        match_number("about 2.55 kg", &json!(2.5), &loose),
        Ok((6, 10))
    );
}

#[test]
fn refuses_bad_snapshot_values_and_missing_numbers() {
    assert!(match_number("1", &json!(true), &cfg()).is_err());
    assert!(match_number("1", &json!("nope"), &cfg()).is_err());
    assert!(match_number("no digits + - $ here", &json!(1), &cfg()).is_err());
    assert!(match_number("", &json!(1), &cfg()).is_err());
}

/// One long digit run, or a long run of sign and currency marks, made the old
/// scanner rescan to the end of the run from every position (about n * n / 2
/// chars). Each char must be scanned a bounded number of times.
#[test]
fn long_digit_and_prefix_runs_finish_fast() {
    for source in [
        "1".repeat(200_000),
        "$".repeat(200_000),
        format!("{}5", "$".repeat(200_000)),
        "-$".repeat(100_000),
        "1.".repeat(100_000),
        "-1,22,".repeat(40_000),
    ] {
        let started = Instant::now();
        assert!(match_number(&source, &json!(7), &cfg()).is_err());
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "number match took {:?} on {} chars",
            started.elapsed(),
            source.len()
        );
    }
}
