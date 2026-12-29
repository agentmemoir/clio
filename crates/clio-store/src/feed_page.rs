// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for change-feed rows that no longer open, so
//! such a row never stops a push page.
//!
//! ## Owns
//! - `FeedPage`, the rows of one read that opened and where the read ended
//! - `first_open_page`, the next page that holds a row to send
//! - `unless_erased`, content or the fact that its key is destroyed
//! - `FeedRecord` and `unless_unopened`, a record or the id of a row to hold
//!
//! ## Does not own
//! - The feed statements and the row models (the sync record modules)
//! - The watermark of a push (`clio-sync` moves it to the last row it got)
//!
//! ## Boundary
//!
//! Changes to which feed rows a push passes over should normally require
//! changes here. Changes to what a feed selects should not.
//!
//! Keep this module focused on feed rows that no longer open.

use crate::content_read_errors::is_unreadable_content;
use crate::sync_store_rows::WM_ENTITY_SEP;
use clio_types::{AmError, ErrorCode};

/// One row of a record feed: the opened record, or the id of a row whose sealed
/// content this key store cannot open.
pub type FeedRecord<T> = Result<T, String>;

/// The record of the row `id`, or that id when its content cannot be opened. A
/// destroyed key stays an error.
///
/// # Errors
/// A destroyed key, and every failure that is not about this row's content.
pub(crate) fn unless_unopened<T>(
    id: &str,
    opened: Result<T, AmError>,
) -> Result<FeedRecord<T>, AmError> {
    match opened {
        Err(error) if error.code != ErrorCode::ErasedSubject && is_unreadable_content(&error) => {
            Ok(Err(id.to_owned()))
        }
        opened => opened.map(Ok),
    }
}

/// One read of a change feed.
pub(crate) struct FeedPage<T> {
    /// The change stamp and the record of each row that opened.
    pub(crate) rows: Vec<(String, T)>,
    /// The stamp and id of the last row read, opened or not.
    pub(crate) end: Option<(String, String)>,
}

/// Read pages from `since` on until one holds a row that opened, or the feed
/// ends. A push moves its watermark to a row it got, so an empty answer in the
/// middle of the feed would hide every later row. A read of one record
/// ([`crate::one_record_body`]) has no later page.
///
/// # Errors
/// What `read` returns.
pub(crate) fn first_open_page<T>(
    since: &str,
    mut read: impl FnMut(&str) -> Result<FeedPage<T>, AmError>,
) -> Result<Vec<(String, T)>, AmError> {
    let mut page = read(since)?;
    let one_record = since.starts_with(WM_ENTITY_SEP);
    while let (false, true, Some((stamp, id))) = (one_record, page.rows.is_empty(), &page.end) {
        page = read(&format!("{stamp}{WM_ENTITY_SEP}{id}"))?;
    }
    Ok(page.rows)
}

/// The opened content, or `None` when its key is destroyed.
///
/// # Errors
/// Every other failure to open it.
pub(crate) fn unless_erased<T>(opened: Result<T, AmError>) -> Result<Option<T>, AmError> {
    match opened {
        Err(error) if error.code == ErrorCode::ErasedSubject => Ok(None),
        opened => opened.map(Some),
    }
}

#[cfg(test)]
#[path = "feed_page_tests.rs"]
mod feed_page_tests;
