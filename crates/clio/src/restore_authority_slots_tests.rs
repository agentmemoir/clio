// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the archive verdicts that depend on which key
//! slot a bank and subject use, each over a SQLite and a Postgres archive.
//!
//! ## Owns
//! - The verdict matrix of denials against slots of both kinds
//!
//! ## Does not own
//! - The archive fixtures (`restore_authority_test_support` owns those)
//! - The commands that restore a real store (`tests/old_archive_restore`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the key slots of one archive.

use super::super::classify_archive;
use super::super::restore_authority_test_support::{
    Scratch, authority, build_postgres_archive, build_sqlite_archive, deployment_salt,
    journal_denying, sqlite_file,
};
use clio_compliance::{AuthorityRefusal, DenialRecord, JournalState, check_archive_authority};
use clio_types::subject_bank_key_slot;

/// The tag of the archived key store.
const TAG: &str = "tag-1";
/// The tag of another key store, which a changed archive could carry.
const OTHER_TAG: &str = "another-tag";
pub(super) const SUBJECT: &str = "s";

pub(super) type Verdict = Result<(), AuthorityRefusal>;
/// The bank a denial names, and the banks it lists.
pub(super) type Denial<'a> = (Option<&'a str>, &'a [&'a str]);
/// One payload table: its name, its columns, and its rows. A `None` cell is a
/// SQL `NULL`, which the `COPY` reader also yields for `\N`.
type Table = (&'static str, &'static [&'static str], Vec<Row>);

/// What one archive holds. The subject is always [`SUBJECT`].
#[derive(Clone, Copy)]
pub(super) struct Contents {
    /// The banks with an item of the subject.
    pub(super) items: &'static [&'static str],
    /// The banks with a `subject_bank_keys` row for a slot of their own.
    pub(super) rows: &'static [&'static str],
    /// The banks whose own slot is in the key store, and whether it holds a key.
    pub(super) own: &'static [(&'static str, bool)],
    /// Whether the shared slot holds a key; `None` when it does not exist.
    pub(super) shared: Option<bool>,
    /// A dead letter of the subject: the bank that keeps it, and the bank its
    /// change was written for.
    pub(super) letter: Option<(&'static str, &'static str)>,
    /// The archive carries no key member.
    pub(super) keyless: bool,
    /// The `subject_bank_keys` rows the archive carries beyond one row per
    /// bank of `rows`: bank id, subject id, and the slot the row names.
    pub(super) raw_rows: &'static [(&'static str, &'static str, &'static str)],
    /// The bank-slot tag the key store records, or `None` when it records none.
    pub(super) tag: Option<&'static str>,
    /// The banks whose own slot is in the key store under another store's tag,
    /// and whether it holds a key.
    pub(super) foreign: &'static [(&'static str, bool)],
    /// The bank with one sync journal row that holds content and records no
    /// owner.
    pub(super) journal: Option<&'static str>,
}

impl Default for Contents {
    fn default() -> Self {
        Self {
            items: &[],
            rows: &[],
            own: &[],
            shared: None,
            letter: None,
            keyless: false,
            raw_rows: &[],
            tag: Some(TAG),
            foreign: &[],
            journal: None,
        }
    }
}

fn own_slot(bank: &str) -> String {
    subject_bank_key_slot(TAG, bank, SUBJECT)
}

fn foreign_slot(bank: &str) -> String {
    subject_bank_key_slot(OTHER_TAG, bank, SUBJECT)
}

/// A `subject_bank_keys` row, or a payload row generally: `None` is a SQL
/// `NULL`, which the `COPY` reader also yields for `\N`.
type Row = Vec<Option<String>>;

fn row(cells: &[Option<&str>]) -> Row {
    cells.iter().map(|cell| cell.map(str::to_owned)).collect()
}

impl Contents {
    /// The payload tables.
    fn tables(&self) -> Vec<Table> {
        let items = self
            .items
            .iter()
            .map(|bank| row(&[Some(bank), Some(SUBJECT)]));
        let rows = self
            .rows
            .iter()
            .map(|bank| row(&[Some(bank), Some(SUBJECT), Some(&own_slot(bank))]))
            .chain(
                self.raw_rows
                    .iter()
                    .map(|(bank, subject, slot)| row(&[Some(bank), Some(subject), Some(slot)])),
            )
            .collect::<Vec<_>>();
        let letters = self.letter.iter().map(|(kept, written_for)| {
            row(&[
                Some(kept),
                Some(&format!(
                    r#"{{"bank":"{written_for}","entity_kind":"item","content":{{"mode":"plain","data":{{"subject_id":"{SUBJECT}"}}}}}}"#
                )),
            ])
        });
        let journal = self
            .journal
            .iter()
            .map(|bank| row(&[Some(bank), None, Some("item"), Some("sealed")]));
        vec![
            (
                "items",
                &["bank_id", "subject_id"][..],
                items.collect::<Vec<_>>(),
            ),
            (
                "subject_bank_keys",
                &["bank_id", "subject_id", "slot"][..],
                rows,
            ),
            (
                "sync_dead_letter",
                &["bank_id", "envelope_json"][..],
                letters.collect::<Vec<_>>(),
            ),
            (
                "sync_mutations",
                &["bank_id", "copy_owner", "entity_kind", "content_sealed"][..],
                journal.collect::<Vec<_>>(),
            ),
        ]
    }

