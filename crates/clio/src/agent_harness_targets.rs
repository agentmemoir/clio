// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for resolving where a direct-write harness's config file lives on this machine, and the entry shape that file uses: one descriptor per harness, computed from an injectable environment. It also joins a harness's skill root to that same environment.
//!
//! ## Owns
//! - The `DirectWriteConfig` descriptor: the config file path, the top-level
//!   key that holds server entries, and the entry `type` field
//! - The `DirectWriteEnv` seam: the OS layout and the directories the
//!   layouts read, injectable for tests, and the home directory it resolves
//!   roots under
//! - The per-harness resolution: Cursor's home-joined global config, and
//!   GitHub Copilot's VS Code profile file, or its Copilot home file when VS
//!   Code is not on this machine
//! - The skill root a harness's record names, joined to the home directory
//!
//! ## Does not own
//! - The harness records, their mechanisms, and name resolution (see
//!   `agent_harness`)
//! - Writing, parsing, or merging any config file (see `agent_harness_write`
//!   and the install flow)
//!
//! ## Boundary
//!
//! Changes to where a direct-write harness keeps its config, or how its
//! entries are shaped, should normally require changes here. Changes to
//! which harnesses exist, or how a config file is written, should not.
//!
//! Keep this module focused on direct-write config and skill-root resolution.

use crate::agent_harness::SkillRoot;
use std::path::{Path, PathBuf};

/// The portable cross-client skill root, home-relative.
pub(crate) const PORTABLE_SKILL_ROOT: &str = ".agents/skills";

/// The JSON config file a direct-write harness reads, and the entry shape
/// Clio writes into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirectWriteConfig {
    /// Path of the JSON config file Clio writes.
    pub path: PathBuf,
    /// Top-level key the harness reads server entries from.
    pub top_level_key: &'static str,
    /// The `type` field each entry carries, when the harness wants one.
    pub entry_type: Option<&'static str>,
}

/// Which OS layout resolves the VS Code user-profile directory: macOS under
/// `~/Library/Application Support`, Windows under `%APPDATA%`, Linux and
/// other Unix under `$XDG_CONFIG_HOME`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OsLayout {
    Mac,
    Windows,
    Linux,
}

/// Where a direct-write harness's config files live: the OS layout, the home
/// directory, and the config roots the layouts use. Injectable for tests,
/// like `DelegateEnv`.
pub(crate) struct DirectWriteEnv {
    os: OsLayout,
    home: PathBuf,
    xdg_config_home: Option<PathBuf>,
    appdata: Option<PathBuf>,
    copilot_home: Option<PathBuf>,
    /// The Claude config directory: `CLAUDE_CONFIG_DIR` when set.
    claude_config_dir: Option<PathBuf>,
    /// The Codex home: `CODEX_HOME` when set.
    codex_home: Option<PathBuf>,
    /// The Hermes home: `HERMES_HOME` when set.
    hermes_home: Option<PathBuf>,
}

