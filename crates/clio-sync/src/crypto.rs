// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the optional client-side sync encryption
//! adapter (compatibility): sealing content with a local
//! sync key before push and opening it after pull. DEK material never leaves
//! the node; the sync server stays able to store ciphertext without keys.
//! The associated data is supplied by the caller — the canonical execution
//! envelope of the mutation being sealed — so ciphertext is bound to the
//! envelope it travels in and a relay cannot retarget it.
//!
//! ## Owns
//! - `SyncCipher` ciphertext container (alg, key id, nonce, base64 payload)
//! - `SyncCipherKey` local symmetric key handling, seal/open, and the wire key id
//! - The newest-key seal used by the client, and single-key open under the
//!   sealing role's subkey with no raw-key fallback
//!
//! ## Does not own
//! - Subject DEKs or KMS (see the `clio-store` DEK provider)
//! - Wire envelope shapes (see `protocol`)
//! - Server-side storage of opaque bytes (`server`)
//!
//! ## Boundary
//!
//! Changes to sync-key handling or the AEAD choice should normally require
//! changes here. Changes to the DEK/KMS interface should not require changes
//! here.
//!
//! Keep this module focused on the client-side sync encryption adapter.

use argon2::{Argon2, Block};
use base64::Engine;
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use clio_types::{AmError, ErrorCode};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use zeroize::Zeroizing;

/// One client-encrypted content blob (opaque to the sync server).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SyncCipher {
    /// Algorithm tag (always `xchacha20poly1305` in this release).
    pub alg: String,
    /// Non-reversible identifier of the sealing key. Current writes always stamp
    /// one; a row without it is refused by the client rather than opened by
    /// trying held keys. `serde` ignores unknown fields on this struct and
    /// fills a missing field from `default`, so a reader deserializes rows
    /// written before the field existed and refuses them at open time, in both
    /// directions, without a protocol version bump.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    /// Base64 nonce.
    pub nonce_b64: String,
    /// Base64 ciphertext (includes Poly1305 tag).
    pub ciphertext_b64: String,
}

/// Local symmetric key used for outbound sync content (never transmitted).
#[derive(Clone)]
pub struct SyncCipherKey {
    /// 32-byte key held zeroized-on-drop.
    key: std::sync::Arc<Zeroizing<[u8; 32]>>,
}

impl std::fmt::Debug for SyncCipherKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SyncCipherKey(<masked>)")
    }
}

impl SyncCipherKey {
    /// Domain label for the wire key identifier, distinct from every other
    /// derivation in the workspace, including the status fingerprint's.
    const KEY_ID_DOMAIN: &[u8] = b"am-sync-key-id";

    /// Domain label for the key-derivation salt, distinct from every other
    /// derivation in the workspace, including the key identifier's.
    const SALT_DOMAIN: &str = "am-sync-salt";

    /// Separator between the domain label and the key bytes, the same byte the
    /// workspace's other key derivations join with.
    const KEY_ID_SEP: u8 = 0x1f;

    /// Number of hex characters in a wire key identifier.
    const KEY_ID_CHARS: usize = 16;

