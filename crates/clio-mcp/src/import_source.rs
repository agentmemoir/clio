// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for confining a caller-supplied import source
//! inside the deployment-owned export root, so the `import` tool reads only
//! bundles placed there.
//!
//! ## Owns
//! - The lexical refusal of a source outside the root, before any filesystem
//!   call, and the canonical containment check that also catches a symlink
//!   pointing out of the root
//! - The refusals an outside source and an unconfigured root receive
//!
//! ## Does not own
//! - Resolving which directory is the export root (`clio_config::export_path`)
//! - Reading or parsing the bundle (`clio-compliance`)
//! - Confining an export destination (`export_destination`)
//!
//! ## Boundary
//!
//! Changes to how an import source is checked against the root should
//! normally require changes here. Changes to bundle contents should not.
//!
//! Keep this module focused on import-source confinement.

use clio_types::{AmError, ErrorCode};
use std::path::{Component, Path, PathBuf};

/// The single refusal every source outside the root receives. It names
/// neither path, so it cannot be used to probe the deployment layout.
const OUTSIDE: &str = "import source is outside the export root";

/// Resolve `source` to the canonical path of a file inside `root`.
///
/// A relative source is joined to `root`; an absolute one is taken as given.
/// A source whose lexical form leaves the root is refused before any
/// filesystem call. The rest is canonicalized, so a `..` or a symlink that
/// resolves outside the root is refused too, and the canonical path is what
/// the caller reads. `root_trusted` is false for a root the deployment did not
/// choose; such a root is refused as unconfigured.
///
/// # Errors
/// [`ErrorCode::InvalidArgument`] when the source is empty, does not exist, or
/// lies outside `root`; [`ErrorCode::Internal`] when the root is unconfigured
/// or cannot be canonicalized.
pub(crate) fn confine_import_source(
    root: &Path,
    root_trusted: bool,
    source: &str,
) -> Result<PathBuf, AmError> {
    if source.trim().is_empty() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "import source must not be empty",
        ));
    }
    let requested = Path::new(source);
    let candidate = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        root.join(requested)
    };
    // The root's canonical form counts too: an export root reached through a
    // symlink has files a caller may name by their real path.
    let lexical = normalize_lexically(&candidate);
    let root_canonical = root.canonicalize();
    let under_root = lexical.starts_with(normalize_lexically(root))
        || root_canonical
            .as_ref()
            .is_ok_and(|real| lexical.starts_with(real));
    if !under_root {
        return Err(AmError::new(ErrorCode::InvalidArgument, OUTSIDE));
    }
    if !root_trusted {
        return Err(AmError::new(
            ErrorCode::Internal,
            format!(
                "the export root is not configured; set {} to a deployment-owned directory",
                clio_config::EXPORT_ROOT_ENV
            ),
        ));
    }
    let root_canonical = root_canonical.map_err(|err| {
        AmError::new(
            ErrorCode::Internal,
            format!("canonicalize the export root `{}`: {err}", root.display()),
        )
    })?;
    let canonical = candidate.canonicalize().map_err(|_| {
        AmError::new(
            ErrorCode::InvalidArgument,
            "import source is not a readable file inside the export root",
        )
    })?;
    if !canonical.starts_with(&root_canonical) {
        return Err(AmError::new(ErrorCode::InvalidArgument, OUTSIDE));
    }
    Ok(canonical)
}

/// Drop `.` and resolve `..` by popping components, touching no filesystem.
fn normalize_lexically(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

#[cfg(test)]
#[path = "import_source_tests.rs"]
mod import_source_tests;
