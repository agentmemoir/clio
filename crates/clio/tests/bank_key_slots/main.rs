// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This target drives the built `clio` binary over stores in which more than one
//! bank holds the same subject, and checks which key each bank gets and what an
//! erasure, a backup, a bundle, and a peer leave readable.
//!
//! ## Owns
//! - The module list of the target
//! - The backends each scenario runs on
//!
//! ## Does not own
//! - The scenarios (`first_write`, `released`, `carrier`)
//! - The commands and the reads of one deployment (`site`)
//!
//! ## Boundary
//!
//! Adding a scenario module normally requires a change here. Changes to what a
//! scenario asserts should not.
//!
//! Keep this target focused on the key of a bank and a subject.

/// Run each scenario of a module on SQLite and on Postgres.
macro_rules! on_both {
    ($($scenario:ident),+ $(,)?) => {
        mod sqlite {
            $(#[test]
            fn $scenario() {
                super::$scenario(crate::site::Backend::Sqlite);
            })+
        }

        mod postgres {
            $(#[test]
            fn $scenario() {
                crate::site::on_postgres(super::$scenario);
            })+
        }
    };
}

mod carrier;
mod first_write;
mod released;
mod site;

#[path = "../common/mod.rs"]
mod common;
#[path = "../cross_path_compliance/export_seal_test_support.rs"]
mod export_seal_test_support;
#[path = "../mcp_http_token_file_support/mod.rs"]
mod mcp_http_token_file_support;
#[path = "../sync_wire_support/mod.rs"]
mod sync_wire_support;
