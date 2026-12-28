// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the one envelope format that turns a secret
//! into text nobody can read back out of a file: sealing a value under the Clio
//! encryption key, and opening it again.
//!
//! ## Owns
//! - The `sealed:v2:` envelope, its nonce, and its authenticated context, and
//!   opening the older `sealed:v1:` envelope
//! - Which config paths are sealed, as an explicit list
//! - The rule that decides a stored value is sealed, from its path and its value
//! - The strict read rule: only a sealed envelope opens, and a value with no
//!   prefix is refused
//! - The write rule: only an envelope that opens under the current key passes
//!   through unsealed
//!
//! ## Does not own
//! - The Clio encryption key's own lifecycle (see `secret_key`)
//! - Reading the operating system's secret store (see `secret_key_store`)
//! - Masking values for display (see `secret`)
//! - Writing the sealed values to disk (see `config`'s `persist`)
//! - Wrapping the per-subject keys in the key-store file (`clio-store`'s
//!   `kms_migrate` reuses this envelope rather than inventing a second one)
//!
//! ## Boundary
//!
//! Changes to the envelope format or to the sealed-path list should normally
//! require changes here. Changes to where the key comes from should not require
//! changes here, because `seal` and `open` both go through one key lookup.
//!
//! Keep this module focused on the envelope and the path list.
//!
//! # The envelope
//!
//! `sealed:v2:` followed by standard base64 of `nonce(24) || ciphertext`, sealed
//! with XChaCha20-Poly1305. One JSON string, so the deployment overlay stays a
//! flat map and `deployment_field` still returns a string.
//!
//! # Why a 24-byte nonce
//!
//! One key seals every value for the life of the process and of the install, and
//! each nonce is drawn at random. A 12-byte random nonce makes a repeat likely
//! after about 2^48 seals, and one repeat breaks both confidentiality and
//! integrity. A 24-byte nonce moves that bound far past any real use, and it is
//! the nonce the sync and export seals already use.
//!
//! The first envelope, `sealed:v1:`, is ChaCha20-Poly1305 with a 12-byte nonce.
//! It still opens, so a file a released Clio wrote stays readable, and the next
//! save writes it again as `sealed:v2:`.
//!
//! # Why the prefix alone does not make a value sealed on save
//!
//! A secret can begin with the prefix text. A save that trusted the prefix would
//! write that secret to disk in plaintext, and the next load would refuse the
//! file because the text does not open. So a save passes a value through only
//! when it opens under the current key, and seals any other value, prefix or not.
//!
//! # Why a constant authenticated context, not the config path
//!
//! The authenticated context is the constant `clio-secret-seal-v1`, not the
//! dot-path. Moving a secret between two paths that are both sealed is a real
//! need, and binding the path would turn a readable secret into a permanent
//! error the moment it moved. Which path an envelope opens at is decided by
//! `must_seal` on the opened plaintext when an overlay file is read, not by
//! the authenticated context.
//!
//! # Why a blank value is sealed too
//!
//! The empty string is sealed like anything else, and the envelope still opens
//! to `""`. A stored blank API key must not be distinguishable from a real one
//! by looking at the file.
//!
//! # The key
//!
//! `seal` and `open` load the key lazily through `secret_key::load_or_create`
//! and cache it for the process, because one save seals several values and the
//! operating system's secret store is slow enough to notice. A key that cannot
//! be loaded is an error, never a reason to store plaintext: falling back would
//! turn a locked keystore into silent exposure.

use crate::secret_key::{KEY_LEN, load_or_create};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce, XChaCha20Poly1305, XNonce};
use clio_types::{AmError, ErrorCode};
use std::sync::{Mutex, OnceLock};
use zeroize::Zeroizing;

/// Marker every value sealed now starts with, carrying the envelope version.
pub const SEALED_PREFIX: &str = "sealed:v2:";

/// Marker of the first envelope, which opens but is never written.
const LEGACY_PREFIX: &str = "sealed:v1:";

/// Authenticated context, constant so a value can move between config paths.
const AAD: &[u8] = b"clio-secret-seal-v1";

/// Nonce length in bytes of the current envelope, fixed by XChaCha20-Poly1305.
const NONCE_LEN: usize = 24;

/// Nonce length in bytes of the first envelope, fixed by ChaCha20-Poly1305.
const LEGACY_NONCE_LEN: usize = 12;

/// Config paths whose values are sealed on disk, matched in full.
const SEALED_PATHS: &[&str] = &["store.database_url"];

/// Config path prefixes whose values are sealed on disk.
const SEALED_PREFIXES: &[&str] = &["credentials."];

/// The process-wide key cache.
///
/// Only a success is cached. A keystore that was locked during the first save
/// must not pin the failure, because the next command, once the operator has
/// unlocked it, has to be able to load the key.
static CACHED_KEY: OnceLock<Mutex<Option<Zeroizing<[u8; KEY_LEN]>>>> = OnceLock::new();

