// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This fuzz target feeds arbitrary tar streams, gzip-wrapped, to the backup container reader.
//!
//! ## Owns
//! - Wrapping each fuzz input in gzip so mutations reach the tar layer.
//! - Driving the bounded archive reader over the result.
//!
//! ## Does not own
//! - The container format and its limits (clio-backup).
//! - Corpus storage and crash triage (cargo-fuzz).
//!
//! ## Boundary
//!
//! Changes to the reader's member cap should normally require changes here.
//! Changes to the tar layout should not require changes here.
//!
//! Keep this module focused on one fuzz entry point.

#![no_main]
use libfuzzer_sys::fuzz_target;
use std::io::Write;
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
// The input is the tar stream; the harness gzips it so mutations reach the tar layer.
fuzz_target!(|data: &[u8]| {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(data).unwrap();
    read_all(&gz.finish().unwrap());
});
