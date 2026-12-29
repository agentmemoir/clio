// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for process-level contract tests of
//! `clio sync serve` startup: the non-loopback bind warning on stderr once the
//! operator setting admits the bind, the refusal of a public bind without that
//! setting, the warning's absence on a loopback bind, and stdout purity under
//! `--output json`.
//!
//! ## Owns
//! - Spawning the real `clio` binary for `sync serve` and asserting its
//!   startup streams
//!
//! ## Does not own
//! - The warning text itself (`clio-sync` `bind_warning_tests`)
//! - The documented field sets (`clio-sync` `client_feed_documentation_tests`)
//! - Transport protocol behavior after startup
//! - The cleared environment, scratch credential store, and erasure journal a
//!   normal-mode start loads (`sync_wire_support` supplies them)
//!
//! ## Boundary
//!
//! Tests here break when the CLI startup contract changes; they never change
//! it.
//!
//! Keep this module focused on the process-level sync serve startup contract.

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::time::Duration;

#[path = "sync_wire_support/mod.rs"]
mod sync_wire_support;
// The shared harness support the spawned server's support module points every
// child it spawns at: the seeded Clio key file and the one deployment salt.
#[path = "common/mod.rs"]
mod common;
use common::ServerChild;
use sync_wire_support::{NodeDir, clio, write_credential_store};

/// The warning prefix the sync server writes to stderr on a public bind.
const WARNING_PREFIX: &str = "sync serve: bind ";
/// The refusal prefix the sync server writes to stderr on a refused bind. It
/// shares no prefix with the warning, so neither stream can satisfy the other's
/// assertion.
const REFUSAL_PREFIX: &str = "sync serve: refusing the bind at ";
/// The operator setting that admits a bind outside loopback.
const ALLOW_PUBLIC_BIND_ENV: &str = "CLIO_SYNC_ALLOW_PUBLIC_BIND";
/// The line `clio sync serve` prints once the server is up.
const LISTENING_PREFIX: &str = "sync serve listening on ";

/// Spawn `clio sync serve` with the test's own scratch directory, so every
/// writable path a start resolves — the erasure journal a serve start refuses
/// to bind without, among them — stays inside this test's scratch directory.
///
/// `env` is set on top of the cleared harness environment, so a test opts into
/// an operator setting explicitly and never inherits one from the runner.
fn spawn_serve(scratch: &NodeDir, extra: &[&str], env: &[(&str, &str)]) -> ServerChild {
    let mut args = vec!["sync", "serve"];
    args.extend_from_slice(extra);
    ServerChild(
        clio(scratch.path())
            .args(&args)
            .envs(env.iter().copied())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn clio sync serve"),
    )
}

/// Read a child's stderr until a line carrying `needle` arrives, with a bound.
/// Returns everything read so far when the child dies or the bound passes.
fn stderr_until(child: &mut Child, needle: &str) -> String {
    let stderr = child.stderr.take().expect("stderr piped");
    let needle = needle.to_owned();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut seen = String::new();
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            seen.push_str(&line);
            seen.push('\n');
            if line.contains(&needle) {
                break;
            }
        }
        let _ = tx.send(seen);
    });
    rx.recv_timeout(Duration::from_secs(20)).unwrap_or_default()
}

/// Wait for the listening line on a child's stdout, with a bound.
fn stdout_listening(child: &mut Child) -> bool {
    let stdout = child.stdout.take().expect("stdout piped");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.starts_with(LISTENING_PREFIX) {
                let _ = tx.send(true);
                return;
            }
        }
        let _ = tx.send(false);
    });
    rx.recv_timeout(Duration::from_secs(20)).unwrap_or(false)
}

/// Read a child's stdout until a line carrying `needle` arrives, with a bound.
/// Returns everything read so far when the child dies or the bound passes.
fn stdout_until(child: &mut Child, needle: &str) -> String {
    let stdout = child.stdout.take().expect("stdout piped");
    let needle = needle.to_owned();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut seen = String::new();
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            seen.push_str(&line);
            seen.push('\n');
            if line.contains(&needle) {
                break;
            }
        }
        let _ = tx.send(seen);
    });
    rx.recv_timeout(Duration::from_secs(20)).unwrap_or_default()
}

/// Kill the child and return everything it wrote to stdout.
fn kill_and_collect_stdout(mut child: ServerChild) -> Vec<u8> {
    let _ = child.kill();
    let mut bytes = Vec::new();
    if let Some(mut stream) = child.stdout.take() {
        let _ = stream.read_to_end(&mut bytes);
    }
    let _ = child.wait();
    bytes
}

