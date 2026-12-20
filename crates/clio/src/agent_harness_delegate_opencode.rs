// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `OpenCode` config steps that run around its
//! MCP registration: the `protocol` key on Clio's entry, and the pointer that makes
//! `OpenCode` load Clio's paragraph in every folder.
//!
//! ## Owns
//! - The `protocol` key on Clio's entry, set again after every add
//! - The paragraph file under the Clio config directory, written on install and removed on uninstall
//! - Clio's absolute paragraph path in the global config's `instructions` list: added once, and only that exact path is removed
//! - Refusing a config that is not valid JSONC, or whose `instructions` is not an array, before any file is written
//!
//! ## Does not own
//! - Running the vendor command and reading the registration back (`agent_harness_delegate`)
//! - The paragraph text (`claude_pointer::paragraph`)
//! - The JSONC parse and the symlink-safe replace (`agent_harness_write`, `agent_harness_atomic_write`)
//!
//! ## Boundary
//!
//! Changes to what `OpenCode` loads, or to the keys Clio writes into its config, should normally require changes here. Changes to the vendor command or its read-back should not.
//!
//! Keep this module focused on the `OpenCode` config steps.

use super::{DelegateEnv, DelegateError};
use crate::agent_harness::{HarnessRecord, ReadBack};
use crate::agent_harness_atomic_write::AnchoredTarget;
use crate::agent_harness_targets::PORTABLE_SKILL_ROOT;
use crate::agent_harness_write::{WriteError, effective_path, parse_jsonc_file};
use crate::claude_pointer::paragraph;
use crate::skill_install_dir::PackageDir;
use jsonc_parser::cst::{CstInputValue, CstNode};
use std::path::{Path, PathBuf};

/// The paragraph file, written beside Clio's other config files.
const PARAGRAPH_FILE: &str = "opencode-instructions.md";

/// The global config list of instruction files that `OpenCode` loads in every folder.
const INSTRUCTIONS_KEY: &str = "instructions";

/// Refuse an `OpenCode` config that cannot take Clio's entry, before the vendor command writes anything. A missing config is fine, because the vendor command creates it. Other harnesses have no pointer, so this does nothing for them.
///
/// # Errors
/// The home or the Clio config directory is unknown, or the config is not valid JSONC or cannot take the entry.
pub(super) fn check_pointer(
    record: &HarnessRecord,
    env: &DelegateEnv,
) -> Result<(), DelegateError> {
    if record.name != "opencode" {
        return Ok(());
    }
    let files = Files::new(record, env)?;
    add_entry(&files.config, &files.paragraph)?;
    // A linked Clio config directory is refused here, before the vendor
    // command registers anything, and not only when the paragraph is written.
    existing_clio_config_dir(&env.clio_config_dir).map(|_| ())
}

/// Write the paragraph file, then add its path to the `instructions` list. The config is checked before anything is written, and installing twice leaves one entry.
///
/// # Errors
/// The config is missing, not valid JSONC, or cannot take the entry, or a file cannot be written. A refused config is left unchanged.
pub(super) fn install_pointer(
    record: &HarnessRecord,
    env: &DelegateEnv,
) -> Result<(), DelegateError> {
    if record.name != "opencode" {
        return Ok(());
    }
    let files = Files::new(record, env)?;
    if !files.config.exists() {
        return Err(refused(format!(
            "{} does not exist, so Clio cannot add its instructions entry",
            files.config.display()
        )));
    }
    let edited = add_entry(&files.config, &files.paragraph)?;
    let dir = clio_config_dir(&env.clio_config_dir)?;
    dir.write_atomic(PARAGRAPH_FILE, paragraph(&files.skills).as_bytes())?;
    if let Some(text) = edited {
        write_config(&files.config, &text)?;
    }
    Ok(())
}

/// Remove Clio's exact path from the `instructions` list and delete the paragraph file. The array stays in place, even when it ends up empty, and a config without the path is left byte-identical.
///
/// # Errors
/// The config is not valid JSONC, or the config or the paragraph file cannot be written or removed.
pub(super) fn uninstall_pointer(
    record: &HarnessRecord,
    env: &DelegateEnv,
) -> Result<(), DelegateError> {
    if record.name != "opencode" {
        return Ok(());
    }
    let files = Files::new(record, env)?;
    let entry = files.paragraph.to_string_lossy().into_owned();
    let path = effective_path(&files.config)?;
    if let Some(root) = parse_jsonc_file(&path)?
        && let Some(top) = root.object_value()
        && let Some(list) = top
            .get(INSTRUCTIONS_KEY)
            .and_then(|prop| prop.value())
            .and_then(|node| node.as_array())
    {
        let mut removed = false;
        for node in list.elements() {
            if is_entry(&node, &entry) {
                node.remove();
                removed = true;
            }
        }
        if removed {
            write_config(&files.config, &root.to_string())?;
        }
    }
    if let Some(dir) = existing_clio_config_dir(&env.clio_config_dir)? {
        dir.remove_if_present(PARAGRAPH_FILE)?;
    }
    Ok(())
}

