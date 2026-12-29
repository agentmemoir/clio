// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the printed form of a database address: with
//! no password in it, or not shown at all.
//!
//! ## Owns
//! - Showing one whole URL, `key=value` connection string, or file path
//! - Telling whether a `key=value` string writes a password
//!
//! ## Does not own
//! - Secrets written in prose (see `secret`)
//! - Opening an address (see `clio-store`)
//!
//! ## Boundary
//!
//! A new place that prints the database address should normally call this
//! module, not the text scrubbers: those keep the words around a secret, so
//! they cannot tell where a password in a whole address ends.
//!
//! Keep this module focused on one address in, one safe line out.

use std::str::FromStr;

/// What is shown for an address, or a part of one, that must not be printed.
pub(crate) const HIDDEN: &str = "***";

/// `address` as it may be printed.
///
/// The value is one whole address. A URL is shown with its passwords masked
/// only when it reads one way: no gap, at most one `@`, no `/` or `#` before
/// that `@`, and parts the driver takes. Every other URL, and every
/// `key=value` string that writes a password, is shown as `***`.
#[must_use]
pub fn shown_database_address(address: &str) -> String {
    let address = address.trim();
    if let Some((scheme, rest)) = address.split_once("://") {
        return shown_url(scheme, rest).unwrap_or_else(|| HIDDEN.to_owned());
    }
    let userinfo = address
        .split_once('@')
        .is_some_and(|(before, _)| before.contains(':'));
    if userinfo || names_a_password(address) {
        HIDDEN.to_owned()
    } else {
        address.to_owned()
    }
}

/// Whether `address` writes a password the way a `key=value` string does.
#[must_use]
pub fn names_a_password(address: &str) -> bool {
    address
        .to_ascii_lowercase()
        .split("password")
        .skip(1)
        .any(|after| after.trim_start().starts_with('='))
}

/// The URL with its passwords masked, or `None` when it does not read one way.
fn shown_url(scheme: &str, rest: &str) -> Option<String> {
    let scheme_reads = scheme
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    if !scheme_reads || rest.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (base, query) = rest
        .split_once('?')
        .map_or((rest, None), |(base, query)| (base, Some(query)));
    if query.is_some_and(|query| query.contains('@')) {
        return None;
    }
    let (user, location) = match base.split_once('@') {
        Some((userinfo, location)) if userinfo.contains(['/', '#']) || location.contains('@') => {
            return None;
        }
        Some((userinfo, location)) if userinfo.contains(':') => (format!("{HIDDEN}@"), location),
        Some((userinfo, location)) => (format!("{userinfo}@"), location),
        None => (String::new(), base),
    };
    let mut shown = Vec::new();
    let mut for_driver = Vec::new();
    for pair in query.into_iter().flat_map(|query| query.split('&')) {
        let (key, _) = pair.split_once('=')?;
        // An encoded name could spell a password key.
        if key.contains('%') {
            return None;
        }
        let name = key.to_ascii_lowercase();
        shown.push(if matches!(name.as_str(), "password" | "sslpassword") {
            format!("{key}={HIDDEN}")
        } else {
            pair.to_owned()
        });
        // Clio reads these two itself; the driver refuses some of their values.
        if !matches!(name.as_str(), "sslmode" | "sslrootcert") {
            for_driver.push(pair);
        }
    }
    // A password holding `&`, or a URL missing its `@`, is refused here rather
    // than printed as a parameter or a port.
    let driver_url = format!("postgres://{base}?{}", for_driver.join("&"));
    tokio_postgres::Config::from_str(driver_url.trim_end_matches('?')).ok()?;
    let mark = if shown.is_empty() { "" } else { "?" };
    Some(format!(
        "{scheme}://{user}{location}{mark}{}",
        shown.join("&")
    ))
}

#[cfg(test)]
#[path = "address_display_tests.rs"]
mod tests;
