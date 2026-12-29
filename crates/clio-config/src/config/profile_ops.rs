// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//
//! # Responsibility
//!
//! This module is responsible for profile list/apply and `ranking_env` tool handlers on `Runtime`.
//!
//! ## Owns
//! - `config_profiles` / `config_profile_apply`
//! - `ranking_env_get` / `ranking_env_set`
//! - The `mcp.tool_profile` accessor that names the configured tool preset
//! - The `mcp.discovery` accessor that gates the discovery tools, and the
//!   installed switch that overrides it
//! - The installed-selection accessor that resolves the effective tool groups
//!
//! ## Does not own
//! - Overlay merge order or `config_get` / `config_set`
//! - Ranking weight validation math (see `ranking`)
//!
//! ## Boundary
//!
//! Changes to profile-apply side effects on Runtime should normally require changes here.
//! Changes to config path validation should not require changes here.
//!
//! Keep this module focused on profile and `ranking_env` Runtime handlers.

use super::merge::json_diff;
use super::{
    ConfigProfileApplyData, ConfigProfilesData, ProfileSummary, RankingEnvGetData,
    RankingEnvSetData, Runtime,
};
use crate::error::{AmError, ErrorCode, ToolResult};
use crate::log;
use crate::profile::{Profile, builtin_profiles, coding_tool_inventory, lookup_profile};
use crate::ranking::{
    DEFAULT_RETENTION_HALF_LIFE_DAYS, RankingEnv, RankingEnvPatch, preview_patch,
};
use clio_types::{DEFAULT_PRESET, ToolGroup, ToolPreset, bound_names, closure};
use serde_json::{Value, json};

impl Runtime {
    #[must_use]
    pub fn config_profiles(&self) -> ToolResult<ConfigProfilesData> {
        let profiles: Vec<ProfileSummary> = builtin_profiles()
            .into_iter()
            .map(|p| ProfileSummary {
                name: p.name,
                description: p.description,
                single_host: p.single_host,
                omit_sync: p.omit_sync,
                fr10_satisfied: p.fr10_satisfied,
            })
            .collect();
        ToolResult::success(ConfigProfilesData {
            profiles,
            active: self.active_profile.clone(),
        })
    }

    pub fn config_profile_apply(&mut self, name: &str) -> ToolResult<ConfigProfileApplyData> {
        ToolResult::from_result(self.config_profile_apply_inner(name))
    }

    fn config_profile_apply_inner(
        &mut self,
        name: &str,
    ) -> Result<ConfigProfileApplyData, AmError> {
        let profile = lookup_profile(name).ok_or_else(|| {
            AmError::new(
                ErrorCode::UnknownProfile,
                format!("unknown profile `{name}`"),
            )
        })?;
        let before = self.effective_masked();
        let omit_sync = profile.omit_sync;
        self.apply_profile(&profile);
        log::info("config_profile_apply", &[("name", &profile.name)]);
        let after = self.effective_masked();
        Ok(ConfigProfileApplyData {
            name: profile.name,
            diff: json_diff(&before, &after),
            bank_policy: self.bank_policy.clone(),
            fr10_satisfied: false,
            note: "Profile apply changes tunable knobs only; it does not bypass the category or admission gates, and packaging alone does not satisfy them.".into(),
            tool_inventory: coding_tool_inventory(omit_sync),
        })
    }

    pub(super) fn apply_profile(&mut self, profile: &Profile) {
        self.active_profile = Some(profile.name.clone());
        self.bank_policy = profile.bank_default.clone();
        self.ranking = profile.ranking.clone();
        self.profile_overlay.clear();
        self.profile_bundle.clear();
        self.profile_bundle.insert(
            "backend".into(),
            Value::String(profile.backend_hint.clone()),
        );
        self.profile_bundle
            .insert("log.level".into(), Value::String(profile.log_level.clone()));
        self.profile_bundle.insert(
            "injection.budget_tokens".into(),
            json!(profile.injection_budget_tokens),
        );
        self.profile_bundle
            .insert("sync.omit".into(), json!(profile.omit_sync));
        self.profile_bundle
            .insert("mcp.revision".into(), json!(profile.mcp_revision));
        self.profile_bundle
            .insert("mcp.transports".into(), json!(profile.mcp_transports));
        self.profile_bundle
            .insert("fr10_satisfied".into(), json!(false));
        self.sync_log_level();
    }

    #[must_use]
    pub fn ranking_env_get(&self) -> ToolResult<RankingEnvGetData> {
        ToolResult::success(RankingEnvGetData {
            ranking: self.ranking.clone(),
            default_retention_half_life_days: DEFAULT_RETENTION_HALF_LIFE_DAYS,
        })
    }

    /// The live ranking environment, borrowed.
    ///
    /// `ranking_env_set` writes `self.ranking` in place, so an in-process caller
    /// that needs the value a wave will actually use reads it here rather than
    /// unwrapping the tool envelope from [`Self::ranking_env_get`].
    #[must_use]
    pub fn ranking_env(&self) -> &RankingEnv {
        &self.ranking
    }

