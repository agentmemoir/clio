// Copyright 2026 Agent Memoir (https://agentmemoir.com/)
// SPDX-License-Identifier: Apache-2.0

use super::*;
use crate::fixtures_tests as fx;
use crate::pack_forms::REFERENCE_MARKER;
use crate::types::RetrieveRequest;
use clio_types::fence::escape;

/// The fenced line a fact hit's text becomes in a composed pack.
pub(crate) fn fenced_fact(id: &str, text: &str) -> String {
    format!(r#"<memory id="{id}" kind="fact">{}</memory>"#, escape(text))
}

/// A rendering that fits the budget bare but not fenced falls to the marked
/// reference instead of being dropped, and the `flow` channel keeps the gist.
#[test]
fn a_rendering_whose_fenced_line_does_not_fit_falls_to_the_reference() {
    let store = fx::store();
    let mut item = fx::item("A", "bank", "shared");
    item.snapshot = Some(serde_json::json!({ "k": "a".repeat(240) }));
    fx::put_lexical(&store, &item, "shared");
    let request = RetrieveRequest {
        include_exact: true,
        ..RetrieveRequest::new("bank", "shared")
    };
    let hits = fx::retriever(&store)
        .retrieve(&request)
        .expect("retrieve")
        .hits;
    let render = hits[0].hit.exact_render.clone().expect("rendering");
    let fits = estimate_tokens(&fenced_fact("A", &render));
    assert!(
        estimate_tokens(&render) < fits - 1,
        "the fence must cost tokens"
    );

    let exact = PackFidelityDefault::Exact;
    assert_eq!(
        fenced_hit(exact, fits, &hits[0]),
        (HitForm::Exact, fenced_fact("A", &render))
    );
    let reference = fenced_fact("A", &format!("{REFERENCE_MARKER}A"));
    assert_eq!(
        fenced_hit(exact, fits - 1, &hits[0]),
        (HitForm::Reference, reference)
    );
    let flow = fenced_hit(PackFidelityDefault::Flow, 0, &hits[0]);
    assert_eq!(flow, (HitForm::Prose, fenced_fact("A", "shared")));
}
