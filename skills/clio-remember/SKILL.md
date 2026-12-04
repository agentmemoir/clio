---
name: clio-remember
description: Use when the person states a lasting preference, fact or decision. Save it to Clio with store. Do not store passing remarks.
---

# Clio remember

1. When the person states a lasting preference, fact or decision, call `store` with `item` as `{"gist": "<one sentence>"}`.
   - A stated preference: `epistemic_kind` as `belief`, `source_type` as `user_stated`, `confidence` as a number from 0.0 to 1.0, and `category` as `persona`.
   - A verifiable fact the person states: `epistemic_kind` as `fact`, with no `source_type`.
2. Do not store passing remarks, questions, or statements about the present moment.

For the full tool rules, read [clio-mcp](../clio-mcp/SKILL.md).
