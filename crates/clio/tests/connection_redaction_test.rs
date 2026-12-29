// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that the compiled `clio` binary neither prints a
//! connection string password nor names a file after it.
//!
//! ## Owns
//! - A `key=value` string given to `clio mcp` without the Postgres backend
//!
//! ## Does not own
//! - How an address is shown (`clio-config::address_display`)
//!
//! ## Boundary
//!
//! Tests here break when such a string is opened or echoed again; they never
//! change the implementation.
//!
//! Keep this module focused on what the process prints and writes.

use std::process::{Command, Stdio};

#[test]
fn a_connection_string_with_a_password_is_refused_unprinted() {
    let dir = std::env::temp_dir().join(format!("clio-redaction-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("work dir");

    for transport in ["stdio", "http"] {
        let output = Command::new(env!("CARGO_BIN_EXE_clio"))
            .args(["mcp", transport, "--db", "host=x password=s3cr3t"])
            .env_clear()
            .env("HOME", &dir)
            .current_dir(&dir)
            .stdin(Stdio::null())
            .output()
            .expect("run clio");
        let printed = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{transport}: {printed}");
        assert!(printed.contains("--backend postgres"), "{printed}");
        assert!(!printed.contains("s3cr3t"), "{transport}: {printed}");
    }
    // Only the names: an instrumented build writes its profile here too.
    let named_after_it: Vec<_> = std::fs::read_dir(&dir)
        .expect("work dir")
        .map(|entry| entry.expect("work dir entry").file_name())
        .filter(|name| name.to_string_lossy().contains("s3cr3t"))
        .collect();
    assert!(named_after_it.is_empty(), "{named_after_it:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
