// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Tests for the Windows SQLite VFS that refuses a link or junction at a
//! sidecar name and in the directories above it.

use super::*;
use crate::sqlite_path::{open_sqlite, resolved_path};
use rusqlite::OpenFlags;
use std::ffi::CString;
use std::path::PathBuf;

/// A scratch directory removed when the guard drops.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    Scratch(crate::test_unique::scratch_dir(&format!(
        "clio-store-vfs-{tag}"
    )))
}

/// Make `link` a directory junction to `target`.
fn junction(link: &Path, target: &Path) {
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("run mklink");
    assert!(made.status.success(), "mklink /J failed: {made:?}");
}

/// A store with one table, opened through the guarded open.
fn store(path: &Path) -> rusqlite::Connection {
    crate::sqlite_path::ensure_owner_only(path).expect("create the store file");
    let conn = open_sqlite(path, OpenFlags::default()).expect("open the store");
    conn.execute_batch("CREATE TABLE t (x)")
        .expect("create a table");
    conn
}

/// SQLite opened the rollback journal with a plain `CreateFileW`, so a link at
/// `clio.db-journal` received the journal bytes.
#[test]
fn a_link_at_the_journal_name_is_refused_reparse_point() {
    let dir = scratch("journal-link");
    let path = dir.0.join("clio.db");
    let conn = store(&path);
    let victim = dir.0.join("victim");
    std::fs::write(&victim, b"keep").expect("write the victim");
    std::os::windows::fs::symlink_file(&victim, dir.0.join("clio.db-journal"))
        .expect("plant the link");
    assert!(
        conn.execute_batch("INSERT INTO t VALUES (1)").is_err(),
        "a write through a linked journal is refused"
    );
    assert_eq!(std::fs::read(&victim).expect("read the victim"), b"keep");
}

/// A dangling link at the journal name: nothing is created at its target.
#[test]
fn a_dangling_link_at_the_journal_name_creates_nothing_reparse_point() {
    let dir = scratch("journal-dangling");
    let path = dir.0.join("clio.db");
    let conn = store(&path);
    let absent = dir.0.join("absent");
    std::os::windows::fs::symlink_file(&absent, dir.0.join("clio.db-journal"))
        .expect("plant the link");
    assert!(conn.execute_batch("INSERT INTO t VALUES (1)").is_err());
    assert!(!absent.exists(), "nothing is created through the link");
}

/// The `-shm` file is opened outside `xOpen`, so WAL is refused and a link
/// at `clio.db-shm` is never opened.
#[test]
fn a_link_at_the_shm_name_is_never_opened_reparse_point() {
    let dir = scratch("shm-link");
    let path = dir.0.join("clio.db");
    let conn = store(&path);
    let victim = dir.0.join("victim");
    std::fs::write(&victim, b"keep").expect("write the victim");
    std::os::windows::fs::symlink_file(&victim, dir.0.join("clio.db-shm")).expect("plant the link");
    let _ = conn.query_row("PRAGMA journal_mode = WAL", [], |row| {
        row.get::<_, String>(0)
    });
    let _ = conn.execute_batch("INSERT INTO t VALUES (1)");
    assert_eq!(std::fs::read(&victim).expect("read the victim"), b"keep");
}

/// A junction in the store's parent chain retargeted after the open does not
/// move the store's later journal opens to the new target.
#[test]
fn a_retargeted_parent_junction_does_not_move_the_journal_reparse_point() {
    let dir = scratch("parent-retarget");
    let (first, second) = (dir.0.join("first"), dir.0.join("second"));
    std::fs::create_dir(&first).expect("create the first directory");
    std::fs::create_dir(&second).expect("create the second directory");
    let link = dir.0.join("link");
    junction(&link, &first);
    let conn = store(&link.join("clio.db"));
    let mode: String = conn
        .query_row("PRAGMA journal_mode = PERSIST", [], |row| row.get(0))
        .expect("keep the journal file");
    assert_eq!(mode, "persist");
    std::fs::remove_dir(&link).expect("remove the junction");
    junction(&link, &second);
    conn.execute_batch("INSERT INTO t VALUES (1)")
        .expect("write after the retarget");
    assert!(
        !second.join("clio.db-journal").exists(),
        "the journal must not follow the retargeted junction"
    );
    assert!(first.join("clio.db-journal").is_file());
}

/// A junction above the store, such as a profile folder moved to another
/// disk, still opens: it is resolved once before the open.
#[test]
fn a_junction_parent_directory_still_opens_reparse_point() {
    let dir = scratch("parent-junction");
    let real = dir.0.join("real");
    std::fs::create_dir(&real).expect("create the real directory");
    let link = dir.0.join("link");
    junction(&link, &real);
    let conn = store(&link.join("clio.db"));
    conn.execute_batch("INSERT INTO t VALUES (1)")
        .expect("write through the open");
    assert!(
        real.join("clio.db").is_file(),
        "the store is in the real directory"
    );
}

fn c_name(path: &Path) -> CString {
    CString::new(path.to_str().expect("a UTF-8 path")).expect("no NUL in the path")
}

const READ_WRITE_CREATE: c_int = ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE;

/// The held chain shares no delete access, so a directory above the entry
/// cannot be renamed while SQLite opens the name.
#[test]
fn the_held_chain_stops_a_rename_of_a_parent_reparse_point_guard() {
    let dir = scratch("chain-held");
    let sub = dir.0.join("sub");
    std::fs::create_dir(&sub).expect("create the directory");
    let name = c_name(&resolved_path(&sub.join("clio.db")).expect("resolve"));
    let held = hold(&name, READ_WRITE_CREATE).expect("hold the chain");
    let moved = dir.0.join("moved");
    assert!(
        std::fs::rename(&sub, &moved).is_err(),
        "a held directory cannot be renamed"
    );
    drop(held);
    std::fs::rename(&sub, &moved).expect("the directory renames once released");
}

/// A junction in the directory chain is refused, and nothing is created
/// through it.
#[test]
fn a_junction_in_the_directory_chain_is_refused_reparse_point() {
    let dir = scratch("chain-junction");
    let real = dir.0.join("real");
    std::fs::create_dir(&real).expect("create the real directory");
    let link = dir.0.join("link");
    junction(&link, &real);
    let base = resolved_path(&dir.0.join("x")).expect("resolve");
    let parent = base.parent().expect("a parent");
    let name = c_name(&parent.join("link").join("clio.db"));
    hold(&name, READ_WRITE_CREATE).expect_err("a junction in the chain is refused");
    assert!(
        !real.join("clio.db").exists(),
        "nothing is created through it"
    );
}

/// A link at the entry is refused, and a dangling one creates nothing.
#[test]
fn a_link_at_the_entry_is_refused_reparse_point() {
    let dir = scratch("entry-link");
    let base = resolved_path(&dir.0.join("x")).expect("resolve");
    let parent = base.parent().expect("a parent");
    let absent = parent.join("absent");
    let path = parent.join("clio.db-journal");
    std::os::windows::fs::symlink_file(&absent, &path).expect("plant the link");
    for flags in [
        READ_WRITE_CREATE,
        READ_WRITE_CREATE | ffi::SQLITE_OPEN_EXCLUSIVE,
    ] {
        hold(&c_name(&path), flags).expect_err("a link is refused");
    }
    assert!(!absent.exists(), "nothing is created through the link");
}
