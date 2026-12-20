# Belief

## When to use

Record or inspect beliefs.

## Tools

`belief_observe`, `belief_history`

## Examples

```
belief_observe({"proposition": "Friday deploys are risky", "confidence": 0.8, "evidence_ref": "incident-12", "source_type": "user_stated", "subject_id": "user-7"})
belief_history({"belief_id_or_proposition": "Friday deploys are risky"})
```

Name the person the belief is about in `subject_id`: erasing that subject erases the belief.

## Exact arguments

With discovery on, call `tool_describe` with a tool name from the list above for the exact arguments; otherwise use the tool schema in `tools/list`. For example: `tool_describe("belief_observe")`.
