// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the list of the statements that write a table which can
//! hold content of a data subject, and for what keeps an erased subject out of each.
//!
//! ## Owns
//! - The list, and the scan of the source of every crate that holds it to the code
//! - The tables that hold no content
//!
//! ## Does not own
//! - The behaviour of the writers (`late_copy_writers_tests`, `subject_slot_tests`)
//!
//! ## Boundary
//!
//! A new `INSERT` or `UPDATE` of such a table should normally add its file here, with the
//! check it makes in its own transaction.
//!
//! Test-only. Never compiled into production builds.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// One line is `table check: files`. A check is a name the file has to use, or one of:
/// - `caller`: the one caller of the statement checks in the same transaction
/// - `notes`: a row about a record, in the transaction of that record; an erasure waits for
///   it and clears its text
/// - `none`: the statement adds no content
/// - `bank`: a value that names no subject; an erasure deletes those of the bank, and the
///   bank accepts later ones
/// - `clears`: the statement takes content out
const WRITERS: &str = "
assoc_edges subject_slot: postgres_assoc sqlite_assoc
audit_events notes: belief_context_correct belief_tx item_update postgres_assoc
audit_events notes: postgres_attribute postgres_correct postgres_discard
audit_events notes: postgres_distilled_cascade postgres_history_write postgres_hygiene
audit_events notes: postgres_memory postgres_persona postgres_triple postgres_triple_read
audit_events notes: sqlite_assoc sqlite_attribute sqlite_correct sqlite_discard
audit_events notes: sqlite_distilled_unit sqlite_history_write sqlite_hygiene sqlite_memory
audit_events notes: sqlite_persona sqlite_triple sqlite_triple_invalidate
audit_events clears: postgres_erase/note_purge postgres_erase/persona_purge
audit_events clears: sqlite_erase_notes sqlite_erase_purge
audit_events none: postgres_erase sqlite_erase
belief_confidence_entries caller: belief_entry_insert
beliefs subject_slot: belief_context_correct belief_subject belief_tx
beliefs none: belief_key
continuous_observations bank: postgres_attribute sqlite_attribute
continuous_state bank: postgres_attribute sqlite_attribute
distilled_units subject_slot: postgres_distilled_unit sqlite_distilled_unit
distilled_units subject_slot: sqlite_distilled_unit_store
distilled_units caller: postgres_distilled_unit_store
failure_records subject_slot: postgres_history_write sqlite_history_write
hygiene_audit_logs item_is_erased: postgres_hygiene sqlite_hygiene
item_embeddings holds_live_item: postgres_store
item_embeddings caller: vector_backend
items subject_slot: item_update opaque_item_persist postgres_correct
items subject_slot: postgres_distilled_unit postgres_history_write postgres_memory
items subject_slot: postgres_triple sqlite_correct sqlite_distilled_unit
items subject_slot: sqlite_history_write sqlite_memory sqlite_triple
items subject_slot: sqlite_distilled_unit/projection
items holds_live_item: postgres_index
items item_is_erased: postgres_discard postgres_hygiene sqlite_discard sqlite_hygiene
items none: migrate_ts_backfill postgres_triple_read sqlite_triple_invalidate
items caller: item_task
items clears: postgres_erase/derived_purge postgres_erase/note_purge sealed_copies
items clears: erase_notes sqlite_erase_notes sqlite_erase_purge
items_fts holds_live_item: sqlite_index
memtree_nodes caller: postgres_memtree sqlite_memtree
memtree_nodes clears: memtree_erasures
persona_preferences persona_erase_tombstones: postgres_persona/tx_write
persona_preferences persona_erase_tombstones: sqlite_persona/tx_write
persona_stable_entries persona_erase_tombstones: postgres_persona/tx_write
persona_stable_entries persona_erase_tombstones: sqlite_persona/tx_write
sync_conflicts recheck_conflict: postgres_sync_state sqlite_sync_state
sync_conflicts clears: erase_notes late_conflict postgres_erase/note_purge
sync_conflicts clears: sqlite_erase_notes
sync_cursors kept_token: push_watermark
sync_cursors clears: postgres_erase/triple_purge sqlite_erase_triples
sync_dead_letter recheck_: postgres_sync_state sqlite_sync_state
sync_dead_letter none: refused_push
sync_dead_letter clears: copy_owner dead_letter_key
sync_mutations recheck_: postgres_sync_records sync_records
sync_send_queue notes: send_queue send_queue_postgres send_queue_sqlite
sync_mutations none: journal_seal
sync_mutations clears: copy_owner
task_records subject_slot: postgres_history_write sqlite_history_write
triples subject_slot: postgres_triple sqlite_triple
triples none: postgres_triple_read sqlite_triple_read
{} none: bank_key_rekey copy_inventory_converge durable_requests_converge
{} none: local_events_converge migrate_source_type_backfill slot_move
{} clears: postgres_erase/note_purge sqlite_erase_notes
";

