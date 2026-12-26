// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the archive verdicts on key slot names and
//! sync copies that the archive's own claims cannot vouch for.
//!
//! ## Owns
//! - The verdicts on slot rows, pair slots, and unowned copies
//!
//! ## Does not own
//! - The archive contents and verdict helpers (`restore_authority_slots_tests`
//!   owns those)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on what an archive claims about its key slots.

use super::restore_authority_slots_tests::{
    Contents, OF_A, OF_B, SHARED_IN_A, SUBJECT, assert_verdicts,
};
use clio_compliance::AuthorityRefusal;

/// A `subject_bank_keys` row may name only the subject's shared slot or the
/// name the archive's tag makes for the pair. A row that names the live shared
/// slot of another subject no longer hides that key: the denial of the shared
/// slot refuses the archive, and with a denial of another bank the row itself
/// refuses as an unknown member.
#[test]
fn a_row_that_names_another_subjects_live_key_is_refused() {
    let contents = Contents {
        shared: Some(true),
        raw_rows: &[("c", "x", SUBJECT)],
        ..Contents::default()
    };
    assert_verdicts(
        contents,
        &[
            (SHARED_IN_A, Err(AuthorityRefusal::DeniedSubject)),
            (OF_B, Err(AuthorityRefusal::UnknownMember)),
        ],
    );
}

/// Two rows a write never records — a junk slot and the live shared slot of
/// another subject — divert an item of the denied bank away from the live
/// shared key. The archive refuses rather than reading them: the live shared
/// key counts for the denial that reaches it, and the rows themselves are
/// unknown members under a denial of another bank.
#[test]
fn rows_that_name_no_slot_of_their_pair_are_refused() {
    let contents = Contents {
        items: &["a"],
        shared: Some(true),
        raw_rows: &[("a", SUBJECT, "junk"), ("c", "x", SUBJECT)],
        ..Contents::default()
    };
    assert_verdicts(
        contents,
        &[
            (SHARED_IN_A, Err(AuthorityRefusal::DeniedSubject)),
            (OF_B, Err(AuthorityRefusal::UnknownMember)),
        ],
    );
}

/// A row may name the subject's shared slot: that is what a bank without a
/// slot of its own records, and the archive restores as before.
#[test]
fn a_row_may_name_its_subjects_shared_slot() {
    let contents = Contents {
        items: &["a"],
        shared: Some(true),
        raw_rows: &[("a", SUBJECT, SUBJECT)],
        ..Contents::default()
    };
    let refused = Err(AuthorityRefusal::DeniedSubject);
    assert_verdicts(contents, &[(OF_A, refused), (OF_B, Ok(()))]);
}

/// A pair slot with no row is unknown while its name carries the store's own
/// tag, and also when the key store records no tag at all: a store whose
/// writes refuse every id of that shape cannot have recorded the name as a
/// subject, so no denial can reach it through a subject id.
#[test]
fn a_pair_slot_without_a_row_is_unknown_also_without_the_store_tag() {
    let contents = Contents {
        items: &["a"],
        own: &[("a", true)],
        tag: None,
        ..Contents::default()
    };
    assert_verdicts(contents, &[(OF_A, Err(AuthorityRefusal::UnknownMember))]);
}

/// The name of a pair slot carries the random tag of its key store. In an
/// archive whose writes refuse every id of that shape, a pair slot named under
/// another store's tag is refused rather than read as an ordinary subject.
#[test]
fn a_pair_slot_of_another_store_tag_is_refused_when_the_archive_names_slot_pairs() {
    let contents = Contents {
        items: &["a"],
        foreign: &[("a", true)],
        ..Contents::default()
    };
    assert_verdicts(contents, &[(OF_A, Err(AuthorityRefusal::UnknownMember))]);
}

/// A sync copy that records no owner can be content of any subject of its
/// bank, so a denial of one bank refuses a copy of that bank when the archive
/// still holds a usable key of the subject, whatever the denial's generation:
/// an archive taken after the erasure claims it too.
#[test]
fn a_denial_of_one_bank_refuses_an_unowned_copy_of_that_bank() {
    let contents = Contents {
        items: &["b"],
        shared: Some(true),
        journal: Some("a"),
        ..Contents::default()
    };
    let refused = Err(AuthorityRefusal::DeniedSubject);
    assert_verdicts(contents, &[(OF_A, refused), ((Some("c"), &["c"]), Ok(()))]);
}

/// The copy can be made readable only through a usable key of the subject the
/// archive carries: with none left, the archive of the erased bank restores.
#[test]
fn an_unowned_copy_of_a_denied_bank_restores_without_a_usable_key() {
    let contents = Contents {
        items: &["b"],
        shared: Some(false),
        journal: Some("a"),
        ..Contents::default()
    };
    assert_verdicts(contents, &[(OF_A, Ok(()))]);
}

/// An archive without a key member carries no tag to check a row's slot name
/// against and no usable key the row could divert, so its rows are read as
/// before and the bank-scoped verdicts hold.
#[test]
fn the_rows_of_an_archive_without_a_key_member_are_read_as_before() {
    let contents = Contents {
        items: &["a"],
        rows: &["a"],
        raw_rows: &[("c", "x", SUBJECT)],
        keyless: true,
        ..Contents::default()
    };
    assert_verdicts(
        contents,
        &[
            (OF_A, Err(AuthorityRefusal::UnprovenReference)),
            (OF_B, Ok(())),
        ],
    );
}
