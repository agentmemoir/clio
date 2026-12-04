// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `Codex` config steps that run around its
//! MCP registration: the settings `Codex` needs before it talks to Clio's
//! stateless server, and the top-level `developer_instructions` paragraph that
//! makes `Codex` load Clio's paragraph in every folder.
//!
//! ## Owns
//! - The feature flag, and the approval mode and protocol key on Clio's entry
//! - The `developer_instructions` paragraph: added after any text the user
//!   wrote, and removed again on uninstall
//! - Refusing a config that is not valid TOML, or whose keys Clio edits have
//!   the wrong type, before the vendor command writes anything
//!
//! ## Does not own
//! - Running the vendor command and reading the registration back
//!   (`agent_harness_delegate`)
//! - The paragraph text (`claude_pointer::paragraph`)
//! - The symlink-safe replace and path resolution (`agent_harness_write`,
//!   `agent_harness_atomic_write`)
//!
//! ## Boundary
//!
//! Changes to what `Codex` loads, or to the keys Clio writes into its config,
//! should normally require changes here. Changes to the vendor command or its
//! read-back should not.
//!
//! Keep this module focused on the `Codex` config steps.

use super::{DelegateEnv, DelegateError};
use crate::agent_harness::HarnessRecord;
use crate::agent_harness_atomic_write::AnchoredTarget;
use crate::agent_harness_targets::PORTABLE_SKILL_ROOT;
use crate::agent_harness_write::effective_path;
use crate::claude_pointer::paragraph;
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item, Table, Value, value};

/// The table that holds the feature flags.
const FEATURES: &str = "features";

/// The flag that lets `Codex` use the stateless MCP protocol. `Codex` marks it
/// as under development and prints a warning while it is set.
const PROTOCOL_FLAG: &str = "mcp_2026_07_28";

/// The table of MCP servers. Each server is a table under it, named by server.
const SERVERS: &str = "mcp_servers";

/// The key on Clio's entry that sets how `Codex` approves that server's tools.
const APPROVAL_KEY: &str = "default_tools_approval_mode";

/// The approval mode that lets Clio's tools run. Without it, a run that cannot
/// ask denies a tool that carries no approval annotations.
const APPROVE: &str = "approve";

/// The environment table on Clio's entry.
const ENV_TABLE: &str = "env";

/// The environment key that selects the protocol version. `Codex` removes it
/// from the environment before it starts the server, so the server never reads it.
const PROTOCOL_ENV: &str = "CODEX_MCP_PROTOCOL_VERSION";

/// The protocol version that `Codex` must send for Clio's stateless server.
const PROTOCOL_VERSION: &str = "2026-07-28";

/// The top-level key that holds the instructions `Codex` sends with every session.
const INSTRUCTIONS: &str = "developer_instructions";

/// Refuse a `Codex` config that Clio cannot edit, before the vendor command
/// changes anything. A missing config is fine, because the vendor command creates
/// it. Other harnesses have no settings, so this does nothing for them.
///
/// # Errors
/// The config is not valid TOML, a key Clio edits has the wrong type, or the
/// config path or the home directory is not absolute.
pub(super) fn check(
    record: &HarnessRecord,
    server_name: &str,
    env: &DelegateEnv,
) -> Result<(), DelegateError> {
    if record.name != "codex" {
        return Ok(());
    }
    let files = Files::new(record, env)?;
    let original = load(&files.config)?.unwrap_or_default();
    let text = instructions(&files);
    let mut installed = original.clone();
    apply_install(&mut installed, server_name, &text)?;
    let mut removed = original;
    remove_settings(&mut removed, &text)?;
    Ok(())
}

/// Apply Clio's settings after every add: the feature flag, the approval mode and
/// protocol key on Clio's entry, and the instructions paragraph. The file is
/// written only when a value changes, so a second install leaves it as it was.
///
/// # Errors
/// The config is missing, not valid TOML, or cannot take the settings, or the
/// file cannot be written.
pub(super) fn set_settings(
    record: &HarnessRecord,
    server_name: &str,
    env: &DelegateEnv,
) -> Result<(), DelegateError> {
    if record.name != "codex" {
        return Ok(());
    }
    let files = Files::new(record, env)?;
    let Some(mut doc) = load(&files.config)? else {
        return Err(refused(format!(
            "{} does not exist, so Clio cannot add its settings",
            files.config.display()
        )));
    };
    if apply_install(&mut doc, server_name, &instructions(&files))? {
        write(&files.config, &doc)?;
    }
    Ok(())
}