#[cfg(any(test, feature = "test-key-injection"))]
thread_local! {
    /// A key installed for the running thread only. See [`test_key`].
    static THREAD_KEY: std::cell::RefCell<Option<Zeroizing<[u8; KEY_LEN]>>> =
        const { std::cell::RefCell::new(None) };
}

/// True when a stored value is a sealed envelope.
///
/// This is what decides whether [`open`] accepts a value at all. It looks at
/// the value, never at the path; the reader that walks an overlay file decides
/// with `must_seal` whether the opened plaintext belongs at the path it sits
/// at, so an envelope moved to a path Clio does not seal there stays opaque.
#[must_use]
pub fn is_sealed(value: &str) -> bool {
    value.starts_with(SEALED_PREFIX) || value.starts_with(LEGACY_PREFIX)
}

/// True when a config path's value is sealed on disk.
///
/// An explicit list, deliberately not the masking rule. Masking answers "should
/// a human not see this", which is a wider question: `history.lesson_max_tokens`
/// contains `token`, `injection.budget_tokens` contains it too, and both are
/// numbers a user sets. Sealing answers "would a readable copy of this file be a
/// disclosure", and a knob is not one. The two lists are kept apart on purpose.
#[must_use]
pub fn is_sealed_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    SEALED_PATHS.iter().any(|exact| lower == *exact)
        || SEALED_PREFIXES
            .iter()
            .any(|prefix| lower.starts_with(prefix))
}

/// True when the value stored at `path` must be sealed on disk.
///
/// Either half is enough: a path the sealed list names, or a value that carries
/// a secret wherever it sits — a URL endpoint with userinfo credentials is one,
/// because the password travels inside the value. Reading the value here is what
/// keeps a save and the load that follows from disagreeing: a value that is
/// masked on the way out and readable on disk would be a disclosure nobody was
/// told about.
///
/// A path that is not sealed and a value that carries nothing secret stay
/// plaintext, which is what keeps ordinary config readable.
#[must_use]
pub(crate) fn must_seal(path: &str, value: &str) -> bool {
    is_sealed_path(path) || crate::secret::value_is_secret(path, value)
}

/// Seal a plaintext value under the Clio encryption key.
///
/// An envelope that opens under the current key is returned unchanged, so
/// saving the same overlay twice never seals it twice. Any other value is
/// sealed, also one that only begins with the prefix text.
///
/// # Errors
/// The key cannot be loaded, or the cipher refuses the input.
pub fn seal(plain: &str) -> Result<String, AmError> {
    let key = load_key()?;
    seal_with_key(plain, &key)
}

/// Open a sealed envelope.
///
/// Only a value carrying the `sealed:v1:` prefix opens. A value without it is
/// refused: the caller above the envelope decides what a raw value means, so
/// the opener can never be the step that lets plaintext through by accident.
/// Legacy plaintext becomes sealed on the next save, not on the read. The
/// opened text is cleared from memory when the caller drops it.
///
/// # Errors
/// The value is not sealed at all, or the envelope is malformed, was sealed
/// under a different key, or has been altered since. The key cannot be loaded.
pub fn open(stored: &str) -> Result<Zeroizing<String>, AmError> {
    if !is_sealed(stored) {
        // Refused before the key is touched: a raw value needs no key, and a
        // load here could create one for an input that can never open.
        return Err(cipher_failure("open a value that is not sealed"));
    }
    let key = load_key()?;
    open_with_key(stored, &key)
}

/// Seal under an explicit key, bypassing the process cache.
///
/// The pass-through rule is the one [`seal`] documents.
///
/// # Errors
/// The cipher refuses the input, which for this cipher and key size it does not.
pub fn seal_with_key(plain: &str, key: &[u8; KEY_LEN]) -> Result<String, AmError> {
    if is_sealed(plain) && open_with_key(plain, key).is_ok() {
        return Ok(plain.to_owned());
    }
    let nonce: [u8; NONCE_LEN] = rand::random();
    let cipher = XChaCha20Poly1305::new(key.into());
    let ciphertext = cipher
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: plain.as_bytes(),
                aad: AAD,
            },
        )
        .map_err(|_| cipher_failure("seal"))?;
    let mut sealed = Vec::with_capacity(NONCE_LEN + ciphertext.len());
    sealed.extend_from_slice(&nonce);
    sealed.extend_from_slice(&ciphertext);
    Ok(format!(
        "{SEALED_PREFIX}{}",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, sealed)
    ))
}

