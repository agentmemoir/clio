// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the environment a delegate run reads: the
//! `PATH` lookup that finds a harness binary, and the config file each delegate
//! harness keeps, resolved from the variable its own vendor reads. It is
//! injectable, so tests never touch the real `PATH` or the real home directory.
//!
//! ## Owns
//! - The `DelegateEnv` seam, built from the process environment in production
//!   and from explicit values in tests
//! - The config file path of each delegate harness: `CLAUDE_CONFIG_DIR` for
//!   Claude, `CODEX_HOME` for Codex, `XDG_CONFIG_HOME` for `OpenCode`, and
//!   `HERMES_HOME` with the active profile for Hermes, each falling back to the
//!   home directory when it is unset
//!
//! ## Does not own
//! - The harness registry and the fallback file name of each harness (see
//!   `agent_harness`)
//! - Running a vendor command or reading its config back (see
//!   `agent_harness_delegate`)
//!
//! ## Boundary
//!
//! Changes to the variable that moves a vendor's config file should normally
//! require changes here. Changes to a vendor command or to the read-back should
//! not.
//!
//! Keep this module focused on the delegate environment.

use crate::agent_harness::HarnessRecord;
use crate::agent_harness_delegate_path::path_candidates;
use crate::agent_harness_targets::absolute_env_value;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// How a harness binary is found: a binary name, and its `PATH` candidates in
/// search order.
type BinaryLookup = Box<dyn Fn(&str) -> Vec<PathBuf>>;

/// Where a harness binary is found and where its config file lives.
pub(crate) struct DelegateEnv {
    pub(super) lookup: BinaryLookup,
    pub(super) home: PathBuf,
    /// The Codex home: `CODEX_HOME` when set, else `.codex` under the home.
    codex_home: PathBuf,
    /// The Claude config directory: `CLAUDE_CONFIG_DIR` when set.
    claude_config_dir: Option<PathBuf>,
    /// The XDG config base: `XDG_CONFIG_HOME` when it is an absolute path.
    xdg_config_home: Option<PathBuf>,
    /// The folder where Hermes keeps `config.yaml`, see [`hermes_home`].
    hermes_home: PathBuf,
    pub(super) clio_config_dir: PathBuf,
}

impl DelegateEnv {
    /// The real machine: the binary comes from `PATH`, and each config file
    /// from the variable its vendor reads, or from the user's home directory.
    pub(crate) fn production() -> DelegateEnv {
        let home =
            absolute_env_value(crate::agent_harness_targets::home_value()).unwrap_or_default();
        let codex_home = std::env::var_os("CODEX_HOME")
            .filter(|value| !value.is_empty())
            .map_or_else(|| home.join(".codex"), PathBuf::from);
        DelegateEnv {
            lookup: Box::new(path_candidates),
            codex_home,
            claude_config_dir: std::env::var_os("CLAUDE_CONFIG_DIR")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute()),
            clio_config_dir: clio_config::config::default_config_dir(&|key| {
                if key == "HOME" {
                    home.to_str().map(str::to_owned)
                } else {
                    std::env::var(key).ok()
                }
            })
            .unwrap_or_default(),
            hermes_home: hermes_home(std::env::var_os("HERMES_HOME"), &home),
            home,
        }
    }

    /// An injected environment, so tests never touch the real `PATH` or the
    /// real home directory. Test-only: production always uses [`production`].
    #[cfg(test)]
    pub(crate) fn with(
        lookup: impl Fn(&str) -> Vec<PathBuf> + 'static,
        home: PathBuf,
        clio_config_dir: PathBuf,
    ) -> DelegateEnv {
        DelegateEnv {
            lookup: Box::new(lookup),
            codex_home: home.join(".codex"),
            claude_config_dir: None,
            xdg_config_home: None,
            hermes_home: hermes_home(None, &home),
            home,
            clio_config_dir,
        }
    }

    /// Set the Claude config directory, as `CLAUDE_CONFIG_DIR` does. Test-only.
    #[cfg(test)]
    pub(crate) fn with_claude_config_dir(mut self, dir: PathBuf) -> DelegateEnv {
        self.claude_config_dir = Some(dir);
        self
    }

    /// Set the Codex home, as `CODEX_HOME` does. Test-only.
    #[cfg(test)]
    pub(crate) fn with_codex_home(mut self, dir: PathBuf) -> DelegateEnv {
        self.codex_home = dir;
        self
    }

    /// Set the Hermes home, as `HERMES_HOME` does. Test-only.
    #[cfg(test)]
    pub(crate) fn with_hermes_home(mut self, dir: PathBuf) -> DelegateEnv {
        self.hermes_home = hermes_home(Some(dir.into()), &self.home);
        self
    }

    /// Set the XDG config base, as `XDG_CONFIG_HOME` does. Test-only.
    #[cfg(test)]
    pub(crate) fn with_xdg_config_home(mut self, dir: PathBuf) -> DelegateEnv {
        self.xdg_config_home = Some(dir);
        self
    }

    /// The first config root that is not an absolute path, named by its variable.
    /// A config path under such a root would be relative, so the file would be
    /// written under the working directory; the caller refuses instead.
    pub(crate) fn relative_root(&self, harness: &str) -> Option<&'static str> {
        if !self.home.is_absolute() {
            return Some("HOME");
        }
        if self
            .claude_config_dir
            .as_ref()
            .is_some_and(|dir| !dir.is_absolute())
        {
            return Some("CLAUDE_CONFIG_DIR");
        }
        if !self.codex_home.is_absolute() {
            return Some("CODEX_HOME");
        }
        if harness == "hermes" && !self.hermes_home.is_absolute() {
            return Some("HERMES_HOME");
        }
        None
    }

    /// The harness's user-scope config file. The vendor's own variable moves it
    /// when set. Otherwise the file name from the registry record sits under
    /// the home directory.
    pub(super) fn config_path(&self, record: &HarnessRecord) -> PathBuf {
        match record.name {
            "codex" => self.codex_home.join("config.toml"),
            "claude" => match &self.claude_config_dir {
                Some(dir) => dir.join(".claude.json"),
                None => self.home.join(record.config_file),
            },
            "opencode" => match &self.xdg_config_home {
                Some(dir) => dir.join("opencode").join("opencode.json"),
                None => self.home.join(record.config_file),
            },
            "hermes" => self.hermes_home.join("config.yaml"),
            _ => self.home.join(record.config_file),
        }
    }
}

/// Where Hermes keeps `config.yaml`, resolved as Hermes resolves it. A
/// `HERMES_HOME` that is a profile folder is used as it is. Otherwise the root
/// is `HERMES_HOME`, or `.hermes` under the home, and the profile that the
/// root's `active_profile` file names, if any, is a folder under `profiles`.
fn hermes_home(variable: Option<OsString>, home: &Path) -> PathBuf {
    let root = variable
        .filter(|value| !value.is_empty())
        .map_or_else(|| home.join(".hermes"), PathBuf::from);
    if root.parent().and_then(Path::file_name) == Some(OsStr::new("profiles")) {
        return root;
    }
    let active = std::fs::read_to_string(root.join("active_profile")).unwrap_or_default();
    let name = active
        .trim_start_matches('\u{feff}')
        .trim()
        .to_ascii_lowercase();
    // Hermes refuses any other name, and a separator would leave `profiles`.
    let named = !name.is_empty()
        && name != "default"
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if named {
        root.join("profiles").join(name)
    } else {
        root
    }
}

#[cfg(test)]
#[path = "agent_harness_delegate_env_tests.rs"]
mod tests;