/// Remove Clio's instructions paragraph, and the feature flag when no MCP server
/// is left. The vendor command has already removed Clio's entry, with its approval
/// mode and environment. The file is written only when something changes.
///
/// # Errors
/// The config is not valid TOML, a key has the wrong type, or the file cannot be
/// written.
pub(super) fn uninstall_settings(
    record: &HarnessRecord,
    env: &DelegateEnv,
) -> Result<(), DelegateError> {
    if record.name != "codex" {
        return Ok(());
    }
    let files = Files::new(record, env)?;
    let Some(mut doc) = load(&files.config)? else {
        return Ok(());
    };
    if remove_settings(&mut doc, &instructions(&files))? {
        write(&files.config, &doc)?;
    }
    Ok(())
}

/// The absolute paths the settings touch. Refused when the config path or the
/// home directory is relative, so no file is written under a relative path.
struct Files {
    config: PathBuf,
    skills: PathBuf,
}

impl Files {
    fn new(record: &HarnessRecord, env: &DelegateEnv) -> Result<Files, DelegateError> {
        let config = env.config_path(record);
        if !env.home.is_absolute() || !config.is_absolute() {
            return Err(refused(
                "cannot resolve the Codex config or the skill folder; set HOME, or CODEX_HOME, to an absolute path".to_owned(),
            ));
        }
        Ok(Files {
            config,
            skills: env.home.join(PORTABLE_SKILL_ROOT),
        })
    }
}

/// The paragraph `Codex` loads: Clio's shared paragraph, naming the skill folder
/// under this home, without its final newline.
fn instructions(files: &Files) -> String {
    paragraph(&files.skills).trim_end().to_owned()
}

/// The config as an editable document, or `None` when the file does not exist.
/// A parse error names the line only, never its text, so a refusal cannot copy
/// the user's entries.
///
/// # Errors
/// The file cannot be read, or it is not valid TOML.
fn load(config: &Path) -> Result<Option<DocumentMut>, DelegateError> {
    let path = effective_path(config)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(refused(format!(
                "failed to read {}: {error}",
                path.display()
            )));
        }
    };
    text.parse::<DocumentMut>().map(Some).map_err(|error| {
        let line = error.span().map_or_else(String::new, |span| {
            let before = text.get(..span.start).unwrap_or_default();
            format!(" (offending line: {})", before.matches('\n').count() + 1)
        });
        refused(format!(
            "{} is not valid TOML, so it was not changed{line}",
            path.display()
        ))
    })
}

/// Write `doc` over the config through the same symlink-safe replace the other
/// config edits use.
///
/// # Errors
/// The config cannot be opened for the replace, or the replace fails.
fn write(config: &Path, doc: &DocumentMut) -> Result<(), DelegateError> {
    AnchoredTarget::open(&effective_path(config)?)?.replace(doc.to_string().as_bytes())?;
    Ok(())
}

/// Add Clio's settings to `doc`. Returns whether `doc` changed.
///
/// # Errors
/// A key Clio edits holds a value of the wrong type.
fn apply_install(
    doc: &mut DocumentMut,
    server_name: &str,
    instructions: &str,
) -> Result<bool, DelegateError> {
    let mut changed = false;
    let features = table_in(doc.as_table_mut(), FEATURES)?;
    if features.get(PROTOCOL_FLAG).and_then(Item::as_bool) != Some(true) {
        set_value(features, PROTOCOL_FLAG, Value::from(true));
        changed = true;
    }
    let entry = table_in(table_in(doc.as_table_mut(), SERVERS)?, server_name)?;
    if entry.get(APPROVAL_KEY).and_then(Item::as_str) != Some(APPROVE) {
        set_value(entry, APPROVAL_KEY, Value::from(APPROVE));
        changed = true;
    }
    let env = table_in(entry, ENV_TABLE)?;
    if env.get(PROTOCOL_ENV).and_then(Item::as_str) != Some(PROTOCOL_VERSION) {
        set_value(env, PROTOCOL_ENV, Value::from(PROTOCOL_VERSION));
        changed = true;
    }
    let next = match instructions_text(doc)? {
        Some(text) if text.contains(instructions) => None,
        Some(text) if !text.is_empty() => Some(format!("{text}\n\n{instructions}")),
        _ => Some(instructions.to_owned()),
    };
    if let Some(next) = next {
        set_value(doc.as_table_mut(), INSTRUCTIONS, Value::from(next));
        changed = true;
    }
    Ok(changed)
}