/// Kill the child and return everything it wrote to stderr.
fn kill_and_collect_stderr(mut child: ServerChild) -> Vec<u8> {
    let _ = child.kill();
    let mut bytes = Vec::new();
    if let Some(mut stream) = child.stderr.take() {
        let _ = stream.read_to_end(&mut bytes);
    }
    let _ = child.wait();
    bytes
}

/// Issue #1363: a check that fails before the test stops its server must not
/// leave that server running. `kill` succeeds only on a live process, so it
/// also stops the server this test would otherwise leave behind.
#[cfg(unix)]
#[test]
fn a_failed_check_leaves_no_server_running() {
    let scratch = NodeDir::new("bind-failed-check");
    let mut pid = None;
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut child = spawn_serve(
            &scratch,
            &[
                "--bind",
                "127.0.0.1:0",
                "--dev",
                "--ttl-secs",
                "30",
                "--output",
                "text",
                "--db",
                "sqlite::memory:",
            ],
            &[],
        );
        pid = Some(child.id());
        let listening = stdout_listening(&mut child);
        panic!("the failing check, after listening: {listening}");
    }));
    assert!(failed.is_err(), "the check must fail");
    let pid = pid.expect("the server started").to_string();
    let was_running = std::process::Command::new("kill")
        .arg(&pid)
        .status()
        .expect("run kill")
        .success();
    assert!(!was_running, "server {pid} outlived the failed check");
}

/// A public bind admits on the operator setting with a credential store, then
/// warns on stderr — naming the routing fields, the fields that cross in the
/// clear in a keyed form, the sealed pair, and the residual — in dev mode, and
/// stdout stays a parseable json document. Which side of the line each name
/// sits on is checked against the shared table, not by substring presence; this
/// harness checks that a real binary's stderr carries the names at all.
#[test]
fn a_public_dev_bind_warns_on_stderr_and_keeps_stdout_json() {
    let scratch = NodeDir::new("bind-public-dev");
    let store = write_credential_store(&scratch);
    let mut child = spawn_serve(
        &scratch,
        &[
            "--bind",
            "0.0.0.0:0",
            "--token-file",
            store.to_str().expect("utf-8 scratch path"),
            "--dev",
            "--ttl-secs",
            "30",
            "--output",
            "json",
            "--db",
            "sqlite::memory:",
        ],
        &[(ALLOW_PUBLIC_BIND_ENV, "true")],
    );
    let stderr = stderr_until(&mut child, WARNING_PREFIX);
    assert!(
        stderr.contains(WARNING_PREFIX),
        "no warning on a public bind: {stderr:?}"
    );
    for field in [
        "bank scope",
        "record kind",
        "operation",
        "transaction time",
        "device id",
        "record-kind mix",
        "device-id stability",
        "record identifier",
        "content digest",
        "admission score",
    ] {
        assert!(
            stderr.contains(field),
            "warning missing `{field}`: {stderr:?}"
        );
    }
    // The warning is written before the tool answers, so wait for the answer
    // instead of racing the kill against it.
    let stdout = stdout_until(&mut child, "addr");
    let _ = kill_and_collect_stderr(child);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout must parse as json: {e}: {stdout:?}"));
    assert!(
        parsed
            .get("addr")
            .and_then(|a| a.as_str())
            .unwrap_or("")
            .starts_with("0.0.0.0:"),
        "the public bind proceeded: {parsed}"
    );
}

/// A public dev bind with no credential store is refused on stderr, naming the
/// address and the missing token file, and stdout stays empty. The operator
/// setting and dev mode are both explicit, so only the credential rule can
/// refuse this start.
#[test]
fn a_public_dev_bind_without_a_credential_is_refused() {
    let scratch = NodeDir::new("bind-public-dev-refused");
    let mut child = spawn_serve(
        &scratch,
        &[
            "--bind",
            "0.0.0.0:0",
            "--dev",
            "--ttl-secs",
            "30",
            "--db",
            "sqlite::memory:",
        ],
        &[(ALLOW_PUBLIC_BIND_ENV, "true")],
    );
    let stderr = stderr_until(&mut child, REFUSAL_PREFIX);
    assert!(
        stderr.contains(REFUSAL_PREFIX),
        "the public dev bind must be refused, naming the address: {stderr:?}"
    );
    assert!(
        stderr.contains("--token-file"),
        "the refusal must name the missing token file: {stderr:?}"
    );
    let stdout = kill_and_collect_stdout(child);
    assert!(
        stdout.is_empty(),
        "a refused bind must not answer: {:?}",
        String::from_utf8_lossy(&stdout)
    );
}

