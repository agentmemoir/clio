// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for starting one harness vendor command from the
//! first `PATH` candidate that opens, and collecting its exit code and output.
//!
//! ## Owns
//! - Running a vendor argument list against the held candidate, with an optional
//!   piped confirmation, and the retry on a busy executable
//!
//! ## Does not own
//! - Choosing the argument list, judging the exit code, or the config read-back;
//!   see `agent_harness_delegate`
//! - Holding the candidate file; see `agent_harness_delegate_path`
//!
//! ## Boundary
//!
//! Changes to how a vendor process is started, fed, or waited on should require
//! changes here. Changes to which vendor runs, and what its result means, should
//! not.

use crate::agent_harness_delegate_path::Held;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

/// Run the vendor command with its registry arguments and collect its output.
/// The first `PATH` candidate that opens is held once before the first attempt,
/// and every attempt starts that held file, so the exec targets the file whose
/// type and exec bit were checked. A non-executable earlier candidate falls
/// through to a later one. `PATH` order still trusts a writable directory, and
/// only the opened object is guaranteed to be the object started. A `stdin`
/// confirmation, when present, is written and its handle dropped so the vendor
/// sees end of input; writing is best effort and the read-back still decides.
/// Both output streams are drained while it runs, so a chatty vendor cannot
/// block on a full pipe. On overlay filesystems, such as inside containers, a
/// harness binary installed moments ago can briefly report "text file busy", so
/// that one refusal is retried: up to ten spawn attempts with a short sleep
/// between attempts, adding at most 180 ms in the busy case and nothing in the
/// normal case.
pub(super) fn run_vendor(
    candidates: &[PathBuf],
    args: &[OsString],
    stdin: Option<&[u8]>,
) -> std::io::Result<(i32, String)> {
    const BUSY_SPAWN_ATTEMPTS: u32 = 10;
    const BUSY_RETRY_BACKOFF: Duration = Duration::from_millis(20);
    let held = candidates
        .iter()
        .find_map(|candidate| Held::open(candidate).ok())
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
    for attempt in 1..=BUSY_SPAWN_ATTEMPTS {
        let spawned = match stdin {
            None => held.command().args(args).output(),
            Some(bytes) => held
                .command()
                .args(args)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .and_then(|mut child| {
                    use std::io::Write;
                    if let Some(mut handle) = child.stdin.take() {
                        let _ = handle.write_all(bytes);
                    }
                    child.wait_with_output()
                }),
        };
        match spawned {
            Ok(out) => {
                let text = format!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                return Ok((out.status.code().unwrap_or(1), text));
            }
            Err(err)
                if err.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && attempt < BUSY_SPAWN_ATTEMPTS =>
            {
                std::thread::sleep(BUSY_RETRY_BACKOFF);
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!("the loop returns or errors on its last attempt");
}

#[cfg(test)]
#[path = "agent_harness_delegate_spawn_tests.rs"]
mod tests;
