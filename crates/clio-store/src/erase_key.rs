// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the key-store side of one erasure: the check
//! that the key store in use sealed the slot, and the destruction itself.
//!
//! ## Owns
//! - The refusal of an erasure through a key store without the key
//! - The destroy call and the probe that proves it
//!
//! ## Does not own
//! - The slot an erasure destroys and its marker (`sqlite_erase_slot`, `postgres_erase::slot`)
//! - The key store (`dek`)
//!
//! ## Boundary
//!
//! Changes to when a destroyed key counts as destroyed should normally require
//! changes here.
//!
//! Keep this module focused on the key of one erasure.

use crate::DekProvider;
use clio_types::{AmError, ErrorCode};

/// The one refusal of an erasure whose key store never sealed the subject.
pub(crate) const ERASE_KEY_STORE_REFUSAL: &str = "this key store holds no key for the subject, so the erasure cannot destroy it; erase through the key store that sealed the subject (CLIO_KMS_FILE)";

/// Refuse an erasure when the database keeps a live key row for the slot it
/// destroys but the key store in use holds no key in it.
///
/// Destroying an absent slot records a shred and reports success, while the
/// key that sealed the subject stays in another key store (one database
/// reached through two key-store paths) and the content stays readable there.
/// A slot already marked shredded is not checked, so a retry after a shred
/// stays idempotent.
///
/// # Errors
/// [`ErrorCode::Forbidden`] with [`ERASE_KEY_STORE_REFUSAL`], or a key-store
/// read failure.
pub(crate) fn require_sealing_key_store(
    kms: &dyn DekProvider,
    slot: &str,
    live_key_row: bool,
) -> Result<(), AmError> {
    if live_key_row && !kms.dek_held(slot)? {
        return Err(AmError::new(ErrorCode::Forbidden, ERASE_KEY_STORE_REFUSAL));
    }
    Ok(())
}

/// Destroy the key in `slot` and prove it is gone. `key_destroyed` tells the
/// caller of the loss, also when this returns an error. A slot the key store
/// never held loses no key: closing it only records that it stays empty.
///
/// A KMS may refuse an already destroyed key, so a destroy error is tolerated
/// only when the slot was marked shredded by an earlier attempt or by the erasure
/// of another bank on it, and the probe finds no key.
///
/// # Errors
/// The destroy failure, or [`ErrorCode::Internal`] when the probe still finds the
/// key.
pub(crate) fn destroy_slot(
    kms: &dyn DekProvider,
    slot: &str,
    already_shredded: bool,
    key_destroyed: &mut bool,
) -> Result<(), AmError> {
    // An unreadable key store counts as a held key, so no loss goes unreported.
    let held = kms.dek_held(slot).unwrap_or(true);
    let destroyed = kms.destroy_dek(slot);
    let key_gone = matches!(kms.dek_destroyed(slot), Ok(true));
    *key_destroyed = key_gone && held;
    match destroyed {
        Err(err) if !(already_shredded && key_gone) => Err(err),
        Ok(()) if !key_gone => Err(AmError::new(
            ErrorCode::Internal,
            "DEK destruction probe did not observe a destroyed key",
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{ERASE_KEY_STORE_REFUSAL, destroy_slot, require_sealing_key_store};
    use crate::{DekProvider, LocalDevKms};

    #[test]
    fn a_live_key_row_needs_a_key_in_this_store() {
        let kms = LocalDevKms::new();
        let refused = require_sealing_key_store(&kms, "slot", true).unwrap_err();
        assert_eq!(refused.message, ERASE_KEY_STORE_REFUSAL);
        require_sealing_key_store(&kms, "slot", false).unwrap();
        kms.ensure_dek("slot").unwrap();
        require_sealing_key_store(&kms, "slot", true).unwrap();
    }

    #[test]
    fn a_destroyed_slot_is_reported_and_can_be_destroyed_again() {
        let kms = LocalDevKms::new();
        kms.ensure_dek("slot").unwrap();
        for already_shredded in [false, true] {
            let mut key_destroyed = false;
            destroy_slot(&kms, "slot", already_shredded, &mut key_destroyed).unwrap();
            assert!(key_destroyed);
        }
        assert!(kms.dek_destroyed("slot").unwrap());
    }

    #[test]
    fn closing_a_slot_that_never_held_a_key_loses_no_key() {
        let kms = LocalDevKms::new();
        let mut key_destroyed = true;
        destroy_slot(&kms, "slot", false, &mut key_destroyed).unwrap();
        assert!(!key_destroyed, "no key was held, so none is lost");
        assert!(kms.dek_destroyed("slot").unwrap(), "the slot stays closed");
    }
}
