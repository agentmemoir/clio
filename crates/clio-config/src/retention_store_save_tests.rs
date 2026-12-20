// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing how the retention store file is
//! written: the read-change-save under the hold, its refusals, and a store
//! kept behind a link.
//!
//! ## Owns
//! - `RetentionStore::update_file` and `RetentionStore::save` behavior
//!
//! ## Does not own
//! - Loading and resolution (see `retention_store_tests`)
//! - The runtime handlers that call the save (see `retention_ops` and
//!   `clio-mcp` `runtime_retention`)
//!
//! ## Boundary
//!
//! Changes to how the store file is written should update tests here.
//!
//! Keep this module focused on writing the store file.

use crate::auth_tokens_lock::lock_file_path;
use crate::retention::RetentionProfile;
use crate::retention_store::RetentionStore;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// A scratch directory removed when the guard drops.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("am-retention-save-{name}-{nanos}"));
        fs::create_dir_all(&dir).expect("scratch dir");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn set_bank(
    name: &'static str,
) -> impl Fn(&mut RetentionStore) -> Result<(), crate::error::AmError> {
    move |store| store.set_bank(name, RetentionProfile::default())
}

#[test]
fn update_file_keeps_the_banks_on_disk_and_adds_its_own() {
    let scratch = Scratch::new("merge");
    let path = scratch.0.join("profiles.json");
    RetentionStore::update_file(&path, set_bank("bank-a")).expect("first");
    let saved = RetentionStore::update_file(&path, set_bank("bank-b")).expect("second");
    assert!(saved.banks.contains_key("bank-a") && saved.banks.contains_key("bank-b"));
    let on_disk = RetentionStore::load(&path).expect("load");
    assert_eq!(on_disk, saved, "the returned store is what was saved");
}

#[test]
fn update_file_refuses_a_file_that_no_longer_loads() {
    let scratch = Scratch::new("corrupt");
    let path = scratch.0.join("profiles.json");
    fs::write(&path, "{ not json").expect("corrupt");
    let err = RetentionStore::update_file(&path, set_bank("bank-a")).expect_err("refused");
    assert!(err.message.contains("did not replace"), "{}", err.message);
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "{ not json",
        "the file keeps its bytes"
    );
}

#[test]
fn a_refused_change_takes_no_hold_and_creates_nothing() {
    let scratch = Scratch::new("refused");
    let path = scratch.0.join("missing").join("profiles.json");
    RetentionStore::update_file(&path, set_bank("  ")).expect_err("an empty bank is refused");
    assert!(!scratch.0.join("missing").exists(), "nothing is created");
    assert!(!lock_file_path(&path).exists());
}

#[cfg(unix)]
#[test]
fn a_store_behind_a_link_is_written_where_the_link_points() {
    let scratch = Scratch::new("link");
    let target = scratch.0.join("managed.json");
    RetentionStore::default().save(&target).expect("seed");
    let link = scratch.0.join("profiles.json");
    std::os::unix::fs::symlink(&target, &link).expect("link");

    RetentionStore::update_file(&link, set_bank("bank-a")).expect("save");

    assert!(
        fs::symlink_metadata(&link)
            .expect("link")
            .file_type()
            .is_symlink(),
        "the link stays"
    );
    let on_disk = RetentionStore::load(&target).expect("load target");
    assert!(
        on_disk.banks.contains_key("bank-a"),
        "the target holds the change"
    );
}