    /// Derive a sync key from a profile-provided secret (never transmitted).
    ///
    /// # Panics
    /// Panics if `clio_store::sha256_hex` stops returning at least 32 lowercase
    /// hex characters, because the first 32 are taken as the salt. It also
    /// panics if `Argon2::hash_password_into` returns an error. The crate
    /// documents six errors: `PwdTooLong`, `SaltTooShort`, `SaltTooLong`,
    /// `OutputTooShort`, `OutputTooLong`, and `MemoryTooLittle`. The salt errors
    /// need a salt outside 8 bytes to 4 GiB - 1, and the output errors an
    /// output outside 4 bytes to 4 GiB - 1; this call always passes a 16-byte
    /// salt and a 32-byte output, so those four cannot happen. `PwdTooLong`
    /// needs a password above 4 GiB - 1 bytes, which no profile secret is, and
    /// `MemoryTooLittle` fewer working blocks than the parameters ask for,
    /// which this call takes from those parameters.
    #[must_use]
    pub fn from_secret(secret: &str) -> Self {
        // The salt is derived deterministically instead of stored: both peers
        // hold only the secret string, so each must reach the same key and
        // identifier from it alone, with no wire-format change. It stays
        // unique per secret, and Argon2id's cost applies to every guess.
        let salt_hex = Zeroizing::new(clio_store::sha256_hex(secret.as_bytes(), Self::SALT_DOMAIN));
        let salt_slice = salt_hex
            .get(..32)
            .expect("sha256_hex returns 64 lowercase hex characters, so the first 32 exist");
        let salt = Zeroizing::new(
            hex_to_bytes(salt_slice)
                .expect("sha256_hex returns 64 lowercase hex characters, so the first 32 are hex"),
        );
        // Derived in the allocation that keeps the key, so no copy is left on
        // the stack.
        let mut key = std::sync::Arc::new(Zeroizing::new([0u8; 32]));
        let buffer = std::sync::Arc::get_mut(&mut key).expect("a new Arc has one owner");
        // `Argon2::hash_password_into_with_memory` documents these errors: `PwdTooLong`
        // (password above 4 GiB - 1 bytes), `SaltTooShort` and `SaltTooLong`
        // (salt outside 8 bytes to 4 GiB - 1), `OutputTooShort` and
        // `OutputTooLong` (output outside 4 bytes to 4 GiB - 1), and
        // `MemoryTooLittle` when there are too few working blocks. The salt
        // here is always 16 bytes and the output always 32, both inside their
        // bounds, so the salt and output errors cannot happen. The password
        // is a profile secret, not a multi-gibibyte string, and the block
        // count comes from the same parameters.
        let argon2 = Argon2::default();
        // Argon2 leaves its working blocks to the caller to clear.
        let mut blocks = Zeroizing::new(vec![Block::default(); argon2.params().block_count()]);
        argon2
            .hash_password_into_with_memory(
                secret.as_bytes(),
                &salt,
                buffer.as_mut_slice(),
                blocks.as_mut_slice(),
            )
            .expect("argon2 key derivation with default parameters");
        Self { key }
    }

    /// The key bytes, for the role derivations that take this key as their
    /// input. Reading them here is the only way another module can reach the
    /// key, and it cannot derive the key itself from anything on the wire.
    pub(crate) fn key_bytes(&self) -> &[u8] {
        self.key.as_ref().as_ref()
    }

    /// This key's sealing-role subkey. Sealing uses its own derived key rather
    /// than the sync key itself, so the content digest and the identifier
    /// handle — which use their own roles' subkeys — never share key material
    /// with the AEAD.
    pub(crate) fn seal_key(&self) -> Zeroizing<Vec<u8>> {
        crate::keyed_roles::role_subkey(self, crate::keyed_roles::ROLE_SEAL)
    }

    /// Open received ciphertext under the sealing role's derived key, matched
    /// by the stamped identifier before this call: a row no held key's
    /// identifier matches is refused upstream, never opened by trial. The
    /// digest role and the handle role derive their own subkeys, so nothing
    /// the AEAD touches shares key material with either of them.
    ///
    /// `aad` must be the associated data the writer sealed under, which is the
    /// execution envelope of the mutation as received.
    ///
    /// # Errors
    /// Unknown algorithm, bad base64, or authentication failure.
    pub fn open(&self, cipher: &SyncCipher, aad: &[u8]) -> Result<Vec<u8>, AmError> {
        Self::open_under(&self.seal_key(), cipher, aad)
    }

    /// The non-reversible wire identifier of this key: truncated,
    /// domain-separated hex over the key bytes. Two nodes holding the same key
    /// derive the same value; a node without the key cannot derive it from the
    /// identifier. The label differs from the status fingerprint's, so the wire
    /// value and the status value are never the same string, and an observer
    /// who sees both cannot turn either into the key.
    #[must_use]
    pub fn key_id(&self) -> String {
        truncated_hex_digest(
            Self::KEY_ID_DOMAIN,
            Self::KEY_ID_SEP,
            Self::KEY_ID_CHARS,
            self.key.as_ref().as_ref(),
        )
    }

