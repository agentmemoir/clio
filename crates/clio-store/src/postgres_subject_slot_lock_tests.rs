// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for proving that a PostgreSQL write waits for an
//! uncommitted change of the row of the pair.
//!
//! ## Owns
//! - That two-session case, and the second connection and wait probe other lock
//!   cases share
//!
//! ## Does not own
//! - The slot and marker scenarios (`postgres_subject_slot_tests`)
//!
//! ## Boundary
//!
//! Changes to which lock a write takes, or when, should normally update tests
//! here.
//!
//! Test-only. Never compiled into production builds.

use crate::postgres_distilled_unit::postgres_distilled_unit_tests::pg_store;
use crate::store::Store;
use crate::subject_slot::subject_slot_fixtures::{give_own_key, semantic};
use crate::test_unique::unique;
use clio_types::ErrorCode;
use postgres::Client;
use std::time::{Duration, Instant};

pub(crate) fn connect() -> Client {
    let url = crate::db_url::postgres_url_from_env();
    crate::pg_tls::connect(url.as_str()).unwrap()
}

/// Whether some session comes to wait for the session `holder` before the
/// writer under test ends.
pub(crate) fn is_waited_for(holder: i32, writer_ended: impl Fn() -> bool) -> bool {
    let mut observer = connect();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !writer_ended() && Instant::now() < deadline {
        let waiting: bool = observer
            .query_one(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                 WHERE $1 = ANY(pg_blocking_pids(pid)))",
                &[&holder],
            )
            .unwrap()
            .get(0);
        if waiting {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

/// The row of the pair is read under a row lock, so an uncommitted change of it
/// is waited for, even from a session that takes no subject lock.
#[test]
fn a_write_waits_for_an_in_flight_change_of_the_pair_row() {
    let (_guard, store) = pg_store();
    let (bank, subject) = (unique("b-wait"), unique("s-wait"));
    give_own_key(&store, &bank, &subject);
    let item = semantic(&bank, &subject, "late");

    let mut other = connect();
    let mut tx = other.transaction().unwrap();
    let holder: i32 = tx.query_one("SELECT pg_backend_pid()", &[]).unwrap().get(0);
    tx.execute(
        "UPDATE subject_bank_keys SET status = 'shredded', shredded_at = 't1'
         WHERE bank_id = $1 AND subject_id = $2",
        &[&bank, &subject],
    )
    .unwrap();
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| store.create_memory_item(&item, "agent"));
        let waited = is_waited_for(holder, || writer.is_finished());
        tx.commit().unwrap();
        let refused = writer.join().unwrap();
        assert!(waited, "the write did not wait for the change");
        assert_eq!(refused.unwrap_err().code, ErrorCode::ErasedSubject);
    });
}
