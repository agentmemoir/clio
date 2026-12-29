// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the local dev-KMS key store: the SQLite
//! schema, connection handling, format-version gate, and point row operations.
//!
//! ## Owns
//! - `PersistedSlot` (subject id, version, optional base64 key)
//! - The `KmsDb` connection modes (in-memory and lazily opened file)
//! - The schema, pragmas, format-version gate, and `get`/`insert`/`shred`
//! - The store's random bank-slot tag, kept in `meta`
//! - The plaintext boundary of `KmsDb`
//!
//! ## Does not own
//! - Store creation and installation (see `local_kms_migrate`)
//! - The v2 stored value shape (see `kms_migrate`)
//! - The DEK provider and its crypto (see `dek`)
//! - The in-memory slot model (see `dek_slots`)
//! - Choosing the key-store path (see `clio-config`'s `kms_path`)
//!
//! ## Boundary
//!
//! Changes to the SQLite schema or row operations should normally require
//! changes here. Changes to the stored value shape should require changes in
//! `kms_migrate` and not here. Changes to store creation or migration should not
//! require changes here.
//!
//! Keep this module focused on the key-store schema and rows.
//!
//! # `KmsDb` is the plaintext boundary
//!
//! `insert_if_absent` takes a plaintext base64 key and `get` returns one. A
//! file-backed store seals on the way in and opens on the way out, so every
//! caller above this module — and every test — is unaffected by the envelope,
//! and the only place that knows about it is `kms_migrate`. The opener is
//! file-only: a memory row is returned exactly as stored, without it.
//!
//! An in-memory store does neither. Its keys never reach a disk, so wrapping
//! them would protect nothing and would make every process-local key store
//! depend on the Clio encryption key existing.

use crate::kms_migrate::{unwrap_key_b64, wrap_key_b64};
use crate::local_kms_migrate::{create_parent_dir, install_empty_store, tighten_permissions};
use crate::local_kms_schema::raise_format_version;
pub(crate) use crate::local_kms_schema::{
    check_format_version, init_schema, insert_slot_if_absent, seed_format_version,
};
use crate::migrate::IntoAmError;
use clio_types::{AmError, ErrorCode};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// DEK length in bytes.
pub(crate) const KEY_LEN: usize = 32;

/// Reads the store's random bank-slot tag, 16 bytes as hex.
pub(crate) const BANK_TAG_READ: &str = "SELECT value FROM meta WHERE key = 'bank_slot_tag'";

/// SQLite file magic.
pub(crate) const SQLITE_MAGIC: &[u8] = b"SQLite format 3\0";

/// One persisted DEK slot. `key_b64: None` marks a crypto-shredded subject.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PersistedSlot {
    /// Data-subject key this slot belongs to.
    pub(crate) subject_id: String,
    /// DEK version for this subject.
    pub(crate) version: u32,
    /// Base64 key bytes, or `None` when the DEK was destroyed.
    pub(crate) key_b64: Option<Zeroizing<String>>,
}

/// Where the store's rows live.
enum Backing {
    /// Process-local keys; nothing on disk.
    Memory(Connection),
    /// A SQLite file, opened lazily so a read-only run creates nothing.
    File {
        path: PathBuf,
        conn: Option<Connection>,
    },
}

/// The local dev-KMS key store.
pub(crate) struct KmsDb {
    backing: Backing,
    /// The process-wide registration of this file-backed key-store handle, so
    /// a restore can prove the live key store is closed before it is replaced.
    /// `None` for an in-memory store, which has no file. Held for its `Drop`;
    /// nothing reads it.
    #[allow(dead_code)]
    handle: Option<crate::open_handles::OpenHandle>,
}

impl KmsDb {
    /// Open an in-memory store (process-local keys).
    ///
    /// # Errors
    /// The in-memory schema cannot be created.
    pub(crate) fn in_memory() -> Result<Self, AmError> {
        let conn = Connection::open_in_memory().am("open in-memory key store")?;
        init_schema(&conn)?;
        seed_format_version(&conn)?;
        check_format_version(&conn)?;
        Ok(Self {
            backing: Backing::Memory(conn),
            handle: None,
        })
    }

    /// Open the file-backed store at `path`.
    ///
    /// A missing file is not created until the first write.
    ///
    /// # Errors
    /// The store exists but cannot be opened, or has an unsupported format
    /// version.
    pub(crate) fn open(path: PathBuf) -> Result<Self, AmError> {
        let conn = open_existing(&path)?;
        let handle = crate::open_handles::register(&path);
        Ok(Self {
            backing: Backing::File { path, conn },
            handle: Some(handle),
        })
    }