/// Remove Clio's paragraph from `doc`, and the feature flag when no MCP server is
/// left. Returns whether `doc` changed.
///
/// # Errors
/// A key Clio edits holds a value of the wrong type.
fn remove_settings(doc: &mut DocumentMut, instructions: &str) -> Result<bool, DelegateError> {
    let mut changed = false;
    if let Some(text) = instructions_text(doc)?
        && let Some(rest) = remove_paragraph(&text, instructions)
    {
        if rest.is_empty() {
            doc.remove(INSTRUCTIONS);
        } else {
            set_value(doc.as_table_mut(), INSTRUCTIONS, Value::from(rest));
        }
        changed = true;
    }
    if remove_protocol_flag(doc)? {
        changed = true;
    }
    Ok(changed)
}

/// Remove the feature flag when no MCP server is left, and the `features` table
/// when that leaves it empty. Returns whether `doc` changed.
///
/// # Errors
/// `mcp_servers` or `features` holds something other than a table.
fn remove_protocol_flag(doc: &mut DocumentMut) -> Result<bool, DelegateError> {
    if servers_left(doc)? > 0 {
        return Ok(false);
    }
    let root = doc.as_table_mut();
    let Some(item) = root.get_mut(FEATURES) else {
        return Ok(false);
    };
    let table = item.as_table_mut().ok_or_else(|| not_a_table(FEATURES))?;
    if table.remove(PROTOCOL_FLAG).is_none() {
        return Ok(false);
    }
    if table.is_empty() {
        root.remove(FEATURES);
    }
    Ok(true)
}

/// The number of entries under `mcp_servers`, or `0` when the table is absent.
///
/// # Errors
/// `mcp_servers` holds something other than a table.
fn servers_left(doc: &DocumentMut) -> Result<usize, DelegateError> {
    match doc.get(SERVERS) {
        None => Ok(0),
        Some(item) => item
            .as_table()
            .map(Table::len)
            .ok_or_else(|| not_a_table(SERVERS)),
    }
}

/// The table under `key` in `parent`, created when the key is absent.
///
/// # Errors
/// The key holds something other than a table.
fn table_in<'a>(parent: &'a mut Table, key: &str) -> Result<&'a mut Table, DelegateError> {
    if !parent.contains_key(key) {
        parent.insert(key, Item::Table(Table::new()));
    }
    parent
        .get_mut(key)
        .and_then(Item::as_table_mut)
        .ok_or_else(|| not_a_table(key))
}

/// Set `key` in `table` to `new`. An existing key keeps its leading comment, and
/// the spacing and trailing comment around its value, so a change never drops
/// the user's text.
fn set_value(table: &mut Table, key: &str, new: Value) {
    if let Some(existing) = table.get_mut(key).and_then(Item::as_value_mut) {
        let decor = existing.decor().clone();
        *existing = new;
        *existing.decor_mut() = decor;
    } else {
        table.insert(key, value(new));
    }
}

/// The text of the top-level `developer_instructions` key, or `None` when the key
/// is absent.
///
/// # Errors
/// The key holds something other than a string.
fn instructions_text(doc: &DocumentMut) -> Result<Option<String>, DelegateError> {
    match doc.get(INSTRUCTIONS) {
        None => Ok(None),
        Some(item) => item
            .as_str()
            .map(|text| Some(text.to_owned()))
            .ok_or_else(|| {
                refused(format!(
                    "`{INSTRUCTIONS}` in the Codex config is not a string, so it was not changed"
                ))
            }),
    }
}

/// `text` without `paragraph`, and without the blank line that separated it, or
/// `None` when `text` does not hold the paragraph. The blank line before the
/// paragraph goes first; without one, the blank line after it goes.
fn remove_paragraph(text: &str, paragraph: &str) -> Option<String> {
    let start = text.find(paragraph)?;
    let end = start + paragraph.len();
    let (before, after) = (&text[..start], &text[end..]);
    Some(if let Some(head) = before.strip_suffix("\n\n") {
        format!("{head}{after}")
    } else if let Some(tail) = after.strip_prefix("\n\n") {
        format!("{before}{tail}")
    } else {
        format!("{before}{after}")
    })
}

/// The refusal for a key that is not a table.
fn not_a_table(key: &str) -> DelegateError {
    refused(format!(
        "`{key}` in the Codex config is not a table, so it was not changed"
    ))
}

/// A refusal from the settings step. The detail says what failed, and the config
/// is left unchanged.
fn refused(detail: String) -> DelegateError {
    DelegateError::VerificationFailed { detail }
}

#[cfg(test)]
#[path = "agent_harness_delegate_codex_tests.rs"]
mod tests;
