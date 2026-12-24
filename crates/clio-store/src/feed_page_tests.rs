// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing how a change feed reads past rows whose
//! key is destroyed.
//!
//! ## Owns
//! - The page read on until a row opens or the feed ends
//!
//! ## Does not own
//! - The feeds of a store (`postgres_sync_records_tests` and its SQLite twin)
//!
//! ## Boundary
//!
//! Changes to when a feed stops reading should normally require changes here.
//! Changes to a feed query should not.
//!
//! Keep this module focused on the pages of one feed read.

use super::{FeedPage, first_open_page, unless_erased};
use crate::sync_store_rows::WM_ENTITY_SEP;
use clio_types::{AmError, ErrorCode};

/// A feed of one row for each id, of which only `open` opens, in pages of two.
fn read<'a>(
    ids: &'a [&'a str],
    open: &'a [&'a str],
    reads: &'a mut usize,
) -> impl FnMut(&str) -> Result<FeedPage<String>, AmError> + 'a {
    move |since| {
        *reads += 1;
        let after = |id: &&&str| format!("t{WM_ENTITY_SEP}{id}").as_str() > since;
        let page: Vec<&str> = ids.iter().filter(after).take(2).copied().collect();
        Ok(FeedPage {
            rows: page
                .iter()
                .filter(|id| open.contains(id))
                .map(|id| ("t".to_owned(), (*id).to_owned()))
                .collect(),
            end: page.last().map(|id| ("t".to_owned(), (*id).to_owned())),
        })
    }
}

#[test]
fn a_feed_reads_past_erased_rows_to_the_first_row_that_opens() {
    let ids = ["a", "b", "c", "d", "e", "f"];
    for (open, expected, expected_reads) in [
        (vec!["a"], vec!["a"], 1),
        (vec!["f"], vec!["f"], 3),
        (vec!["c", "f"], vec!["c"], 2),
        (vec![], vec![], 4),
    ] {
        let mut reads = 0;
        let rows = first_open_page("", read(&ids, &open, &mut reads)).unwrap();
        let got: Vec<_> = rows.iter().map(|(_, id)| id.as_str()).collect();
        assert_eq!(got, expected);
        assert_eq!(reads, expected_reads, "{open:?}");
    }
}

#[test]
fn only_a_destroyed_key_is_passed_over() {
    let failed = |code| unless_erased::<()>(Err(AmError::new(code, "no")));
    assert_eq!(unless_erased(Ok(1)).unwrap(), Some(1));
    assert_eq!(failed(ErrorCode::ErasedSubject).unwrap(), None);
    assert_eq!(
        failed(ErrorCode::Internal).unwrap_err().code,
        ErrorCode::Internal
    );
}
