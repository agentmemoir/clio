// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for one marked text block inside a plain text
//! file: adding it, replacing its body, and removing it, while every byte
//! outside the block stays as it was.
//!
//! ## Owns
//! - The begin and end marker lines for a block id, each alone on its line
//! - The byte rules of a block: one blank line before a block added to a file
//!   that has content, and the block's own line endings
//! - Refusing a file whose markers are broken, and a body that holds a marker
//! - The atomic write through the target file, keeping the mode of an
//!   existing file
//! - The size a file would have after a block is applied, computed in memory
//!
//! ## Does not own
//! - The text a block contains: the caller passes the body in
//! - Which file a harness writes, or when it writes it
//!
//! ## Boundary
//!
//! Changes to the marker format or to the byte rules of a block should
//! normally require changes here. Changes to which file a harness updates
//! should not require changes here.
//!
//! Keep this module focused on managed text blocks in plain text files.

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Mode of a file this module creates. An existing file keeps its own mode.
const NEW_FILE_MODE: u32 = 0o600;
/// Longest symbolic link chain followed before a write is refused.
const MAX_LINK_HOPS: usize = 40;

/// What a call did to the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The file did not exist and was created with the block.
    Created,
    /// The block was added to an existing file, or its body changed.
    Updated,
    /// The block already held the requested body, so the file was not written.
    Unchanged,
    /// The block and the blank line before it were removed.
    Removed,
    /// The file is missing or holds no block. Nothing was written.
    NotPresent,
}

/// Why a call was refused or failed. A refused call never writes the file.
#[derive(Debug)]
pub(crate) enum ManagedBlockError {
    /// The id is empty or holds a character other than a letter, a digit, `-`, `_`, or `.`.
    InvalidBlockId { id: String },
    /// A line of the body is a clio marker line.
    BodyHasMarker,
    /// The file has a begin marker for the id but no end marker.
    BeginWithoutEnd { path: PathBuf },
    /// The file has an end marker for the id but no begin marker.
    EndWithoutBegin { path: PathBuf },
    /// The file has more than one begin marker for the id.
    DuplicateBegin { path: PathBuf },
    /// The file has more than one end marker for the id.
    DuplicateEnd { path: PathBuf },
    /// The end marker comes before the begin marker.
    EndBeforeBegin { path: PathBuf },
    /// The file could not be read or written.
    Io { path: PathBuf, source: io::Error },
}

impl fmt::Display for ManagedBlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBlockId { id } => write!(
                f,
                "block id {id:?} must be non-empty and use only letters, digits, '-', '_' or '.'"
            ),
            Self::BodyHasMarker => write!(f, "block body contains a clio marker line"),
            Self::BeginWithoutEnd { path } => {
                write!(
                    f,
                    "{} has a begin marker without an end marker",
                    path.display()
                )
            }
            Self::EndWithoutBegin { path } => {
                write!(
                    f,
                    "{} has an end marker without a begin marker",
                    path.display()
                )
            }
            Self::DuplicateBegin { path } => {
                write!(
                    f,
                    "{} has more than one begin marker for the block",
                    path.display()
                )
            }
            Self::DuplicateEnd { path } => {
                write!(
                    f,
                    "{} has more than one end marker for the block",
                    path.display()
                )
            }
            Self::EndBeforeBegin { path } => {
                write!(
                    f,
                    "{} has an end marker before its begin marker",
                    path.display()
                )
            }
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for ManagedBlockError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Add or replace the block `block_id` in the file at `path` with `body`.
///
/// A new block goes at the end of the file after one blank line. A block that
/// already holds `body` leaves the file unwritten.
pub(crate) fn apply(path: &Path, block_id: &str, body: &str) -> Result<Outcome, ManagedBlockError> {
    let plan = plan_apply(path, block_id, body)?;
    if plan.outcome != Outcome::Unchanged {
        write_file(&plan.target, path, plan.text.as_bytes())?;
    }
    Ok(plan.outcome)
}

/// The size in bytes the file at `path` would have after `apply` with the
/// same arguments. The size is computed in memory; nothing is written.
pub(crate) fn applied_len(
    path: &Path,
    block_id: &str,
    body: &str,
) -> Result<u64, ManagedBlockError> {
    let plan = plan_apply(path, block_id, body)?;
    Ok(u64::try_from(plan.text.len()).unwrap_or(u64::MAX))
}

