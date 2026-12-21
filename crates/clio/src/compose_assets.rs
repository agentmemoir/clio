// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for materializing the embedded compose
//! material (base file, arch overlay, SQL init scripts, `models/` README)
//! into the compose root and verifying every bind-mount source exists.
//!
//! ## Owns
//! - The embedded asset set (build-time `include_str!` of the checked-in files)
//! - Write-time overwrite/backup policy for user-edited materialized files,
//!   with backup failures surfaced as errors (never silent overwrites)
//! - The bind-mount source check with a clear missing-source error
//!
//! ## Does not own
//! - Confined path resolution and the held descriptor form (see `compose_assets_fs`)
//! - Compose-root resolution and clobber protection (see `compose_cli`)
//! - `.env` generation (see `compose_env`)
//! - The Docker invocation itself (see `compose_docker`)
//!
//! ## Boundary
//!
//! Changes to the materialized file set or the backup policy should normally
//! require changes here. Changes to Docker arguments should not require
//! changes here.
//!
//! Keep this module focused on embedded-asset materialization.

use crate::compose_assets_fs::{Root, split};
use crate::compose_docker::ComposeTarget;
use rustix::fs::FileType;
use std::path::Path;

/// The base compose file, embedded at build time from the checked-in repo root.
pub(crate) const BASE_COMPOSE: &str = include_str!("../../../compose.yml");
/// Arch overlay for macOS arm64.
pub(crate) const OVERLAY_ARM64: &str = include_str!("../../../compose.arm64.yml");
/// Arch overlay for Linux `x86_64`.
pub(crate) const OVERLAY_AMD64: &str = include_str!("../../../compose.amd64.yml");
/// Postgres bind-mount init script (schema).
pub(crate) const SQL_CORE: &str = include_str!("../../../sql/001_core.sql");
/// Postgres bind-mount init script (vectors).
pub(crate) const SQL_VECTORS: &str = include_str!("../../../sql/002_vectors_postgres.sql");
/// Postgres bind-mount init script (local compliance slots).
pub(crate) const SQL_SLOTS: &str = include_str!("../../../sql/003_local_compliance_slots.sql");

/// Guidance materialized into `models/`. The GGUF itself is large and MUST
/// NOT be embedded. `clio setup` fetches it when a local extract service is
/// selected and the file is missing; the compose path needs it already present.
///
/// The repository and the file name are interpolated from the constants below
/// rather than written twice, so the command this file tells an operator to run
/// cannot name a repository a `clio setup` run never downloads from.
pub(crate) fn models_readme() -> String {
    format!(
        "\
# models/ — extract service model directory

The `extract` service (NuExtract-1.5-tiny via llama.cpp server) expects its GGUF model file in this directory. The file is large and is not shipped with the compose material.

`clio setup` fetches it: when extraction is local and the file is missing, setup downloads the model from the Hugging Face Hub before it writes the config, so setup needs no manual step. `CLIO_EXTRACT_MODEL_URL` points that download at a mirror, and `CLIO_EXTRACT_MODEL_FILE` installs a local copy of the file instead of downloading it.

`clio compose up` and `make compose up` with the `local-rft` profile do not download it. Both refuse to start the extract service while the file is absent, and print the command that fetches it:

    hf download {GGUF_REPO} \\
      {GGUF_FILE_NAME} --local-dir ./models

The expected file name is `{GGUF_FILE_NAME}` (configurable via CLIO_EXTRACT_GGUF in .env).
"
    )
}

struct Asset {
    path: &'static str,
    contents: String,
}

/// The full materialized asset set for one target: base compose, arch overlay,
/// the Postgres init scripts it bind-mounts, and the `models/` README.
fn assets(target: ComposeTarget) -> Vec<Asset> {
    vec![
        Asset {
            path: "compose.yml",
            contents: BASE_COMPOSE.to_owned(),
        },
        Asset {
            path: target.overlay(),
            contents: match target {
                ComposeTarget::MacArm64 => OVERLAY_ARM64.to_owned(),
                ComposeTarget::LinuxAmd64 => OVERLAY_AMD64.to_owned(),
            },
        },
        Asset {
            path: "sql/001_core.sql",
            contents: SQL_CORE.to_owned(),
        },
        Asset {
            path: "sql/002_vectors_postgres.sql",
            contents: SQL_VECTORS.to_owned(),
        },
        Asset {
            path: "sql/003_local_compliance_slots.sql",
            contents: SQL_SLOTS.to_owned(),
        },
        Asset {
            path: "models/README.md",
            contents: models_readme(),
        },
    ]
}

