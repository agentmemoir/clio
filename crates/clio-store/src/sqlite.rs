// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for opening and bootstrapping the SQLite
//! backend through the declared `vector_backend` seam: the recorded active
//! embedding space, and the space switch.
//!
//! ## Owns
//! - `SqliteStore::open` / `open_in_memory` / `from_connection` bootstrap order
//! - The recorded-space read/write and the confirmed space switch
//! - Active-width validation for stored and queried vectors
//! - The cross-process shared hold each file-backed open takes for the store's
//!   lifetime, released after the connection closes
//!
//! ## Does not own
//! - Backend CRUD SQL (the `sqlite_*` modules)
//! - Space identity or width policy (`embedding_space`)
//! - The vector backend seam: extension registration, vector DDL, and
//!   vector-table writes (`vector_backend`)
//!
//! ## Boundary
//!
//! Changes to SQLite bootstrap or the space switch should normally require
//! changes here. Changes to width policy, the vector backend, or DDL text
//! should not.
//!
//! Keep this module focused on SQLite store startup and space reconciliation.

use crate::dek::DekProvider;
use crate::embedding_space::{
    EmbeddingSpace, SETTING_EMBEDDING_DIM, SETTING_EMBEDDING_MODEL, SpaceSwitchReport, log_switch,
    refused_switch,
};
use crate::erasure_denial::DenialCheck;
use crate::migrate::{IntoAmError, SQL_COMPLIANCE_SLOTS, SQL_CORE, now_iso};
use crate::sqlite_path::{ensure_owner_only, ensure_parent};
use crate::vector_backend::{
    apply_space_ddl, apply_static_vectors, drop_vector_table, ensure_registered, verify_vec_version,
};
use clio_types::AmError;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a contended connection waits for a writer before failing.
///
/// Every connection that opens a store file uses this: the store's own
/// connection, and the short-lived read-only connections a backup, a digest,
/// a measurement, or a setup count takes. Without it those reads fail at once
/// with `database is locked` while another process holds the write lock.
pub const STORE_BUSY_TIMEOUT: Duration = Duration::from_secs(10);

/// Install the triggers of an open, all or none: the bank catalog and the
/// store gate.
pub(crate) fn install_triggers(conn: &mut Connection) -> Result<(), AmError> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .am("sqlite triggers begin")?;
    crate::bank_registration::install_sqlite_triggers(&tx)?;
    crate::store_gate::install_sqlite(&tx)?;
    tx.commit().am("sqlite triggers commit")
}

/// SQLite-backed store. Requires the vector backend (see `vector_backend`).
pub struct SqliteStore {
    pub(crate) conn: Mutex<Connection>,
    pub(crate) kms: Arc<dyn DekProvider>,
    /// Asked before a new subject gets a key in a bank.
    pub(crate) denial: Option<DenialCheck>,
    space: EmbeddingSpace,
    /// True when this open recorded the default space because none was stored
    /// (a genuinely fresh database).
    space_was_absent: bool,
    /// The process-wide registration of this file-backed handle, so a restore
    /// can prove every handle is closed before it touches a sidecar. `None`
    /// for an in-memory store, which has no file to replace. Held for its
    /// `Drop`; nothing reads it.
    #[allow(dead_code)]
    handle: Option<crate::open_handles::OpenHandle>,
    /// The cross-process shared hold on the store's lock file, taken at open
    /// and held for the store's lifetime. Declared after `conn` so it is
    /// released after the connection closes: a concurrent restore must never
    /// see the hold gone while a connection is still open, or it could swap
    /// the file under that connection. Held for its `Drop`; nothing reads it.
    #[allow(dead_code)]
    lock: Option<crate::store_lock::SharedHold>,
}

