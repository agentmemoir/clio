// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! Test-only: a write never removes an entry at its temp name that it did not
//! create. The helpers come from `managed_block_tests`.

use super::tests::{ID, TempDir, write_fixture};
use super::{apply, next_seq};
use std::fs;
use std::path::PathBuf;

#[test]
fn an_entry_already_at_the_temp_name_is_left_in_place() {
    // The temp name is `.{name}.clio-{pid}-{seq}.tmp` and `seq` is process-wide, so
    // the next few names are taken here by entries this test made. A write must
    // not delete one of them: this call did not create it.
    let dir = TempDir::new("temp-name-taken");
    let file = dir.file("AGENTS.md");
    write_fixture(&file, "keep\n");
    let first = next_seq();
    let decoys: Vec<PathBuf> = (first + 1..first + 65)
        .map(|seq| dir.file(&format!(".AGENTS.md.clio-{}-{seq}.tmp", std::process::id())))
        .collect();
    for decoy in &decoys {
        write_fixture(decoy, "not ours\n");
    }

    let _ = apply(&file, ID, "rule");

    for decoy in &decoys {
        let text = fs::read_to_string(decoy).expect("the decoy is still there");
        assert_eq!(text, "not ours\n", "{} must survive", decoy.display());
    }
}
