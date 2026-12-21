// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the tests of `forget_dek`: the local
//! provider drops the slot so a later seal gets a fresh key, and the default
//! keeps every slot.
//!
//! ## Boundary
//!
//! Test-only. Never compiled into production builds.

use super::*;

#[test]
fn a_forgotten_slot_is_absent_and_a_new_seal_gets_a_fresh_key() {
    let kms = LocalDevKms::new();
    let old = kms.encrypt("f", "r", "belief:likes tea", b"x").unwrap();
    kms.forget_dek("belief:likes tea").unwrap();
    assert!(
        kms.diagnose_masked("belief:likes tea")
            .ends_with("status=absent")
    );
    assert!(
        kms.decrypt("f", "r", &old).is_err(),
        "nothing opens under the old key"
    );
    assert!(!kms.dek_destroyed("belief:likes tea").unwrap());
    kms.destroy_dek("bob").unwrap();
    kms.forget_dek("bob").unwrap();
    assert!(!kms.dek_destroyed("bob").unwrap());
}

/// A provider that keeps the default `forget_dek`.
struct Keeps(LocalDevKms);

impl DekProvider for Keeps {
    fn ensure_dek(&self, s: &str) -> Result<String, AmError> {
        self.0.ensure_dek(s)
    }
    fn dek_destroyed(&self, s: &str) -> Result<bool, AmError> {
        self.0.dek_destroyed(s)
    }
    fn dek_held(&self, s: &str) -> Result<bool, AmError> {
        self.0.dek_held(s)
    }
    fn blind_index_key(&self) -> Result<zeroize::Zeroizing<[u8; 32]>, AmError> {
        self.0.blind_index_key()
    }
    fn ensure_blind_index_key(&self) -> Result<zeroize::Zeroizing<[u8; 32]>, AmError> {
        self.0.ensure_blind_index_key()
    }
    fn bank_slot_tag(&self) -> Result<Option<String>, AmError> {
        self.0.bank_slot_tag()
    }
    fn ensure_bank_slot_tag(&self) -> Result<String, AmError> {
        self.0.ensure_bank_slot_tag()
    }
    fn encrypt(&self, f: &str, r: &str, s: &str, p: &[u8]) -> Result<CiphertextEnvelope, AmError> {
        self.0.encrypt(f, r, s, p)
    }
    fn decrypt(&self, f: &str, r: &str, e: &CiphertextEnvelope) -> Result<Vec<u8>, AmError> {
        self.0.decrypt(f, r, e)
    }
    fn destroy_dek(&self, s: &str) -> Result<(), AmError> {
        self.0.destroy_dek(s)
    }
    fn diagnose_masked(&self, s: &str) -> String {
        self.0.diagnose_masked(s)
    }
}

#[test]
fn the_default_keeps_the_slot() {
    let kms = Keeps(LocalDevKms::new());
    let sealed = kms.encrypt("f", "r", "alice", b"x").unwrap();
    kms.forget_dek("alice").unwrap();
    assert_eq!(kms.decrypt("f", "r", &sealed).unwrap(), b"x");
}