/// Every relative bind-mount source the embedded compose file references
/// whatever the selection: the Postgres init scripts the managed database reads
/// on first start. The `models/` mount belongs to `extract` alone, so it is
/// required only when that service is selected, and it is checked through the
/// `extract` service's own model file rather than as a directory (see
/// `compose_model`).
pub(crate) const BIND_MOUNT_SOURCES: &[&str] = &[
    "sql/001_core.sql",
    "sql/002_vectors_postgres.sql",
    "sql/003_local_compliance_slots.sql",
];

/// Materialize the asset set into `root`, refusing to silently overwrite a
/// user-edited file: when an existing file differs from the embedded content
/// it is first copied to `<name>.bak-<unix-timestamp>` and a warning is
/// printed. Returns the materialized relative paths. Each asset is opened once,
/// so the file that is read is the file the backup copies and the rewrite
/// replaces; a name that changes under the descriptor stops the run.
pub(crate) fn materialize(root: &Path, target: ComposeTarget) -> Result<Vec<String>, String> {
    let opened = Root::open(root)?;
    let stamp = unix_seconds();
    let mut written = Vec::new();
    for asset in assets(target) {
        let relative = Path::new(asset.path);
        let (parent_path, name) = split(relative)?;
        let shown = root.join(relative);
        let parent = opened.parent(parent_path)?;
        let mut held = Root::hold(parent, name, &shown)?;
        let existing = held.read_all(&shown)?;
        if !held.still_named(&shown)? {
            return Err(changed_underfoot(&shown));
        }
        if !held.was_absent() && existing.as_slice() != asset.contents.as_bytes() {
            let backup = held.backup(&existing, stamp, &shown)?;
            eprintln!(
                "warning: {} was modified by hand; saved the previous version to {}",
                asset.path,
                shown.with_file_name(&backup).display()
            );
        }
        if !held.rewrite(asset.contents.as_bytes(), &shown)? {
            return Err(changed_underfoot(&shown));
        }
        written.push(asset.path.to_string());
    }
    Ok(written)
}

/// The seconds `materialize` passes to the backup name. A test names a backup
/// with a fixed stamp instead of reading this clock.
fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |secs| secs.as_secs())
}

/// The refusal a name that no longer resolves to the file that was read receives.
fn changed_underfoot(shown: &Path) -> String {
    format!(
        "refuses {}: the entry changed while it was being materialized",
        shown.display()
    )
}

/// Verify every relative bind-mount source the embedded compose file
/// references exists in the compose root as a regular file before Docker runs,
/// naming the first missing source in the error. This is what prevents Docker
/// from creating empty directories and Postgres coming up without a schema. A
/// source that is a symlink is not a regular file, so it is refused with its
/// own message, and an inspection failure is reported with its own cause.
pub(crate) fn verify_bind_mounts(root: &Path) -> Result<(), String> {
    let opened = Root::open(root)?;
    for source in BIND_MOUNT_SOURCES {
        match opened.entry_type(Path::new(source))? {
            Some(FileType::RegularFile) => {}
            Some(_) => {
                return Err(format!(
                    "bind-mount source {source} in {} is not a regular file; a symlinked or \
                     directory mount source is refused — `clio compose up` materializes a \
                     regular file",
                    root.display()
                ));
            }
            None => {
                return Err(format!(
                    "missing bind-mount source {source} in {}; `clio compose up` materializes \
                     it — do not delete it before starting Docker",
                    root.display()
                ));
            }
        }
    }
    Ok(())
}

/// The one Hugging Face repository the shipped model is published in. The
/// download address, the manual `hf download` sentence, and the materialized
/// `models/` README all derive from it, so no two of them can name a different
/// repository.
pub(crate) const GGUF_REPO: &str = "DevQuasar-3/numind.NuExtract-tiny-v1.5-GGUF";

/// The GGUF file name the extract service expects by default (matches
/// `compose.yml` and the materialized `models/` README). The name the running
/// stack actually mounts comes from Compose; see `compose_model`.
pub(crate) const GGUF_FILE_NAME: &str = "numind.NuExtract-tiny-v1.5.Q4_K_M.gguf";

/// The SHA-256 the Hub publishes for the bytes of [`GGUF_FILE_NAME`], which is
/// what `hf download` checks and what a download here must match before the
/// file becomes the model.
pub(crate) const GGUF_SHA256: &str =
    "e7a702d86a480e77669679d497ce20c7d8e52b0dc4cb6c828c35090d05472524";

#[cfg(test)]
#[path = "compose_assets_mount_tests.rs"]
mod mount_tests;
#[cfg(test)]
#[path = "compose_assets_race_tests.rs"]
mod race_tests;
#[cfg(test)]
#[path = "compose_assets_tests.rs"]
mod tests;