impl SqliteStore {
    /// Open (or create) a SQLite database, migrate, and verify the vector
    /// backend answers.
    ///
    /// # Errors
    /// Migration or extension failures.
    pub fn open(path: &Path, kms: Arc<dyn DekProvider>) -> Result<Self, AmError> {
        ensure_registered()?;
        crate::sqlite_path::refuse_uri(path)?;
        ensure_parent(path)?;
        // `:memory:` is a valid SQLite path that gives an in-memory database:
        // it has no file a restore could replace, so it takes no hold and
        // leaves no lock file in the working directory. It has no file to keep
        // owner-only either. SQLite reads only that exact name so; a path
        // ending in `/:memory:` is a file, and is opened as one.
        let in_memory = path.as_os_str() == ":memory:";
        let lock = if in_memory {
            None
        } else {
            // The shared hold is taken before the database file is created or
            // opened, so a concurrent restore cannot swap the file under the
            // open, and an open refused while the hold is busy leaves no stray
            // file behind; a failure later in this function releases the hold
            // through the local's drop.
            let hold = crate::store_lock::SharedHold::acquire(path)?;
            // The file is created owner-only after the hold and before the
            // connection opens, so the umask's default mode never applies to it
            // and an existing file is repaired on the way in.
            ensure_owner_only(path)?;
            Some(hold)
        };
        let conn = if in_memory {
            Connection::open(path).am("sqlite open")?
        } else {
            crate::sqlite_path::open_sqlite(path, rusqlite::OpenFlags::default())?
        };
        // The handle is registered before bootstrap so a failure inside it
        // releases the count like any other path out of this function.
        let handle = crate::open_handles::register(path);
        let mut store = Self::from_connection(conn, kms)?;
        store.handle = Some(handle);
        store.lock = lock;
        Ok(store)
    }

    /// In-memory store for tests and cross-crate suites.
    ///
    /// # Errors
    /// Migration or extension failures.
    pub fn open_in_memory(kms: Arc<dyn DekProvider>) -> Result<Self, AmError> {
        // Exempt from the shared hold on purpose: an in-memory store has no
        // file to lock, so no restore can ever replace it under this
        // connection.
        ensure_registered()?;
        let conn = Connection::open_in_memory().expect("in-memory sqlite always opens");
        Self::from_connection(conn, kms)
    }

