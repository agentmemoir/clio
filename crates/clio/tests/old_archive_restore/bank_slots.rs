// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for driving the real `clio backup` commands over
//! stores whose subjects have key slots of both kinds, the shared slot and the
//! slot of one bank, and over a store of the released format, on both backends.
//!
//! ## Owns
//! - The scenarios of a denied, an allowed, and an unknown slot of a bank
//! - The round trip of a store with slots of both kinds
//! - A backup made after an erasure that destroyed no key
//! - The released-format scenario
//!
//! ## Does not own
//! - The shared CLI fixtures (see `guard_fixtures`)
//! - The archive assembly (see `support` and `support_pg`)
//!
//! ## Boundary
//!
//! Changes to how a restore reads the slot of a bank should normally require
//! changes here. Changes to a refusal's text should not.
//!
//! Keep this module focused on restoring stores with slots of a bank.

use crate::guard_fixtures::{
    assert_refused, backup_dir, current_authority, journal_file, run_cli, run_restore, salt_bytes,
    subject_hash,
};
use crate::support::{
    Archive, Readback, Scratch, archive_sqlite_with_authority, item, open_pg, open_sqlite,
    readback_in,
};
use crate::support_pg::{
    archive_postgres_with_authority, pg_url, postgres_reachable, require_postgres,
};
use clio::store::shared_slot_test_support::{RELEASED_SCHEMA, on_shared_slot};
use clio::store::{
    ComplianceStore, DekProvider, LocalDevKms, PostgresStore, ScopedSchema, SqliteStore, Store,
    lock_pg_test, subject_bank_slot,
};
use clio::{Actor, AmError, Bank, ErrorCode, OpContext};
use clio_compliance::{
    EraseArgs, EraseOutcome, EraseVecSink, erase_request, initialize_new_empty, record_denial,
};
use std::path::{Path, PathBuf};

const A: &str = "bank-a";
const B: &str = "bank-b";
const SUBJECT: &str = "subject-shared-by-banks";

trait AnyStore: Store + ComplianceStore {}
impl AnyStore for SqliteStore {}
impl AnyStore for PostgresStore {}

enum Database {
    Sqlite(PathBuf),
    Postgres(ScopedSchema),
}

/// One store and its key store.
struct Site {
    database: Database,
    kms: PathBuf,
}

impl Site {
    /// A new empty store under `scratch`, on Postgres when `pg` names a server.
    fn new(scratch: &Scratch, name: &str, pg: Option<&str>) -> Self {
        let dir = scratch.join(name);
        std::fs::create_dir_all(&dir).expect("create the store directory");
        let site = Self {
            database: pg.map_or_else(
                || Database::Sqlite(dir.join("clio.db")),
                |base| Database::Postgres(ScopedSchema::new(base)),
            ),
            kms: dir.join("clio.kms.json"),
        };
        drop(site.open());
        site
    }

    fn target(&self) -> &str {
        match &self.database {
            Database::Sqlite(path) => path.to_str().expect("the path is UTF-8"),
            Database::Postgres(schema) => schema.url(),
        }
    }

    fn open(&self) -> Box<dyn AnyStore> {
        self.open_with(&self.kms)
    }

    fn open_with(&self, kms: &Path) -> Box<dyn AnyStore> {
        match &self.database {
            Database::Sqlite(path) => Box::new(open_sqlite(path, kms)),
            Database::Postgres(schema) => Box::new(open_pg(schema.url(), kms)),
        }
    }

    fn execute(&self, sql: &str) {
        match &self.database {
            Database::Sqlite(path) => rusqlite::Connection::open(path)
                .and_then(|connection| connection.execute_batch(sql))
                .expect("run the statement"),
            Database::Postgres(schema) => schema.execute(sql).expect("run the statement"),
        }
    }

    /// Write one item whose id is `<bank>-<subject>`.
    fn write(&self, bank: &str, subject: &str) {
        let mut new = item(&format!("{bank}-{subject}"), subject, "a sealed gist");
        bank.clone_into(&mut new.bank_id);
        self.open()
            .create_memory_item(&new, "harness")
            .expect("write the item");
    }

    fn read(&self, bank: &str, subject: &str) -> Readback {
        readback_in(self.open().as_ref(), bank, &format!("{bank}-{subject}"))
    }

