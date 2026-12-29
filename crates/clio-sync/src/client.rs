// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the sync client:
//! `sync_push` / `sync_pull` / bidirectional modes over the HTTP transport,
//! the durable cursor policy (advance only after durable apply or ack-skip),
//! and the masked `sync_status` report.
//!
//! ## Owns
//! - Outgoing change-feed packaging into `sync_payload` batches
//! - Pull apply loop under the optional erasure-denial authority, with the
//!   never-advance-past-failures cursor policy
//! - Bidirectional mode (documented order: pull then push)
//! - `sync_status` surface (device id, cursors, pending, conflicts, DLQ)
//! - Minimal HTTP/1.1 JSON client for the server transport
//!
//! ## Does not own
//! - Apply matrix / conflict / DLQ semantics (see `apply`)
//! - Server transport (`server`)
//! - Persistence of cursors (`clio-store` `SyncStore`)
//!
//! ## Boundary
//!
//! Changes to client modes, cursor policy, or the status shape normally require
//! changes here; changes to apply semantics should not.
//!
//! Keep this module focused on the sync client.

use crate::apply::ApplyEngine;
use crate::client_feed::push_bank;
use crate::denial_guard::PullCarrierAuthority;
use crate::http::post_json;
use crate::protocol::{BankSyncStatus, PullRequest, PullResponse, SyncStatusReport};
use clio_store::{DeadLetterStatus, ErasureDenial, Store, SyncStore};
use clio_types::{AmError, ErrorCode};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

#[path = "client_decrypt.rs"]
pub(crate) mod client_decrypt;

use client_decrypt::decrypt_for_apply;

/// Client construction options.
pub struct SyncClientConfig {
    /// This node's device id.
    pub device_id: String,
    /// Local durable store.
    pub store: Arc<dyn Store>,
    /// Sync journal / cursors / conflicts / DLQ view of the same backend.
    pub sync: Arc<dyn SyncStore>,
    /// Remote endpoint (push works without any local serve): `host:port` for
    /// plain HTTP, `https://host:port` for TLS.
    pub remote: Option<String>,
    /// PEM file of extra roots an `https://` remote may chain to, beside the
    /// bundled public roots; a self-signed or private-CA server needs it.
    pub tls_ca: Option<std::path::PathBuf>,
    /// Bearer token for the remote (masked on status).
    pub token: Option<String>,
    /// Optional client-side encryption keys, newest first: content leaves the
    /// node sealed with the newest key and the server stores opaque bytes. An
    /// empty list is not encryption off: export is refused (see the flag below).
    pub cipher: Vec<crate::crypto::SyncCipherKey>,
    /// Local development and tests only: without it a node with no key refuses export.
    pub allow_plaintext: bool,
    /// How far in the past a pulled envelope's writer stamp may sit from this
    /// node's clock, in seconds. `0` is the shipped default and disables the age
    /// bound, so an old backlog still applies.
    pub max_envelope_skew_secs: u64,
    /// Whether this configured peer may record an erasure denial on this node
    /// through a pulled carrier. A pull presents no credential from the serving
    /// peer, so without this local decision a carrier has no authority to check.
    /// `false` by default: a carrier from a peer not marked here records
    /// nothing and is quarantined for the operator.
    pub trust_erasure_carriers: bool,
}

/// One sync operation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncModes {
    /// Send local mutations since `push_cursor`.
    Push,
    /// Fetch/apply remote mutations since `pull_cursor`.
    Pull,
    /// Pull then push in one operator action.
    Bidirectional,
}

impl SyncModes {
    /// Parse the mode argument (`push` | `pull` | `bidirectional`).
    ///
    /// # Errors
    /// Unknown mode.
    pub fn parse(raw: &str) -> Result<Self, AmError> {
        match raw {
            "push" => Ok(Self::Push),
            "pull" => Ok(Self::Pull),
            "bidirectional" => Ok(Self::Bidirectional),
            other => Err(AmError::new(
                ErrorCode::InvalidArgument,
                format!("unknown sync mode: {other}"),
            )),
        }
    }
}