/// The tables that hold keys, settings, counts, and records of requests, and no content of
/// a data subject.
const NO_CONTENT: [&str; 17] = [
    "attribute_schemas",
    "banks",
    "compliance_tombstones",
    "copy_inventory",
    "distill_intents",
    "durable_requests",
    "export_destinations",
    "index_pending",
    "local_events",
    "meta",
    "peer_actions",
    "persona_erase_tombstones",
    "schema_settings",
    "slots",
    "subject_bank_keys",
    "subject_keys",
    "sync_closes",
];

/// The product source files below `dir`.
fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        if name.contains("test") || name.contains("fixture") {
            continue;
        }
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

/// The code of `source` without comments and the test module inside it.
fn code(source: &str) -> String {
    let mut lines = source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .peekable();
    let mut code = String::new();
    while let Some(line) = lines.next() {
        let inline = |next: &&str| next.starts_with("mod ") && next.ends_with('{');
        if line == "#[cfg(test)]" && lines.peek().is_some_and(inline) {
            break;
        }
        code.push_str(line);
        code.push('\n');
    }
    code
}

/// The tables the statements in `code` insert into or update. A name the code builds is
/// `{}`.
fn written_tables(code: &str) -> BTreeSet<String> {
    let words: Vec<&str> = code
        .split_whitespace()
        .filter(|word| *word != "\\")
        .collect();
    let mut tables = BTreeSet::new();
    for (at, word) in words.iter().enumerate() {
        let next = |step: usize| words.get(at + step).copied().unwrap_or_default();
        let inserts = *word == "INTO"
            && words[at.saturating_sub(3)..at]
                .iter()
                .any(|before| before.ends_with("INSERT") || before.ends_with("REPLACE"));
        let updates = word.ends_with("UPDATE")
            && next(1) != "SET"
            && (next(2) == "SET" || (next(2) == "AS" && next(4) == "SET"));
        if inserts || updates {
            let name = next(1).split(['(', '"']).next().unwrap_or_default();
            tables.insert(if name.starts_with('{') {
                "{}".into()
            } else {
                name.into()
            });
        }
    }
    tables
}

/// The tables a push sends. A statement that writes one can leave a record behind the
/// push position.
const SENT: [&str; 9] = [
    "assoc_edges",
    "belief_confidence_entries",
    "beliefs",
    "failure_records",
    "items",
    "persona_preferences",
    "persona_stable_entries",
    "task_records",
    "triples",
];