    /// Create the key slot of `bank` for `subject`, without a row that names it.
    fn make_slot(&self, bank: &str, subject: &str) -> String {
        let kms = LocalDevKms::open_persistent(&self.kms).expect("open the key store");
        let slot = subject_bank_slot(&kms, bank, subject).expect("name the slot");
        kms.ensure_dek(&slot).expect("create the key");
        slot
    }

    /// Give `bank` a key slot of its own for `subject`.
    fn give_own_slot(&self, bank: &str, subject: &str) {
        let slot = self.make_slot(bank, subject);
        self.execute(&format!(
            "INSERT INTO subject_bank_keys (bank_id, subject_id, slot, dek_ref, created_at)
             VALUES ('{bank}', '{subject}', '{slot}', 'unset', 't0')"
        ));
    }

    fn erase(&self, journal: &Path, bank: &str, subject: &str) {
        let outcome = self
            .try_erase(&self.kms, journal, bank, subject)
            .expect("run the erasure");
        assert_eq!(outcome.status, "COMPLETED");
    }

    /// Run one erasure through the key store at `kms`.
    fn try_erase(
        &self,
        kms: &Path,
        journal: &Path,
        bank: &str,
        subject: &str,
    ) -> Result<EraseOutcome, AmError> {
        let store = self.open_with(kms);
        erase_request(&EraseArgs {
            store: store.as_ref(),
            journal_path: journal,
            maint: None,
            ctx: &OpContext::new(Bank::new(bank), Actor::Harness),
            subject_id: subject,
            legal_basis: "GDPR_ART_17",
            request_id: "req-bank-slots",
            reason_code: None,
            confirm: true,
            salt: &salt_bytes(),
            timestamp: "2026-09-17T11:00:00Z",
            sink: &EraseVecSink::default(),
        })
    }

    /// Archive the store under the authority `journal` holds, with the custody
    /// row a restore of it needs.
    fn archive(&self, backups: &Path, journal: &Path) -> Archive {
        let authority = Some(current_authority(journal));
        let archive = match &self.database {
            Database::Sqlite(path) => {
                archive_sqlite_with_authority(backups, path, &self.kms, "slots", authority)
            }
            Database::Postgres(schema) => archive_postgres_with_authority(
                backups,
                schema.url(),
                &self.kms,
                "slots",
                authority,
            ),
        };
        crate::common::seed_restore_custody(journal, &archive.id, &archive.path);
        archive
    }
}

/// Run `scenario` on Postgres, when a server is there or required.
fn on_postgres(scenario: fn(Option<&str>)) {
    let base = pg_url();
    if require_postgres(postgres_reachable(&base)) {
        let _guard = lock_pg_test();
        scenario(Some(&base));
    }
}

/// The directories and the current empty journal of one scenario.
fn deployment(tag: &str) -> (Scratch, PathBuf, PathBuf) {
    let scratch = Scratch::new(tag);
    let backups = backup_dir(&scratch);
    let journal = journal_file(&scratch, "journal/erasure-journal.json");
    initialize_new_empty(&journal).expect("initialize the deployment");
    (scratch, backups, journal)
}

/// `backup verify` passes the archive, or fails it for `refusal`, the reason a
/// restore refuses it.
fn assert_verify(
    site: &Site,
    backups: &Path,
    journal: &Path,
    archive: &Archive,
    refusal: Option<&str>,
) {
    let args = ["backup", "verify", &archive.id, "--output", "json"];
    let output = run_cli(journal, &site.kms, backups, &args);
    let report: serde_json::Value = serde_json::from_str(&output.stdout).expect("one JSON report");
    assert_eq!(output.code, Some(i32::from(refusal.is_some())), "{report}");
    assert_eq!(report["ok"], refusal.is_none(), "{report}");
    let guard = &report["restore_guard"];
    let result = refusal.map_or("pass", |_| "refused");
    assert_eq!(guard["result"], result, "{report}");
    let reason = guard["reason"].as_str().unwrap_or_default();
    assert!(reason.contains(refusal.unwrap_or_default()), "{report}");
}

