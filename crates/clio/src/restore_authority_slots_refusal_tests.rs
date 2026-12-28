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

use super::super::classify_archive;
use super::super::restore_authority_test_support::{
    Scratch, authority, build_postgres_archive, build_sqlite_archive, deployment_salt, sqlite_file,
};
use super::restore_authority_slots_tests::{
    Contents, OF_A, OF_B, SHARED_IN_A, SHARED_IN_B, SUBJECT, assert_verdicts,
};
use clio_compliance::{AuthorityRefusal, MemberFacts};

/// A `subject_bank_keys` row may name only the subject's shared slot or a slot
/// of its own bank and subject. A row that names the live shared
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

/// The slot of bank `a` and the subject in a key store with another tag.
const SLOT_UNDER_OTHER_TAG: &str = "__clio_subject_bank_key_v1:another-tag:1:a:s";

/// A database reached through two key stores, or through a replaced one, keeps
/// rows with the tag of the store that made them. Such a row names the slot of
/// its own bank and subject, so the archive follows the denials of that pair
/// while the slot holds a key, and restores when it is destroyed or absent.
#[test]
fn a_row_may_name_the_slot_of_its_pair_under_any_tag() {
    for tag in [Some("tag-1"), None] {
        let destroyed = Contents {
            items: &["a"],
            raw_rows: &[("a", SUBJECT, SLOT_UNDER_OTHER_TAG)],
            foreign: &[("a", false)],
            tag,
            ..Contents::default()
        };
        let absent = Contents {
            foreign: &[],
            ..destroyed
        };
        assert_follows_its_pair(Contents {
            foreign: &[("a", true)],
            ..destroyed
        });
        assert_verdicts(destroyed, &[(OF_A, Ok(())), (OF_B, Ok(()))]);
        assert_verdicts(absent, &[(OF_A, Ok(())), (OF_B, Ok(()))]);
    }
}

/// A row that names the slot of another subject, or of the same subject in
/// another bank, is refused under any tag too.
#[test]
fn a_row_that_names_the_slot_of_another_pair_under_any_tag_is_refused() {
    const OTHER_SUBJECT: &[(&str, &str, &str)] = &[("a", "x", SLOT_UNDER_OTHER_TAG)];
    const OTHER_BANK: &[(&str, &str, &str)] = &[("c", SUBJECT, SLOT_UNDER_OTHER_TAG)];
    for raw_rows in [OTHER_SUBJECT, OTHER_BANK] {
        let contents = Contents {
            raw_rows,
            foreign: &[("a", true)],
            ..Contents::default()
        };
        assert_verdicts(
            contents,
            &[
                (OF_A, Err(AuthorityRefusal::DeniedSubject)),
                (OF_B, Err(AuthorityRefusal::UnknownMember)),
            ],
        );
    }
}

/// The verdict on a live slot of bank `a` with the subject: it follows the
/// denials of its bank and subject.
fn assert_follows_its_pair(contents: Contents) {
    let refused = Err(AuthorityRefusal::DeniedSubject);
    assert_verdicts(
        contents,
        &[
            (OF_A, refused),
            (SHARED_IN_A, refused),
            (OF_B, Ok(())),
            (SHARED_IN_B, Ok(())),
        ],
    );
}

/// The name of a slot of a bank and subject tells whose key it is, also when the
/// payload has no `subject_bank_keys` table, or one without its slot column, and
/// the key store records no tag or another one.
#[test]
fn a_live_pair_slot_without_a_slot_table_follows_the_denials_of_its_pair() {
    for slot_table in [None, Some(&["bank_id", "subject_id"][..])] {
        let bare = Contents {
            slot_table,
            ..Contents::default()
        };
        assert_follows_its_pair(Contents {
            own: &[("a", true)],
            tag: None,
            ..bare
        });
        assert_follows_its_pair(Contents {
            foreign: &[("a", true)],
            ..bare
        });
    }
}

/// With the table, a slot that no row names follows its pair the same way,
/// whatever tag its name carries.
#[test]
fn a_live_pair_slot_without_a_row_follows_the_denials_of_its_pair() {
    let own = Contents {
        own: &[("a", true)],
        ..Contents::default()
    };
    assert_follows_its_pair(own);
    assert_follows_its_pair(Contents { tag: None, ..own });
    assert_follows_its_pair(Contents {
        foreign: &[("a", true)],
        ..Contents::default()
    });
}