/// The functions and constants that write a sent table and queue nothing, each with the
/// reason. `queued by <name>` names the function of the same file that queues for it, or
/// that is queued for so in turn. One of the two calls the other.
const NOT_QUEUED: &str = "
belief_entry_insert::insert_entry_pg: each caller in belief_tx queues the belief
belief_entry_insert::insert_entry_sqlite: each caller in belief_tx queues the belief
belief_key::REWRITE_POSTGRES: a derived key that is not sent
belief_key::REWRITE_SQLITE: a derived key that is not sent
belief_subject::MOVE_POSTGRES: the same content under another subject name
belief_subject::MOVE_SQLITE: the same content under another subject name
erase_notes::blank_erased_item_notes: takes content out
item_task::set_postgres: the write of the item in the same transaction queues it
item_task::set_sqlite: the write of the item in the same transaction queues it
migrate_ts_backfill::backfill_sqlite: writes the form of a time and no other time
migrate_ts_backfill::rewrite_postgres: writes the form of a time and no other time
postgres_erase/derived_purge::purge_bank: takes content out
postgres_erase/derived_purge::purge_derived_item: takes content out
postgres_erase/note_purge::purge_notes: takes content out
postgres_history_write::insert_carrier: the item of a task or failure, sent as that record
postgres_hygiene::archive_item_impl: queued by hygiene_item_tx
postgres_hygiene::set_hygiene_flag_impl: queued by hygiene_item_tx
postgres_hygiene::unarchive_item_impl: queued by hygiene_item_tx
postgres_index::delete_lexical_doc: a derived index that is not sent
postgres_index::put_lexical_doc: a derived index that is not sent
postgres_persona/tx_write::close_open_stable: queued by put_stable_entry_tx
postgres_persona/tx_write::put_preference_state_postgres_tx: queued by put_preference_state_tx_audited
postgres_persona/tx_write::put_stable_entry_tx: queued by put_stable_entry_tx_audited
sealed_copies::CLEAR_OTHER_KEYS: takes content out
sqlite_erase_notes::purge_notes: takes content out
sqlite_erase_purge::purge_derived_item: takes content out
sqlite_history_write::insert_carrier: the item of a task or failure, sent as that record
sqlite_hygiene::archive_item_impl: queued by hygiene_item_tx
sqlite_hygiene::set_hygiene_flag_impl: queued by hygiene_item_tx
sqlite_hygiene::unarchive_item_impl: queued by hygiene_item_tx
sqlite_persona/tx_write::close_open_stable: queued by put_stable_entry_tx
sqlite_persona/tx_write::put_preference_state_tx: queued by put_preference_state_tx_audited
sqlite_persona/tx_write::put_stable_entry_tx: queued by put_stable_entry_tx_audited
";

/// The name `line` declares a function or a constant under.
fn declared(line: &str) -> Option<&str> {
    let mut words = line
        .split_whitespace()
        .skip_while(|word| word.starts_with("pub") || ["async", "unsafe"].contains(word));
    if !["fn", "const", "static"].contains(&words.next()?) {
        return None;
    }
    words
        .find(|word| *word != "fn")?
        .split(['(', '<', ':'])
        .next()
}

/// Each function and constant of `code`, by name, with its text. What stands before the
/// first of them has no name.
fn declarations(code: &str) -> Vec<(String, String)> {
    let mut found = vec![(String::new(), String::new())];
    for line in code.lines() {
        if let Some(name) = declared(line) {
            found.push((name.to_owned(), String::new()));
        }
        let (_, text) = found.last_mut().unwrap();
        text.push_str(line);
        text.push('\n');
    }
    found
}

/// Whether `text` calls the send queue, or names the call it will make.
fn queues(text: &str) -> bool {
    text.contains("queue_if_passed") || text.contains("queue_unmoved")
}

/// The functions and constants of `code` that write a sent table and do not queue.
fn quiet(code: &str) -> Vec<String> {
    let sends = |text: &str| {
        written_tables(text)
            .iter()
            .any(|table| SENT.contains(&table.as_str()))
    };
    let found = declarations(code).into_iter();
    found
        .filter(|(_, text)| sends(text) && !queues(text))
        .map(|(name, _)| name)
        .collect()
}

/// Whether the reason of `file::name` holds in `code`: the function it names is there, one
/// of the two calls the other, and it queues or is itself queued for.
fn queued_by(code: &str, file: &str, name: &str, by: &str) -> bool {
    let found = declarations(code);
    let text = |wanted: &str| found.iter().find(|(name, _)| name == wanted);
    let calls =
        |from: &str, to: &str| text(from).is_some_and(|(_, body)| body.contains(&format!("{to}(")));
    let linked = calls(by, name) || calls(name, by);
    let next = reason(&format!("{file}::{by}")).and_then(|why| why.strip_prefix("queued by "));
    linked
        && (text(by).is_some_and(|(_, body)| queues(body))
            || next.is_some_and(|last| {
                calls(last, by) && text(last).is_some_and(|(_, body)| queues(body))
            }))
}

/// The reason [`NOT_QUEUED`] gives for `writer`.
fn reason(writer: &str) -> Option<&'static str> {
    NOT_QUEUED
        .lines()
        .filter_map(|line| line.split_once(": "))
        .find(|(listed, _)| *listed == writer)
        .map(|(_, why)| why)
}