/// What `apply` would do: the file it writes, the outcome, and the file's
/// whole text afterwards.
struct Plan {
    target: PathBuf,
    outcome: Outcome,
    text: String,
}

fn plan_apply(path: &Path, block_id: &str, body: &str) -> Result<Plan, ManagedBlockError> {
    let markers = Markers::new(block_id)?;
    if body.lines().any(is_marker_line) {
        return Err(ManagedBlockError::BodyHasMarker);
    }
    let target = resolve_target(path)?;
    let Some(content) = read_existing(&target, path)? else {
        let text = block_text(&markers, body, "\n", true);
        return Ok(Plan {
            target,
            outcome: Outcome::Created,
            text,
        });
    };
    let eol = line_ending(&content);
    let lines = split_lines(&content);
    if let Some(span) = find_block(path, &lines, &markers)? {
        let terminated = lines[span.end].ends_with('\n');
        let desired = block_text(&markers, body, eol, terminated);
        if lines[span.begin..=span.end].concat() == desired {
            return Ok(Plan {
                target,
                outcome: Outcome::Unchanged,
                text: content,
            });
        }
        let text = format!(
            "{}{desired}{}",
            lines[..span.begin].concat(),
            lines[span.end + 1..].concat()
        );
        return Ok(Plan {
            target,
            outcome: Outcome::Updated,
            text,
        });
    }
    let (separator, terminated) = if content.is_empty() {
        (String::new(), true)
    } else if content.ends_with('\n') {
        (eol.to_owned(), true)
    } else {
        // The file's last line has no line ending. The block then ends
        // without one too, so `remove` can restore the file exactly.
        (format!("{eol}{eol}"), false)
    };
    let text = format!(
        "{content}{separator}{}",
        block_text(&markers, body, eol, terminated)
    );
    Ok(Plan {
        target,
        outcome: Outcome::Updated,
        text,
    })
}

/// Remove the block `block_id` and the blank line before it from the file at `path`.
///
/// A missing file or a file without the block is left unwritten.
pub(crate) fn remove(path: &Path, block_id: &str) -> Result<Outcome, ManagedBlockError> {
    let markers = Markers::new(block_id)?;
    let target = resolve_target(path)?;
    let Some(content) = read_existing(&target, path)? else {
        return Ok(Outcome::NotPresent);
    };
    let lines = split_lines(&content);
    let Some(span) = find_block(path, &lines, &markers)? else {
        return Ok(Outcome::NotPresent);
    };
    let terminated = lines[span.end].ends_with('\n');
    let mut before = &lines[..span.begin];
    let blank_removed = before.last().is_some_and(|line| is_blank_line(line));
    if blank_removed {
        before = &before[..before.len() - 1];
    }
    let next = format!("{}{}", before.concat(), lines[span.end + 1..].concat());
    let next = if blank_removed && !terminated {
        bare(&next).to_owned()
    } else {
        next
    };
    write_file(&target, path, next.as_bytes())?;
    Ok(Outcome::Removed)
}

/// The begin and end marker lines for one block id.
struct Markers {
    begin: String,
    end: String,
}

impl Markers {
    fn new(block_id: &str) -> Result<Self, ManagedBlockError> {
        let valid = !block_id.is_empty()
            && block_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !valid {
            return Err(ManagedBlockError::InvalidBlockId {
                id: block_id.to_owned(),
            });
        }
        Ok(Self {
            begin: format!("<!-- clio:begin {block_id} -->"),
            end: format!("<!-- clio:end {block_id} -->"),
        })
    }
}

/// Line indexes of a block's begin and end markers, both inclusive.
struct Span {
    begin: usize,
    end: usize,
}

/// The block's text: begin line, body lines, end line. `terminated` decides
/// whether the end line has its own line ending.
fn block_text(markers: &Markers, body: &str, eol: &str, terminated: bool) -> String {
    let mut text = format!("{}{eol}", markers.begin);
    for line in body.lines() {
        text.push_str(line);
        text.push_str(eol);
    }
    text.push_str(&markers.end);
    if terminated {
        text.push_str(eol);
    }
    text
}

fn is_marker_line(line: &str) -> bool {
    let line = bare(line);
    line.starts_with("<!-- clio:begin ") || line.starts_with("<!-- clio:end ")
}

