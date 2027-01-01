// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module tests that the real `clio setup` binary takes the model API keys
//! from the environment when their flags are absent, and never from its argv.
//!
//! ## Owns
//! - A process-level `clio setup` run with the keys supplied only in the environment
//! - The refusal when neither the flag nor the variable supplies a key
//!
//! ## Does not own
//! - In-process wizard tests (see the crate's `setup_*_tests` modules)
//! - The written config's fields (see `setup_wizard_apply_tests`)
//!
//! ## Boundary
//!
//! Tests here break when the environment channel stops feeding a real setup run;
//! they never change the implementation.
//!
//! Keep this module focused on the environment secret channel.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

/// Calls served so far, so two scratch directories never collide.
static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "clio-setup-env-{tag}-{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    clio_config::secret_key_file::write_key_file(&dir.join("clio.key"), &[0x6b_u8; 32])
        .expect("seed the test key file");
    dir
}

struct Outcome {
    ok: bool,
    stdout: String,
    stderr: String,
}

fn captured(out: &Outcome) -> String {
    format!("{}{}", out.stdout, out.stderr)
}

/// Run `clio` against a scratch home and the given environment.
fn run_clio(home: &Path, args: &[&str], env: &[(&str, &str)]) -> Outcome {
    let mut command = Command::new(env!("CARGO_BIN_EXE_clio"));
    command
        .args(args)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("HOME", home)
        .env("CLIO_KEY_FILE", home.join("clio.key"))
        .env("CLIO_KEY_FILE_ONLY", "1")
        .env_remove("CLIO_DEPLOYMENT_CONFIG")
        .env_remove("CLIO_DATABASE_URL")
        .env_remove("CLIO_DATABASE_PASSWORD")
        .env_remove("CLIO_EMBED_URL")
        .env_remove("CLIO_EMBED_MODEL")
        .env_remove("CLIO_EMBED_API_KEY")
        .env_remove("CLIO_RERANK_URL")
        .env_remove("CLIO_RERANK_MODEL")
        .env_remove("CLIO_RERANK_API_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in env {
        command.env(key, value);
    }
    let out = command.output().expect("run clio");
    Outcome {
        ok: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// The hosted-embedding flags without a key, so the key must come from the environment.
fn hosted_without_keys(config: &str) -> Vec<&str> {
    vec![
        "setup",
        "--database",
        "sqlite",
        "--embed",
        "online",
        "--embed-url",
        "https://127.0.0.1:1",
        "--embed-model",
        "m",
        "--rerank",
        "online",
        "--rerank-url",
        "https://127.0.0.1:1",
        "--rerank-model",
        "r",
        "--extract",
        "skip",
        "--allow-untested",
        "--config",
        config,
    ]
}

#[test]
fn model_api_keys_in_the_environment_answer_setup_without_being_on_argv() {
    let dir = temp_dir("keys");
    let config = dir.join("xdg").join("clio").join("deployment.json");
    let config_text = config.to_string_lossy().into_owned();
    let embed = "sk-embed-env-1234567890";
    let rerank = "sk-rerank-env-1234567890";
    let args = hosted_without_keys(&config_text);
    assert!(
        !args
            .iter()
            .any(|arg| arg.contains(embed) || arg.contains(rerank)),
        "the test put a secret on argv"
    );

    let run = run_clio(
        &dir,
        &args,
        &[
            ("CLIO_EMBED_API_KEY", embed),
            ("CLIO_RERANK_API_KEY", rerank),
        ],
    );
    assert!(run.ok, "setup failed: {}", run.stderr);
    assert!(run.stdout.contains("Applied."), "{}", run.stdout);
    let text = captured(&run);
    assert!(!text.contains(embed), "the embed key leaked: {text}");
    assert!(!text.contains(rerank), "the rerank key leaked: {text}");
    let saved = std::fs::read_to_string(&config).expect("the config was written");
    assert!(!saved.contains(embed), "the embed key is sealed on disk");
    assert!(!saved.contains(rerank), "the rerank key is sealed on disk");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_absent_key_names_the_environment_variable_without_a_terminal() {
    let dir = temp_dir("missing");
    let config = dir.join("xdg").join("clio").join("deployment.json");
    let config_text = config.to_string_lossy().into_owned();
    let run = run_clio(&dir, &hosted_without_keys(&config_text), &[]);
    assert!(!run.ok, "a missing key must be refused: {}", run.stdout);
    assert!(
        run.stderr
            .contains("--embed-key or CLIO_EMBED_API_KEY is required without a terminal"),
        "{}",
        run.stderr
    );
    let _ = std::fs::remove_dir_all(&dir);
}