#[test]
fn every_writer_of_a_sent_record_queues_it() {
    let store = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&store, &mut files);
    let mut found = BTreeSet::new();
    let mut unfounded = Vec::new();
    for path in &files {
        let code = code(&std::fs::read_to_string(path).unwrap());
        let file = path.strip_prefix(&store).unwrap().with_extension("");
        let file = file.to_str().unwrap().replace('\\', "/");
        for name in quiet(&code) {
            let writer = format!("{file}::{name}");
            if let Some(by) = reason(&writer).and_then(|why| why.strip_prefix("queued by "))
                && !queued_by(&code, &file, &name, by)
            {
                unfounded.push(format!("{writer} is not queued by {by}"));
            }
            found.insert(writer);
        }
    }
    let listed: BTreeSet<String> = NOT_QUEUED
        .lines()
        .filter_map(|line| line.split_once(": "))
        .map(|(writer, _)| writer.to_owned())
        .collect();
    assert_eq!(
        found, listed,
        "a new writer calls the send queue or is listed"
    );
    assert!(unfounded.is_empty(), "{unfounded:?}");
}

#[test]
fn the_scan_judges_each_function_on_its_own() {
    let code = "const CLOSE: &str = \"UPDATE triples SET a\";
pub(crate) fn sends() { \"UPDATE items SET a\" queue_if_passed(tx) }
pub fn silent<T>() { \"UPDATE items SET a\" }
fn reads() { \"SELECT 1 FROM items\" }";
    assert_eq!(quiet(code), ["CLOSE", "silent"]);
}

#[test]
fn the_scan_reads_every_form_of_a_write() {
    let code = code(
        "// INSERT INTO comment VALUES
        \"INSERT INTO one(a)\" \"INSERT OR IGNORE INTO two\" \"UPDATE three
          SET a\" \"UPDATE four AS f SET a\" \"UPDATE {table} SET a\"
        \"INSERT INTO one ON CONFLICT DO UPDATE SET a\" \"SELECT 1 FOR UPDATE\"
#[cfg(test)]
mod tests {
        \"INSERT INTO tested\"",
    );
    let found: Vec<String> = written_tables(&code).into_iter().collect();
    assert_eq!(found, ["four", "one", "three", "two", "{}"]);
}

#[test]
fn every_writer_of_content_is_listed_with_its_check() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let store = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&crates).unwrap() {
        let path = entry.unwrap().path();
        let own = path.file_name() == store.parent().unwrap().file_name();
        let src = if own { store.clone() } else { path.join("src") };
        if src.is_dir() {
            sources(&src, &mut files);
        }
    }
    let mut found = BTreeSet::new();
    let mut unchecked = Vec::new();
    for path in &files {
        let code = code(&std::fs::read_to_string(path).unwrap());
        let file = path.strip_prefix(&store).unwrap_or(path).with_extension("");
        let file = file.to_str().unwrap().replace('\\', "/");
        for table in written_tables(&code) {
            if NO_CONTENT.contains(&table.as_str()) {
                continue;
            }
            for (check, _) in listed().filter(|(_, at)| *at == (table.clone(), file.clone())) {
                let is_name = !["caller", "notes", "none", "bank", "clears"].contains(&check);
                if is_name && !code.contains(check) {
                    unchecked.push(format!("{table} in {file} without {check}"));
                }
            }
            found.insert((table, file.clone()));
        }
    }
    let listed: BTreeSet<_> = listed().map(|(_, at)| at).collect();
    let missing: Vec<_> = found.difference(&listed).collect();
    let stale: Vec<_> = listed.difference(&found).collect();
    assert!(missing.is_empty(), "writers to list: {missing:?}");
    assert!(
        stale.is_empty(),
        "listed writers without a statement: {stale:?}"
    );
    assert!(unchecked.is_empty(), "{unchecked:?}");
}

/// Each entry of [`WRITERS`]: its check, and its table and file.
fn listed() -> impl Iterator<Item = (&'static str, (String, String))> {
    WRITERS
        .lines()
        .filter(|line| !line.is_empty())
        .flat_map(|line| {
            let (head, files) = line.split_once(": ").unwrap();
            let (table, check) = head.split_once(' ').unwrap();
            files
                .split(' ')
                .map(move |file| (check, (table.to_owned(), file.to_owned())))
        })
}
