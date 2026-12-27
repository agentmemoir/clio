// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for testing what a request verb answers when its
//! change is saved and the request cannot be read after it.
//!
//! ## Owns
//! - A request store that refuses every read after the first write
//! - The unread report of `apply_command` and `close`
//!
//! ## Does not own
//! - The unread report of the MCP tools
//!   (`subject_request_tools_retry_tests` in `clio-mcp`)
//! - The status fold (`subject_request_service_report_tests.rs`)
//!
//! ## Boundary
//!
//! Tests here break when a saved change is answered with an error, or when the
//! answer does not show the saved state.
//!
//! Test-only. Never compiled into production builds.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::subject_request::{PathOwner, PathSlot, PathState, RequestCommand, RequestState};
use crate::subject_request_service::{apply_command, close};
use crate::subject_request_service_fixtures::{ctx, env, persist, record, store};
use crate::subject_request_store_wiring::row_to_record;
use clio_store::{DurableRequestRow, DurableRequestStore, SqliteStore};
use clio_types::{AmError, ErrorCode};

/// A store that refuses every read after the first write.
struct UnreadStore<'a> {
    store: &'a SqliteStore,
    written: AtomicBool,
}

impl DurableRequestStore for UnreadStore<'_> {
    fn save(&self, row: &DurableRequestRow) -> Result<(), AmError> {
        self.store.save(row)
    }
    fn compare_and_save(
        &self,
        expected: Option<&DurableRequestRow>,
        row: &DurableRequestRow,
    ) -> Result<bool, AmError> {
        let saved = self.store.compare_and_save(expected, row)?;
        self.written.store(true, Ordering::SeqCst);
        Ok(saved)
    }
    fn load(&self, request_id: &str) -> Result<Option<DurableRequestRow>, AmError> {
        if self.written.load(Ordering::SeqCst) {
            return Err(AmError::new(ErrorCode::Internal, "the store is gone"));
        }
        self.store.load(request_id)
    }
    fn load_all(&self) -> Result<Vec<DurableRequestRow>, AmError> {
        self.store.load_all()
    }
}

/// A saved command and a saved close answer with the saved state and say that
/// the report is unread.
#[test]
fn a_saved_change_that_cannot_be_read_again_is_an_unread_report() {
    let store = store();
    let mut request = record("request", RequestState::InProgress);
    request.paths.insert(
        "product".into(),
        PathSlot {
            owner: PathOwner::Clio,
            state: PathState::Done,
        },
    );
    persist(&store, &request);
    let unread = |written: &UnreadStore<'_>, command: Option<&RequestCommand>| {
        let mut service = env(&store);
        service.durable = written;
        match command {
            Some(command) => apply_command(&service, &ctx("bank-a"), "request", command),
            None => close(&service, &ctx("bank-a"), "request", "product"),
        }
        .expect("the change is saved")
    };
    for command in [
        Some(RequestCommand::Block {
            reason: "stopped".to_owned(),
        }),
        Some(RequestCommand::Resume),
        None,
    ] {
        let durable = UnreadStore {
            store: &store,
            written: AtomicBool::new(false),
        };
        let report = unread(&durable, command.as_ref());
        let reason = report.report_unread_reason.expect("a reason");
        assert!(reason.contains("the store is gone"), "{reason}");
        let saved = row_to_record(&store.load("request").unwrap().unwrap()).unwrap();
        assert_eq!(report.state, saved.state);
    }
    let saved = row_to_record(&store.load("request").unwrap().unwrap()).unwrap();
    assert!(matches!(saved.state, RequestState::Final(_)));
}