impl DirectWriteEnv {
    /// The real machine: directories from the process environment, the OS
    /// layout from the target platform.
    pub(crate) fn production() -> DirectWriteEnv {
        DirectWriteEnv {
            os: if cfg!(target_os = "macos") {
                OsLayout::Mac
            } else if cfg!(target_os = "windows") {
                OsLayout::Windows
            } else {
                OsLayout::Linux
            },
            home: absolute_env_value(home_value()).unwrap_or_default(),
            xdg_config_home: absolute_env_value(std::env::var_os("XDG_CONFIG_HOME")),
            appdata: absolute_env_value(std::env::var_os("APPDATA")),
            copilot_home: std::env::var_os("COPILOT_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
            claude_config_dir: std::env::var_os("CLAUDE_CONFIG_DIR")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
            codex_home: std::env::var_os("CODEX_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
            hermes_home: std::env::var_os("HERMES_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
        }
    }

    /// An injected environment, so tests never touch the real process
    /// environment. Test-only: production always uses [`production`].
    #[cfg(test)]
    pub(crate) fn with(
        os: OsLayout,
        home: PathBuf,
        xdg_config_home: Option<PathBuf>,
        appdata: Option<PathBuf>,
        copilot_home: Option<PathBuf>,
    ) -> DirectWriteEnv {
        DirectWriteEnv {
            os,
            home,
            xdg_config_home,
            appdata,
            copilot_home,
            claude_config_dir: None,
            codex_home: None,
            hermes_home: None,
        }
    }

    /// Set the Claude config directory, as `CLAUDE_CONFIG_DIR` does. Test-only.
    #[cfg(test)]
    pub(crate) fn with_claude_config_dir(mut self, dir: PathBuf) -> DirectWriteEnv {
        self.claude_config_dir = Some(dir);
        self
    }

    /// Set the Codex home, as `CODEX_HOME` does. Test-only.
    #[cfg(test)]
    pub(crate) fn with_codex_home(mut self, dir: PathBuf) -> DirectWriteEnv {
        self.codex_home = Some(dir);
        self
    }

    /// The home directory this environment resolves roots under, when it is known.
    pub(crate) fn home(&self) -> Option<&Path> {
        (!self.home.as_os_str().is_empty()).then_some(self.home.as_path())
    }

    /// A directory under the home, when the home is known.
    fn under_home(&self, relative: &str) -> Option<PathBuf> {
        (!self.home.as_os_str().is_empty()).then(|| self.home.join(relative))
    }

    /// The Claude config directory: `CLAUDE_CONFIG_DIR` when set, else `.claude`
    /// under the home. `None` when neither is known.
    /// A relative `CLAUDE_CONFIG_DIR` is refused: it names no root, so the result
    /// is `None` and not the home default.
    pub(crate) fn claude_root(&self) -> Option<PathBuf> {
        match &self.claude_config_dir {
            Some(dir) => dir.is_absolute().then(|| dir.clone()),
            None => self.under_home(".claude"),
        }
    }

    /// The Copilot fallback directory: `COPILOT_HOME` when set, else the
    /// `.copilot` directory under the home.
    /// A relative `COPILOT_HOME` is refused, as `claude_root` refuses one.
    fn copilot_fallback_dir(&self) -> Option<PathBuf> {
        match &self.copilot_home {
            Some(dir) => dir.is_absolute().then(|| dir.clone()),
            None => self.under_home(".copilot"),
        }
    }

    /// Refuse a delegate config root that is not an absolute path. `HERMES_HOME` counts for Hermes only, which is the one harness that reads it.
    ///
    /// # Errors
    /// The message names the variable.
    pub(crate) fn refuse_relative_overrides(&self, harness: &str) -> Result<(), String> {
        let hermes_home = self.hermes_home.as_ref().filter(|_| harness == "hermes");
        for (name, dir) in [
            ("HOME", Some(&self.home)),
            ("CLAUDE_CONFIG_DIR", self.claude_config_dir.as_ref()),
            ("CODEX_HOME", self.codex_home.as_ref()),
            ("HERMES_HOME", hermes_home),
        ] {
            if dir.is_some_and(|d| !d.is_absolute()) {
                return Err(format!(
                    "{name} is not an absolute path, so Clio will not write a config file under the working directory"
                ));
            }
        }
        Ok(())
    }

    /// The Codex home: `CODEX_HOME` when set, else `.codex` under the home.
    /// A relative `CODEX_HOME` is refused, as `claude_root` refuses one.
    pub(crate) fn codex_root(&self) -> Option<PathBuf> {
        match &self.codex_home {
            Some(dir) => dir.is_absolute().then(|| dir.clone()),
            None => self.under_home(".codex"),
        }
    }

    /// The `OpenCode` config directory: `opencode` under `XDG_CONFIG_HOME` when
    /// that is an absolute path, else under `.config` in the home.
    pub(crate) fn opencode_root(&self) -> Option<PathBuf> {
        self.xdg_config_home
            .clone()
            .filter(|dir| dir.is_absolute())
            .or_else(|| self.under_home(".config"))
            .map(|dir| dir.join("opencode"))
    }

    /// The Gemini directory under the home, which Antigravity reads its global rules from.
    pub(crate) fn gemini_root(&self) -> Option<PathBuf> {
        self.under_home(".gemini")
    }
}

/// The variable that names the home directory in both harness environments: `HOME`, or `USERPROFILE` when `HOME` is unset, as on a default Windows session.
pub(crate) fn home_value() -> Option<std::ffi::OsString> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
}

/// The skill root a record names, joined to the home directory, or the Claude
/// skills folder under the Claude config directory. `None` when that base is
/// unknown, so the caller refuses rather than writing to a relative path.
/// An environment value kept only when it is an absolute path. A relative value is ignored, as the XDG base-directory spec requires for `XDG_CONFIG_HOME`.
pub(crate) fn absolute_env_value(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value.map(PathBuf::from).filter(|path| path.is_absolute())
}

pub(crate) fn resolve_skill_root(root: SkillRoot, env: &DirectWriteEnv) -> Option<PathBuf> {
    match root {
        SkillRoot::Native(relative) => env.under_home(relative),
        SkillRoot::ClaudeSkills => env.claude_root().map(|dir| dir.join("skills")),
        SkillRoot::Portable => env.under_home(PORTABLE_SKILL_ROOT),
    }
}

/// The config file the named direct-write harness uses on this machine.
/// `None` when the harness is unknown here or no file can be resolved.
pub(crate) fn direct_write_config(name: &str, env: &DirectWriteEnv) -> Option<DirectWriteConfig> {
    match name {
        "cursor" => env.under_home(".cursor").map(|dir| DirectWriteConfig {
            path: dir.join("mcp.json"),
            top_level_key: "mcpServers",
            entry_type: None,
        }),
        "github copilot" => copilot_config(env),
        _ => None,
    }
}

/// Every file that can hold Clio's entry for the named harness, so that
/// uninstall also finds an entry written before VS Code arrived or left.
pub(crate) fn direct_write_configs(name: &str, env: &DirectWriteEnv) -> Vec<DirectWriteConfig> {
    if name != "github copilot" {
        return direct_write_config(name, env).into_iter().collect();
    }
    let vs_code = vscode_profile_dir(env).map(|dir| vs_code_config(&dir));
    [vs_code, copilot_home_config(env)]
        .into_iter()
        .flatten()
        .collect()
}

/// The GitHub Copilot config file install writes: the VS Code user-profile
/// `mcp.json` when VS Code is on this machine, otherwise `mcp-config.json` under
/// `COPILOT_HOME` or `~/.copilot`, which Copilot CLI reads. The two files differ
/// in top-level key and entry shape, so the choice is part of the descriptor.
fn copilot_config(env: &DirectWriteEnv) -> Option<DirectWriteConfig> {
    match vscode_profile_dir(env) {
        Some(dir) if holds_vs_code_data(&dir) => Some(vs_code_config(&dir)),
        _ => copilot_home_config(env),
    }
}

fn vs_code_config(dir: &Path) -> DirectWriteConfig {
    DirectWriteConfig {
        path: dir.join("mcp.json"),
        top_level_key: "servers",
        entry_type: Some("stdio"),
    }
}

fn copilot_home_config(env: &DirectWriteEnv) -> Option<DirectWriteConfig> {
    env.copilot_fallback_dir().map(|dir| DirectWriteConfig {
        path: dir.join("mcp-config.json"),
        top_level_key: "mcpServers",
        entry_type: Some("local"),
    })
}

/// Whether the VS Code user folder holds anything Clio did not write. An install
/// writes `mcp.json` there and its backups beside it, so a folder that is
/// missing or holds only those is not a VS Code install.
fn holds_vs_code_data(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name != "mcp.json" && !name.starts_with("mcp.json.clio-backup-")
        })
    })
}

/// The VS Code user-profile directory that holds `mcp.json`, per OS layout.
/// `None` when the layout's directories cannot be resolved, which sends
/// GitHub Copilot to its fallback file.
fn vscode_profile_dir(env: &DirectWriteEnv) -> Option<PathBuf> {
    let code_user = Path::new("Code").join("User");
    let base = match env.os {
        OsLayout::Mac => env.under_home("Library/Application Support")?,
        OsLayout::Linux => env
            .xdg_config_home
            .clone()
            .or_else(|| env.under_home(".config"))?,
        OsLayout::Windows => env
            .appdata
            .clone()
            .or_else(|| env.under_home("AppData/Roaming"))?,
    };
    Some(base.join(code_user))
}

#[cfg(test)]
#[path = "agent_harness_targets_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "agent_harness_targets_flow_tests.rs"]
mod flow_tests;
