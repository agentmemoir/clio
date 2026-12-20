// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the Claude Code session-start pointer: one `SessionStart` hook in the Claude settings file that prints a short paragraph naming Clio and the absolute paths of its skills.
//!
//! ## Owns
//! - The paragraph the hook prints, built with the absolute Claude skill folder
//! - The pointer file beside the Claude skill folders, and the hook command that prints it
//! - Merging Clio's single `SessionStart` entry into the settings file, and removing only that entry
//! - Refusing a settings file that is not a JSON object before any file is written
//!
//! ## Does not own
//! - The skill packages and their roots (`skill_install`, `skill_uninstall`, `skill_packages`)
//! - The JSON read, backup, and write primitives (`agent_harness_write`)
//! - Which harnesses get the pointer (`install_cli`)
//!
//! ## Boundary
//!
//! Changes to the paragraph text or to the shape of the hook should normally require changes here. Changes to the skill packages belong in `skill_packages`.
//!
//! Keep this module focused on the Claude pointer.

use crate::agent_harness_targets::DirectWriteEnv;
use crate::agent_harness_write::{WriteError, backup_file, read_json, write_json_atomic};
use crate::skill_install_dir::PackageDir;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// The file the hook prints. It sits beside the Claude skill folders.
const POINTER_FILE: &str = "clio-session-start.txt";

/// The Claude skill folder under the Claude config directory. The pointer file sits inside it.
const SKILLS_DIR: &str = "skills";

/// The Claude settings file under the Claude config directory.
const SETTINGS_FILE: &str = "settings.json";

/// Refuse a settings file that cannot be merged, before any file is written. An absent file is fine, because install creates it.
///
/// # Errors
/// The settings file is not valid JSON, is not a JSON object, or cannot be read, or the home directory is unknown.
pub(crate) fn check(env: &DirectWriteEnv) -> Result<(), String> {
    read_settings(&claude_path(env, SETTINGS_FILE)?).map(|_| ())
}

/// Write the pointer file, then merge Clio's `SessionStart` entry into the settings file. Installing twice leaves one entry, and the settings file is backed up and rewritten only when its content changes.
///
/// # Errors
/// The settings file cannot be read, merged, backed up, or written, or the pointer file cannot be written.
pub(crate) fn install(env: &DirectWriteEnv) -> Result<(), String> {
    let settings = claude_path(env, SETTINGS_FILE)?;
    let skills = claude_path(env, SKILLS_DIR)?;
    let pointer = skills.join(POINTER_FILE);
    let command = format!(
        "cat '{}'",
        pointer.display().to_string().replace('\'', r"'\''")
    );
    let mut root = read_settings(&settings)?.unwrap_or_default();
    let changed = merge(&mut root, &command)?;
    // Opened once without following a link below the home, as the skill
    // install opens its packages, so the pointer goes into the directory that
    // was opened and not into a link swapped in later.
    let held = PackageDir::open(env.home(), &skills).map_err(failure)?;
    if changed {
        write_settings(&settings, root)?;
    }
    held.write_atomic(POINTER_FILE, paragraph(&skills).as_bytes())
        .map_err(failure)
}

/// The paragraph the hook prints, and the one `OpenCode` loads. It names the three skill files by the absolute path of the skill folder it is given, so it reads the same from any working directory.
pub(crate) fn paragraph(skills: &Path) -> String {
    format!(
        "Clio is the memory provider. To recall, call retrieve when an answer may depend on preferences or earlier work. To save a lasting preference, fact or decision, call store; do not store passing remarks. Store a stated preference as a belief with a confidence, and a checkable fact as a fact. persona_get and triple_query do not cover items stored as memories. Skills: {skills}/clio-recall/SKILL.md; {skills}/clio-remember/SKILL.md; {skills}/clio-mcp/SKILL.md\n",
        skills = skills.display()
    )
}

/// Remove Clio's `SessionStart` entry from the settings file and delete the pointer file. A settings file with no Clio entry is left byte-identical.
///
/// # Errors
/// The settings file cannot be read, backed up, or written, or the pointer file cannot be removed.
pub(crate) fn uninstall(env: &DirectWriteEnv) -> Result<(), String> {
    let settings = claude_path(env, SETTINGS_FILE)?;
    let skills = claude_path(env, SKILLS_DIR)?;
    // Opened as the install opens it, so the pointer removed is the one in
    // the directory that was opened and not one behind a link.
    let held = PackageDir::open_existing(env.home(), &skills).map_err(failure)?;
    if let Some(mut root) = read_settings(&settings)?
        && remove(&mut root)
    {
        write_settings(&settings, root)?;
    }
    if let Some(held) = held {
        held.remove_if_present(POINTER_FILE).map_err(failure)?;
    }
    Ok(())
}

