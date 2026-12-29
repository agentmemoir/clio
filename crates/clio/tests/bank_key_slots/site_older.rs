// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module runs another `clio` binary on the deployment of a `Site`.
//!
//! ## Owns
//! - What the other process has for itself, its commands, and its MCP server
//! - A statement over a connection without the mark of this release
//! - The sealed content that such a process must not change
//!
//! ## Does not own
//! - The deployment and the binary of this build (`site`)
//! - What the other binary may do (`older_release`)
//!
//! ## Boundary
//!
//! Changes to how another binary reaches a site should normally require changes
//! here.
//!
//! Keep this module focused on that process, with no tests.

use super::{Database, Site};
use crate::mcp_http_token_file_support::Server;
use crate::sync_wire_support::write_credential_store_for;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// What a process of another `clio` binary has for itself. The store is the one
/// of the site in every case.
#[derive(Clone, Copy, Debug)]
pub enum Own {
    Nothing,
    /// The data directory and the erasure journal.
    Data,
    /// Those and the key store.
    DataAndKeys,
}

impl Site {
    /// Another `clio` binary with the environment of this deployment, apart from
    /// what `own` gives it for itself.
    fn binary(&self, binary: &Path, own: Own) -> Command {
        let ours = self.command(&[]);
        let mut command = Command::new(binary);
        command
            .env_clear()
            .envs(
                ours.get_envs()
                    .filter_map(|(key, value)| Some((key, value?))),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let apart = self.dir.db("own");
        std::fs::create_dir_all(&apart).expect("the directory of the other process");
        if matches!(own, Own::Data | Own::DataAndKeys) {
            command.env("CLIO_DATA_DIR", &apart).env(
                "CLIO_ERASURE_JOURNAL_FILE",
                apart.join("erasure-journal.json"),
            );
        }
        if matches!(own, Own::DataAndKeys) {
            command.env("CLIO_KMS_FILE", apart.join("clio.kms.json"));
        }
        command
    }

    /// Give the other process of [`Own::DataAndKeys`] a copy of the key store.
    pub fn copy_keys(&self) {
        let apart = self.dir.db("own");
        std::fs::create_dir_all(&apart).expect("the directory of the other process");
        std::fs::copy(self.dir.db("clio.kms.json"), apart.join("clio.kms.json"))
            .expect("copy the key store");
    }

    /// Run `args` with another `clio` binary on the store of this deployment.
    pub fn run_of(&self, binary: &Path, own: Own, args: &[&str]) -> Output {
        self.binary(binary, own)
            .args(args)
            .args(["--db", self.target(), "--output", "json"])
            .output()
            .expect("run the other clio")
    }

    /// The MCP server of another `clio` binary on the store of this deployment,
    /// with a credential that reaches `bank`. Port zero means it did not start.
    pub fn server_of(&self, binary: &Path, own: Own, bank: &str) -> Server {
        Server::spawn(self.server_command(binary, own, bank))
    }

    /// The command that starts the server of [`Self::server_of`].
    pub fn server_command(&self, binary: &Path, own: Own, bank: &str) -> Command {
        let credentials = write_credential_store_for(&self.dir, &[bank]);
        let mut server = self.binary(binary, own);
        server
            .args([
                "mcp",
                "http",
                "--db",
                self.target(),
                "--bind",
                "127.0.0.1:0",
            ])
            .arg("--token-file")
            .arg(credentials)
            .args(["--tools", "all"]);
        server
    }

    /// Run a statement over a connection without the mark of this release, and
    /// return the refusal.
    pub fn execute_unmarked(&self, sql: &str) -> Result<(), String> {
        match &self.database {
            Database::Sqlite(path) => rusqlite::Connection::open(path)
                .and_then(|connection| connection.execute_batch(sql))
                .map_err(|refusal| refusal.to_string()),
            Database::Postgres(schema) => schema
                .execute(&format!("RESET clio.store_format; {sql}"))
                .map_err(|refusal| refusal.to_string()),
        }
    }

    /// The sealed content of every item and every belief context.
    pub fn sealed_content(&self) -> BTreeSet<(String, String)> {
        self.pairs(
            "SELECT id, content_ciphertext FROM items
             UNION ALL
             SELECT id, coalesce(context_cipher, '') FROM beliefs",
        )
        .into_iter()
        .collect()
    }
}
