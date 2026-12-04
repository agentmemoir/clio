---
name: clio-recall
description: Use when an answer may depend on the person's preferences or earlier work. Recall from Clio before answering.
---

# Clio recall

Call `retrieve` when an answer may depend on the person's preferences or earlier work.

1. Call `retrieve` with the question as `query`.
2. Answer from what it returns. If nothing relevant comes back, say so.

`persona_get` and `triple_query` do not cover items stored as memories. Use `retrieve` for those. An empty `persona_get` result does not mean that nothing is stored.

For the full tool rules, read [clio-mcp](../clio-mcp/SKILL.md).