/// Push local mutations for the given banks (default: all banks on device).
///
/// # Errors
/// Transport, auth, or transient storage failures (cursors unchanged).
pub fn push(cfg: &SyncClientConfig, banks: &[String]) -> Result<Vec<BankSyncStatus>, AmError> {
    let remote = required_remote(cfg)?;
    let mut out = Vec::new();
    for bank in banks {
        out.push(push_bank(cfg, &remote, bank)?);
    }
    Ok(out)
}

/// Pull remote mutations and apply them (pull mode) with no erasure-denial
/// authority: the documented no-journal deployment. A deployment holding a
/// denial journal passes it to [`pull_with_denial`] instead.
pub fn pull(cfg: &SyncClientConfig, banks: &[String]) -> Result<Vec<BankSyncStatus>, AmError> {
    pull_with_denial(cfg, banks, None)
}

/// Pull remote mutations and apply them under the deployment's erasure-denial
/// authority: every pulled mutation passes the guarded apply entry before it
/// can write, a denied subject is dead-lettered, and an unreadable authority refuses.
///
/// # Errors
/// Transport, auth, or transient storage failures, or a policy refusal of a
/// response row naming a different bank than the requested one (cursor unchanged).
pub fn pull_with_denial(
    cfg: &SyncClientConfig,
    banks: &[String],
    denial: Option<&dyn ErasureDenial>,
) -> Result<Vec<BankSyncStatus>, AmError> {
    let remote = required_remote(cfg)?;
    crate::copy_owner::record_copy_owners(
        cfg.sync.as_ref(),
        &cfg.cipher.iter().collect::<Vec<_>>(),
        None,
    )?;
    let mut out = Vec::new();
    for bank in banks {
        out.push(pull_bank(cfg, &remote, bank, denial)?);
    }
    Ok(out)
}

/// Bidirectional mode: pull first, then push (documented order).
pub fn bidirectional(
    cfg: &SyncClientConfig,
    banks: &[String],
) -> Result<Vec<BankSyncStatus>, AmError> {
    bidirectional_with_denial(cfg, banks, None)
}

/// Bidirectional mode under the erasure-denial authority: the pull half is
/// [`pull_with_denial`], the push half is unchanged.
///
/// # Errors
/// Transport, auth, or transient storage failures (cursor unchanged).
pub fn bidirectional_with_denial(
    cfg: &SyncClientConfig,
    banks: &[String],
    denial: Option<&dyn ErasureDenial>,
) -> Result<Vec<BankSyncStatus>, AmError> {
    let mut out = pull_with_denial(cfg, banks, denial)?;
    out.extend(push(cfg, banks)?);
    Ok(out)
}

/// Operator ack-skip for one permanently rejected mutation of one bank.
/// After the ack the `pull_cursor` may advance past that id.
///
/// # Errors
/// Storage failures.
pub fn ack_skip(
    cfg: &SyncClientConfig,
    bank: &str,
    sync_mutation_id: &str,
    at: &str,
) -> Result<bool, AmError> {
    cfg.sync.dead_letter_ack_skip(bank, sync_mutation_id, at)
}

/// Masked status report (device id, cursors, pending counts, endpoint, auth
/// and encryption state, conflicts, dead letters). No secrets, no DEKs.
///
/// # Errors
/// Storage failures.
pub fn sync_status(cfg: &SyncClientConfig, banks: &[String]) -> Result<SyncStatusReport, AmError> {
    let mut rows = Vec::new();
    for bank in banks {
        let push_cursor = cfg.sync.cursor_get(bank, "push")?;
        let pull_cursor = cfg.sync.cursor_get(bank, "pull")?;
        let pending = crate::client_feed::pending_push(cfg, bank)?;
        let conflicts = cfg.sync.conflict_count(bank)?;
        let sample = cfg
            .sync
            .conflict_list(bank, 3)?
            .iter()
            .map(|c| format!("{} / {}", c.entity_id, c.loser_mutation_id))
            .collect();
        rows.push(BankSyncStatus {
            bank_id: bank.clone(),
            push_cursor,
            pull_cursor,
            pending_push: pending,
            dead_letter_open: cfg.sync.dead_letter_count(bank, DeadLetterStatus::Open)?,
            conflicts,
            stale_refused: crate::apply::stale_refused(cfg.sync.as_ref(), bank)?,
            conflict_sample: sample,
            refused_rows: Vec::new(),
        });
    }
    Ok(SyncStatusReport {
        device_id: cfg.device_id.clone(),
        banks: rows,
        remote: cfg.remote.clone(),
        auth: if cfg.token.is_some() { "token" } else { "none" }.to_owned(),
        encryption: !cfg.cipher.is_empty(),
        encryption_summary: (!cfg.cipher.is_empty()).then_some(
            crate::protocol::EncryptionSummary {
                key_count: cfg.cipher.len(),
                store: None,
                current_fingerprint: None,
            },
        ),
        last_error: cfg.sync.cursor_get("__status", "last_error")?,
        last_stale_refusal: crate::apply::last_stale_refusal(cfg.sync.as_ref())?,
    })
}

