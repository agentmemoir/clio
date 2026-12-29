// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0
//
//! # Responsibility
//!
//! This module is responsible for per-tool JSON Schema definitions for the
//! durable subject-request tools (`subject_request_*`), published in the same
//! `tool_schema` pack as the other tool families.
//!
//! ## Owns
//! - One `inputSchema` per subject-request and peer-request tool
//!
//! ## Does not own
//! - Core, portability, or other family definitions (see `schema_defs` and the
//!   sibling `schema_*_defs` modules)
//! - Tool dispatch or request semantics (`subject_request_tools`,
//!   `clio-compliance`)
//!
//! ## Boundary
//!
//! Changes to a request tool's parameter contract should normally require
//! changes here. Changes to request semantics should not require changes here.
//!
//! Keep this module focused on subject-request schema definitions.

use crate::schema_defs::{ALLOW_UNKNOWN_SUBJECT, ToolDef, b, bank_actor, en, num, s};

/// All subject-request tool definitions.
#[must_use]
pub fn request_defs() -> Vec<ToolDef> {
    vec![
        start_def(),
        status_def(),
        retry_def(),
        copy_def(),
        exception_def(),
        events_def(),
        path_complete_def(),
        close_def(),
        peer_status_def(),
        peer_retry_def(),
        peer_disposition_def(),
        request_list_def(),
        erasure_list_def(),
        subject_list_def(),
        subject_banks_def(),
    ]
}

/// `subject_request_start`: open or replay one request.
fn start_def() -> ToolDef {
    ToolDef {
        name: "subject_request_start",
        description: "Clio opens one durable subject request, or replays the stored one of the \
                      same id and scope, and reports its separated status. The request id \
                      binds immutably to the kind and scope.",
        required: &["request_id", "kind"],
        props: props(vec![
            ("request_id", s("Durable request id; the idempotency key.")),
            ("kind", en("Request kind.", &["copy", "erasure"])),
            (
                "subject_id",
                s("One data subject; omit for a whole-bank scope."),
            ),
            (
                "verification",
                en(
                    "Operator identity-verification decision; omit when none is recorded.",
                    &["verified", "unverified"],
                ),
            ),
            (
                "deadline",
                s("Operator-supplied deadline, recorded as given; omit when none."),
            ),
        ]),
    }
}

/// `subject_request_status`: report one stored request.
fn status_def() -> ToolDef {
    ToolDef {
        name: "subject_request_status",
        description: "Clio reports one stored request's state, technical completion, pending \
                      operator actions, and outcome as separate fields.",
        required: &["request_id"],
        props: props(vec![("request_id", s("Durable request id."))]),
    }
}

/// `subject_request_retry`: retry a confirmed erasure.
fn retry_def() -> ToolDef {
    ToolDef {
        name: "subject_request_retry",
        description: "Clio retries a confirmed erasure through its durable request id, then reports \
                      the request. It also removes all persona and attribute rows of the bank. \
                      It requires a harness or system actor and confirm=true.",
        required: &["request_id", "subject_id", "legal_basis"],
        props: props(vec![
            ("request_id", s("Durable request id.")),
            ("subject_id", s("Data subject whose DEK is destroyed.")),
            ("legal_basis", s("Legal basis for the request.")),
            (
                "reason_code",
                s("Optional machine reason code (default COMPLIANCE_CRYPTO_SHRED)."),
            ),
            (
                "confirm",
                b("Perform the retry; default false (unconfirmed calls never mutate)."),
            ),
            ("allow_unknown_subject", b(ALLOW_UNKNOWN_SUBJECT)),
        ]),
    }
}

/// `subject_request_copy`: record one copy-inventory disposition.
fn copy_def() -> ToolDef {
    ToolDef {
        name: "subject_request_copy",
        description: "Clio records one copy-inventory disposition for a request and reports it. \
                      Metadata only: no copy content, digest, key, or token.",
        required: &[
            "copy_id",
            "request_id",
            "custody",
            "owner",
            "required_action",
            "state",
        ],
        props: props(vec![
            ("copy_id", s("Stable copy id.")),
            ("request_id", s("Request the copy is attached to.")),
            (
                "custody",
                s("Custody class: clio | operator | caller | peer | review_output | unknown."),
            ),
            ("owner", s("Disposition owner: harness | system.")),
            (
                "required_action",
                s("Required action: erase | remove | delivery | notice."),
            ),
            ("state", s("Copy state, including the final outcome.")),
            (
                "exception_reason",
                s("Why the copy has no request result yet, when it is an open gap."),
            ),
            (
                "updated_at",
                s("Last update time (RFC 3339 UTC; defaults to now)."),
            ),
        ]),
    }
}

/// `subject_request_exception`: record a retention exception.
fn exception_def() -> ToolDef {
    ToolDef {
        name: "subject_request_exception",
        description: "Clio records a request-level retention exception and reports the request; an \
                      approved exception yields a partial final outcome.",
        required: &["request_id", "reason"],
        props: props(vec![
            ("request_id", s("Durable request id.")),
            ("reason", s("The retention exception reason.")),
        ]),
    }
}

/// `subject_request_events`: read one page of a request's events.
fn events_def() -> ToolDef {
    ToolDef {
        name: "subject_request_events",
        description: "Clio reads one content-free page of the local events bound to one request \
                      (sequence, action id, state) in ascending order.",
        required: &["request_id"],
        props: props(vec![
            ("request_id", s("Durable request id whose events are read.")),
            (
                "limit",
                num("Maximum rows to return (default 100, max 1000)."),
            ),
            ("cursor", s("Resume after this decimal sequence position.")),
        ]),
    }
}