    /// Read one subject's slot; `None` when the subject (or file) is absent.
    ///
    /// # Errors
    /// The store file appeared but cannot be opened or read.
    pub(crate) fn get(&mut self, subject_id: &str) -> Result<Option<PersistedSlot>, AmError> {
        let file_backed = self.is_file_backed();
        let Some(conn) = self.connection()? else {
            return Ok(None);
        };
        let slot = conn
            .query_row(
                "SELECT version, key_b64 FROM slots WHERE subject_id = ?1",
                params![subject_id],
                |row| {
                    Ok(PersistedSlot {
                        subject_id: subject_id.to_owned(),
                        version: row.get(0)?,
                        key_b64: row.get::<_, Option<String>>(1)?.map(Zeroizing::new),
                    })
                },
            )
            .optional()
            .am("read DEK slot")?;
        // The backing decides the read: a file row unwraps through the strict
        // opener, a memory row comes back exactly as stored, because it was
        // never wrapped and the opener would refuse it.
        match slot {
            Some(slot) if file_backed => slot.into_plaintext().map(Some),
            other => Ok(other),
        }
    }

    /// How many data-subject slots this store holds, by the rule of
    /// [`count_subjects`]; `0` when the store file is absent.
    ///
    /// # Errors
    /// The store file appeared but cannot be opened or read.
    pub(crate) fn subject_count(&mut self) -> Result<u64, AmError> {
        self.connection()?.map_or(Ok(0), count_subjects)
    }

    /// Insert a subject's key unless another writer got there first.
    ///
    /// `key_b64` is plaintext. A file-backed store seals it before the row is
    /// written; an in-memory store keeps it as it is, because nothing it holds
    /// ever reaches a disk.
    ///
    /// # Errors
    /// The store cannot be created or written, or the key cannot be sealed.
    pub(crate) fn insert_if_absent(
        &mut self,
        subject_id: &str,
        version: u32,
        key_b64: &str,
    ) -> Result<(), AmError> {
        let sealed = self
            .is_file_backed()
            .then(|| wrap_key_b64(key_b64))
            .transpose()?;
        let conn = self.connection_creating()?;
        insert_slot_if_absent(
            conn,
            subject_id,
            version,
            sealed.as_deref().unwrap_or(key_b64),
        )
    }

    /// Record a crypto-shred. The row's version is kept and `key_b64` becomes
    /// NULL; a shredded subject is never resurrected.
    ///
    /// # Errors
    /// The store cannot be created or written.
    pub(crate) fn shred(&mut self, subject_id: &str) -> Result<(), AmError> {
        let conn = self.connection_creating()?;
        shred_slot(conn, subject_id)
    }

    /// Delete a slot row. An absent store or slot is left as it is, and the
    /// store's `secure_delete` overwrites the freed bytes.
    ///
    /// # Errors
    /// The store file appeared but cannot be opened or written.
    pub(crate) fn remove(&mut self, subject_id: &str) -> Result<(), AmError> {
        let Some(conn) = self.connection()? else {
            return Ok(());
        };
        conn.execute(
            "DELETE FROM slots WHERE subject_id = ?1",
            params![subject_id],
        )
        .am("remove DEK slot")?;
        Ok(())
    }

    /// The store's bank-slot tag; `None` when the store or its tag is absent.
    ///
    /// # Errors
    /// The store file appeared but cannot be opened or read.
    pub(crate) fn bank_tag(&mut self) -> Result<Option<String>, AmError> {
        let Some(conn) = self.connection()? else {
            return Ok(None);
        };
        conn.query_row(BANK_TAG_READ, [], |row| row.get(0))
            .optional()
            .am("read bank-slot tag")
    }

    /// The store's bank-slot tag, creating the store and the tag when missing.
    ///
    /// # Errors
    /// The store cannot be created, written, or read.
    pub(crate) fn ensure_bank_tag(&mut self) -> Result<String, AmError> {
        let conn = self.connection_creating()?;
        // Conflict-safe, so two writers agree on one tag.
        let fresh = crate::sqlite_snapshot::hex(&rand::random::<[u8; 16]>());
        conn.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('bank_slot_tag', ?1)",
            [fresh],
        )
        .am("store bank-slot tag")?;
        conn.query_row(BANK_TAG_READ, [], |row| row.get(0))
            .am("read bank-slot tag")
    }

    /// True when the slots live in a file, which is what decides whether the
    /// Clio encryption key is involved at all.
    fn is_file_backed(&self) -> bool {
        matches!(self.backing, Backing::File { .. })
    }

    /// The connection, opening the store file when another process created it.
    fn connection(&mut self) -> Result<Option<&Connection>, AmError> {
        match &mut self.backing {
            Backing::Memory(conn) => Ok(Some(conn)),
            Backing::File { path, conn } => {
                if conn.is_none() {
                    *conn = open_existing(path)?;
                }
                Ok(conn.as_ref())
            }
        }
    }

    /// The connection, creating the store file (and its parent) when missing.
    fn connection_creating(&mut self) -> Result<&Connection, AmError> {
        match &mut self.backing {
            Backing::Memory(conn) => Ok(conn),
            Backing::File { path, conn } => {
                if conn.is_none() {
                    *conn = Some(open_or_create(path)?);
                }
                let conn = conn.as_ref().expect("key store connection opened");
                raise_format_version(conn)?;
                Ok(conn)
            }
        }
    }
}