fn is_blank_line(line: &str) -> bool {
    matches!(line, "\n" | "\r\n")
}

/// `\r\n` when the file uses it anywhere, else `\n`.
fn line_ending(content: &str) -> &'static str {
    if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn split_lines(content: &str) -> Vec<&str> {
    content.split_inclusive('\n').collect()
}

/// A line without its line ending.
fn bare(line: &str) -> &str {
    let rest = line.strip_suffix('\n').unwrap_or(line);
    rest.strip_suffix('\r').unwrap_or(rest)
}

/// Find the block. Refuses a file whose markers are not one begin before one end.
fn find_block(
    path: &Path,
    lines: &[&str],
    markers: &Markers,
) -> Result<Option<Span>, ManagedBlockError> {
    let begins = positions(lines, &markers.begin);
    let ends = positions(lines, &markers.end);
    let path = path.to_path_buf();
    if begins.len() > 1 {
        return Err(ManagedBlockError::DuplicateBegin { path });
    }
    if ends.len() > 1 {
        return Err(ManagedBlockError::DuplicateEnd { path });
    }
    match (begins.first(), ends.first()) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err(ManagedBlockError::EndWithoutBegin { path }),
        (Some(_), None) => Err(ManagedBlockError::BeginWithoutEnd { path }),
        (Some(&begin), Some(&end)) if end < begin => {
            Err(ManagedBlockError::EndBeforeBegin { path })
        }
        (Some(&begin), Some(&end)) => Ok(Some(Span { begin, end })),
    }
}

fn positions(lines: &[&str], marker: &str) -> Vec<usize> {
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| bare(line) == marker)
        .map(|(index, _)| index)
        .collect()
}

/// Follow symbolic links so the write goes to the file they name.
fn resolve_target(path: &Path) -> Result<PathBuf, ManagedBlockError> {
    let mut current = path.to_path_buf();
    for _ in 0..MAX_LINK_HOPS {
        let is_link = match fs::symlink_metadata(&current) {
            Ok(meta) => meta.file_type().is_symlink(),
            Err(source) if source.kind() == io::ErrorKind::NotFound => false,
            Err(source) => return Err(io_error(path, source)),
        };
        if !is_link {
            return Ok(current);
        }
        let link = fs::read_link(&current).map_err(|source| io_error(path, source))?;
        current = match current.parent() {
            Some(dir) if link.is_relative() => dir.join(link),
            _ => link,
        };
    }
    Err(io_error(path, io::Error::other("too many symbolic links")))
}

/// The file's text, or `None` when it does not exist.
fn read_existing(target: &Path, path: &Path) -> Result<Option<String>, ManagedBlockError> {
    match fs::read_to_string(target) {
        Ok(content) => Ok(Some(content)),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(io_error(path, source)),
    }
}

fn write_file(target: &Path, path: &Path, bytes: &[u8]) -> Result<(), ManagedBlockError> {
    write_atomic(target, bytes).map_err(|source| io_error(path, source))
}

/// Write `bytes` to a temp sibling of `target`, then rename it over `target`.
fn write_atomic(target: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = target
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mode = match fs::metadata(target) {
        Ok(meta) => meta.permissions().mode() & 0o7777,
        Err(source) if source.kind() == io::ErrorKind::NotFound => NEW_FILE_MODE,
        Err(source) => return Err(source),
    };
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let temp = dir.join(format!(
        ".{name}.clio-{}-{}.tmp",
        std::process::id(),
        next_seq()
    ));
    // Opened outside the cleanup below: an entry already at the temp name was not
    // created by this call, so it is left in place.
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(NEW_FILE_MODE)
        .open(&temp)?;
    let result = file
        .set_permissions(fs::Permissions::from_mode(mode))
        .and_then(|()| file.write_all(bytes))
        .and_then(|()| fs::rename(&temp, target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn next_seq() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

fn io_error(path: &Path, source: io::Error) -> ManagedBlockError {
    ManagedBlockError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
#[path = "managed_block_len_tests.rs"]
mod len_tests;
#[cfg(test)]
#[path = "managed_block_temp_tests.rs"]
mod temp_tests;
#[cfg(test)]
#[path = "managed_block_tests.rs"]
mod tests;
