// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the temporary home directory that the
//! instruction block tests share.
//!
//! ## Owns
//! - The `Home` guard: a unique temp directory, removed when the guard drops
//! - Its helpers to write a fixture file and read one back
//!
//! ## Does not own
//! - The assertions about the block (`instruction_block_tests`)
//! - The instruction file resolution (`instruction_block_targets`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.
//!
//! Keep this module focused on the shared temporary home directory.

use crate::agent_harness_targets::{DirectWriteEnv, OsLayout};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Nanoseconds plus a process-global counter: two homes never collide.
static SEQ: AtomicU64 = AtomicU64::new(0);

/// One test's own home directory, removed when the guard drops.
pub(crate) struct Home {
    pub(crate) root: PathBuf,
}

impl Home {
    pub(crate) fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "clio-instruction-block-{label}-{}-{nanos}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).expect("scratch home can be created");
        Self { root }
    }

    /// A Linux-layout environment whose home is this directory.
    pub(crate) fn env(&self) -> DirectWriteEnv {
        DirectWriteEnv::with(OsLayout::Linux, self.root.clone(), None, None, None)
    }

    /// Write a fixture file under the home, creating its folders.
    pub(crate) fn write(&self, relative: &str, text: &str) {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().expect("a fixture has a parent folder"))
            .expect("fixture folder can be created");
        fs::write(&path, text).expect("fixture file can be written");
    }

    /// Read a file under the home. The file must exist.
    pub(crate) fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.root.join(relative)).expect("file exists under the home")
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
