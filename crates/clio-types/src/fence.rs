// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for fencing stored text in a composed context
//! pack: every persona and memory entry becomes one tagged line, and its text
//! is escaped so it cannot close its fence, start a line of its own, or
//! reorder the displayed pack with invisible characters.
//!
//! ## Owns
//! - `fence`: the one tagged line a pack entry becomes
//! - `escape`: the escaping of text and attribute values inside a fence
//! - `persona_line` and `memory_line`: the fenced line of each entry kind
//!
//! ## Does not own
//! - Which text an entry contributes, and budget accounting (`clio-retrieve`)
//!
//! ## Boundary
//!
//! Changes to how stored text is delimited or escaped in a pack should normally
//! require changes here. Changes to form selection or budgets should not.
//!
//! Keep this module focused on fencing pack entries.

use crate::RetrieveHit;
use std::fmt::Write as _;

/// The fenced line a persona entry becomes.
#[must_use]
pub fn persona_line(key: &str, text: &str) -> String {
    fence("persona", &[("key", key)], text)
}

/// The fenced line a memory hit becomes; it names the item and its epistemic
/// kind, and a belief's source type.
#[must_use]
pub fn memory_line(hit: &RetrieveHit, text: &str) -> String {
    let kind = ("kind", hit.epistemic_kind.as_str());
    match hit.source_type {
        Some(source) => fence(
            "memory",
            &[("id", &hit.item_id), kind, ("source", source.as_str())],
            text,
        ),
        None => fence("memory", &[("id", &hit.item_id), kind], text),
    }
}

/// Escapes stored text for a fence.
///
/// `&`, `<` and `>` become entity references, and every control,
/// bidirectional-formatting, zero-width, line-separator and tag character
/// becomes a numeric character reference. The result is one line that cannot
/// close its fence and shows every character it carries.
#[must_use]
pub fn escape(text: &str) -> String {
    escape_with(text, false)
}

/// Escapes text, and `"` as well when the text is an attribute value.
fn escape_with(text: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            c if hidden(c) => {
                let _ = write!(out, "&#x{:X};", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out
}

/// Whether a character is invisible or changes how text around it is shown.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{AD}'
                | '\u{61C}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{E0000}'..='\u{E007F}'
        )
}

/// One fenced entry: `<tag name="value" ...>text</tag>`, with every value and
/// the text escaped.
#[must_use]
pub fn fence(tag: &str, attrs: &[(&str, &str)], text: &str) -> String {
    let mut out = format!("<{tag}");
    for (name, value) in attrs {
        let _ = write!(out, " {name}=\"{}\"", escape_with(value, true));
    }
    let _ = write!(out, ">{}</{tag}>", escape(text));
    out
}

#[cfg(test)]
#[path = "fence_tests.rs"]
mod fence_tests;
