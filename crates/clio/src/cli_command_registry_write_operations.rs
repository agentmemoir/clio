// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for the static records of the operation-write
//! commands: `validate`, `batch`, `export`, `import`, and `erase`.
//!
//! ## Owns
//! - The five `CommandSpec` records and the `WRITE_OPERATIONS` tranche that
//!   lists them in whole-catalog order
//! - The description, value kind, and default of each documented flag
//! - The `ITEM_ID` positional record `validate` documents
//! - The usage examples of each of the five commands
//!
//! ## Does not own
//! - The record model or its rendering (see `cli_command_spec`)
//! - The registry and the shared global flags (see `cli_command_registry`)
//! - The command semantics (see `cli_write_shared`, `cli_write_batch`, and
//!   `cli_write_portability`)
//!
//! ## Boundary
//!
//! Changes to one of these five commands' flags or summary text should
//! normally require changes here. Changes to the write engine should not.
//!
//! Keep this module focused on the five operation-write records.
//
// Each record carries the bytes its authored rows held: the summary is the
// catalog row, the usage line is the registered usage text, and the tool is the
// binding row, so both rendered surfaces keep their exact output.

use crate::cli_command_registry::{GLOBAL_ACTOR, GLOBAL_BANK, GLOBAL_OUTPUT, TASK_ID};
use crate::cli_command_spec::{CommandSpec, Example, Flag, Positional, Section};

/// These records print `--bank`/`--actor`, so only these ride along.
const IMPLICIT_GLOBALS_OUTSIDE_BANK_ACTOR: &[&str] = &["db", "backend", "no-input", "yes"];

/// The `import` line prints `--bank` but not `--actor`, so `--actor` rides along.
const IMPLICIT_GLOBALS_OUTSIDE_BANK: &[&str] = &["db", "backend", "actor", "no-input", "yes"];

/// The required `ITEM_ID` positional of `validate`.
const ITEM_ID: Positional = Positional {
    label: "ITEM_ID",
    required: true,
    description: "The id of the item under review; `validate` sends it to the `validate` tool as `item_id`.",
};

/// `validate` cannot run without its action choice.
const ACTION_REQUIRED: Flag = Flag {
    required: true,
    ..Flag::choice(
        "action",
        "attest|update|invalidate|delete",
        "Selects the review action that `cli_write_shared::validate_call` validates against `attest`, `update`, `invalidate`, or `delete` before calling the `validate` tool.",
        &["attest", "update", "invalidate", "delete"],
    )
};

/// `batch` cannot run without its operations file.
const FILE_REQUIRED: Flag = Flag {
    required: true,
    ..Flag::text(
        "file",
        "ops.json",
        "Names the operations JSON file that `cli_write_batch::batch_call` decodes and hands to the `batch` tool; `-` reads the document from stdin.",
    )
};

/// `export` cannot run without its output file.
const OUT_REQUIRED: Flag = Flag {
    required: true,
    ..Flag::text(
        "out",
        "FILE",
        "Names the bundle file that `cli_write_portability::export_call` passes to the `export` tool as `destination`; the destination must lie inside the deployment export root, a relative path is joined to that root, and a path outside it is refused: the root is `CLIO_EXPORT_ROOT` when it is set, else `<data directory>/exports`, else `<working directory>/clio-exports`.",
    )
};

/// `export --subject S`: scope the bundle to one data subject.
const SUBJECT_OPTIONAL: Flag = Flag::text(
    "subject",
    "S",
    "Narrows the bundle to one data subject; `cli_write_portability::export_call` passes it to the `export` tool as `subject_id`, which selects the subject-scoped bundle path.",
);

/// `import` cannot run without its source bundle.
const SOURCE_REQUIRED: Flag = Flag {
    required: true,
    ..Flag::text(
        "source",
        "FILE",
        "Names the bundle file that `cli_write_portability::import_call` passes to the `import` tool as `source`.",
    )
};

/// `erase` cannot run without its subject.
const SUBJECT_REQUIRED: Flag = Flag {
    required: true,
    ..Flag::text(
        "subject",
        "S",
        "Names the data subject whose key is destroyed; `cli_write_portability::erase_call` passes it to the `erase_request` tool as `subject_id`.",
    )
};

/// `erase` cannot run without its basis.
const BASIS_REQUIRED: Flag = Flag {
    required: true,
    ..Flag::text(
        "basis",
        "B",
        "Records the legal basis for erasure; `cli_write_portability::erase_call` passes it to the `erase_request` tool as `legal_basis`.",
    )
};

