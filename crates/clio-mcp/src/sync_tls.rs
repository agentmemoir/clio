// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for reading the operator's sync TLS settings
//! from the effective config: the certificate and key a sync server serves
//! with, and the CA file a sync client adds to its trusted roots.
//!
//! ## Owns
//! - `server_tls`: `sync.tls_cert` and `sync.tls_key`, set together or not at all
//! - `tls_ca`: `sync.tls_ca`
//!
//! ## Does not own
//! - Which config paths may be set and their value checks (`clio-config`)
//! - TLS itself: loading the files, the handshake, the stream (`clio-sync`)
//!
//! ## Boundary
//!
//! Changes to where the sync TLS settings are read from should normally
//! require changes here. Changes to how TLS runs should not.
//!
//! Keep this module focused on reading the sync TLS settings.

use crate::runtime::McpState;
use clio_sync::prelude::ServerTls;
use clio_types::{AmError, ErrorCode};
use serde_json::Value;
use std::path::PathBuf;

/// The certificate and key the operator set for `sync serve`, or `None` when
/// neither is set, which serves plain HTTP.
///
/// # Errors
/// Only one of the two is set, or the config cannot be read: serving plain
/// HTTP then would drop TLS the operator asked for.
pub fn server_tls(state: &McpState) -> Result<Option<ServerTls>, AmError> {
    match (
        setting(state, "/sync/tls_cert")?,
        setting(state, "/sync/tls_key")?,
    ) {
        (Some(cert_file), Some(key_file)) => Ok(Some(ServerTls {
            cert_file,
            key_file,
        })),
        (None, None) => Ok(None),
        _ => Err(AmError::new(
            ErrorCode::InvalidArgument,
            "sync TLS needs both `sync.tls_cert` and `sync.tls_key`; only one is set",
        )),
    }
}

/// The CA file the operator set for sync clients. An unreadable config gives
/// `None`, which trusts only the bundled public roots: fewer roots, never more.
#[must_use]
pub fn tls_ca(state: &McpState) -> Option<PathBuf> {
    setting(state, "/sync/tls_ca").ok().flatten()
}

/// One path setting; an empty or blank value is unset.
fn setting(state: &McpState, pointer: &str) -> Result<Option<PathBuf>, AmError> {
    let runtime = state.config.lock().map_err(|_| {
        AmError::new(
            ErrorCode::Internal,
            "the config lock is poisoned; the sync TLS settings cannot be read",
        )
    })?;
    Ok(runtime
        .effective_raw()
        .pointer(pointer)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from))
}

#[cfg(test)]
#[path = "sync_tls_tests.rs"]
mod sync_tls_tests;
