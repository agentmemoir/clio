// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the MCP-bound sync transfer tools
//! (`sync_push` / `sync_pull`, including the bidirectional mode): client
//! config assembly from custody, token masking, and the journal-backed
//! erasure-denial authority every pulled mutation passes before it can write.
//!
//! ## Owns
//! - JSON argument decoding and result shaping for the transfer tools
//! - The transfer tools' authorization: actor and principal resolution, then
//!   the per-bank gate that keeps a run inside its credential's list and out
//!   of a shared bank the deployment has not enabled
//! - The pull and bidirectional runs under `pull_with_denial` /
//!   `bidirectional_with_denial`, so a denied subject is dead-lettered before
//!   it can become readable and a journal this host cannot resolve refuses
//!   the run instead of applying it unguarded
//! - The transfer key read: the explicit `CLIO_SYNC_KEY_FILE` first, else the
//!   recorded store
//! - Full bearer-token masking on the transfer response
//!
//! ## Does not own
//! - Push feed packaging, cursors, and conflict/DLQ semantics (`clio-sync`)
//! - Bank argument decoding and the shared client config (`sync_tools`)
//! - The serve route's own journal authority wiring (`sync_tools`)
//!
//! ## Boundary
//!
//! Changes to the transfer tools' arguments, keys, or denial guard should
//! normally require changes here. Changes to sync protocol semantics should
//! not require changes here.
//!
//! Keep this module focused on the transfer tools and their denial guard.

use crate::runtime::{McpState, now_utc};
use crate::sync_tools::{banks_of, client_cfg, required_custody_cipher};
use crate::write_tools::opt_str;
use clio_compliance::JournalDenialProbe;
use clio_sync::client::{SyncModes, bidirectional_with_denial, pull_with_denial, push};
use clio_types::{AmError, ErrorCode};
use serde_json::{Value, json};

/// `sync_push` / `sync_pull(remote, mode?, banks?, token?)`.
///
/// The tool name fixes the default mode; an explicit `mode` argument overrides
/// it (`bidirectional` pulls then pushes in one operator action). The remote
/// bearer token is echoed as a full mask, never in the clear.
///
/// A bound credential authorizes the whole run: the actor and credential
/// resolve first, then every bank the run touches — named or default-resolved —
/// must sit inside the credential's list. A bank outside the list is refused,
/// never silently dropped from the caller's list, because a dropped bank would
/// report success while the transfer reached nothing it named.
#[inline(never)]
pub(crate) fn transfer(
    state: &McpState,
    args: &Value,
    default_mode: &str,
) -> Result<Value, AmError> {
    transfer_with(state, args, default_mode, &|key| std::env::var(key).ok())
}

/// The transfer run for one environment lookup, so a test can pin the custody
/// keys and the resolved denial journal without reading the machine's own
/// environment.
pub(crate) fn transfer_with(
    state: &McpState,
    args: &Value,
    default_mode: &str,
    get: &dyn Fn(&str) -> Option<String>,
) -> Result<Value, AmError> {
    // The transfer no longer takes a `sync_key`: the key is read from this
    // node's recorded store. Reject any supplied value loudly rather than
    // silently ignore it, because a dropped key would leave the caller
    // believing content was sealed while it left in the clear.
    if args.get("sync_key").is_some() {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            "`sync_push`/`sync_pull` no longer accept `sync_key`; the key is read from this node's recorded sync key store (run `clio sync keygen`)",
        ));
    }
    // Authorization runs before any custody read: the actor and the
    // credential's label resolve first, then every bank the run would touch —
    // the caller's list, or the default bank when the list is omitted — must
    // sit inside the credential's own list. An out-of-list bank is refused,
    // never intersected away: the caller would otherwise see success while the
    // transfer reached a bank the credential does not hold. The default bank is
    // checked only because an omitted list resolves to it.
    let (_actor, label) = state.resolve_actor(args)?;
    let banks = banks_of(state, args)?;
    for bank in &banks {
        state.require_sync_bank(bank)?;
    }
    require_allowed_remote(state, opt_str(args, "remote"))?;
    let mut cfg = client_cfg(state, opt_str(args, "remote"), opt_str(args, "token"));
    cfg.cipher = required_custody_cipher(get)?;
    let mode = SyncModes::parse(opt_str(args, "mode").unwrap_or(default_mode))?;
    let rows = match mode {
        SyncModes::Push => push(&cfg, &banks)?,
        // The pull halves apply remote content, so they run under the journal
        // authority: a denied subject is dead-lettered before it can become
        // readable, and an authority this host cannot resolve refuses.
        SyncModes::Pull => {
            let authority = denial_authority(state, get)?;
            pull_with_denial(&cfg, &banks, Some(&authority))?
        }
        SyncModes::Bidirectional => {
            let authority = denial_authority(state, get)?;
            bidirectional_with_denial(&cfg, &banks, Some(&authority))?
        }
    };
    // The bound label rides on the response rows, so the record of the run
    // names the credential that presented it; an unbound run carries no key.
    let mut out = json!({
        "mode": opt_str(args, "mode").unwrap_or(default_mode),
        "remote": cfg.remote,
        "token": mask_token(cfg.token.as_ref()),
        "encryption": !cfg.cipher.is_empty(),
        "banks": rows,
        "timestamp": now_utc(),
    });
    if let Some(label) = label {
        out["principal"] = json!(label.as_str());
    }
    Ok(out)
}