/// Open an envelope under an explicit key, bypassing the process cache.
///
/// # Errors
/// The value is not sealed at all, the envelope is truncated, is not base64, or
/// fails authentication. The message never repeats the stored text.
pub fn open_with_key(stored: &str, key: &[u8; KEY_LEN]) -> Result<Zeroizing<String>, AmError> {
    let (body, nonce_len) = if let Some(body) = stored.strip_prefix(SEALED_PREFIX) {
        (body, NONCE_LEN)
    } else if let Some(body) = stored.strip_prefix(LEGACY_PREFIX) {
        (body, LEGACY_NONCE_LEN)
    } else {
        return Err(cipher_failure("open a value that is not sealed"));
    };
    let sealed = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, body)
        .map_err(|_| cipher_failure("open a value whose envelope is not base64"))?;
    if sealed.len() <= nonce_len {
        return Err(cipher_failure("open a value whose envelope is truncated"));
    }
    let (nonce, ciphertext) = sealed.split_at(nonce_len);
    let payload = Payload {
        msg: ciphertext,
        aad: AAD,
    };
    let truncated = |_| cipher_failure("open a value whose envelope is truncated");
    let opened = if nonce_len == NONCE_LEN {
        XChaCha20Poly1305::new(key.into())
            .decrypt(&XNonce::try_from(nonce).map_err(truncated)?, payload)
    } else {
        ChaCha20Poly1305::new(key.into())
            .decrypt(&Nonce::try_from(nonce).map_err(truncated)?, payload)
    };
    let plain = opened.map_err(|_| {
        cipher_failure(
            "open a value that fails authentication: its envelope was altered, or it was \
                 sealed under a different Clio encryption key",
        )
    })?;
    String::from_utf8(plain).map(Zeroizing::new).map_err(|err| {
        // The error owns the opened bytes, so they are cleared here too.
        drop(Zeroizing::new(err.into_bytes()));
        cipher_failure("open a value whose plaintext is not valid UTF-8")
    })
}

/// One message shape for every envelope failure.
///
/// A caller that cannot read a stored secret has to be told which of the three
/// things went wrong, and told nothing about the value itself. The three are a
/// malformed envelope, an altered envelope, and a different key, and only the
/// caller knows which of those it can do anything about.
fn cipher_failure(what: &str) -> AmError {
    AmError::new(
        ErrorCode::ConfigCorrupt,
        format!(
            "cannot {what}. Clio did not write a replacement value, because one sealed under a \
                 different key would be a different secret"
        ),
    )
}

/// The Clio encryption key for this process: an installed test key, else the
/// cached load, else a fresh load through the key's own lifecycle rules.
fn load_key() -> Result<Zeroizing<[u8; KEY_LEN]>, AmError> {
    #[cfg(any(test, feature = "test-key-injection"))]
    if let Some(key) = test_key::thread_key() {
        return Ok(key);
    }
    let cell = CACHED_KEY.get_or_init(|| Mutex::new(None));
    let mut cached = cell.lock().expect("secret seal key cache mutex");
    if let Some(key) = cached.as_ref() {
        return Ok(key.clone());
    }
    let loaded = load_or_create()?;
    // Copied buffer to buffer, so no plain array holds the key on the way.
    let mut key = Zeroizing::new([0_u8; KEY_LEN]);
    key.copy_from_slice(loaded.expose());
    *cached = Some(key.clone());
    Ok(key)
}

/// Test-only key injection.
///
/// This exists because a test cannot be allowed to reach the machine's real key
/// store, and because a test that needs a key it chose cannot share the process
/// cache with a test that needs a different one. It is compiled in under
/// `cfg(test)` and behind the `test-key-injection` feature, which only
/// dev-dependencies turn on, so nothing in a shipped binary can make a running
/// Clio seal under a key its operator did not create.
#[cfg(any(test, feature = "test-key-injection"))]
pub mod test_key {
    use super::{CACHED_KEY, KEY_LEN, THREAD_KEY};
    use std::sync::Mutex;
    use zeroize::Zeroizing;

    /// Install a key for every thread in this process. The first call wins.
    ///
    /// # Panics
    /// If another thread panicked while holding the key cache, which means a
    /// process that has already lost its key handling and cannot be trusted with
    /// one.
    pub fn install_process_key(key: [u8; KEY_LEN]) {
        let cell = CACHED_KEY.get_or_init(|| Mutex::new(None));
        let mut cached = cell.lock().expect("secret seal key cache mutex");
        cached.get_or_insert_with(|| Zeroizing::new(key));
    }

    /// Install a key for the running thread, in preference to the process key.
    ///
    /// The key is dropped when the thread ends, so one test cannot leak its key
    /// into the next test on a reused thread.
    pub fn use_key(key: [u8; KEY_LEN]) {
        THREAD_KEY.with(|slot| *slot.borrow_mut() = Some(Zeroizing::new(key)));
    }

    /// Forget the running thread's key, so it falls back to the process key.
    pub fn clear_thread_key() {
        THREAD_KEY.with(|slot| *slot.borrow_mut() = None);
    }

    /// The running thread's key, when one is installed.
    pub(super) fn thread_key() -> Option<Zeroizing<[u8; KEY_LEN]>> {
        THREAD_KEY.with(|slot| slot.borrow().clone())
    }
}

#[cfg(test)]
#[path = "secret_seal_tests.rs"]
mod tests;
