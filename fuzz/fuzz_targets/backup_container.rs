// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This fuzz target feeds arbitrary bytes to the backup container reader.
//!
//! ## Owns
//! - Driving the bounded archive reader over untrusted input.
//! - Failing when the reader returns more members than its cap allows.
//!
//! ## Does not own
//! - The container format and its limits (clio-backup).
//! - Corpus storage and crash triage (cargo-fuzz).
//!
//! ## Boundary
//!
//! Changes to the reader's member cap should normally require changes here.
//! Changes to the archive format should not require changes here.
//!
//! Keep this module focused on one fuzz entry point.

#![no_main]
use libfuzzer_sys::fuzz_target;
fn read_all(bytes: &[u8]) {
    let bounds = clio_backup::container::ReaderBounds::for_declared(1 << 20);
    let Ok(mut r) = clio_backup::container::ArchiveReader::with_bounds(bytes, bounds) else { return };
    for _ in 0..2048 {
        match r.next_member() {
            Ok(Some(_)) => { if r.read_current(&mut std::io::sink()).is_err() { return; } }
            _ => return,
        }
    }
    panic!("reader returned more members than max_members");
}
fuzz_target!(|data: &[u8]| { read_all(data); });