    /// The tool preset `mcp.tool_profile` selects.
    ///
    /// An absent key is the default preset. A value that is not one of the
    /// preset names fails closed with the names this build knows, the way the
    /// other enum-valued keys of the effective document answer an unknown word,
    /// so a typo cannot quietly select a different profile than the one written.
    ///
    /// # Errors
    /// `mcp.tool_profile` is not a string, or names no preset this build knows.
    #[must_use = "an unknown profile is a configuration fault, not a preset"]
    pub fn mcp_tool_profile(&self) -> Result<ToolPreset, AmError> {
        let binding = self.effective_raw();
        let Some(value) = binding.pointer("/mcp/tool_profile") else {
            return Ok(DEFAULT_PRESET);
        };
        let Some(name) = value.as_str() else {
            return Err(AmError::new(
                ErrorCode::InvalidType,
                format!("mcp.tool_profile must be a string, got `{value}`"),
            ));
        };
        ToolPreset::from_str(name).ok_or_else(|| {
            AmError::new(
                ErrorCode::OutOfRange,
                format!(
                    "mcp.tool_profile `{name}` is not one of {}",
                    ToolPreset::ALL.map(ToolPreset::as_str).join("|")
                ),
            )
        })
    }

    /// True when discovery is on: the switch a caller installed ahead of the
    /// document, else `mcp.discovery`.
    ///
    /// An absent key, or a value that is not a boolean, reads as off, so a
    /// deployment that never sets the key keeps the listing and dispatch it has.
    #[must_use]
    pub fn mcp_discovery(&self) -> bool {
        if let Some(discovery) = self.discovery {
            return discovery;
        }
        self.effective_raw()
            .pointer("/mcp/discovery")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// Select discovery ahead of `mcp.discovery`, the way a transport surfaces
    /// its own switch.
    pub fn set_mcp_discovery(&mut self, discovery: Option<bool>) {
        self.discovery = discovery;
    }

    /// The tool groups the effective selection names: the selection a caller
    /// installed ahead of the document, else `mcp.tool_profile`, else
    /// [`DEFAULT_PRESET`].
    ///
    /// Every reader of the visible tool set resolves here, so a flag, a config
    /// setting, and the default have exactly one precedence. Both branches
    /// answer with their dependency closure applied, so a caller installing a
    /// raw group reads back the same set a listing derives from, not the raw
    /// selection alone.
    ///
    /// # Errors
    /// `mcp.tool_profile` is not a string, or names no preset this build knows.
    #[must_use = "an unknown profile is a configuration fault, not a grouping"]
    pub fn mcp_tool_groups(&self) -> Result<Vec<ToolGroup>, AmError> {
        match &self.tool_groups {
            Some(groups) => Ok(closure(groups)),
            None => Ok(self.mcp_tool_profile()?.resolve()),
        }
    }

    /// Select the tool groups ahead of `mcp.tool_profile`, the way a transport
    /// surfaces its own selection flag.
    pub fn set_mcp_tool_groups(&mut self, groups: Vec<ToolGroup>) {
        self.tool_groups = Some(groups);
    }

    /// The tools the effective selection lists by name beside its groups: the
    /// names installed with a selection, else the names `mcp.tool_profile` lists.
    ///
    /// An installed selection answers alone, so a group list installed without
    /// names lists none, whatever the document says.
    ///
    /// # Errors
    /// `mcp.tool_profile` is not a string, or names no preset this build knows.
    #[must_use = "an unknown profile is a configuration fault, not a list of names"]
    pub fn mcp_tool_names(&self) -> Result<Vec<&'static str>, AmError> {
        match &self.tool_groups {
            Some(_) => Ok(self.tool_names.clone()),
            None => Ok(self.mcp_tool_profile()?.tool_names().to_vec()),
        }
    }

    /// Select tools by name ahead of `mcp.tool_profile`, beside the groups
    /// [`Self::set_mcp_tool_groups`] installs, or alone when it installs none.
    ///
    /// # Errors
    /// A name is not a bound tool. The selection in force is then unchanged.
    pub fn set_mcp_tool_names(&mut self, names: &[&str]) -> Result<(), AmError> {
        self.tool_names = bound_names(names)
            .map_err(|error| AmError::new(ErrorCode::OutOfRange, error.to_string()))?;
        self.tool_groups.get_or_insert_default();
        Ok(())
    }

    pub fn ranking_env_set(
        &mut self,
        patch: &RankingEnvPatch,
        dry_run: bool,
    ) -> ToolResult<RankingEnvSetData> {
        ToolResult::from_result(self.ranking_env_set_inner(patch, dry_run))
    }

    fn ranking_env_set_inner(
        &mut self,
        patch: &RankingEnvPatch,
        dry_run: bool,
    ) -> Result<RankingEnvSetData, AmError> {
        let normalized = preview_patch(&self.ranking, patch)?;
        if dry_run {
            return Ok(RankingEnvSetData {
                dry_run: true,
                applied: false,
                ranking: normalized,
            });
        }
        self.ranking = normalized.clone();
        Ok(RankingEnvSetData {
            dry_run: false,
            applied: true,
            ranking: normalized,
        })
    }
}

#[cfg(test)]
#[path = "profile_ops_tests.rs"]
mod profile_ops_tests;