/// A public bind warns in normal mode too once the operator setting admits it:
/// a credential store is configured, so the anonymous-bind refusal does not
/// fire, and the warning still does. The store is a per-test scratch file that
/// removes itself with the guard.
#[test]
fn a_public_bind_warns_with_a_credential_store() {
    let credentials = NodeDir::new("bind-credentials");
    let store = write_credential_store(&credentials);
    let mut child = spawn_serve(
        &credentials,
        &[
            "--bind",
            "0.0.0.0:0",
            "--token-file",
            store.to_str().expect("utf-8 scratch path"),
            "--ttl-secs",
            "30",
            "--db",
            "sqlite::memory:",
        ],
        &[(ALLOW_PUBLIC_BIND_ENV, "true")],
    );
    let stderr = stderr_until(&mut child, WARNING_PREFIX);
    assert!(
        stderr.contains(WARNING_PREFIX),
        "no warning on a public bind with a credential store: {stderr:?}"
    );
    let _ = kill_and_collect_stdout(child);
}

/// A loopback bind prints no warning: the same start, silent stderr.
#[test]
fn a_loopback_bind_stays_silent() {
    let scratch = NodeDir::new("bind-loopback");
    let mut child = spawn_serve(
        &scratch,
        &[
            "--bind",
            "127.0.0.1:0",
            "--dev",
            "--ttl-secs",
            "30",
            "--output",
            "text",
            "--db",
            "sqlite::memory:",
        ],
        &[],
    );
    let listening = stdout_listening(&mut child);
    assert!(listening, "the loopback bind must proceed");
    let stderr = kill_and_collect_stderr(child);
    let text = String::from_utf8_lossy(&stderr);
    assert!(
        !text.contains(WARNING_PREFIX),
        "loopback must not warn: {text:?}"
    );
}

/// The anonymous non-loopback bind outside dev mode is still refused, and the
/// refusal is on stderr, so the warning never replaces the refusal.
#[test]
fn an_anonymous_public_bind_outside_dev_mode_is_still_refused() {
    let scratch = NodeDir::new("bind-anonymous");
    let mut child = spawn_serve(
        &scratch,
        &[
            "--bind",
            "0.0.0.0:0",
            "--ttl-secs",
            "30",
            "--db",
            "sqlite::memory:",
        ],
        &[],
    );
    let stderr = stderr_until(&mut child, "refusing anonymous bind");
    assert!(
        stderr.contains("refusing anonymous bind"),
        "the refusal must stay: {stderr:?}"
    );
    let stdout = kill_and_collect_stdout(child);
    assert!(
        stdout.is_empty(),
        "a refused bind must not answer: {:?}",
        String::from_utf8_lossy(&stdout)
    );
}

/// The CLI serve reads the TLS settings: half a pair refuses the start rather
/// than serving in the clear.
#[test]
fn half_a_tls_pair_refuses_the_cli_serve() {
    let scratch = NodeDir::new("bind-half-tls");
    let set = clio(scratch.path())
        .args([
            "config",
            "set",
            "sync.tls_cert",
            "/c.pem",
            "--scope",
            "deployment",
        ])
        .output()
        .expect("clio config set");
    assert!(set.status.success(), "{set:?}");
    let mut child = spawn_serve(
        &scratch,
        &[
            "--bind",
            "127.0.0.1:0",
            "--dev",
            "--ttl-secs",
            "30",
            "--db",
            "sqlite::memory:",
        ],
        &[],
    );
    let stderr = stderr_until(&mut child, "sync.tls_key");
    let stdout = kill_and_collect_stdout(child);
    assert!(stderr.contains("sync.tls_key"), "{stderr:?}");
    assert!(stdout.is_empty(), "nothing serves: {stdout:?}");
}

/// A public bind without the operator setting is refused before it serves, and
/// the refusal names the setting, on stderr, with no answer on stdout. Dev mode
/// is on so the anonymous-bind refusal cannot stand in for this one.
#[test]
fn a_public_bind_is_refused_without_the_setting() {
    let scratch = NodeDir::new("bind-refused");
    let mut child = spawn_serve(
        &scratch,
        &[
            "--bind",
            "0.0.0.0:0",
            "--dev",
            "--ttl-secs",
            "30",
            "--db",
            "sqlite::memory:",
        ],
        &[],
    );
    let stderr = stderr_until(&mut child, REFUSAL_PREFIX);
    assert!(
        stderr.contains(REFUSAL_PREFIX),
        "the public bind must be refused, naming the address: {stderr:?}"
    );
    assert!(
        stderr.contains("sync.allow_public_bind"),
        "the refusal must name the operator setting: {stderr:?}"
    );
    let stdout = kill_and_collect_stdout(child);
    assert!(
        stdout.is_empty(),
        "a refused bind must not answer: {:?}",
        String::from_utf8_lossy(&stdout)
    );
}