fn required_remote(cfg: &SyncClientConfig) -> Result<String, AmError> {
    cfg.remote.clone().ok_or_else(|| {
        AmError::new(
            ErrorCode::InvalidArgument,
            "sync remote endpoint is required",
        )
    })
}

/// Digest of a consumed cursor: the peer owns each token's size, so the loop
/// keeps 8 bytes per page instead of the strings.
fn cursor_digest(cursor: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    cursor.hash(&mut hasher);
    hasher.finish()
}

/// The refusal for a cursor too large to be the short opaque token the protocol
/// defines, naming the bank, the token's byte length, and the limit.
fn oversized_cursor(bank: &str, cursor: &str) -> AmError {
    AmError::new(
        ErrorCode::Forbidden,
        format!(
            "sync pull for bank {bank} refused a {len}-byte cursor: a cursor is a short opaque \
             token, and this pull never stores or resends a larger one",
            len = cursor.len()
        ),
    )
}

/// The authority a pulled denial carrier is recorded under.
///
/// A pull has no presenting credential, so the operator's trust decision for
/// the configured peer is the only authority there (see
/// [`SyncClientConfig::trust_erasure_carriers`]). The pulled bank's own scope is
/// already checked on the row before apply.
fn pull_bank(
    cfg: &SyncClientConfig,
    remote: &str,
    bank: &str,
    denial: Option<&dyn ErasureDenial>,
) -> Result<BankSyncStatus, AmError> {
    let mut cursor = cfg.sync.cursor_get(bank, "pull")?.unwrap_or_default();
    let engine = ApplyEngine {
        store: cfg.store.as_ref(),
        sync: cfg.sync.as_ref(),
        device_id: cfg.device_id.clone(),
        kms: None,
        clock: &crate::clock::now_epoch,
        max_envelope_skew_secs: cfg.max_envelope_skew_secs,
    };
    let mut pages = 0usize;
    let mut seen = vec![cursor_digest(&cursor)];
    let authority = PullCarrierAuthority::new(cfg.trust_erasure_carriers);
    loop {
        // Bounded first: a peer that always answers `has_more` must not keep
        // this loop fetching. The cursor is durable page by page, so a
        // legitimately larger backlog resumes from it on the next pull: the stop
        // is the client's own guard, not a verdict on the peer, and it loses
        // nothing, so it is coded as a bound of this loop rather than a
        // refusal of a misbehaving peer.
        if pages >= crate::PULL_MAX_PAGES {
            return Err(AmError::new(
                ErrorCode::OutOfRange,
                format!(
                    "sync pull for bank {bank} stopped at the {cap}-page cap: the cursor \
                     is saved, so running the pull again continues from there",
                    cap = crate::PULL_MAX_PAGES
                ),
            ));
        }
        pages += 1;
        let request = PullRequest {
            bank: bank.to_owned(),
            cursor: cursor.clone(),
            limit: crate::PULL_PAGE_LIMIT,
        };
        let response: PullResponse = post_json(
            remote,
            cfg.tls_ca.as_deref(),
            "/sync/pull",
            cfg.token.as_deref(),
            &serde_json::to_value(&request).expect("serialize pull request"),
        )?;
        // A cursor is a short opaque token. Checked before the repeat decision
        // and the row loop, so a refused page applies nothing and no cursor is
        // stored or resent.
        if response.next_cursor.len() > crate::PULL_MAX_CURSOR_BYTES {
            return Err(oversized_cursor(bank, &response.next_cursor));
        }
        // A peer that says more rows remain but hands back a cursor an earlier
        // page of this pull already used would serve the same page forever.
        // Cursors are opaque, so the token is compared by digest, and the
        // decision is taken here, immediately after the response is
        // deserialized and before any row of this page is applied, so a
        // repeat-refused page applies nothing and persists nothing. The refusal
        // itself is raised after the row loop below: the loop still opens each
        // row because an unusable row is what freezes the bank, and a freeze is
        // a stop for the operator (nothing was trusted, nothing was applied)
        // rather than a peer protocol violation, so the freeze must win over
        // this refusal.
        let repeated = response.has_more && seen.contains(&cursor_digest(&response.next_cursor));
        let mut frozen = false;
        for m in &response.mutations {
            // Refuse a wrong-bank row first, before serialization and
            // decryption: no journal write, no dead letter, no cursor advance.
            if m.bank != bank {
                let refused = format!(
                    "sync pull served mutation {} for bank {} while pulling bank {}",
                    m.sync_mutation_id, m.bank, bank
                );
                return Err(AmError::new(ErrorCode::Forbidden, refused));
            }
            let envelope = serde_json::to_string(m).expect("serialize mutation");
            let Some(m) = decrypt_for_apply(cfg, m, &envelope)? else {
                // Unusable row quarantined: freeze at the last durable
                // position; the operator must ack_skip.
                frozen = true;
                break;
            };
            if repeated {
                // Opened but never applied: the page is refused as a repeat, so
                // its rows may not land in the store.
                continue;
            }
            let result = crate::denial_guard::apply_pulled_row(
                &engine, denial, &authority, bank, &m, &envelope,
            )?;
            if result {
                frozen = true;
                break;
            }
        }
        if frozen {
            break;
        }
        if repeated {
            return Err(AmError::new(
                ErrorCode::Forbidden,
                format!(
                    "sync pull for bank {bank} repeated cursor {next}: the peer answered \
                     has_more with a cursor this pull already used, so the pull would \
                     never advance",
                    next = response.next_cursor
                ),
            ));
        }
        cursor.clone_from(&response.next_cursor);
        cfg.sync.cursor_set(bank, "pull", &cursor)?;
        seen.push(cursor_digest(&cursor));
        if !response.has_more {
            break;
        }
    }
    Ok(BankSyncStatus {
        bank_id: bank.to_owned(),
        push_cursor: cfg.sync.cursor_get(bank, "push")?,
        pull_cursor: Some(cursor),
        pending_push: crate::client_feed::pending_push(cfg, bank)?,
        dead_letter_open: cfg.sync.dead_letter_count(bank, DeadLetterStatus::Open)?,
        conflicts: cfg.sync.conflict_count(bank)?,
        stale_refused: crate::apply::stale_refused(cfg.sync.as_ref(), bank)?,
        ..BankSyncStatus::default()
    })
}