/// A path under the Claude config directory, or the reason it cannot be named.
fn claude_path(env: &DirectWriteEnv, relative: &str) -> Result<PathBuf, String> {
    env.claude_root()
        .map(|root| root.join(relative))
        .ok_or_else(|| {
            String::from("cannot resolve the Claude settings because the home directory is unknown")
        })
}

/// The settings object at `path`, or `None` when the file does not exist. A file that is not a JSON object is refused, and the message says the file was not changed.
fn read_settings(path: &Path) -> Result<Option<Map<String, Value>>, String> {
    match read_json(path) {
        Ok(None) => Ok(None),
        Ok(Some(Value::Object(root))) => Ok(Some(root)),
        Ok(Some(_)) => Err(format!(
            "{} does not hold a JSON object, so it was not changed",
            path.display()
        )),
        Err(WriteError::Unparseable { path, .. }) => Err(format!(
            "{} is not valid JSON, so it was not changed; fix the file, then run the command again",
            path.display()
        )),
        Err(error) => Err(failure(error)),
    }
}

/// Back up the settings file, then replace it with `root`.
fn write_settings(path: &Path, root: Map<String, Value>) -> Result<(), String> {
    backup_file(path).map_err(failure)?;
    write_json_atomic(path, &Value::Object(root)).map_err(failure)
}

/// Add Clio's hook to `root` once. A `SessionStart` entry that already holds Clio's hook has its command refreshed instead, so a changed path does not add a second entry. Returns whether `root` changed.
fn merge(root: &mut Map<String, Value>, command: &str) -> Result<bool, String> {
    let Value::Object(hooks) = root
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
    else {
        return Err(String::from(
            "`hooks` in the Claude settings is not a JSON object",
        ));
    };
    let Value::Array(groups) = hooks
        .entry("SessionStart")
        .or_insert_with(|| Value::Array(Vec::new()))
    else {
        return Err(String::from(
            "`SessionStart` in the Claude settings is not a JSON array",
        ));
    };
    for group in groups.iter_mut() {
        let Some(list) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
            continue;
        };
        if let Some(hook) = list.iter_mut().find(|hook| is_clio_hook(hook)) {
            if hook["command"] == command {
                return Ok(false);
            }
            hook["command"] = Value::from(command);
            return Ok(true);
        }
    }
    groups.push(json!({ "hooks": [{ "type": "command", "command": command }] }));
    Ok(true)
}

/// Remove Clio's hook from `root`. A group whose only hook was Clio's goes too, and `SessionStart` and `hooks` go when that removal leaves them empty. A group that held other hooks keeps them. Returns whether anything was removed.
fn remove(root: &mut Map<String, Value>) -> bool {
    let Some(Value::Object(hooks)) = root.get_mut("hooks") else {
        return false;
    };
    let Some(Value::Array(groups)) = hooks.get_mut("SessionStart") else {
        return false;
    };
    let mut removed = false;
    groups.retain_mut(|group| {
        let Some(list) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
            return true;
        };
        let before = list.len();
        list.retain(|hook| !is_clio_hook(hook));
        if list.len() == before {
            return true;
        }
        removed = true;
        !list.is_empty()
    });
    if !removed {
        return false;
    }
    if groups.is_empty() {
        hooks.remove("SessionStart");
    }
    if hooks.is_empty() {
        root.remove("hooks");
    }
    true
}

/// Whether a hook entry is Clio's: its command names the pointer file.
fn is_clio_hook(hook: &Value) -> bool {
    hook.get("command")
        .and_then(Value::as_str)
        .is_some_and(|command| command.contains(POINTER_FILE))
}

/// The plain message for a write failure. Clio's own message is kept, and an unparseable file reports only its path.
fn failure(error: WriteError) -> String {
    match error {
        WriteError::Io { detail } => detail,
        WriteError::Unparseable { path, .. } => {
            format!(
                "{} is not valid JSON, so it was not changed",
                path.display()
            )
        }
    }
}

#[cfg(test)]
#[path = "claude_pointer_tests.rs"]
mod tests;