/// `erase` cannot run without its request identifier.
const REQUEST_REQUIRED: Flag = Flag {
    required: true,
    ..Flag::text(
        "request",
        "R",
        "Identifies the erasure request; `cli_write_portability::erase_call` passes it to the `erase_request` tool as `request_id`.",
    )
};

/// `erase` prints its actor choice, not the global spelling.
const ERASE_ACTOR: Flag = Flag::choice(
    "actor",
    "harness|system",
    "Selects the erasure actor that the `erase_request` tool accepts as `harness` or `system`; `cli_write_portability::erase_call` passes it through `cli_read_args::base_args`.",
    &["harness", "system"],
);

/// `--allow-unknown-subject`, as every command that confirms an erasure takes it.
pub(crate) const ALLOW_UNKNOWN_SUBJECT: Flag = Flag::toggle(
    "allow-unknown-subject",
    "Also removes the persona and attribute rows of the bank when the subject id owns nothing in it; without it those rows stay and the answer says so.",
);

/// The `batch` alternate: the stdin spelling of `--file`.
const BATCH_STDIN_ALTERNATE: &str = "clio batch --file - (reads operations JSON from stdin)";

/// The `erase` printed line: the accepted `--dry-run` never prints, so the
/// line is pinned.
const ERASE_USAGE: &str = "clio erase --subject S --basis B --request R [--reason-code C] [--allow-unknown-subject] --confirm [--actor harness|system] [--bank BANK] [--output json|text]";

/// The `erase` note: what compliance erasure is and is not.
const ERASE_NOTE: &str = "compliance erasure is IRREVERSIBLE (DEK destruction) and is distinct from `discard` and hygiene cleanup; it also removes every persona and attribute row of the bank, whoever they describe";

/// `clio validate`: attest, update, invalidate, or delete one item.
pub(crate) const VALIDATE: CommandSpec = CommandSpec {
    name: "validate",
    aliases: &[],
    summary: "attest, update, invalidate, or delete one item",
    notes: &[],
    positionals: &[ITEM_ID],
    documented: &[
        ACTION_REQUIRED,
        Flag::text(
            "note",
            "N",
            "Carries the reviewer note that `cli_write_shared::validate_call` passes to the `validate` tool as `note`.",
        ),
        Flag::text(
            "new-content",
            "C",
            "Carries the replacement text that `cli_write_shared::validate_call` passes to the `validate` tool as `new_content`.",
        ),
        Flag::text(
            "bank",
            "BANK",
            "Scopes the review to one bank; `cli_read_args::base_args` passes it to the `validate` tool.",
        ),
        Flag::text(
            "actor",
            "ACTOR",
            "Names the acting identity; `cli_read_args::base_args` passes it to the `validate` tool.",
        ),
        GLOBAL_OUTPUT,
    ],
    accepted_extra: IMPLICIT_GLOBALS_OUTSIDE_BANK_ACTOR,
    flag_aliases: &[],
    usage_override: None,
    usage_alternates: &[],
    examples: &[
        Example::new(
            "clio validate itm-sample-1 --action attest --note \"reviewed\" --db ./memory.db",
            None,
        ),
        Example::new(
            "clio validate itm-sample-1 --action update --new-content \"Toronto\" --note \"user fix\"",
            Some("update carries the replacement"),
        ),
        Example::new(
            "clio validate itm-sample-1 --action attest -o json --db ./memory.db",
            None,
        ),
    ],
    tool: Some("validate"),
    section: Section::Write,
};

/// `clio batch`: apply a list of operations in one transaction; `--file -`
/// reads the operations JSON from stdin.
pub(crate) const BATCH: CommandSpec = CommandSpec {
    name: "batch",
    aliases: &[],
    summary: "apply a list of operations in one transaction",
    notes: &[],
    positionals: &[],
    documented: &[
        FILE_REQUIRED,
        Flag::toggle(
            "dry-run",
            "Reports the batch plan without writing; `cli_write_batch::batch_call` sets the `batch` tool's `dry_run` argument.",
        ),
        Flag::text(
            "bank",
            "BANK",
            "Scopes the batch to one bank; `cli_read_args::base_args` passes it to the `batch` tool, not to individual operations.",
        ),
        Flag::text(
            "actor",
            "ACTOR",
            "Names the acting identity; `cli_read_args::base_args` passes it to the `batch` tool.",
        ),
        TASK_ID,
        GLOBAL_OUTPUT,
    ],
    accepted_extra: IMPLICIT_GLOBALS_OUTSIDE_BANK_ACTOR,
    flag_aliases: &[],
    usage_override: None,
    usage_alternates: &[BATCH_STDIN_ALTERNATE],
    examples: &[
        Example::new("clio batch --file ops.json --db ./memory.db", None),
        Example::new(
            "clio batch --file ops.json --dry-run -o json",
            Some("preview"),
        ),
    ],
    tool: Some("batch"),
    section: Section::Write,
};

