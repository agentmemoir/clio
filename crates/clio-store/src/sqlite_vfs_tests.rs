// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Tests for the guarded VFS's plan: which open requests are refused, passed
//! on or held, how the held entry is opened, and which directories are held.

use super::*;

const RW: c_int = ffi::SQLITE_OPEN_READWRITE;
const CREATE: c_int = ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE;

#[test]
fn a_wal_open_is_refused_named_or_not() {
    let wal = CREATE | ffi::SQLITE_OPEN_WAL;
    assert_eq!(plan(wal, true), Plan::Refuse);
    assert_eq!(plan(wal, false), Plan::Refuse);
}

#[test]
fn scratch_files_are_passed_on_unchanged() {
    let temp = CREATE | ffi::SQLITE_OPEN_EXCLUSIVE | ffi::SQLITE_OPEN_DELETEONCLOSE;
    assert_eq!(plan(temp, false), Plan::PassOn);
    assert_eq!(plan(temp, true), Plan::PassOn);
    assert_eq!(plan(CREATE, false), Plan::PassOn);
    assert_eq!(passed_flags(temp, Plan::PassOn), temp);
}

#[test]
fn a_named_open_is_held_as_sqlite_asked() {
    let journal = CREATE | ffi::SQLITE_OPEN_MAIN_JOURNAL;
    assert_eq!(plan(journal, true), Plan::Hold(EntryOpen::Create));
    assert_eq!(
        plan(
            ffi::SQLITE_OPEN_READONLY | ffi::SQLITE_OPEN_MAIN_JOURNAL,
            true
        ),
        Plan::Hold(EntryOpen::ReadOnly)
    );
    assert_eq!(plan(RW, true), Plan::Hold(EntryOpen::ReadWrite));
    let super_journal = CREATE | ffi::SQLITE_OPEN_EXCLUSIVE | ffi::SQLITE_OPEN_SUPER_JOURNAL;
    assert_eq!(plan(super_journal, true), Plan::Hold(EntryOpen::CreateNew));
}

/// The held entry already exists when the wrapped VFS opens it, so an
/// exclusive create is not passed on; nothing else changes.
#[test]
fn a_held_open_drops_only_the_exclusive_flag() {
    let flags = CREATE | ffi::SQLITE_OPEN_EXCLUSIVE | ffi::SQLITE_OPEN_SUPER_JOURNAL;
    let plan = plan(flags, true);
    assert_eq!(
        passed_flags(flags, plan),
        CREATE | ffi::SQLITE_OPEN_SUPER_JOURNAL
    );
    assert_eq!(passed_flags(flags, Plan::Refuse), flags);
}

#[test]
fn directories_run_from_the_root_down_and_exclude_the_entry() {
    let path = Path::new("/a/b/clio.db");
    assert_eq!(
        directories(path),
        [Path::new("/"), Path::new("/a"), Path::new("/a/b")]
    );
    assert_eq!(directories(Path::new("clio.db")), Vec::<&Path>::new());
}
