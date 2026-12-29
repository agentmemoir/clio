// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that the compiled `clio` binary masks a connection
//! string password in a failure it prints by itself.
//!
//! ## Owns
//! - The `clio mcp` open failure on standard error
//!
//! ## Does not own
//! - Which password forms are masked (`clio-types::redact_url`)
//!
//! ## Boundary
//!
//! Tests here break when an open failure stops being redacted; they never
//! change the implementation.
//!
//! Keep this module focused on printed failures.

use std::process::{Command, Stdio};

#[test]
fn an_mcp_open_failure_masks_the_connection_password() {
    let dir = std::env::temp_dir().join(format!("clio-redaction-{}", std::process::id()));
    // A directory where the address names a file makes the open fail.
    std::fs::create_dir_all(dir.join("host=/x password=s3cr3t")).expect("blocking dir");

    for transport in ["stdio", "http"] {
        let output = Command::new(env!("CARGO_BIN_EXE_clio"))
            .args(["mcp", transport, "--db", "host=/x password=s3cr3t"])
            .env_clear()
            .env("HOME", &dir)
            .current_dir(&dir)
            .stdin(Stdio::null())
            .output()
            .expect("run clio");
        let printed = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{transport}: {printed}");
        assert!(printed.contains("password=***"), "{transport}: {printed}");
        assert!(!printed.contains("s3cr3t"), "{transport}: {printed}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
