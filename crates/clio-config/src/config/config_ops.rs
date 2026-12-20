// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the `config_get` / `config_set` tool handlers on `Runtime`.
//!
//! ## Owns
//! - `config_get` pointer resolution and secret masking of the result
//! - `config_set` path/value validation, scope routing, and deployment persistence
//!
//! ## Does not own
//! - Overlay merge order and the effective config tree (see `super`)
//! - Path and value allowlist rules (see `super::validate`)
//! - Profile apply and `ranking_env_*` handlers (see `profile_ops`)
//!
//! ## Boundary
//!
//! Changes to what `config_get` / `config_set` returns should normally require changes here.
//! Changes to validation rules or merge order should not require changes here.
//!
//! Keep this module focused on the `config_get` / `config_set` Runtime handlers.

use super::merge::{path_to_pointer, value_as_string};
use super::persist::{check_overwritable, save_overlay_file_checked};
use super::validate::{validate_set_path, validate_set_value};
use super::{ConfigGetData, ConfigScope, ConfigSetData, Runtime};
use crate::error::{AmError, ErrorCode, ToolResult};
use crate::log;
use crate::secret::{masked_at_path, masked_clone, value_is_secret};
use serde_json::Value;

impl Runtime {
    #[must_use]
    pub fn config_get(&self, path: Option<&str>) -> ToolResult<ConfigGetData> {
        ToolResult::from_result(self.config_get_inner(path))
    }

    fn config_get_inner(&self, path: Option<&str>) -> Result<ConfigGetData, AmError> {
        // Resolve the pointer on the unmasked tree and mask only the value it
        // names: the masked tree holds rewritten values, not the stored ones, so
        // a caller's pointer must be resolved against the real shape and the
        // result masked on the way out.
        let raw = self.effective_raw();
        let value = match path {
            None | Some("") => masked_clone(&raw),
            Some(p) => {
                let pointer = path_to_pointer(p);
                let found = raw.pointer(&pointer).ok_or_else(|| {
                    AmError::new(ErrorCode::UnknownPath, format!("unknown config path `{p}`"))
                })?;
                masked_at_path(p, found)
            }
        };
        Ok(ConfigGetData {
            path: path.unwrap_or("").to_owned(),
            value,
            active_profile: self.active_profile.clone(),
        })
    }

    pub fn config_set(
        &mut self,
        path: &str,
        value: Value,
        scope: ConfigScope,
    ) -> ToolResult<ConfigSetData> {
        ToolResult::from_result(self.config_set_inner(path, value, scope))
    }

    fn config_set_inner(
        &mut self,
        path: &str,
        value: Value,
        scope: ConfigScope,
    ) -> Result<ConfigSetData, AmError> {
        validate_set_path(path)?;
        validate_set_value(path, &value)?;
        // Take the overwrite guard before the overlay changes, so a refusal
        // leaves the live overlay, log level, and bank policy as they were.
        // The guard stays alive until the save below replaces the file.
        let checked = if scope == ConfigScope::Deployment {
            match self.deployment_path.clone() {
                Some(path_buf) => {
                    let guard = check_overwritable(&path_buf)?;
                    Some((path_buf, guard))
                }
                None => None,
            }
        } else {
            None
        };
        {
            let overlay = match scope {
                ConfigScope::Session => &mut self.session_overlay,
                ConfigScope::Profile => {
                    if self.active_profile.is_none() {
                        return Err(AmError::new(
                            ErrorCode::InvalidArgument,
                            "config_set scope=profile requires an active profile",
                        ));
                    }
                    &mut self.profile_overlay
                }
                ConfigScope::Deployment => &mut self.deployment_overlay,
            };
            overlay.insert(path.to_owned(), value.clone());
        }
        if path == "log.level" {
            self.sync_log_level();
        }
        if path == "bank.policy" {
            // Validated above; deserialize cannot fail for allowlisted shapes.
            self.bank_policy =
                serde_json::from_value(value.clone()).expect("bank.policy after validate");
        }
        if let Some((path_buf, mut checked)) = checked {
            // Save over the file as it is on disk now, not over the copy this
            // process loaded when it opened, so a concurrent edit of another
            // path (another process, `clio config set`) is kept.
            let mut saved = checked.take_on_disk();
            saved.insert(path.to_owned(), value.clone());
            save_overlay_file_checked(&path_buf, &saved, &checked)?;
        }
        log::info("config_set", &[("path", path), ("scope", scope.as_str())]);
        let shown = value_as_string(&value);
        Ok(ConfigSetData {
            path: path.to_owned(),
            scope: scope.as_str().to_owned(),
            value: if value_is_secret(path, &shown) {
                Value::String(crate::secret::mask_secret(&shown))
            } else {
                value
            },
        })
    }
}

#[cfg(test)]
#[path = "config_ops_tests.rs"]
mod config_ops_tests;
