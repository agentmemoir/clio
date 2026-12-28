// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for driving the real `clio backup` commands over
//! a store of the released format, on both backends.
//!
//! ## Owns
//! - The released-format scenarios
//!
//! ## Does not own
//! - The store and deployment helpers (see `bank_slots`)
//! - The shared CLI fixtures (see `guard_fixtures`)
//!
//! ## Boundary
//!
//! Changes to how an archive of the released format verifies or restores should
//! normally require changes here. Changes to a refusal's text should not.
//!
//! Keep this module focused on archives of the released format.

use crate::bank_slots::{A, B, SUBJECT, Site, deployment, on_postgres};
use crate::guard_fixtures::{assert_refused, run_cli, run_restore, subject_hash};
use crate::support::Readback;
use clio::store::shared_slot_test_support::{RELEASED_SCHEMA, on_shared_slot};
use clio::store::{DeadLetterStatus, ERASED_SYNC_PAYLOAD, MemTreeNodeRecord, MemTreeQuery};
use clio_compliance::record_denial;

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

/// The released store could hold a change of bank A under bank B. The first open
/// after a restore of its archive gives A its change back without content.
fn an_archive_of_the_released_format_returns_a_dead_letter_to_its_bank(pg: Option<&str>) {
    let (scratch, backups, journal) = deployment("bank-slots-dead-letter");
    let source = Site::new(&scratch, "source", pg);
    source.execute(&on_shared_slot(&[A], SUBJECT));
    source.write(A, SUBJECT);
    source.execute(RELEASED_SCHEMA);
    source.execute(&format!(
        r#"INSERT INTO sync_dead_letter (sync_mutation_id, bank_id, reason_code, detail,
             envelope_json, first_seen)
           VALUES ('m-1', '{B}', 'malformed', 'refused',
             '{{"bank":"{A}","entity_kind":"task","content":{{"mode":"plain","data":{{}}}}}}',
             't0')"#
    ));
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
    let store = target.open();
    assert_eq!(store.dead_letter_open_banks("m-1").unwrap(), [A, B]);
    for bank in [A, B] {
        let rows = store
            .dead_letter_list(bank, DeadLetterStatus::Open, 10)
            .unwrap();
        assert_eq!(rows[0].envelope_json, ERASED_SYNC_PAYLOAD, "{bank}");
        assert_eq!(rows[0].detail, "content erased", "{bank}");
    }
    assert!(store.dead_letter_ack_skip(B, "m-1", "t1").unwrap());
    assert_eq!(store.dead_letter_open_banks("m-1").unwrap(), [A]);
}

#[test]
fn sqlite_archive_of_the_released_format_returns_a_dead_letter_to_its_bank() {
    an_archive_of_the_released_format_returns_a_dead_letter_to_its_bank(None);
}

#[test]
fn postgres_archive_of_the_released_format_returns_a_dead_letter_to_its_bank() {
    on_postgres(an_archive_of_the_released_format_returns_a_dead_letter_to_its_bank);
}

/// The first open after a restore of an archive of the released format clears the
/// summaries in it, and deletes the leaves of erased and absent items.
fn the_first_open_of_a_restored_archive_clears_its_memtree(pg: Option<&str>) {
    let (scratch, backups, journal) = deployment("bank-slots-memtree");
    let source = Site::new(&scratch, "source", pg);
    source.execute(&on_shared_slot(&[A], SUBJECT));
    source.execute(&on_shared_slot(&[A], "control"));
    source.write(A, SUBJECT);
    source.write(A, "control");
    source.erase(&journal, A, SUBJECT);
    let nodes = [
        ("1-kept", Some("control")),
        ("2-erased", Some(SUBJECT)),
        ("3-absent", Some("absent")),
        ("4-summary", None),
    ];
    for (id, subject) in nodes {
        let row = MemTreeNodeRecord {
            id: id.into(),
            bank_id: A.into(),
            parent_id: None,
            item_id: subject.map(|subject| format!("{A}-{subject}")),
            depth: i32::from(subject.is_none()),
            interval_start: "2026-06-01".into(),
            interval_end: "2026-06-01".into(),
            child_ids: vec![],
            summary_gist: Some("a text".into()),
            dirty: false,
            generation: 1,
            refreshing: false,
            task_id: None,
            last_error: None,
            created_at: "2026-06-01T00:00:00Z".into(),
            updated_at: "2026-06-01T00:00:00Z".into(),
        };
        assert!(source.open().upsert_memtree_node(&row, 1).unwrap(), "{id}");
    }
    source.execute(RELEASED_SCHEMA);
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
    let query = MemTreeQuery {
        bank_id: A.into(),
        ..MemTreeQuery::default()
    };
    let rows = target.open().query_memtree_nodes(&query).unwrap();
    let mut stored: Vec<_> = rows
        .iter()
        .map(|row| (row.id.as_str(), row.summary_gist.as_deref(), row.dirty))
        .collect();
    stored.sort_unstable();
    let expected = [("1-kept", Some("a text"), false), ("4-summary", None, true)];
    assert_eq!(stored, expected);
}

#[test]
fn sqlite_first_open_of_a_restored_archive_clears_its_memtree() {
    the_first_open_of_a_restored_archive_clears_its_memtree(None);
}

#[test]
fn postgres_first_open_of_a_restored_archive_clears_its_memtree() {
    on_postgres(the_first_open_of_a_restored_archive_clears_its_memtree);
}
