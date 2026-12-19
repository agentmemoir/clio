// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing the Postgres half of
//! `clio backup create` without a server.
//!
//! ## Owns
//! - A failed dump leaves nothing in the backup directory
//!
//! ## Does not own
//! - The dump against a live server (see `clio-store`)
//!
//! ## Boundary
//!
//! Keep this file focused on `backup_create_postgres`.

use super::*;
use crate::backup_cli_fixtures::Scratch;

#[test]
fn a_dump_that_cannot_connect_leaves_nothing_in_the_backup_directory() {
    let scratch = Scratch::new("pg-unreachable");
    let backups = scratch.join("backups");
    let target = ResolvedTarget {
        url: "postgres://127.0.0.1:1/clio".to_owned(),
        backend: "postgres".to_owned(),
        database: "clio".to_owned(),
        display: "clio".to_owned(),
        path: PathBuf::new(),
        kms_path: None,
    };

    let outcome = take_snapshot_postgres(&target, &backups, None, None, None);

    assert!(outcome.is_err(), "there is no server on that port");
    let left = std::fs::read_dir(&backups)
        .expect("read the backup dir")
        .count();
    assert_eq!(left, 0);
}
