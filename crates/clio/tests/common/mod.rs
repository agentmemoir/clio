// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the shared harness support every integration
//! harness needs before it runs the real `clio` binary: where the Clio
//! encryption key lives, where the deployment salt both sides hash under lives,
//! the scratch guard, the server guard, and the copy-custody row a restore
//! scenario seeds for an archive it expects to restore.
//!
//! ## Owns
//! - Seeding one owner-only key file per test binary and pointing `CLIO_KEY_FILE`
//!   at it
//! - `seed_restore_custody`, the passing custody row the restore route's gate
//!   reads for an archive a scenario restores
//! - `seed_salt` and `share_salt`, the deployment salt one test binary resolved
//!   written beside the journal a child process reads, so both hash subject
//!   identities under the same bytes
//! - `ServerChild`, which stops a spawned server when it drops
//!
//! ## Does not own
//! - Any scenario, database, or key-store behaviour (each harness owns its own)
//! - The key's lifecycle rules (see `clio-config`'s `secret_key`)
//! - The salt's own lifecycle rules (see `clio-compliance`'s `salt`)
//!
//! ## Boundary
//!
//! Keep this module to the key-file seed, the deployment-salt hand-off, and the
//! shared harness helpers. If a harness needs more environment than this, it
//! should set it itself rather than widen this.
//!
//! # Why every harness needs this
//!
//! These harnesses clear the environment, so the binary has no home directory.
//! Clio now keeps one encryption key and seals the per-subject keys in the
//! key-store file under it, so a `remember` needs that key. Without this seed the
//! binary would fall through to the operating system's secret store, which on a
//! developer machine means writing a real entry into their login Keychain — and
//! then a second harness that prefers the file, or the same one on a later run,
//! meets a key in both stores and every command refuses to start.
//!
//! A key file is authoritative the moment it exists, so seeding it here means the
//! keystore is asked only whether a second key is also there, which it can answer
//! without writing anything. This is also the path CI takes.

// Every harness in this directory includes this module, and only some of them
// use the scratch guard below. The other shared harness support modules carry
// the same allowance for the same reason.
#![allow(dead_code)]

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The key every test in one binary seals under.
///
/// A fixed value, not a random one: nothing here asserts on a specific key, and
/// a fixed value makes a failure reproducible.
const TEST_KEY: [u8; 32] = [0x6b; 32];

/// The seeded key file, created once per test binary.
fn key_file() -> &'static PathBuf {
    static FILE: OnceLock<PathBuf> = OnceLock::new();
    FILE.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("clio-harness-key-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("harness key dir");
        let path = dir.join("clio.key");
        clio_config::secret_key_file::write_key_file(&path, &TEST_KEY)
            .expect("seed the harness key file");
        path
    })
}

/// Point `cmd` at the seeded Clio encryption key, and away from the OS keystore.
///
/// Call this on every `Command` that runs the binary, after `env_clear` and
/// before spawning.
///
/// `CLIO_KEY_FILE_ONLY` is the half that matters most. A key file on its own is
/// not enough: the lifecycle still asks the keystore whether a second key is
/// there, and on macOS that is a Keychain read the operating system may answer
/// with a password prompt. These harnesses start hundreds of processes, so
/// without the switch one test run asks the operator for their Keychain password
/// hundreds of times. With it, nothing here touches the Keychain at all.
pub fn seed_key(cmd: &mut Command) -> &mut Command {
    cmd.env("CLIO_KEY_FILE", key_file())
        .env("CLIO_KEY_FILE_ONLY", "1")
}

/// Run `body` on this thread under the key `seed_key` hands the binary, so an
/// in-process store can open a key store the binary sealed. The thread key is
/// cleared afterwards, so it never leaks into the next test on this thread.
pub fn with_seeded_key<T>(body: impl FnOnce() -> T) -> T {
    clio_config::secret_seal::test_key::use_key(TEST_KEY);
    let out = body();
    clio_config::secret_seal::test_key::clear_thread_key();
    out
}

/// The override an operator sets to supply the deployment salt directly.
const SALT_ENV: &str = "CLIO_COMPLIANCE_SALT";

/// The suffix production appends to an erasure-journal path for its salt.
const SALT_SUFFIX: &str = ".salt";

