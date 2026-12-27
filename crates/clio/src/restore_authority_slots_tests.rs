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
    /// The columns of the `subject_bank_keys` table, or `None` for an archive
    /// without the table.
    pub(super) slot_table: Option<&'static [&'static str]>,
    /// The banks whose item is sealed under the shared slot. The content of every
    /// other item is empty.
    pub(super) sealed_shared: &'static [&'static str],
    /// A dead letter with an owner that names items alone: the bank that keeps it,
    /// and the readable content of its item change.
    pub(super) unnamed_letter: Option<(&'static str, &'static str)>,
    /// A sealed value: its table, which has no subject column, its bank, and whether
    /// the shared slot seals it instead of the own slot of the bank.
    pub(super) sealed_alone: Option<(&'static str, &'static str, bool)>,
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
            slot_table: Some(&["bank_id", "subject_id", "slot"]),
            sealed_shared: &[],
            unnamed_letter: None,
            sealed_alone: None,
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
        let sealed_under = |slot: &str| {
            format!(
                r#"{{"subject_id":"{slot}","key_version":1,"nonce_b64":"AAAA","ciphertext_b64":"AAAA"}}"#
            )
        };
        let sealed = sealed_under(SUBJECT);
        let alone = |wanted| {
            let found = self.sealed_alone.filter(|(table, ..)| *table == wanted);
            found.map(|(_, bank, shared)| {
                let own = own_slot(bank);
                (bank, sealed_under(if shared { SUBJECT } else { &own }))
            })
        };
        let items = self.items.iter().map(|bank| {
            let sealed = self.sealed_shared.contains(bank).then_some(&*sealed);
            row(&[Some(bank), Some(SUBJECT), sealed])
        });
        let unnamed = self.unnamed_letter.iter().map(|(kept, data)| {
            row(&[
                Some(kept),
                Some(r#"{"subjects":[],"items":["never-stored"]}"#),
                Some(&format!(
                    r#"{{"entity_kind":"item","content":{{"mode":"plain","data":{data}}}}}"#
                )),
            ])
        });
        let letters = self.letter.iter().map(|(kept, written_for)| {
            row(&[
                Some(kept),
                None,
                Some(&format!(
                    r#"{{"bank":"{written_for}","entity_kind":"item","content":{{"mode":"plain","data":{{"subject_id":"{SUBJECT}"}}}}}}"#
                )),
            ])
        });
        let journal = self
            .journal
            .iter()
            .map(|bank| row(&[Some(bank), None, Some("item"), Some("sealed")]))
            .chain(alone("sync_mutations").map(|(bank, sealed)| {
                let owner = r#"{"subjects":[],"items":["never-stored"]}"#;
                row(&[Some(bank), Some(owner), Some("item"), Some(&sealed)])
            }));
        let triples = alone("triples").map(|(bank, sealed)| row(&[Some(bank), Some(&sealed)]));
        let mut tables = vec![
            (
                "items",
                &["bank_id", "subject_id", "content_ciphertext"][..],
                items.collect::<Vec<_>>(),
            ),
            (
                "sync_dead_letter",
                &["bank_id", "copy_owner", "envelope_json"][..],
                letters.chain(unnamed).collect::<Vec<_>>(),
            ),
            (
                "sync_mutations",
                &["bank_id", "copy_owner", "entity_kind", "content_sealed"][..],
                journal.collect::<Vec<_>>(),
            ),
            (
                "triples",
                &["bank_id", "object_ciphertext"][..],
                triples.into_iter().collect::<Vec<_>>(),
            ),
        ];
        if let Some(columns) = self.slot_table {
            let own = self
                .rows
                .iter()
                .map(|bank| row(&[Some(bank), Some(SUBJECT), Some(&own_slot(bank))]));
            let raw = self
                .raw_rows
                .iter()
                .map(|(bank, subject, slot)| row(&[Some(bank), Some(subject), Some(slot)]));
            let rows = own.chain(raw).map(|mut row: Row| {
                row.truncate(columns.len());
                row
            });
            // A dump is ordered by table name.
            tables.insert(1, ("subject_bank_keys", columns, rows.collect()));
        }
        tables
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
pub(super) const SHARED_IN_B: Denial = (None, &["b"]);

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