impl PersistedSlot {
    /// The row as a file-backed caller above this module sees it: `key_b64` is
    /// the plaintext base64 key, or `None` for a crypto-shredded subject.
    ///
    /// Only a file-backed store calls this. A memory row was never wrapped, so
    /// the strict opener would refuse it, and `get` returns such a row as is.
    ///
    /// # Errors
    /// The stored envelope is malformed, is not sealed at all, or was sealed
    /// under a different Clio encryption key.
    fn into_plaintext(self) -> Result<Self, AmError> {
        let Some(stored) = &self.key_b64 else {
            return Ok(self);
        };
        Ok(Self {
            key_b64: Some(unwrap_key_b64(stored)?),
            ..self
        })
    }
}

/// Open an existing store; `None` when it is absent. A store that cannot be
/// looked up, as in a directory that may not be searched, is an error.
fn open_existing(path: &Path) -> Result<Option<Connection>, AmError> {
    crate::sqlite_path::refuse_uri(path)?;
    if !path.try_exists().am("look up the key store")? {
        return Ok(None);
    }
    Ok(Some(open_ready(path)?))
}

/// Open or create the store, creating parent directories when needed.
fn open_or_create(path: &Path) -> Result<Connection, AmError> {
    crate::sqlite_path::refuse_uri(path)?;
    create_parent_dir(path)?;
    if !path.exists() {
        install_empty_store(path)?;
    }
    open_ready(path)
}

/// Open a store that exists: initialize the schema, tighten permissions, and
/// check the format version.
fn open_ready(path: &Path) -> Result<Connection, AmError> {
    // Judged before SQLite opens the path: a link planted there is refused
    // before any schema is written through it.
    tighten_permissions(path)?;
    let conn = crate::sqlite_path::open_sqlite(path, rusqlite::OpenFlags::default())?;
    init_schema(&conn)?;
    check_format_version(&conn)?;
    Ok(conn)
}

/// Record a crypto-shred, keeping the row's version and never resurrecting it.
pub(crate) fn shred_slot(conn: &Connection, subject_id: &str) -> Result<(), AmError> {
    conn.execute(
        "INSERT INTO slots (subject_id, version, key_b64) VALUES (?1, 1, NULL)
         ON CONFLICT(subject_id) DO UPDATE SET key_b64 = NULL",
        params![subject_id],
    )
    .am("shred DEK slot")?;
    Ok(())
}

/// How many data-subject slots the key store of `conn` holds. The reserved
/// lexical blind-index slot names key infrastructure, not a data subject, so it
/// is not counted (see [`crate::dek::BLIND_INDEX_KEY_SUBJECT`]), and neither is a
/// bank's own slot, which carries this store's bank-slot tag: a one-subject
/// store must not report two subjects to a backup operator.
///
/// # Errors
/// The slots cannot be read.
pub(crate) fn count_subjects(conn: &Connection) -> Result<u64, AmError> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM slots WHERE subject_id != ?1 \
             AND NOT EXISTS (SELECT 1 FROM meta WHERE meta.key = 'bank_slot_tag' \
             AND substr(slots.subject_id, 1, length(?2) + length(meta.value) + 1) \
             = ?2 || meta.value || ':')",
            params![
                crate::dek::BLIND_INDEX_KEY_SUBJECT,
                clio_types::BANK_KEY_SLOT_PREFIX
            ],
            |row| row.get(0),
        )
        .am("count DEK slots")?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Encode key bytes for storage.
pub(crate) fn encode_key(bytes: &[u8; KEY_LEN]) -> Zeroizing<String> {
    Zeroizing::new(base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        bytes,
    ))
}

/// Decode and length-check a stored key.
pub(crate) fn decode_key(encoded: &str) -> Result<Zeroizing<[u8; KEY_LEN]>, AmError> {
    let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encoded)
        .map(Zeroizing::new)
        .map_err(|_| AmError::new(ErrorCode::Internal, "invalid DEK encoding in store"))?;
    if bytes.len() != KEY_LEN {
        return Err(AmError::new(
            ErrorCode::Internal,
            "invalid DEK length in store",
        ));
    }
    let mut key = Zeroizing::new([0_u8; KEY_LEN]);
    key.copy_from_slice(&bytes);
    Ok(key)
}

#[cfg(test)]
#[path = "local_kms_db_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "local_kms_db_envelope_tests.rs"]
mod local_kms_db_envelope_tests;

#[cfg(test)]
#[path = "local_kms_db_remove_tests.rs"]
mod local_kms_db_remove_tests;

#[cfg(test)]
#[path = "local_kms_db_bank_tag_tests.rs"]
mod local_kms_db_bank_tag_tests;

#[cfg(test)]
#[path = "local_kms_db_format_tests.rs"]
mod local_kms_db_format_tests;

#[cfg(test)]
#[path = "local_kms_db_lookup_tests.rs"]
mod local_kms_db_lookup_tests;