/// A destroyed slot of a bank and subject is content-free with or without a row,
/// so a denial of its pair does not refuse the archive.
#[test]
fn a_destroyed_pair_slot_without_a_row_is_content_free() {
    let contents = Contents {
        own: &[("a", false)],
        foreign: &[("a", false)],
        ..Contents::default()
    };
    assert_verdicts(contents, &[(OF_A, Ok(())), (OF_B, Ok(()))]);
}

/// The key of a pair slot that no row names is a usable key of its subject, so an
/// unowned copy of a denied bank refuses the archive that holds it.
#[test]
fn an_unowned_copy_of_a_denied_bank_is_refused_by_a_pair_slot_without_a_row() {
    let contents = Contents {
        own: &[("b", true)],
        journal: Some("a"),
        ..Contents::default()
    };
    let refused = Err(AuthorityRefusal::DeniedSubject);
    assert_verdicts(contents, &[(OF_A, refused), ((Some("c"), &["c"]), Ok(()))]);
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

/// A graph link that gives no subject does not tell whose it is, so it counts as
/// one without an owner, as it does for an erasure. So does a sealed dead letter of
/// an item or a task. A journal row of these kinds that names items alone does not.
#[test]
fn a_copy_that_names_items_alone_has_the_owner_an_erasure_reads() {
    let columns = ["bank_id", "entity_kind", "content_sealed", "copy_owner"];
    let letter_columns = ["bank_id", "envelope_json", "copy_owner"];
    for (kind, owner, journal_unknown, letter_unknown) in [
        (
            "assoc_edge",
            r#"{"subjects":[],"items":["i-1"]}"#,
            true,
            true,
        ),
        ("assoc_edge", r#"{"subjects":[],"items":[]}"#, true, true),
        (
            "assoc_edge",
            r#"{"subjects":["x"],"items":["i-1"]}"#,
            false,
            false,
        ),
        ("item", r#"{"subjects":[],"items":["i-1"]}"#, false, true),
        (
            "item",
            r#"{"subjects":["x"],"items":["i-1"]}"#,
            false,
            false,
        ),
        ("task", r#"{"subjects":[],"items":["i-1"]}"#, false, true),
        ("triple", r#"{"subjects":[],"items":[]}"#, false, false),
        ("item", r#"{"subjects":1}"#, true, true),
    ] {
        let scratch = Scratch::new("slots-items-alone");
        let salt = deployment_salt(&scratch);
        let envelope = format!(r#"{{"entity_kind":"{kind}","content":{{"mode":"cipher"}}}}"#);
        let journal = ["journal-bank", kind, "sealed", owner];
        let letter = ["letter-bank", &envelope, owner];
        let payload = scratch.join("store.db");
        sqlite_file(
            &payload,
            &[
                &format!("CREATE TABLE sync_mutations ({})", columns.join(", ")),
                &format!(
                    "INSERT INTO sync_mutations VALUES ('{}')",
                    journal.join("', '")
                ),
                &format!(
                    "CREATE TABLE sync_dead_letter ({})",
                    letter_columns.join(", ")
                ),
                &format!(
                    "INSERT INTO sync_dead_letter VALUES ('{}')",
                    letter.join("', '")
                ),
            ],
        );
        let sqlite = build_sqlite_archive(&scratch, &payload, None, Some(authority(&salt)), None);
        let dump = Scratch::new("slots-items-alone-dump");
        let postgres = build_postgres_archive(
            &dump,
            &[
                (
                    "sync_dead_letter",
                    &letter_columns,
                    (letter.join("\t") + "\n").as_bytes(),
                ),
                (
                    "sync_mutations",
                    &columns,
                    (journal.join("\t") + "\n").as_bytes(),
                ),
            ],
            None,
            &salt,
        );
        for built in [sqlite, postgres] {
            let members = classify_archive(&salt, &built.path, &built.manifest)
                .expect("classify")
                .members;
            for (bank, unknown) in [
                ("journal-bank", journal_unknown),
                ("letter-bank", letter_unknown),
            ] {
                let fact = MemberFacts::UnownedCopy {
                    bank: bank.into(),
                    subjects: None,
                };
                assert_eq!(
                    members.contains(&fact),
                    unknown,
                    "{kind} {owner} {bank}: {members:?}"
                );
            }
        }
    }
}
