// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests how the sync TLS settings are read from the effective
//! config.
//!
//! ## Owns
//! - The certificate and key read as a pair, and the refusal of half a pair
//! - The client CA file, and an unset or blank value read as unset
//! - The refusal when the config cannot be read
//!
//! ## Does not own
//! - The TLS layer itself (`clio-sync` `tls_tests`)
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::{server_tls, tls_ca};
use crate::runtime::{McpOpenOptions, McpState};
use clio_sync::prelude::ServerTls;
use clio_types::{Actor, ErrorCode};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

/// One state whose effective config holds `sync`.
fn state_with(sync: &Value) -> Arc<McpState> {
    McpState::open_with_effective(
        &McpOpenOptions {
            backend: "sqlite".into(),
            database_url: "sqlite::memory:".into(),
            default_bank: "bank-mcp".into(),
            default_actor: Actor::Agent,
            shared_bank_enabled: false,
            kms_path: None,
        },
        &json!({ "mcp": { "tool_profile": "all" }, "sync": sync }),
    )
    .expect("mcp state")
}

#[test]
fn the_certificate_and_key_are_read_as_one_pair() {
    let st =
        state_with(&json!({ "tls_cert": "/etc/clio/cert.pem", "tls_key": " /etc/clio/key.pem " }));
    assert_eq!(
        server_tls(&st).expect("a full pair"),
        Some(ServerTls {
            cert_file: PathBuf::from("/etc/clio/cert.pem"),
            key_file: PathBuf::from("/etc/clio/key.pem"),
        })
    );
}

#[test]
fn no_setting_serves_plain_http() {
    let st = state_with(&json!({ "tls_cert": "  " }));
    assert_eq!(server_tls(&st).expect("nothing set"), None);
    assert_eq!(tls_ca(&st), None);
}

#[test]
fn half_a_pair_is_refused_rather_than_served_in_the_clear() {
    for sync in [
        json!({ "tls_cert": "/c.pem" }),
        json!({ "tls_key": "/k.pem" }),
    ] {
        let err = server_tls(&state_with(&sync)).expect_err("half a pair is refused");
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{sync}: {err:?}");
        assert!(err.message.contains("sync.tls_key"), "{sync}: {err:?}");
    }
}

/// The settings reach the config the transfer tools build, and `sync_serve`
/// itself, not only the readers.
#[test]
fn the_settings_reach_the_client_config_and_sync_serve() {
    let st = state_with(&json!({ "tls_ca": "/etc/clio/ca.pem", "tls_cert": "/c.pem" }));
    let cfg = crate::sync_tools::client_cfg(&st, None, None);
    assert_eq!(cfg.tls_ca, Some(PathBuf::from("/etc/clio/ca.pem")));
    let err = crate::sync_tools::sync_serve_with(
        &st,
        &json!({ "bind": "127.0.0.1:0", "dev": true, "ttl_secs": 1 }),
        &|key| {
            (key == "CLIO_ERASURE_JOURNAL_FILE").then(|| {
                std::env::temp_dir()
                    .join("clio-tls-wiring.journal")
                    .display()
                    .to_string()
            })
        },
    )
    .expect_err("half a pair refuses the serve call");
    assert!(err.message.contains("sync.tls_key"), "{}", err.message);
}

/// Serving plain HTTP on an unreadable config would drop TLS the operator asked
/// for, so the server side refuses; the client side adds no root.
#[test]
fn an_unreadable_config_is_refused_and_adds_no_ca_file() {
    let st = state_with(&json!({ "tls_ca": "/etc/clio/ca.pem" }));
    let held = Arc::clone(&st);
    std::thread::spawn(move || {
        let _config = held.config.lock().expect("config lock");
        panic!("poison the config lock");
    })
    .join()
    .expect_err("the lock holder panicked");

    let err = server_tls(&st).expect_err("an unreadable config is refused");
    assert_eq!(err.code, ErrorCode::Internal, "{err:?}");
    assert_eq!(tls_ca(&st), None);
}

#[test]
fn the_client_ca_file_is_read() {
    let st = state_with(&json!({ "tls_ca": "/etc/clio/ca.pem" }));
    assert_eq!(tls_ca(&st), Some(PathBuf::from("/etc/clio/ca.pem")));
}