/// `OpenCode` needs `"protocol": "auto"` on Clio's entry, or it fails the MCP
/// `initialize` handshake. The vendor add rewrites the entry, so the key is set
/// again after every add. Other harnesses have no such key and nothing is written.
pub(super) fn set_protocol(
    record: &HarnessRecord,
    server_name: &str,
    env: &DelegateEnv,
) -> Result<(), DelegateError> {
    if record.name != "opencode" {
        return Ok(());
    }
    let ReadBack::Json { key_prefixes } = record.read_back else {
        return Err(DelegateError::VerificationFailed {
            detail: format!(
                "{} has no JSON key path, so Clio cannot set its protocol",
                record.name
            ),
        });
    };
    crate::agent_harness_write::set_server_string(
        &env.config_path(record),
        key_prefixes,
        server_name,
        "protocol",
        "auto",
    )
    .map_err(|err| match err {
        WriteError::Unparseable { path, snippet } => DelegateError::VerificationFailed {
            detail: format!(
                "{} is not valid JSON; set \"protocol\": \"auto\" by hand: {snippet}",
                path.display()
            ),
        },
        WriteError::Io { detail } => DelegateError::VerificationFailed { detail },
    })
}

/// The Clio config directory, created when missing and held open. Its parent is
/// followed as the rest of the Clio config is, and the directory itself is
/// opened without following a link, so the paragraph is written into the
/// directory that was opened and never through a link at its name.
///
/// # Errors
/// The parent cannot be created, or the directory is a link or cannot be
/// created or opened.
fn clio_config_dir(dir: &Path) -> Result<PackageDir, DelegateError> {
    let parent = config_parent(dir)?;
    std::fs::create_dir_all(parent)
        .map_err(|error| refused(format!("failed to create {}: {error}", parent.display())))?;
    Ok(PackageDir::open(Some(parent), dir)?)
}

/// The Clio config directory opened as [`clio_config_dir`] opens it, creating
/// nothing. `None` when it does not exist.
fn existing_clio_config_dir(dir: &Path) -> Result<Option<PackageDir>, DelegateError> {
    Ok(PackageDir::open_existing(Some(config_parent(dir)?), dir)?)
}

/// The directory that holds the Clio config directory.
fn config_parent(dir: &Path) -> Result<&Path, DelegateError> {
    dir.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| refused(format!("{} has no parent directory", dir.display())))
}

/// The absolute paths the pointer touches. Refused when the home or the Clio config directory is unknown, so no file is written under a relative path.
struct Files {
    config: PathBuf,
    paragraph: PathBuf,
    skills: PathBuf,
}

impl Files {
    fn new(record: &HarnessRecord, env: &DelegateEnv) -> Result<Files, DelegateError> {
        if env.home.as_os_str().is_empty() || env.clio_config_dir.as_os_str().is_empty() {
            return Err(refused(
                "cannot resolve the OpenCode config or the Clio config directory; set HOME to an absolute path".to_owned(),
            ));
        }
        Ok(Files {
            config: env.config_path(record),
            paragraph: env.clio_config_dir.join(PARAGRAPH_FILE),
            skills: env.home.join(PORTABLE_SKILL_ROOT),
        })
    }
}

/// The config text with Clio's paragraph path added to `instructions`, or `None` when the config is absent or the path is already there. The array is created when the config has none.
fn add_entry(config: &Path, paragraph: &Path) -> Result<Option<String>, DelegateError> {
    let entry = paragraph.to_string_lossy().into_owned();
    let Some(root) = parse_jsonc_file(&effective_path(config)?)? else {
        return Ok(None);
    };
    let Some(top) = root.object_value() else {
        return Err(refused(format!(
            "{} does not hold a JSON object, so it was not changed",
            config.display()
        )));
    };
    match top.get(INSTRUCTIONS_KEY) {
        None => {
            top.append(
                INSTRUCTIONS_KEY,
                CstInputValue::Array(vec![CstInputValue::String(entry)]),
            );
        }
        Some(prop) => {
            let list = prop
                .value()
                .and_then(|node| node.as_array())
                .ok_or_else(|| {
                    refused(format!(
                        "`instructions` in {} is not a JSON array, so it was not changed",
                        config.display()
                    ))
                })?;
            if list.elements().iter().any(|node| is_entry(node, &entry)) {
                return Ok(None);
            }
            list.append(CstInputValue::String(entry));
        }
    }
    Ok(Some(root.to_string()))
}

/// Whether an `instructions` element is the exact paragraph path Clio wrote.
fn is_entry(node: &CstNode, entry: &str) -> bool {
    node.as_string_lit()
        .and_then(|text| text.decoded_value().ok())
        .is_some_and(|value| value == entry)
}

/// Write `text` over the config through the same symlink-safe replace the other JSONC edits use.
fn write_config(config: &Path, text: &str) -> Result<(), DelegateError> {
    AnchoredTarget::open(&effective_path(config)?)?.replace(text.as_bytes())?;
    Ok(())
}

/// A refusal from the pointer step. The detail says what failed, and the config is left unchanged.
fn refused(detail: String) -> DelegateError {
    DelegateError::VerificationFailed { detail }
}

impl From<WriteError> for DelegateError {
    fn from(error: WriteError) -> Self {
        match error {
            WriteError::Io { detail } => refused(detail),
            WriteError::Unparseable { path, snippet } => refused(format!(
                "{} is not valid JSON, so it was not changed {snippet}",
                path.display()
            )),
        }
    }
}

#[cfg(test)]
#[path = "agent_harness_delegate_opencode_pointer_tests.rs"]
mod pointer_tests;