/// Give the deployment at `journal` the salt this process resolved, so a child
/// spawned against that journal hashes under the same bytes.
///
/// The salt is thirty-two random bytes per deployment, so it is not text and is
/// never turned into one here: the exact bytes go into the sidecar the resolver
/// reads beside the journal, which is how one process and the child it spawns
/// reach the same salt without an encoding. The file is written once, like the
/// resolver's own, so a second command against the same journal reads what the
/// first one seeded.
///
/// The file is created owner-only because that is the rule the resolver reads a
/// sidecar under: a group- or other-readable copy is refused, so a fixture that
/// wrote one would make every case below refuse for the wrong reason.
///
/// A host that set `CLIO_COMPLIANCE_SALT` has already given every process the
/// same text, so nothing is written: [`share_salt`] hands that override on and
/// the sidecar is never consulted.
pub fn seed_salt(journal: &Path, salt: &[u8]) {
    if std::env::var(SALT_ENV).is_ok() {
        return;
    }
    let mut sidecar = journal.as_os_str().to_os_string();
    sidecar.push(SALT_SUFFIX);
    let sidecar = PathBuf::from(sidecar);
    if let Some(dir) = sidecar.parent() {
        std::fs::create_dir_all(dir).expect("create the deployment salt directory");
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(&sidecar) {
        Ok(mut file) => file.write_all(salt).expect("seed the deployment salt"),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => panic!("create the deployment salt {}: {error}", sidecar.display()),
    }
}

/// Let `cmd`'s deployment resolve the exact salt this process resolved.
///
/// A child is handed its journal and nothing else about the salt: it reads those
/// same bytes from the sidecar beside that journal, so its subject hashes and
/// its salt fingerprint match this process's. The one exception is a host that
/// set [`SALT_ENV`], which is already the text both sides resolve.
pub fn share_salt(cmd: &mut Command, journal: &Path, salt: &[u8]) {
    if let Ok(text) = std::env::var(SALT_ENV) {
        cmd.env(SALT_ENV, text);
        return;
    }
    seed_salt(journal, salt);
}

/// A per-test scratch directory, removed when the guard drops.
///
/// Holding the guard is what makes the test own the directory: a finished test
/// leaves nothing behind under the shared temp root, and a panic mid-test still
/// removes it. Each harness keeps its own naming and adopts the directory here.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    /// Adopt a directory this test created, removing it when the guard drops.
    pub(crate) fn adopt(dir: PathBuf) -> Self {
        Self(dir)
    }
}

impl std::ops::Deref for Scratch {
    type Target = std::path::Path;

    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

impl AsRef<std::path::Path> for Scratch {
    fn as_ref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A server a test started, killed and reaped when this drops, so a failed
/// check leaves no process behind. It reads as the [`Child`] it holds.
pub(crate) struct ServerChild(pub(crate) Child);

impl ServerChild {
    /// Wait for a child that must exit by itself, such as a refused start, and
    /// return what it wrote to its pipes.
    ///
    /// # Panics
    /// The child still runs after `bound`; the unwind stops it.
    pub(crate) fn output_within(mut self, bound: Duration) -> Output {
        let deadline = Instant::now() + bound;
        let status = loop {
            if let Some(status) = self.0.try_wait().expect("poll the child") {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "the child did not exit within {bound:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        if let Some(mut pipe) = self.0.stdout.take() {
            pipe.read_to_end(&mut stdout)
                .expect("read the child stdout");
        }
        if let Some(mut pipe) = self.0.stderr.take() {
            pipe.read_to_end(&mut stderr)
                .expect("read the child stderr");
        }
        Output {
            status,
            stdout,
            stderr,
        }
    }
}

impl std::ops::Deref for ServerChild {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.0
    }
}

impl std::ops::DerefMut for ServerChild {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for ServerChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Run `check` on `server`, expect it to panic, and require that the server
/// stopped with it.
#[cfg(unix)]
pub(crate) fn assert_a_failed_check_stops(server: ServerChild, check: impl FnOnce(ServerChild)) {
    let pid = server.id().to_string();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(server)));
    assert!(failed.is_err(), "the check must fail");
    // `kill` succeeds only on a live process, so it also stops a server that
    // outlived the check.
    let was_running = Command::new("kill")
        .arg(&pid)
        .status()
        .expect("run kill")
        .success();
    assert!(!was_running, "server {pid} outlived the failed check");
}

/// How long a refused start may take to exit.
pub(crate) const EXIT_BOUND: Duration = Duration::from_secs(60);

/// The durable store file the restore route's custody lookup reads, beside the
/// erasure journal.
const RESTORE_EVENTS_FILE: &str = "restore-guard-events.db";

/// Seed the passing copy-custody row the restore route's gate reads for an
/// archive a scenario expects to restore.
///
/// The row goes to the durable store beside `journal`, keyed by the snapshot
/// id, holding the digest over the archive's bytes in the delivery write's
/// expression and the receiver the restore route acts as. An archive a scenario
/// never restores does not need a row.
pub fn seed_restore_custody(journal: &Path, id: &str, archive: &Path) {
    use clio::Actor;
    use clio_compliance::copy_digest_of;
    use clio_store::{
        DekProvider, DestinationCustodyRow, DestinationCustodyStore, LocalDevKms, SqliteStore,
    };
    use std::sync::Arc;

    let events = journal.with_file_name(RESTORE_EVENTS_FILE);
    let kms: Arc<dyn DekProvider> = Arc::new(LocalDevKms::new());
    let store = SqliteStore::open(&events, kms).expect("open the durable store beside the journal");
    let bytes = std::fs::read(archive).expect("read the archive");
    let row = DestinationCustodyRow {
        action_id: id.to_owned(),
        destination_path: archive.display().to_string(),
        custody_owner: "clio".to_owned(),
        required_action: "delivery".to_owned(),
        state: "delivered".to_owned(),
        exception_reason: None,
        copy_digest: Some(copy_digest_of(&bytes)),
        receiver: Some(Actor::System.as_str().to_owned()),
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
    };
    store
        .save_pending(&row)
        .expect("save the scenario's custody row");
}