    /// The archived key store, or `None` for a keyless archive.
    fn key_store(&self, scratch: &Scratch) -> Option<std::path::PathBuf> {
        if self.keyless {
            return None;
        }
        let path = scratch.join("keys.kms.db");
        let key = |live: bool| if live { "'AAAA'" } else { "NULL" };
        let mut statements =
            vec!["CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT)".to_owned()];
        if let Some(tag) = self.tag {
            statements.push(format!(
                "INSERT INTO meta VALUES ('bank_slot_tag', '{tag}')"
            ));
        }
        statements.push(
            "CREATE TABLE slots (subject_id TEXT PRIMARY KEY, version INTEGER, key_b64 TEXT)"
                .to_owned(),
        );
        let own = self.own.iter().map(|(bank, live)| (own_slot(bank), *live));
        let foreign = self
            .foreign
            .iter()
            .map(|(bank, live)| (foreign_slot(bank), *live));
        let shared = self.shared.iter().map(|live| (SUBJECT.to_owned(), *live));
        for (slot, live) in own.chain(foreign).chain(shared) {
            statements.push(format!(
                "INSERT INTO slots VALUES ('{slot}', 1, {})",
                key(live)
            ));
        }
        let statements: Vec<&str> = statements.iter().map(String::as_str).collect();
        sqlite_file(&path, &statements);
        Some(path)
    }

    /// The verdict on a SQLite archive of these contents.
    fn sqlite(&self, denial: Denial) -> Verdict {
        let scratch = Scratch::new("slots-sqlite");
        let salt = deployment_salt(&scratch);
        let mut statements = Vec::new();
        for (table, columns, rows) in self.tables() {
            statements.push(format!("CREATE TABLE {table} ({})", columns.join(", ")));
            for cells in rows {
                let values = cells.iter().map(|cell| match cell {
                    Some(value) => format!("'{value}'"),
                    None => "NULL".to_owned(),
                });
                statements.push(format!(
                    "INSERT INTO {table} VALUES ({})",
                    values.collect::<Vec<_>>().join(", ")
                ));
            }
        }
        let payload = scratch.join("store.db");
        let statements: Vec<&str> = statements.iter().map(String::as_str).collect();
        sqlite_file(&payload, &statements);
        let key = self.key_store(&scratch);
        let built = build_sqlite_archive(
            &scratch,
            &payload,
            key.as_deref(),
            Some(authority(&salt)),
            None,
        );
        verdict(&salt, &built.path, &built.manifest, denial)
    }

    /// The verdict on a Postgres archive of these contents.
    fn postgres(&self, denial: Denial) -> Verdict {
        let scratch = Scratch::new("slots-postgres");
        let salt = deployment_salt(&scratch);
        let copy = |cells: &Row| {
            cells
                .iter()
                .map(|cell| cell.as_deref().unwrap_or(r"\N"))
                .collect::<Vec<_>>()
                .join("\t")
                + "\n"
        };
        let raw = self
            .tables()
            .iter()
            .map(|(table, columns, rows)| {
                let text: String = rows.iter().map(copy).collect();
                (*table, *columns, text)
            })
            .collect::<Vec<_>>();
        let tables = raw
            .iter()
            .map(|(table, columns, text)| (*table, *columns, text.as_bytes()))
            .collect::<Vec<_>>();
        let key = self.key_store(&scratch);
        let built = build_postgres_archive(&scratch, &tables, key.as_deref(), &salt);
        verdict(&salt, &built.path, &built.manifest, denial)
    }
}

/// Classify the archive and check it against a journal with one denial of
/// [`SUBJECT`]: the bank it names and the banks it lists.
fn verdict(
    salt: &[u8],
    archive: &std::path::Path,
    manifest: &clio_backup::BackupManifest,
    (bank, banks): Denial,
) -> Verdict {
    let hash = clio_store::sha256_hex(salt, SUBJECT);
    let mut journal = journal_denying(salt, &hash);
    if let JournalState::Current(journal) = &mut journal {
        journal.denials = vec![DenialRecord {
            subject_hash: hash,
            bank: bank.map(str::to_owned),
            banks: banks.iter().map(|bank| (*bank).to_owned()).collect(),
        }];
    }
    let classified = classify_archive(salt, archive, manifest).expect("classify");
    check_archive_authority(
        &journal,
        Some(&journal),
        &classified.claim,
        &classified.members,
    )
}

pub(super) const OF_A: Denial = (Some("a"), &["a"]);
pub(super) const OF_B: Denial = (Some("b"), &["b"]);
pub(super) const SHARED_IN_A: Denial = (None, &["a"]);
const SHARED_IN_B: Denial = (None, &["b"]);