/// Explicitly attest that a product-controlled path has a verified result.
fn path_complete_def() -> ToolDef {
    ToolDef {
        name: "subject_request_path_complete",
        description: "Clio records a verified Done result for one product-controlled path and reports the request. It requires a harness or system actor in the request bank. Terminal requests cannot change.",
        required: &["request_id", "product_path"],
        props: props(vec![
            ("request_id", s("Durable request id.")),
            (
                "product_path",
                s("Product-controlled path with a verified result."),
            ),
        ]),
    }
}

/// `subject_request_close`: accept closure for one request.
fn close_def() -> ToolDef {
    ToolDef {
        name: "subject_request_close",
        description: "Clio accepts closure for one request, finalizes its outcome, and reports the \
                      request. A request with an open required action is refused.",
        required: &["request_id", "product_path"],
        props: props(vec![
            ("request_id", s("Durable request id.")),
            (
                "product_path",
                s("The covered product path whose recorded slot closure reads."),
            ),
        ]),
    }
}

/// `subject_request_peer_status`: the derived peer slots of one request.
fn peer_status_def() -> ToolDef {
    ToolDef {
        name: "subject_request_peer_status",
        description: "Clio reports the derived peer state slots of one request from its durable \
                      per-peer rows.",
        required: &["request_id"],
        props: props(vec![("request_id", s("Durable request id."))]),
    }
}

/// `subject_request_peer_retry`: reconcile pending erasure actions.
fn peer_retry_def() -> ToolDef {
    ToolDef {
        name: "subject_request_peer_retry",
        description: "Clio reconciles the pending erasure actions a restart left on one request \
                      and reports the request; a settled peer action is proven by its durable \
                      evidence, never repeated.",
        required: &["request_id"],
        props: props(vec![
            ("request_id", s("Durable request id.")),
            (
                "legal_basis",
                s("Legal basis recorded on a resumed erasure (default OPERATOR_RETRY)."),
            ),
        ]),
    }
}

/// `subject_request_peer_disposition`: record one peer disposition.
fn peer_disposition_def() -> ToolDef {
    ToolDef {
        name: "subject_request_peer_disposition",
        description: "Clio records one peer disposition for a request and reports the request and \
                      its peer states.",
        required: &["request_id", "peer_id", "disposition"],
        props: props(vec![
            ("request_id", s("Durable request id.")),
            ("peer_id", s("The peer whose row is disposed.")),
            (
                "disposition",
                en(
                    "Peer disposition.",
                    &["removal_evidence", "retention_approved", "unknown"],
                ),
            ),
            (
                "proof_ref",
                s("The peer's durable proof for the recorded state."),
            ),
        ]),
    }
}

/// `subject_request_list`: every stored request of the bank.
fn request_list_def() -> ToolDef {
    ToolDef {
        name: "subject_request_list",
        description: "Clio lists the stored subject requests of the bank by request id. It \
                      requires a harness or system actor. A damaged row is left out.",
        required: &[],
        props: props(paging()),
    }
}

/// `erasure_list`: the past erasures of the bank.
fn erasure_list_def() -> ToolDef {
    ToolDef {
        name: "erasure_list",
        description: "Clio lists the past erasures of the bank, newest first, from the \
                      content-free erasure records: a subject hash, never a subject or item id. \
                      It requires a harness or system actor.",
        required: &[],
        props: props(paging()),
    }
}

/// `subject_list`: the data subjects that hold items in the bank.
fn subject_list_def() -> ToolDef {
    ToolDef {
        name: "subject_list",
        description: "Clio lists the data subjects that hold items in the bank, with the item \
                      count of each. It requires a harness or system actor.",
        required: &[],
        props: props(paging()),
    }
}

/// `subject_banks`: the granted banks that hold one data subject.
fn subject_banks_def() -> ToolDef {
    let mut base = vec![("subject_id", s("The data subject to look for."))];
    base.extend(paging());
    ToolDef {
        name: "subject_banks",
        description: "Clio lists the banks that hold one data subject, among the banks this \
                      credential covers. It requires a harness or system actor.",
        required: &["subject_id"],
        props: props(base),
    }
}

/// The page arguments every compliance list takes.
fn paging() -> Vec<(&'static str, serde_json::Value)> {
    vec![
        (
            "limit",
            num("Maximum rows to return (default 50, max 200)."),
        ),
        ("offset", num("Rows to skip (default 0).")),
    ]
}

/// Append the shared `bank`/`actor` selectors to a tool's own properties.
fn props(
    mut base: Vec<(&'static str, serde_json::Value)>,
) -> Vec<(&'static str, serde_json::Value)> {
    base.extend(bank_actor());
    base
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn completion_schema_requires_path_without_state_or_owner_controls() {
        let definitions = request_defs();
        for definition in &definitions {
            let defects = crate::schema::validate_tool_schema(&definition.to_tool());
            assert!(defects.is_empty(), "{}: {defects:?}", definition.name);
        }
        let tool = definitions
            .iter()
            .find(|definition| definition.name == "subject_request_path_complete")
            .expect("completion tool is published")
            .to_tool();
        let schema = &tool["inputSchema"];
        assert_eq!(schema["required"], json!(["request_id", "product_path"]));
        assert_eq!(schema["additionalProperties"], json!(false));
        let properties = schema["properties"].as_object().expect("properties");
        assert_eq!(
            properties.keys().map(String::as_str).collect::<Vec<_>>(),
            ["actor", "bank", "product_path", "request_id"]
        );
        assert_eq!(properties["product_path"]["type"], json!("string"));
    }
}
