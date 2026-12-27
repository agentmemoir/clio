// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the stored form of a belief's identity key.
//! `beliefs.proposition_key` holds a keyed digest of the normalized
//! proposition, never the proposition text: the proposition itself is sealed
//! under the subject's key, and a readable identity column beside it would
//! keep the text after the subject's key is destroyed.
//!
//! ## Owns
//! - The keyed-digest form of the identity key, on the write and the lookup path
//! - The open-time rewrite of identity keys an earlier build stored as text
//!
//! ## Does not own
//! - The normalization rule itself (`clio_types::proposition_key`)
//! - The digest construction (`keyed_digest`) and key custody (`dek`)
//!
//! ## Boundary
//!
//! Changes to how the identity column is encoded should normally require
//! changes here. Changes to belief SQL should not.
//!
//! Keep this module focused on the stored identity key.

use crate::dek::DekProvider;
use crate::keyed_digest::keyed_digest_hex;
use crate::migrate::IntoAmError;
use clio_types::{AmError, ErrorCode, proposition_key};

/// Prefix of every keyed identity key. The normalization lowercases, so no
/// key an earlier build stored as text can start with an uppercase `K`: the
/// prefix alone tells a keyed row from a text row, on every open.
const PREFIX: &str = "K1:";

/// Domain label, so this digest never equals another role's under the same key.
const DOMAIN: &[u8] = b"clio/belief/proposition-key/v1";

/// Digest width in bytes.
const WIDTH: usize = 32;

/// Rows whose identity key is still text: the keyed form starts with
/// [`PREFIX`]. `substr` compares case-sensitively on both backends, where
/// SQLite's `LIKE` would not.
const TEXT_ROWS: &str =
    "SELECT id, proposition_key FROM beliefs WHERE substr(proposition_key, 1, 3) <> 'K1:'";

const REWRITE_SQLITE: &str = "UPDATE beliefs SET proposition_key = ?1 WHERE id = ?2 \
     AND NOT EXISTS (SELECT 1 FROM beliefs AS o \
     WHERE o.bank_id = beliefs.bank_id AND o.proposition_key = ?1)";

const REWRITE_POSTGRES: &str = "UPDATE beliefs SET proposition_key = $1 WHERE id = $2 \
     AND NOT EXISTS (SELECT 1 FROM beliefs AS o \
     WHERE o.bank_id = beliefs.bank_id AND o.proposition_key = $1)";

fn keyed(key: &[u8; 32], proposition: &str) -> String {
    let normalized = proposition_key(proposition);
    format!(
        "{PREFIX}{}",
        keyed_digest_hex(key, DOMAIN, normalized.as_bytes(), WIDTH)
    )
}

/// The identity key a new belief is stored under.
///
/// # Errors
/// The blind-index key cannot be resolved or created.
pub(crate) fn stored_key(kms: &dyn DekProvider, proposition: &str) -> Result<String, AmError> {
    // Write path: creating the key here is expected, like any DEK ensure.
    let key = kms.ensure_blind_index_key()?;
    Ok(keyed(&key, proposition))
}

/// The identity key to look a belief up by, or `None` when no belief can match.
///
/// A lookup never creates key material. Without a blind-index key no belief
/// can have been stored under one, unless the key store is wrong:
/// `has_beliefs` (whether the store holds any belief, in any bank: the key is
/// store-wide) tells the two apart, so such a store fails loudly instead of
/// reporting none and letting the next create mint a second key.
///
/// # Errors
/// The key cannot be resolved while beliefs exist, or `has_beliefs` fails.
pub(crate) fn lookup_key(
    kms: &dyn DekProvider,
    proposition: &str,
    has_beliefs: impl FnOnce() -> Result<bool, AmError>,
) -> Result<Option<String>, AmError> {
    let key = match kms.blind_index_key() {
        Ok(key) => key,
        Err(_) if !has_beliefs()? => return Ok(None),
        // A first write stores its key before its belief, so a read taken after
        // a belief was seen finds the key of a write that landed in between.
        Err(_) => kms.blind_index_key()?,
    };
    Ok(Some(keyed(&key, proposition)))
}

/// Rewrite every identity key an earlier build stored as text into the keyed
/// form, inside the caller's transaction. Returns the number of rows rewritten.
///
/// A text row whose keyed form is already taken is left as it is: a writer of
/// the earlier build can add one beside a rewritten row, and failing on it
/// would refuse every later open.
///
/// A database with nothing to rewrite runs one filtered read and creates no
/// key material.
///
/// # Errors
/// Storage failures, or the blind-index key cannot be resolved or created.
pub(crate) fn rewrite_text_keys_sqlite(
    tx: &rusqlite::Transaction<'_>,
    kms: &dyn DekProvider,
) -> Result<usize, AmError> {
    let rows: Vec<(String, String)> = {
        let mut stmt = tx.prepare(TEXT_ROWS).am("belief key scan")?;
        let mapped = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .am("belief key scan")?;
        mapped.collect::<Result<_, _>>().am("belief key scan row")?
    };
    if rows.is_empty() {
        return Ok(0);
    }
    let key = kms.ensure_blind_index_key()?;
    let mut rewritten = 0;
    for (id, text) in &rows {
        rewritten += tx
            .execute(REWRITE_SQLITE, rusqlite::params![keyed(&key, text), id])
            .am("belief key rewrite")?;
    }
    Ok(rewritten)
}

/// The Postgres twin of [`rewrite_text_keys_sqlite`], in one transaction.
///
/// # Errors
/// Storage failures, or the blind-index key cannot be resolved or created.
pub(crate) fn rewrite_text_keys_postgres(
    client: &mut postgres::Client,
    kms: &dyn DekProvider,
) -> Result<usize, AmError> {
    let mut tx = client.transaction().am("belief key rewrite begin")?;
    let rows = tx.query(TEXT_ROWS, &[]).am("belief key scan")?;
    if rows.is_empty() {
        return Ok(0);
    }
    let key = kms.ensure_blind_index_key()?;
    let mut rewritten = 0;
    for row in &rows {
        let id: String = row.get(0);
        let text: String = row.get(1);
        rewritten += tx
            .execute(REWRITE_POSTGRES, &[&keyed(&key, &text), &id])
            .am("belief key rewrite")?;
    }
    tx.commit().am("belief key rewrite commit")?;
    usize::try_from(rewritten).map_err(|e| AmError::new(ErrorCode::Internal, e.to_string()))
}

#[cfg(test)]
#[path = "belief_key_tests.rs"]
mod belief_key_tests;

#[cfg(test)]
#[path = "belief_key_pg_tests.rs"]
mod belief_key_pg_tests;

#[cfg(test)]
#[path = "belief_key_race_tests.rs"]
mod belief_key_race_tests;
