// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//!
//! Tests for the JSONC edit paths of the harness writer: removing Clio's server
//! entry and setting a string inside it. Each test checks that the comments and
//! the other entries survive, that a backup holds the bytes before the edit, and
//! that a file which is not there or not parseable is left alone.

use super::*;
use std::fs;
use std::path::PathBuf;

const PREFIXES: &[&[&str]] = &[&["mcp", "servers"]];

const CONFIG: &str = "{\n  // the user's own comment\n  \"mcp\": {\n    \"servers\": {\n      \"clio\": {\"type\": \"local\", \"command\": [\"clio\"]},\n      \"other\": {\"type\": \"local\"}\n    }\n  }\n}\n";

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("clio-jsonc-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch dir can be created");
    dir
}

#[test]
fn removing_the_clio_entry_keeps_comments_and_other_servers_and_backs_up_the_file() {
    let dir = scratch("remove");
    let path = dir.join("opencode.jsonc");
    fs::write(&path, CONFIG).expect("fixture can be written");

    let outcome = remove_server_from_jsonc(&path, PREFIXES, "clio", "snippet").expect("removal");

    let RemoveOutcome::Removed { backup } = outcome else {
        panic!("the clio entry is removed");
    };
    let edited = fs::read_to_string(&path).expect("edited file can be read");
    assert!(edited.contains("the user's own comment"), "{edited}");
    assert!(edited.contains("\"other\""), "{edited}");
    assert!(!edited.contains("\"clio\""), "{edited}");
    assert_eq!(
        fs::read_to_string(&backup).expect("backup can be read"),
        CONFIG,
        "the backup holds the bytes before the edit"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn removing_an_absent_entry_or_from_a_missing_or_non_object_file_writes_nothing() {
    let dir = scratch("absent");
    let path = dir.join("opencode.jsonc");
    let outcome = remove_server_from_jsonc(&path, PREFIXES, "clio", "s").expect("missing file");
    assert_eq!(outcome, RemoveOutcome::Absent);

    let other = "{\"mcp\":{\"servers\":{\"other\":{}}}}";
    fs::write(&path, other).expect("fixture can be written");
    let outcome = remove_server_from_jsonc(&path, PREFIXES, "clio", "s").expect("absent entry");
    assert_eq!(outcome, RemoveOutcome::Absent);
    assert_eq!(fs::read_to_string(&path).expect("file can be read"), other);

    fs::write(&path, "[1, 2]").expect("fixture can be written");
    let outcome = remove_server_from_jsonc(&path, PREFIXES, "clio", "s").expect("non-object root");
    assert_eq!(outcome, RemoveOutcome::Absent);

    let names = fs::read_dir(&dir).expect("dir can be listed").count();
    assert_eq!(names, 1, "no backup is written when nothing is removed");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn an_unparseable_jsonc_file_is_refused_and_left_byte_identical() {
    let dir = scratch("unparseable");
    let path = dir.join("opencode.jsonc");
    let broken = "{ \"mcp\": { \"servers\": { \"clio\": ";
    fs::write(&path, broken).expect("fixture can be written");

    match remove_server_from_jsonc(&path, PREFIXES, "clio", "edit by hand") {
        Err(WriteError::Unparseable { snippet, .. }) => {
            assert!(snippet.starts_with("edit by hand"), "{snippet}");
        }
        other => panic!("a broken file is refused: {other:?}"),
    }
    assert!(
        matches!(
            set_server_string(&path, PREFIXES, "clio", "type", "remote"),
            Err(WriteError::Unparseable { .. })
        ),
        "a broken file is refused by the string edit too"
    );
    assert_eq!(fs::read_to_string(&path).expect("file can be read"), broken);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn setting_a_string_replaces_or_appends_the_key_and_skips_absent_targets() {
    let dir = scratch("set");
    let path = dir.join("opencode.jsonc");
    set_server_string(&path, PREFIXES, "clio", "type", "remote")
        .expect("a missing file is a no-op");
    assert!(!path.exists(), "no file is created");

    fs::write(&path, CONFIG).expect("fixture can be written");
    set_server_string(&path, PREFIXES, "clio", "type", "remote").expect("replace");
    set_server_string(&path, PREFIXES, "clio", "timeout", "30").expect("append");
    let text = fs::read_to_string(&path).expect("file can be read");
    assert!(text.contains("\"remote\""), "{text}");
    assert!(
        text.contains("\"timeout\"") && text.contains("\"30\""),
        "{text}"
    );
    assert!(text.contains("the user's own comment"), "{text}");

    set_server_string(&path, PREFIXES, "absent", "type", "x").expect("absent entry is a no-op");
    assert_eq!(fs::read_to_string(&path).expect("file can be read"), text);
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn an_edit_through_a_symlink_changes_the_file_it_names_and_keeps_the_link() {
    let dir = scratch("link");
    let target = dir.join("real.jsonc");
    let link = dir.join("link.jsonc");
    fs::write(&target, CONFIG).expect("fixture can be written");
    std::os::unix::fs::symlink(&target, &link).expect("the link can be made");

    set_server_string(&link, PREFIXES, "clio", "type", "remote").expect("edit through the link");

    assert!(
        fs::symlink_metadata(&link)
            .expect("the link survives")
            .file_type()
            .is_symlink(),
        "the link is still a link"
    );
    assert!(
        fs::read_to_string(&target)
            .expect("target can be read")
            .contains("\"remote\""),
        "the file the link names is edited"
    );
    let _ = fs::remove_dir_all(&dir);
}