/// `clio export`: write a manifest-backed JSON bundle of stored memories.
pub(crate) const EXPORT: CommandSpec = CommandSpec {
    name: "export",
    aliases: &[],
    summary: "(manifest-backed JSON bundle; requires --actor harness|system)",
    notes: &[],
    positionals: &[],
    documented: &[
        OUT_REQUIRED,
        Flag {
            default: Some("ciphertext_backup"),
            ..Flag::choice(
                "content-mode",
                "dsar_plaintext|ciphertext_backup",
                "Selects the bundle content mode that `cli_write_portability::export_call` validates against `dsar_plaintext` or `ciphertext_backup`, and the tool defaults it to `ciphertext_backup` when omitted.",
                &["dsar_plaintext", "ciphertext_backup"],
            )
        },
        Flag::choice(
            "readable-export-opt-in",
            "true|false",
            "Explicit opt-in for a readable `dsar_plaintext` export; `cli_write_portability::include_flag` validates `true` or `false` and the tool refuses a readable export without it.",
            &["true", "false"],
        ),
        Flag::text(
            "recipient",
            "B64_X25519_PUBLIC_KEY",
            "Base64-encoded 32-byte X25519 public key of the recipient; the readable bundle is sealed to it and only the matching secret key opens it. The tool refuses a readable export when it is absent or empty.",
        ),
        Flag::choice(
            "category",
            "C",
            "Narrows the items collection to one semantic category, which `cli_write_portability::export_call` validates against `clio_types::SemanticCategory::WIRE` (`task_spec`, `schema`, `tool_config`, `output_constraint`, `persona`); triples and association edges follow it, so one whose endpoint is filtered out is dropped; the filters do not reach persona_stable, persona_preferences, tasks, failures, beliefs, and tombstones, which stay whole, and the bundle manifest records it; `--subject` scopes the whole bundle.",
            clio_types::SemanticCategory::WIRE,
        ),
        Flag::text(
            "time-start",
            "TS",
            "Narrows the items collection to items created at or after this timestamp, which `cli_write_portability::export_call` passes as `time_start`; triples and association edges follow it, so one whose endpoint is filtered out is dropped; the filters do not reach persona_stable, persona_preferences, tasks, failures, beliefs, and tombstones, which stay whole, and the bundle manifest records it; `--subject` scopes the whole bundle.",
        ),
        Flag::text(
            "time-end",
            "TS",
            "Narrows the items collection to items created at or before this timestamp, which `cli_write_portability::export_call` passes as `time_end`; triples and association edges follow it, so one whose endpoint is filtered out is dropped; the filters do not reach persona_stable, persona_preferences, tasks, failures, beliefs, and tombstones, which stay whole, and the bundle manifest records it; `--subject` scopes the whole bundle.",
        ),
        Flag {
            default: Some("true"),
            ..Flag::choice(
                "include-archived",
                "true|false",
                "Chooses whether archived items join the bundle; `cli_write_portability::include_flag` validates `true` or `false` and maps it to the tool's boolean, which defaults to true.",
                &["true", "false"],
            )
        },
        Flag {
            default: Some("true"),
            ..Flag::choice(
                "include-discarded",
                "true|false",
                "Chooses whether discarded items join the bundle; `cli_write_portability::include_flag` validates `true` or `false` and maps it to the tool's boolean, which defaults to true.",
                &["true", "false"],
            )
        },
        SUBJECT_OPTIONAL,
        GLOBAL_BANK,
        GLOBAL_ACTOR,
        GLOBAL_OUTPUT,
    ],
    accepted_extra: IMPLICIT_GLOBALS_OUTSIDE_BANK_ACTOR,
    flag_aliases: &[],
    usage_override: None,
    usage_alternates: &[],
    examples: &[
        Example::new(
            "clio export --out bundle.json --actor harness --db ./memory.db",
            None,
        ),
        Example::new(
            "clio export --out bundle.json --content-mode ciphertext_backup --actor system",
            Some("backup bundle"),
        ),
        Example::new(
            "clio export --out bundle.json --category persona --actor harness -o json",
            None,
        ),
    ],
    tool: Some("export"),
    section: Section::Write,
};

