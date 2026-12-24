// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the SQLite half of `clio backup create`:
//! copying the store file and its key store under one shared store hold, and
//! assembling the archive from the two copies.
//!
//! ## Owns
//! - `take_snapshot_sqlite`: the staged payload, the key member, and the
//!   create request a SQLite snapshot assembles
//! - The store hold that keeps both copies on one store state
//!
//! ## Does not own
//! - The consistent read and the key-store copy (see `clio-store`)
//! - The Postgres create path (see `backup_create_postgres`)
//! - The dispatch, the views, and the key member lookup (see
//!   `backup_create_cli`)
//! - Archive assembly (see `clio-backup`)
//!
//! ## Boundary
//!
//! Changes to how a SQLite create stages its members should normally require
//! changes here. Changes to the report views or the dispatch should not.
//!
//! Keep this module focused on the SQLite create half.

use crate::backup_cli::ResolvedTarget;
use crate::backup_create_cli::{Created, SnapshotView, key_member};
use clio_backup::create::CreateRequest;
use clio_backup::manifest::ManifestAuthority;
use clio_types::AmError;
use std::path::Path;

/// The SQLite create path: one staged payload file, one key member.
pub(crate) fn take_snapshot_sqlite(
    target: &ResolvedTarget,
    backup_dir: &Path,
    label: Option<&str>,
    note: Option<&str>,
    authority: Option<ManifestAuthority>,
) -> Result<Created, AmError> {
    take_snapshot_sqlite_with(target, backup_dir, label, note, authority, &|| {})
}

/// The SQLite create path with a hook that runs after the payload copy and
/// before the key-store copy, the window a test holds open.
fn take_snapshot_sqlite_with(
    target: &ResolvedTarget,
    backup_dir: &Path,
    label: Option<&str>,
    note: Option<&str>,
    authority: Option<ManifestAuthority>,
    between_copies: &dyn Fn(),
) -> Result<Created, AmError> {
    clio_backup::staging::ensure_backup_dir(backup_dir)?;
    // One shared hold covers the payload copy and the key-store copy, so a
    // restore cannot replace the store between them and pair a payload with a
    // key store from another state. It drops when this function returns.
    let _store = clio_store::StoreHold::acquire(&target.path)?;
    let staged = clio_backup::staging::reserve_path(backup_dir, "payload")?;
    // The store half writes the payload and measures it in one pass. From here
    // the staged file removes itself on every path out of this function, so a
    // failure never leaves a staged payload behind.
    let facts = clio_store::snapshot_sqlite_into(&target.path, &staged)?;
    let payload = clio_backup::staging::adopt_staged(staged, facts.bytes, facts.sha256.clone());
    between_copies();
    // The request resolves the key member, so a key store this build cannot
    // read fails the run here, before `create_archive` is reached: no archive is
    // written, and the staged payload removes itself as the `?` returns. That
    // ordering is the property that makes a refused run leave nothing behind.
    let archive = clio_backup::create_archive(&request(
        target, backup_dir, payload, &facts, label, note, authority,
    )?)?;
    Ok(Created {
        archive,
        facts: SnapshotView::of_sqlite(&facts, target),
    })
}

/// The create request, from the resolved target and the measured snapshot.
///
/// # Errors
/// The key store exists but cannot be read as a key-store database.
fn request(
    target: &ResolvedTarget,
    backup_dir: &Path,
    payload: clio_backup::StagedFile,
    facts: &clio_store::SnapshotFacts,
    label: Option<&str>,
    note: Option<&str>,
    authority: Option<ManifestAuthority>,
) -> Result<CreateRequest, AmError> {
    let slug = clio_config::backup_path::store_slug(target.url.as_str(), target.backend.as_str());
    Ok(CreateRequest {
        backup_dir: backup_dir.to_path_buf(),
        slug,
        backend: target.backend.clone(),
        database: target.database.clone(),
        store_schema: None,
        schema_version: facts.schema_version.clone(),
        payload,
        payload_member: clio_store::PAYLOAD_MEMBER.to_owned(),
        additional_members: Vec::new(),
        method: clio_store::METHOD.to_owned(),
        consistency: clio_store::CONSISTENCY.to_owned(),
        started_at: facts.started_at.clone(),
        duration_ms: facts.duration_ms,
        // Every user table was counted, so the counted set is exhaustive.
        counts_complete: true,
        keys: key_member(target, backup_dir, &facts.key_slots)?,
        label: label.map(str::to_owned),
        note: note.map(str::to_owned),
        authority,
        tool_version: clio::identity(),
    })
}

#[cfg(test)]
#[path = "backup_create_sqlite_tests.rs"]
mod backup_create_sqlite_tests;