/// The journal-backed erasure-denial authority one pulled mutation passes
/// before it can write.
///
/// The resolution is [`JournalDenialProbe::resolved`], the same rule and
/// refusal the serve route applies: the journal path the host named, over the
/// deployment resolution (`CLIO_ERASURE_JOURNAL_FILE`, else the data
/// directory). A deployment that cannot name its journal refuses the pull
/// rather than applying it unguarded; a resolved path with no file yet is
/// clear.
///
/// # Errors
/// `ConfigCorrupt` when no journal path resolves, or when a host-named path
/// differs from the deployment resolution.
fn denial_authority(
    state: &McpState,
    get: &dyn Fn(&str) -> Option<String>,
) -> Result<JournalDenialProbe, AmError> {
    JournalDenialProbe::resolved(state.journal_path.as_deref(), get)
}

/// The config path of the sync remotes a non-administrative caller may name.
const ALLOW_REMOTES_POINTER: &str = "/sync/allow_remotes";

/// Refuse a remote this caller may not make the server connect to.
///
/// A transfer opens a TCP connection to the named `host:port` and sends the
/// caller's bearer token there, so a caller who may name any remote can make
/// the server probe internal ports and read back what an internal service
/// answers. An administrator, or the process owner on a local transport, may
/// name any remote, exactly as the administrative verbs allow. Every other
/// caller may name only a remote the operator listed in `sync.allow_remotes`;
/// the compare is the whole `host:port`, case-insensitive, so a listed relay
/// does not open its neighbours. A listed `host:port` also admits
/// `https://host:port`, the same peer over TLS; an entry written with
/// `https://` admits only that form, never plain HTTP. No remote at all is left
/// to the client, which refuses it with its own error and connects nowhere.
///
/// # Errors
/// [`ErrorCode::Forbidden`] naming the setting when the remote is not listed.
fn require_allowed_remote(state: &McpState, remote: Option<&str>) -> Result<(), AmError> {
    let Some(remote) = remote.map(str::trim) else {
        return Ok(());
    };
    let over_tls = remote.strip_prefix("https://");
    if state.authorize_admin().is_ok()
        || allowed_remotes(state).iter().any(|r| {
            r.eq_ignore_ascii_case(remote)
                || over_tls.is_some_and(|peer| r.eq_ignore_ascii_case(peer))
        })
    {
        return Ok(());
    }
    Err(AmError::new(
        ErrorCode::Forbidden,
        format!(
            "sync remote `{remote}` is not in the operator list `sync.allow_remotes`;              a harness or system credential may name any remote, any other caller only a listed one"
        ),
    ))
}

/// The operator's list of sync remotes, empty when unset or unreadable, so a
/// misread can only narrow what a caller may reach.
fn allowed_remotes(state: &McpState) -> Vec<String> {
    let Ok(runtime) = state.config.lock() else {
        return Vec::new();
    };
    runtime
        .effective_raw()
        .pointer(ALLOW_REMOTES_POINTER)
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(|entry| entry.trim().to_owned())
                .filter(|entry| !entry.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Mask a bearer token: every present token becomes the same full mask.
fn mask_token(token: Option<&String>) -> Option<String> {
    token.map(|_| "[REDACTED]".to_owned())
}

#[cfg(test)]
#[path = "sync_transfer_tests.rs"]
mod sync_transfer_tests;

#[cfg(test)]
#[path = "sync_transfer_grant_tests.rs"]
mod sync_transfer_grant_tests;

#[cfg(test)]
#[path = "sync_transfer_remote_tests.rs"]
mod sync_transfer_remote_tests;