#[cfg(test)]
#[path = "client_bank_guard_tests.rs"]
mod client_bank_guard_tests;
#[cfg(test)]
#[path = "client_envelope_tests.rs"]
mod client_envelope_tests;
#[cfg(test)]
#[path = "client_freshness_tests.rs"]
mod client_freshness_tests;
#[cfg(test)]
#[path = "client_plain_policy_tests.rs"]
mod client_plain_policy_tests;
#[cfg(test)]
#[path = "client_pull_bound_tests.rs"]
mod client_pull_bound_tests;
#[cfg(test)]
#[path = "client_pull_size_tests.rs"]
mod client_pull_size_tests;
#[cfg(test)]
#[path = "client_pull_trust_tests.rs"]
mod client_pull_trust_tests;
#[cfg(test)]
#[path = "client_receipt_tests.rs"]
mod client_receipt_tests;
#[cfg(test)]
#[path = "client_resolve_fault_tests.rs"]
mod client_resolve_fault_tests;
#[cfg(test)]
#[path = "client_resolve_tests.rs"]
mod client_resolve_tests;
#[cfg(test)]
#[path = "client_rotation_tests.rs"]
mod client_rotation_tests;
#[cfg(test)]
#[path = "client_status_tests.rs"]
mod client_status_tests;
#[cfg(test)]
#[path = "client_tests.rs"]
pub(crate) mod client_tests;
#[cfg(test)]
#[path = "client_wire_blindness_tests.rs"]
mod client_wire_blindness_tests;
#[cfg(test)]
#[path = "client_wire_digest_tests.rs"]
mod client_wire_digest_tests;