    fn from_connection(mut conn: Connection, kms: Arc<dyn DekProvider>) -> Result<Self, AmError> {
        // A contended open waits for the writer instead of failing at once with
        // `SQLITE_BUSY`, and the sync mode is stated rather than implied. Both
        // settings match the local key store, and they are set before the
        // converge passes so every transaction below and the bootstrap inherit
        // them.
        conn.busy_timeout(STORE_BUSY_TIMEOUT)
            .am("sqlite busy timeout")?;
        conn.execute_batch("PRAGMA synchronous = FULL;")
            .am("sqlite synchronous")?;
        crate::store_gate::mark_sqlite(&conn)?;
        // Validate the MemTree table shape BEFORE core DDL stamps schema_version:
        // a refused reshape must never leave version metadata ahead of the real schema.
        crate::memtree_schema::ensure_memtree_shape_sqlite(&conn)?;
        // The legacy plaintext-shape guard must run BEFORE the convergence
        // passes: those write columns on an existing database, and a refused
        // open must leave the file unchanged.
        crate::triple_reshape::refuse_legacy_triples_sqlite(&conn)?;
        // Additive lineage convergence must run BEFORE portable DDL: an existing
        // database lacks the columns that 001/002 declare and index.
        crate::schema_converge::converge_lineage_columns_sqlite(&conn)?;
        crate::schema_converge::converge_context_columns_sqlite(&conn)?;
        crate::schema_converge::converge_distilled_state_sqlite(&conn)?;
        crate::schema_converge::converge_copy_owner_sqlite(&conn)?;
        // Duplicate-open-triple guard must run BEFORE the unique index build:
        // a legacy duplicate fails CREATE UNIQUE INDEX with a raw driver error.
        crate::triple_invariant::ensure_no_duplicate_open_triples_sqlite(&conn)?;
        // The local-event table convergence must run BEFORE portable DDL: an
        // existing placeholder table lacks the columns the event writer names,
        // and the slot DDL only declares a fresh table.
        crate::local_events_converge::converge_sqlite(&mut conn)?;
        // The export-destination custody convergence must run BEFORE portable
        // DDL: an existing export_destinations table lacks the copy-custody
        // columns the custody store reads, and the slot DDL only declares a
        // fresh table.
        crate::destination_custody_converge::converge_sqlite(&conn)?;
        let bootstrap = format!("PRAGMA foreign_keys = ON;\n{SQL_CORE}\n{SQL_COMPLIANCE_SLOTS}");
        conn.execute_batch(&bootstrap).am("migrate core")?;
        crate::schema_reshape::bump_schema_version_sqlite(&conn)?;
        apply_static_vectors(&conn)?;
        install_triggers(&mut conn)?;
        verify_vec_version(&conn)?;
        // The vector table is created for the recorded space, so an existing
        // database keeps its width and a fresh one gets the documented default
        // recorded (and can then adopt the configured space with nothing to purge).
        let (space, space_was_absent) = if let Some(space) = read_space(&conn)? {
            (space, false)
        } else {
            let space = EmbeddingSpace::default_space();
            write_space(&conn, &space)?;
            (space, true)
        };
        apply_space_ddl(&conn, &space)?;
        // Timestamps a previous build stored as epoch millis are rewritten into
        // the canonical form the item time columns are compared in. A database
        // with nothing to fix runs one filtered read. This is the last step of an
        // open on purpose: every check above can still refuse the file, and a
        // refused open must leave it unchanged. One transaction covers the whole
        // pass, so a failure partway through rolls back instead of leaving the
        // table half rewritten.
        // Immediate: a concurrent open waits here instead of failing when it
        // upgrades a read lock to write.
        // The pass rewrites text out of rows; `secure_delete` overwrites the
        // bytes it frees, as an erasure does.
        let prior_secure_delete = crate::sqlite_erase::read_secure_delete(&conn)?;
        conn.execute_batch("PRAGMA secure_delete = ON")
            .am("open enable secure_delete")?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .am("timestamp backfill begin")?;
        crate::migrate::ts_backfill::backfill_sqlite(&tx)?;
        crate::migrate::source_type_backfill::lower_sqlite(&tx)?;
        // Identity keys an earlier build stored as proposition text are
        // rewritten into the keyed form the lookups compare against.
        crate::belief_key::rewrite_text_keys_sqlite(&tx, kms.as_ref())?;
        // Persona records and summary gists an earlier build sealed under the
        // bank id's key slot move to the bank's own slot.
        crate::bank_key_rekey::rekey_sqlite(&tx, kms.as_ref())?;
        // Beliefs an earlier build stored under `belief:<proposition>` move to
        // a subject that holds no proposition text.
        crate::belief_subject::move_generated_subjects_sqlite(&tx, kms.as_ref())?;
        // Journal rows an earlier build sealed under the fixed `sync-journal`
        // slot or a generated belief subject move to their payload's slot.
        crate::journal_seal::reseal_sqlite(&tx, kms.as_ref())?;
        // Pushes an earlier release refused and stored whole lose their content.
        crate::refused_push::blank_released_refusals_sqlite(&tx)?;
        // Dead letters an earlier release keyed by mutation id alone get the
        // bank in their key, after the pass above blanked the refusals that name
        // a bank the sender chose.
        crate::dead_letter_key::converge_sqlite(&tx)?;
        // MemTree summaries an earlier release stored are cleared once, and
        // the leaves of erased or absent items deleted.
        crate::memtree_erasures::clear_earlier_sqlite(&tx)?;
        // The records and the sync copies of purged items are cleared once.
        crate::purged_item_pass::complete_sqlite(&tx, kms.as_ref())?;
        tx.commit().am("timestamp backfill commit")?;
        // Once the move is committed, the old generated subjects' key rows and
        // key-store slots, which name the proposition, are removed.
        crate::belief_subject_sweep::sweep_sqlite(&mut conn, kms.as_ref())?;
        crate::sqlite_erase::write_secure_delete(&conn, prior_secure_delete)?;
        Ok(Self {
            conn: Mutex::new(conn),
            kms,
            denial: None,
            space,
            space_was_absent,
            handle: None,
            lock: None,
        })
    }

    /// Ask `denial` before a new subject gets a key in a bank. A store without
    /// a check knows no denial.
    pub fn set_denial_check(&mut self, denial: Option<DenialCheck>) {
        self.denial = denial;
    }

    /// The active embedding space this store serves.
    #[must_use]
    pub(crate) fn space(&self) -> &EmbeddingSpace {
        &self.space
    }

    /// Reconcile the configured space with the recorded one.
    ///
    /// Equal spaces are a no-op. A different space is destructive to derived
    /// data and is therefore refused unless `confirm` is set; a confirmed run
    /// drops and recreates only the vector table, records the new space, and
    /// leaves every non-vector table untouched. A genuinely fresh database
    /// (no recorded space before this open and no derived rows) records the
    /// configured space with nothing to destroy, so it needs no opt-in.
    ///
    /// # Errors
    /// Refused confirmation, or storage/DDL failures.
    pub fn apply_configured_space(
        &mut self,
        space: &EmbeddingSpace,
        confirm: bool,
    ) -> Result<SpaceSwitchReport, AmError> {
        if self.space == *space {
            self.space_was_absent = false;
            return Ok(SpaceSwitchReport {
                from: self.space.clone(),
                to: space.clone(),
                switched: false,
                purged_rows: 0,
            });
        }
        let empty = self.with_conn(vector_row_count)?;
        let fresh = self.space_was_absent && empty == 0;
        if !fresh && !confirm {
            return Err(refused_switch(&self.space, space));
        }
        let from = self.space.clone();
        let purged = self.with_conn(|conn| switch_sqlite(conn, space))?;
        self.space = space.clone();
        self.space_was_absent = false;
        log_switch(&from, space, purged);
        Ok(SpaceSwitchReport {
            from,
            to: space.clone(),
            switched: true,
            purged_rows: purged,
        })
    }