/// `clio import`: load a bundle produced by `clio export`.
pub(crate) const IMPORT: CommandSpec = CommandSpec {
    name: "import",
    aliases: &[],
    summary: "load a bundle produced by `clio export`",
    notes: &[],
    positionals: &[],
    documented: &[
        SOURCE_REQUIRED,
        Flag::toggle(
            "dry-run",
            "Previews the restore without writing; `cli_write_portability::import_call` sets the `import` tool's `dry_run` argument.",
        ),
        Flag::toggle(
            "force",
            "Allows overwriting existing items; `cli_write_portability::import_call` sets the `import` tool's `force` argument, which the tool requires with `--reason`.",
        ),
        Flag::text(
            "reason",
            "R",
            "Records why the restore overwrites; `cli_write_portability::import_call` passes it to the `import` tool as `reason`.",
        ),
        GLOBAL_BANK,
        GLOBAL_OUTPUT,
    ],
    accepted_extra: IMPLICIT_GLOBALS_OUTSIDE_BANK,
    flag_aliases: &[],
    usage_override: None,
    usage_alternates: &[],
    examples: &[
        Example::new("clio import --source bundle.json --db ./memory.db", None),
        Example::new(
            "clio import --source bundle.json --dry-run -o json",
            Some("preview"),
        ),
        Example::new(
            "clio import --source bundle.json --force --reason \"restore\"",
            Some("overwrite with a reason"),
        ),
    ],
    tool: Some("import"),
    section: Section::Write,
};

/// `clio erase`: irreversible compliance erasure behind the confirm gate;
/// the accepted `--dry-run` never prints, so the line is pinned.
pub(crate) const ERASE: CommandSpec = CommandSpec {
    name: "erase",
    aliases: &[],
    summary: "IRREVERSIBLE compliance erasure (DEK destruction); distinct from `discard` and hygiene cleanup",
    notes: &[ERASE_NOTE],
    positionals: &[],
    documented: &[
        SUBJECT_REQUIRED,
        BASIS_REQUIRED,
        REQUEST_REQUIRED,
        Flag {
            default: Some("COMPLIANCE_CRYPTO_SHRED"),
            ..Flag::text(
                "reason-code",
                "C",
                "Records the reason code for erasure; `cli_write_portability::erase_call` passes it to the `erase_request` tool as `reason_code`, and `clio_compliance` defaults it to `DEFAULT_REASON_CODE`.",
            )
        },
        Flag::toggle(
            "confirm",
            "Passes the confirmation gate that `cli_confirm::require_confirm` enforces before `cli_write_portability::erase_call` runs the erasure.",
        ),
        ALLOW_UNKNOWN_SUBJECT,
        Flag::toggle(
            "dry-run",
            "Previews the irreversible erasure with zero writes; `cli_write_portability::erase_call` returns a `WriteCall::Preview`.",
        ),
        ERASE_ACTOR,
        GLOBAL_BANK,
        GLOBAL_OUTPUT,
    ],
    accepted_extra: IMPLICIT_GLOBALS_OUTSIDE_BANK_ACTOR,
    flag_aliases: &[],
    usage_override: Some(ERASE_USAGE),
    usage_alternates: &[],
    examples: &[
        Example::new(
            "clio erase --subject subj-1 --basis \"DSAR\" --request req-1 --confirm --actor system --db ./memory.db",
            None,
        ),
        Example::new(
            "clio erase --subject subj-1 --basis \"DSAR\" --request req-2 --dry-run",
            Some("preview, zero writes"),
        ),
        Example::new(
            "clio erase --subject subj-2 --basis \"GDPR\" --request req-3 --reason-code AUDITED_SHRED --confirm --actor harness --bank bank-2",
            Some("other basis, actor, and reason code"),
        ),
    ],
    tool: Some("erase_request"),
    section: Section::Write,
};

/// The five operation-write records, in whole-catalog order.
pub(crate) static WRITE_OPERATIONS: &[CommandSpec] = &[VALIDATE, BATCH, EXPORT, IMPORT, ERASE];

#[cfg(test)]
#[path = "cli_command_registry_write_operations_tests.rs"]
mod tests;