    /// Seal plaintext content bytes under `aad`; returns the wire-safe
    /// ciphertext, stamped with this key's identifier so a receiving node can
    /// tell which of its keys opens it. The caller supplies the associated
    /// data, which authenticates the envelope the ciphertext travels in.
    ///
    /// # Errors
    /// AEAD failure (should not happen for this shape).
    pub fn seal(&self, plaintext: &[u8], aad: &[u8]) -> Result<SyncCipher, AmError> {
        // The nonce is 24 raw bytes drawn fresh from the thread-local CSPRNG
        // on every call: reusing a nonce under one key is the failure this
        // prevents. `open` reads the nonce back from the wire, so nothing
        // else depends on where it came from.
        let nonce_bytes: [u8; 24] = rand::random();
        let cipher = XChaCha20Poly1305::new_from_slice(self.seal_key().as_slice())
            .expect("the sealing subkey is a 32-byte key");
        // XChaCha20-Poly1305 encryption cannot fail for a valid key and nonce;
        // the only documented failure is a plaintext over 256 GiB.
        let sealed = cipher
            .encrypt(
                &XNonce::from(nonce_bytes),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .expect("sync cipher seal");
        Ok(SyncCipher {
            alg: "xchacha20poly1305".into(),
            key_id: Some(self.key_id()),
            nonce_b64: base64::engine::general_purpose::STANDARD.encode(nonce_bytes),
            ciphertext_b64: base64::engine::general_purpose::STANDARD.encode(sealed),
        })
    }

    fn open_under(key: &[u8], cipher: &SyncCipher, aad: &[u8]) -> Result<Vec<u8>, AmError> {
        if cipher.alg != "xchacha20poly1305" {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                format!("unsupported sync cipher: {}", cipher.alg),
            ));
        }
        let nonce = base64::engine::general_purpose::STANDARD
            .decode(&cipher.nonce_b64)
            .map_err(|_| AmError::new(ErrorCode::InvalidArgument, "bad sync cipher nonce"))?;
        let body = base64::engine::general_purpose::STANDARD
            .decode(&cipher.ciphertext_b64)
            .map_err(|_| AmError::new(ErrorCode::InvalidArgument, "bad sync cipher body"))?;
        let Ok(nonce_arr): Result<[u8; 24], _> = nonce.as_slice().try_into() else {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                "sync cipher nonce must be 24 bytes",
            ));
        };
        let opener = XChaCha20Poly1305::new_from_slice(key).expect("the sync key is a 32-byte key");
        let plaintext = opener
            .decrypt(&XNonce::from(nonce_arr), Payload { msg: &body, aad })
            .map_err(|_| AmError::new(ErrorCode::Internal, "sync cipher open failed"))?;
        Ok(plaintext)
    }
}

/// Truncated, domain-separated hex digest of `key` bytes, the shape the
/// workspace's key fingerprints use.
fn truncated_hex_digest(domain: &[u8], sep: u8, chars: usize, key: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update([sep]);
    hasher.update(key);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(chars);
    for byte in &digest[..chars / 2] {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Decode a hex string into bytes. Both cases are accepted, an odd byte length
/// and any non-hex byte are refused, and every byte is read on its own so a
/// multi-byte UTF-8 sequence cannot split a character.
fn hex_to_bytes(hex: &str) -> Result<Vec<u8>, AmError> {
    let bytes = hex.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(AmError::new(
            ErrorCode::InvalidArgument,
            format!("hex string has an odd byte length: {}", bytes.len()),
        ));
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for (index, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let high = hex_digit_value(pair[0], index * 2)?;
        let low = hex_digit_value(pair[1], index * 2 + 1)?;
        out.push((high << 4) | low);
    }
    Ok(out)
}

/// Map one ASCII hex digit byte to its value and refuse every other byte. The
/// error names the byte in hex and the offset it sits at, so a caller can find
/// the bad input without guessing.
fn hex_digit_value(byte: u8, offset: usize) -> Result<u8, AmError> {
    let value = match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => {
            return Err(AmError::new(
                ErrorCode::InvalidArgument,
                format!("hex string has a non-hex byte 0x{byte:02x} at offset {offset}"),
            ));
        }
    };
    Ok(value)
}

#[cfg(test)]
#[path = "crypto_nonce_tests.rs"]
mod crypto_nonce_tests;
#[cfg(test)]
#[path = "crypto_tests.rs"]
mod crypto_tests;