/// Assert the verdict on `contents` for each denial, over both archive kinds.
pub(super) fn assert_verdicts(contents: Contents, cases: &[(Denial, Verdict)]) {
    for (denial, expected) in cases {
        assert_eq!(contents.sqlite(*denial), *expected, "sqlite {denial:?}");
        assert_eq!(contents.postgres(*denial), *expected, "postgres {denial:?}");
    }
}

#[test]
fn a_live_slot_of_a_bank_is_refused_only_for_a_denial_that_reaches_the_bank() {
    let contents = Contents {
        items: &["a"],
        rows: &["a"],
        own: &[("a", true)],
        ..Contents::default()
    };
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

/// The shared slot serves every bank without a slot of its own, so a denial of
/// one of those banks refuses the shared key too. This is also the state of
/// every archive of a release without slots of a bank.
#[test]
fn a_live_shared_slot_is_refused_for_a_denial_of_a_bank_that_uses_it() {
    let contents = Contents {
        items: &["a"],
        shared: Some(true),
        ..Contents::default()
    };
    let refused = Err(AuthorityRefusal::DeniedSubject);
    assert_verdicts(
        contents,
        &[
            (OF_A, refused),
            (SHARED_IN_A, refused),
            (SHARED_IN_B, refused),
            (OF_B, Ok(())),
        ],
    );
}

/// A backup taken after the erasure of one bank restores while the other banks
/// keep their keys.
#[test]
fn a_destroyed_slot_of_a_bank_is_content_free_next_to_live_ones() {
    let contents = Contents {
        items: &["a", "b", "c"],
        rows: &["a", "b"],
        own: &[("a", false), ("b", true)],
        shared: Some(true),
        ..Contents::default()
    };
    let refused = Err(AuthorityRefusal::DeniedSubject);
    assert_verdicts(contents, &[(OF_A, Ok(())), (OF_B, refused)]);
}

/// A slot made for a bank and subject cannot be tied to a denial without its
/// row, also when its key is destroyed.
#[test]
fn a_slot_of_a_bank_without_a_row_is_an_unknown_member() {
    for live in [&[("a", true)], &[("a", false)]] {
        let contents = Contents {
            items: &["a"],
            own: live,
            ..Contents::default()
        };
        assert_verdicts(contents, &[(OF_B, Err(AuthorityRefusal::UnknownMember))]);
    }
}

/// Without a key member the slot of a bank proves nothing, so the denial of that
/// bank refuses and the denial of another one does not.
#[test]
fn an_archive_without_a_key_member_is_refused_by_bank() {
    let refused = Err(AuthorityRefusal::UnprovenReference);
    let own = Contents {
        items: &["a"],
        rows: &["a"],
        keyless: true,
        ..Contents::default()
    };
    let shared = Contents { rows: &[], ..own };
    assert_verdicts(
        own,
        &[(OF_A, refused), (OF_B, Ok(())), (SHARED_IN_B, Ok(()))],
    );
    assert_verdicts(
        shared,
        &[(OF_A, refused), (OF_B, Ok(())), (SHARED_IN_B, refused)],
    );
}

/// A plaintext dead letter counts for the bank that keeps it and for the bank its
/// change was written for, also when no usable key is left.
#[test]
fn a_dead_letter_is_refused_for_a_denial_of_either_of_its_banks() {
    let contents = Contents {
        rows: &["a", "b"],
        own: &[("a", false), ("b", false)],
        letter: Some(("a", "b")),
        ..Contents::default()
    };
    let refused = Err(AuthorityRefusal::DeniedSubject);
    assert_verdicts(
        contents,
        &[
            (OF_A, refused),
            (OF_B, refused),
            (SHARED_IN_A, refused),
            (SHARED_IN_B, refused),
            ((Some("c"), &["c"]), Ok(())),
            ((None, &["c"]), Ok(())),
        ],
    );
}

/// The name of a slot carries the random tag of its key store, so a subject id
/// of a released store that only looks like such a name stays an ordinary one.
#[test]
fn a_subject_id_that_looks_like_the_slot_of_another_store_is_an_ordinary_subject() {
    let scratch = Scratch::new("slots-foreign-tag");
    let salt = deployment_salt(&scratch);
    let id = subject_bank_key_slot("another-tag", "a", SUBJECT);
    let key = scratch.join("keys.kms.db");
    sqlite_file(
        &key,
        &[
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT)",
            &format!("INSERT INTO meta VALUES ('bank_slot_tag', '{TAG}')"),
            "CREATE TABLE slots (subject_id TEXT PRIMARY KEY, version INTEGER, key_b64 TEXT)",
            &format!("INSERT INTO slots VALUES ('{id}', 1, 'AAAA')"),
        ],
    );
    let payload = scratch.join("store.db");
    sqlite_file(&payload, &["CREATE TABLE items (id TEXT)"]);
    let built = build_sqlite_archive(&scratch, &payload, Some(&key), Some(authority(&salt)), None);

    assert_eq!(verdict(&salt, &built.path, &built.manifest, OF_A), Ok(()));
}