/// An archive with a live key of bank A restores while only bank B is denied,
/// and is refused before any placement once bank A is.
fn a_live_slot_of_a_bank_follows_the_denial_of_that_bank(pg: Option<&str>) {
    let (scratch, backups, journal) = deployment("bank-slots-live");
    let source = Site::new(&scratch, "source", pg);
    source.give_own_slot(A, SUBJECT);
    source.write(A, SUBJECT);
    let archive = source.archive(&backups, &journal);
    let restore = |target: &Site| {
        run_restore(
            &journal,
            &target.kms,
            &backups,
            target.target(),
            &[&archive.id],
        )
    };
    let hash = subject_hash(SUBJECT);

    record_denial(&journal, &hash, Some(B), &[B.to_owned()]).expect("deny bank B");
    let allowed = Site::new(&scratch, "allowed", pg);
    let output = restore(&allowed);
    assert_eq!(output.code, Some(0), "{}", output.stderr);
    assert_eq!(allowed.read(A, SUBJECT), Readback::Readable);
    assert_verify(&source, &backups, &journal, &archive, None);

    record_denial(&journal, &hash, Some(A), &[A.to_owned()]).expect("deny bank A");
    let denied = "usable key material for a currently denied subject";
    assert_verify(&source, &backups, &journal, &archive, Some(denied));
    let refused = Site::new(&scratch, "refused", pg);
    refused.write(B, "control");
    assert_refused(&restore(&refused), "denied subject");
    assert_eq!(refused.read(B, "control"), Readback::Readable);
    assert_eq!(refused.read(A, SUBJECT), Readback::Absent);
}

#[test]
fn sqlite_live_slot_of_a_bank_follows_the_denial_of_that_bank() {
    a_live_slot_of_a_bank_follows_the_denial_of_that_bank(None);
}

#[test]
fn postgres_live_slot_of_a_bank_follows_the_denial_of_that_bank() {
    on_postgres(a_live_slot_of_a_bank_follows_the_denial_of_that_bank);
}

/// An erasure that finds nothing in its bank, or that runs through a key store
/// without the key, denies nothing: a backup of the still live subject restores.
fn an_erasure_that_destroys_no_key_leaves_a_later_backup_restorable(pg: Option<&str>) {
    let (scratch, backups, journal) = deployment("bank-slots-no-key-lost");
    let source = Site::new(&scratch, "source", pg);
    source.execute(&format!(
        r#"INSERT INTO sync_dead_letter
             (sync_mutation_id, bank_id, reason_code, detail, envelope_json, first_seen)
           VALUES ('relayed', '{B}', 'reject', 'd', '{{"entity_kind":"item","entity_id":"e",
             "op":"upsert","content":{{"mode":"plain","data":{{"subject_id":"{SUBJECT}"}}}}}}', 't0')"#
    ));
    let before = std::fs::read_to_string(&journal).expect("read the journal");
    let refusal = |kms: &Path, bank| {
        let refused = source.try_erase(kms, &journal, bank, SUBJECT);
        refused.expect_err("no key is destroyed").code
    };

    assert_eq!(refusal(&source.kms, A), ErrorCode::NotFound);
    source.write(B, SUBJECT);
    let other_keys = scratch.join("other.kms.json");
    assert_eq!(refusal(&other_keys, B), ErrorCode::Forbidden);
    assert_eq!(
        std::fs::read_to_string(&journal).expect("read the journal"),
        before
    );

    let archive = source.archive(&backups, &journal);
    let target = Site::new(&scratch, "target", pg);
    let output = run_restore(
        &journal,
        &target.kms,
        &backups,
        target.target(),
        &[&archive.id],
    );
    assert_eq!(output.code, Some(0), "{}", output.stderr);
    assert_eq!(target.read(B, SUBJECT), Readback::Readable);
}

#[test]
fn sqlite_erasure_that_destroys_no_key_leaves_a_later_backup_restorable() {
    an_erasure_that_destroys_no_key_leaves_a_later_backup_restorable(None);
}

#[test]
fn postgres_erasure_that_destroys_no_key_leaves_a_later_backup_restorable() {
    on_postgres(an_erasure_that_destroys_no_key_leaves_a_later_backup_restorable);
}

/// A slot made for a bank and subject that no row names is an unknown member.
fn a_slot_of_a_bank_without_a_row_is_refused(pg: Option<&str>) {
    let (scratch, backups, journal) = deployment("bank-slots-no-row");
    let source = Site::new(&scratch, "source", pg);
    source.make_slot(A, SUBJECT);
    source.write(B, "control");
    let archive = source.archive(&backups, &journal);
    let unknown = "an archive member cannot be classified";
    assert_verify(&source, &backups, &journal, &archive, Some(unknown));
    let target = Site::new(&scratch, "target", pg);

    let output = run_restore(
        &journal,
        &target.kms,
        &backups,
        target.target(),
        &[&archive.id],
    );

    assert_refused(&output, "cannot be classified");
    assert_eq!(target.read(B, "control"), Readback::Absent);
}

