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
//! - `show_hidden_in`: the hidden characters of a read result shown as
//!   references, outside any fence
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

/// Shows the hidden characters of every string in a read result, object keys
/// included, as numeric character references.
///
/// Unlike [`escape`], `&`, `<` and `>` stay: a JSON string is already quoted
/// data, and entity-escaping it would change exact text for every client. A
/// line break and a tab stay too, because JSON carries them escaped and stored
/// text uses them. A result already shown is returned unchanged.
pub fn show_hidden_in(value: &mut serde_json::Value) {
    use serde_json::Value;
    match value {
        Value::String(text) => show_hidden(text),
        Value::Array(items) => items.iter_mut().for_each(show_hidden_in),
        Value::Object(map) => {
            let shown = std::mem::take(map).into_iter().map(|(mut key, mut child)| {
                show_hidden(&mut key);
                show_hidden_in(&mut child);
                (key, child)
            });
            *map = shown.collect();
        }
        _ => {}
    }
}

fn show_hidden(text: &mut String) {
    let shown = |c: char| hidden(c) && c != '\n' && c != '\t';
    if !text.chars().any(shown) {
        return;
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if shown(c) {
            let _ = write!(out, "&#x{:X};", u32::from(c));
        } else {
            out.push(c);
        }
    }
    *text = out;
}

/// Whether a character is invisible or changes how text around it is shown.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{AD}'
                | '\u{34F}'
                | '\u{115F}'..='\u{1160}'
                | '\u{17B4}'..='\u{17B5}'
                | '\u{61C}'
                | '\u{180B}'..='\u{180F}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{3164}'
                | '\u{FE00}'..='\u{FE0F}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{FFF0}'..='\u{FFFB}'
                | '\u{13430}'..='\u{1345F}'
                | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0000}'..='\u{E0FFF}'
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
