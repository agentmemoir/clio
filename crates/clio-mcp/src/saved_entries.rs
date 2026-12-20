// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for naming, at MCP start, the deployment-file
//! entries an earlier release's MCP surface may have saved with operator
//! authority.
//!
//! ## Owns
//! - Finding `provider.allow_hosts` entries and operator paths the deployment
//!   file sets that no operator layer also sets
//! - The start notice for each one
//!
//! ## Does not own
//! - The refusal of a new save (`provider_destination`, `config_tools`)
//! - Where each layer is stored (`clio-config`)
//!
//! ## Boundary
//!
//! Trust does not change here: a named entry keeps working as before.

use crate::provider_destination::{ALLOW_HOSTS_PATH, normalise_host};
use serde_json::Value;

/// The operator allowlist this process starts with, after naming each saved
/// entry [`name_saved_entries`] finds.
pub(crate) fn allow_hosts_at_open(runtime: &clio_config::Runtime) -> Vec<String> {
    name_saved_entries(runtime);
    crate::provider_destination::allow_hosts_in(runtime)
}

/// Deployment-file `provider.allow_hosts` entries no operator layer (config
/// file, environment, applied profile) also names.
///
/// Before #993 an MCP caller could save this list at deployment scope. The file
/// does not record who wrote an entry, so such an entry is read as the
/// operator's own: fetched without the address-class check and with the
/// server's provider key. An entry another operator layer names is the
/// operator's; the rest cannot be told apart from an operator's
/// `clio config set --scope deployment`, so each is named at start.
pub(crate) fn saved_hosts_outside_operator_layers(runtime: &clio_config::Runtime) -> Vec<String> {
    fn hosts(value: &Value) -> Vec<String> {
        value
            .as_array()
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|host| !host.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }
    let Some(saved) = runtime.deployment_field(ALLOW_HOSTS_PATH) else {
        return Vec::new();
    };
    let operator: Vec<String> = runtime
        .operator_fields(ALLOW_HOSTS_PATH)
        .flat_map(hosts)
        .collect();
    hosts(saved)
        .into_iter()
        .filter(|host| {
            !operator
                .iter()
                .any(|named| normalise_host(named) == normalise_host(host))
        })
        .collect()
}

/// Deployment-file values of [`crate::config_tools::OPERATOR_SAVED_PATHS`]
/// that no operator layer sets to the same value.
///
/// Before #1022 an MCP caller could save each of these paths at deployment
/// scope, and the file does not record who wrote it, so each is named at start
/// like a saved provider host.
pub(crate) fn saved_paths_outside_operator_layers(
    runtime: &clio_config::Runtime,
) -> Vec<&'static str> {
    crate::config_tools::OPERATOR_SAVED_PATHS
        .iter()
        .copied()
        .filter(|path| {
            runtime
                .deployment_field(path)
                .is_some_and(|saved| !runtime.operator_fields(path).any(|named| named == saved))
        })
        .collect()
}

/// Warn at start about each entry [`saved_hosts_outside_operator_layers`]
/// and [`saved_paths_outside_operator_layers`] return, naming the host or the
/// path (never the value, which can hold a credential) and how to keep or
/// remove it. Trust does not change: the entry keeps working as before.
///
/// The notice is logged at error level, which every `log.level` prints, so a
/// saved `log.level` cannot hide it.
fn name_saved_entries(runtime: &clio_config::Runtime) {
    for path in saved_paths_outside_operator_layers(runtime) {
        clio_config::log::error(
            "config path is saved only in the deployment file",
            &[
                ("path", path),
                (
                    "detail",
                    "an earlier release let an MCP caller save this path at deployment scope, \
                     and the file does not record who wrote it; the value is read with operator \
                     authority. To keep it, also set it in the config file or its environment \
                     variable; to change it, run `clio config set` with --scope deployment",
                ),
            ],
        );
    }
    for host in saved_hosts_outside_operator_layers(runtime) {
        clio_config::log::error(
            "provider.allow_hosts entry is saved only in the deployment file",
            &[
                ("host", host.as_str()),
                (
                    "detail",
                    "an earlier release let an MCP caller save this list at deployment scope, and \
                     the file does not record who wrote an entry; the host is fetched with \
                     operator authority. To keep it, also name it in the config file or \
                     CLIO_PROVIDER_ALLOW_HOSTS; to drop it, run `clio config set \
                     provider.allow_hosts` with --scope deployment",
                ),
            ],
        );
    }
}

#[cfg(test)]
#[path = "saved_entries_tests.rs"]
mod saved_entries_tests;