#[test]
fn sqlite_slot_of_a_bank_without_a_row_is_refused() {
    a_slot_of_a_bank_without_a_row_is_refused(None);
}

#[test]
fn postgres_slot_of_a_bank_without_a_row_is_refused() {
    on_postgres(a_slot_of_a_bank_without_a_row_is_refused);
}

/// An archive of the released format, which has no table for the slots of a bank
/// and no owner of a sync copy, verifies and restores, and is refused for a
/// denial of the shared slot and of one bank that uses it.
fn an_archive_of_the_released_format_keeps_its_result(pg: Option<&str>) {
    let (scratch, backups, journal) = deployment("bank-slots-released");
    let source = Site::new(&scratch, "source", pg);
    source.execute(&on_shared_slot(&[A], SUBJECT));
    source.execute(&on_shared_slot(&[B], "control"));
    source.write(A, SUBJECT);
    source.write(B, "control");
    source.execute(RELEASED_SCHEMA);
    let archive = source.archive(&backups, &journal);

    let verified = run_cli(
        &journal,
        &source.kms,
        &backups,
        &["backup", "verify", &archive.id],
    );
    assert_eq!(verified.code, Some(0), "{}", verified.stderr);
    let target = Site::new(&scratch, "target", pg);
    let restore = || {
        run_restore(
            &journal,
            &target.kms,
            &backups,
            target.target(),
            &[&archive.id],
        )
    };
    let output = restore();
    assert_eq!(output.code, Some(0), "{}", output.stderr);
    assert_eq!(target.read(A, SUBJECT), Readback::Readable);
    assert_eq!(target.read(B, "control"), Readback::Readable);

    record_denial(&journal, &subject_hash(SUBJECT), Some(A), &[A.to_owned()]).expect("deny bank A");
    assert_refused(&restore(), "denied subject");
    record_denial(&journal, &subject_hash("control"), None, &[B.to_owned()])
        .expect("deny the shared slot");
    assert_refused(&restore(), "denied subject");
}

#[test]
fn sqlite_archive_of_the_released_format_keeps_its_result() {
    an_archive_of_the_released_format_keeps_its_result(None);
}

#[test]
fn postgres_archive_of_the_released_format_keeps_its_result() {
    on_postgres(an_archive_of_the_released_format_keeps_its_result);
}

/// A backup taken after the erasure of one bank round-trips: every other value
/// reads back, and the erased one stays erased.
fn a_store_with_slots_of_both_kinds_round_trips(pg: Option<&str>) {
    let (scratch, backups, journal) = deployment("bank-slots-round-trip");
    let source = Site::new(&scratch, "source", pg);
    source.execute(&on_shared_slot(&[A, B], "shared"));
    source.execute(&on_shared_slot(&["bank-c"], SUBJECT));
    for bank in [A, B] {
        source.write(bank, SUBJECT);
        source.write(bank, "shared");
    }
    source.write("bank-c", SUBJECT);
    source.erase(&journal, A, SUBJECT);
    assert_eq!(source.read(A, SUBJECT), Readback::DestroyedKey);

    let archive = source.archive(&backups, &journal);
    assert_eq!(
        archive.manifest.keys.subjects, 4,
        "two slots of a bank and two shared ones"
    );
    let verified = run_cli(
        &journal,
        &source.kms,
        &backups,
        &["backup", "verify", &archive.id],
    );
    assert_eq!(verified.code, Some(0), "{}", verified.stderr);
    let target = Site::new(&scratch, "target", pg);
    let output = run_restore(
        &journal,
        &target.kms,
        &backups,
        target.target(),
        &[&archive.id],
    );

    assert_eq!(output.code, Some(0), "{}", output.stderr);
    for (bank, subject) in [
        (A, "shared"),
        (B, "shared"),
        (B, SUBJECT),
        ("bank-c", SUBJECT),
    ] {
        assert_eq!(
            target.read(bank, subject),
            Readback::Readable,
            "{bank} {subject}"
        );
    }
    assert_eq!(target.read(A, SUBJECT), Readback::DestroyedKey);
}

#[test]
fn sqlite_store_with_slots_of_both_kinds_round_trips() {
    a_store_with_slots_of_both_kinds_round_trips(None);
}

#[test]
fn postgres_store_with_slots_of_both_kinds_round_trips() {
    on_postgres(a_store_with_slots_of_both_kinds_round_trips);
}
