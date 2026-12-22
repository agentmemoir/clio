// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Retiring a superseded sync key: the retired key leaves the open list, the
//! current key and an unknown fingerprint are refused, and a sealed keystore
//! archive entry is matched by the fingerprint of the key inside it.

use super::*;
use crate::secret_key::KEY_LEN;
use crate::secret_key_source::KeySource;
use crate::secret_key_store::{SYNC_ACCOUNT, SYNC_KEY};
use crate::secret_key_store_test_support::{FakeCredential, store_over_credential};
use crate::sync_key::{generate, load_all_base64, report};
use crate::sync_key_test_support::{TempDir, env};

fn file_env(dir: &TempDir) -> impl Fn(&str) -> Option<String> {
    env(vec![(
        crate::sync_key_file::SYNC_KEY_FILE_ENV,
        dir.key().display().to_string(),
    )])
}

#[test]
fn a_retired_key_leaves_the_open_list_and_the_report() {
    let dir = TempDir::new("retire-drop");
    let get = file_env(&dir);
    let first = generate(&get, Some(KeySource::File)).expect("first generation");
    let second = generate(&get, Some(KeySource::File)).expect("second generation rotates");

    retire(&get, &first.fingerprint()).expect("the superseded key retires");

    let list = load_all_base64(&get).expect("load every key");
    assert_eq!(
        list,
        vec![second.base64()],
        "only the current key still opens"
    );
    assert_eq!(report(&get).expect("report").count, 1);
}

#[test]
fn the_current_key_is_refused_and_kept() {
    let dir = TempDir::new("retire-current");
    let get = file_env(&dir);
    let current = generate(&get, Some(KeySource::File)).expect("generate");

    let err = retire(&get, &current.fingerprint()).expect_err("the current key stays");

    assert_eq!(
        err.code,
        ErrorCode::Forbidden,
        "the current key is refused as forbidden"
    );
    assert!(
        err.message.contains("clio sync keygen"),
        "the refusal names the keygen command"
    );
    let list = load_all_base64(&get).expect("load every key");
    assert_eq!(list, vec![current.base64()]);
}

#[test]
fn an_unknown_fingerprint_is_not_found_and_changes_nothing() {
    let dir = TempDir::new("retire-unknown");
    let get = file_env(&dir);
    generate(&get, Some(KeySource::File)).expect("first generation");
    generate(&get, Some(KeySource::File)).expect("second generation rotates");

    let err = retire(&get, "0123456789abcdef").expect_err("no such key");

    assert_eq!(
        err.code,
        ErrorCode::NotFound,
        "an unknown key is reported as not found"
    );
    assert_eq!(load_all_base64(&get).expect("load every key").len(), 2);
}

#[test]
fn a_sealed_keystore_entry_retires_by_the_fingerprint_of_its_key() {
    crate::secret_seal::test_key::use_key([5_u8; KEY_LEN]);
    let credential = FakeCredential::holding(&[9_u8; KEY_LEN]);
    let store = store_over_credential(SYNC_ACCOUNT, SYNC_KEY, credential);
    let dir = TempDir::new("retire-sealed");
    rotation::rotate_existing(&store, KeySource::Keystore, Some(&dir.key())).expect("rotate");
    let key_b64 = rotation::read_entries(Some(&dir.key())).expect("archive")[0]
        .key_b64
        .clone();
    let fingerprint = crate::sync_key_value::fingerprint_of_base64(&key_b64).expect("fp");

    retire_entry(Some(&dir.key()), &fingerprint).expect("the sealed entry retires");

    let left = rotation::read_entries(Some(&dir.key())).expect("archive");
    assert!(left.is_empty(), "the retired key is gone");
}