    /// Run one batch of SQL: a test-support call for the key rows and the
    /// triggers no store call writes, like `ScopedSchema::execute`.
    ///
    /// # Errors
    /// The SQL fails.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_execute(&self, sql: &str) -> Result<(), AmError> {
        self.with_conn(|conn| conn.execute_batch(sql).am("test_execute"))
    }

    pub(crate) fn kms(&self) -> &Arc<dyn DekProvider> {
        &self.kms
    }

    pub(crate) fn with_conn<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, AmError>,
    ) -> Result<T, AmError> {
        let mut guard = self.conn.lock().expect("sqlite store mutex poisoned");
        f(&mut guard)
    }

    /// Fail closed when a vector's width is not the active space width.
    pub(crate) fn validate_dims(&self, embedding: &[f32]) -> Result<(), AmError> {
        self.space.require_dims(embedding.len())
    }

    /// Fail closed when a vector's model id is not the active space model.
    pub(crate) fn validate_model(&self, model_id: &str) -> Result<(), AmError> {
        self.space.require_model(model_id)
    }
}

/// Read the recorded active space (`None` when neither settings row exists).
pub(crate) fn read_space(conn: &Connection) -> Result<Option<EmbeddingSpace>, AmError> {
    let read = |key: &str| -> Result<Option<String>, AmError> {
        conn.query_row(
            "SELECT value FROM schema_settings WHERE key = ?1",
            params![key],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .am("space setting read")
    };
    let model = read(SETTING_EMBEDDING_MODEL)?;
    let dims = read(SETTING_EMBEDDING_DIM)?;
    EmbeddingSpace::from_configured(model.as_deref(), dims.as_deref())
}

/// Number of derived dense rows (used to detect a genuinely fresh database).
fn vector_row_count(conn: &mut Connection) -> Result<u64, AmError> {
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM item_embeddings", [], |r| r.get(0))
        .am("space purge count")?;
    Ok(u64::try_from(n.max(0)).unwrap_or(0))
}

/// Persist the recorded active space rows.
pub(crate) fn write_space(conn: &Connection, space: &EmbeddingSpace) -> Result<(), AmError> {
    let ts = now_iso();
    let dims = space.dims.to_string();
    for (key, value) in [
        (SETTING_EMBEDDING_MODEL, space.model_id.as_str()),
        (SETTING_EMBEDDING_DIM, dims.as_str()),
    ] {
        conn.execute(
            "INSERT INTO schema_settings (key, value, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?3)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, value, ts],
        )
        .am("space setting write")?;
    }
    Ok(())
}

/// Drop and recreate the vector table at `space`'s width; returns purged row count.
fn switch_sqlite(conn: &mut Connection, space: &EmbeddingSpace) -> Result<u64, AmError> {
    let purged: i64 = conn
        .query_row("SELECT COUNT(*) FROM item_embeddings", [], |r| r.get(0))
        .am("space purge count")?;
    drop_vector_table(conn)?;
    apply_space_ddl(conn, space)?;
    write_space(conn, space)?;
    Ok(u64::try_from(purged.max(0)).unwrap_or(0))
}

#[cfg(test)]
#[path = "sqlite_space_tests.rs"]
mod sqlite_space_tests;

#[cfg(all(test, unix))]
#[path = "sqlite_open_lock_tests.rs"]
mod sqlite_open_lock_tests;

#[cfg(test)]
#[path = "sqlite_pragma_tests.rs"]
mod sqlite_pragma_tests;

#[cfg(test)]
#[path = "sqlite_permissions_tests.rs"]
mod sqlite_permissions_tests;

#[cfg(test)]
#[path = "sqlite_history_tests.rs"]
pub(crate) mod sqlite_history_tests;

#[cfg(test)]
#[path = "sqlite_history_context_tests.rs"]
mod sqlite_history_context_tests;
