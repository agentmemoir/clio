# Documentation

## Purpose

This directory holds reference documents for people who operate, extend, or audit the MCP surface and the compliance runbook.

## Scope

What belongs here is reader-facing reference: the documents a reader consults to run, extend, or check the product. What does not belong here is design decisions and the reasons behind them; those live with the code they govern.

## Documents

| Document | What it covers |
| --- | --- |
| [auditing-clio-defensive.md](auditing-clio-defensive.md) | The checklist of a defensive audit: which test, guard, setting, diff or line of code shows each protection at one commit, how to read the CI evidence, and what the checks cannot prove. |
| [catalog-hash.md](catalog-hash.md) | The written definition of `catalog_hash`: the FNV-1a algorithm and its constants, the exact bytes the hash covers, the rendered form and its contract, and a numbered recipe for recomputing it from a published pack. |
| [compliance-operator-runbook.md](compliance-operator-runbook.md) | The full local walk of one subject request by one self-hosted operator, from scope inventory and verification to copy custody, erasure retry, journal backup, the guarded restore drill, and closure. |
| [mcp-session-state-inventory.md](mcp-session-state-inventory.md) | One row per field the MCP protocol session owns, its owner and its readers and writers, classified as domain state or as lifecycle and bookkeeping state. |
| [mcp-tool-result-inventory.md](mcp-tool-result-inventory.md) | One row per bound MCP tool, naming the handler that builds the result, the kind of value it builds, and whether an output schema could describe that value. |
| [philosophy-eval.md](philosophy-eval.md) | Twenty hand-run scenarios that test whether a behaviour follows the beliefs in `PHILOSOPHY.md`, with a scoring rule for a pass and a fail. |
| [quick-setup.md](quick-setup.md) | Short steps to connect Clio to each supported agent: Claude Code, Codex, OpenCode, Cursor, GitHub Copilot, Antigravity, and Hermes. |
| [sync-stalled-pull.md](sync-stalled-pull.md) | How to find and discard the dead letter that stalls a sync pull on a client-encrypted row past the value bound, with the `sync_ack_skip` tool. |
| [tools-list-pagination.md](tools-list-pagination.md) | The `tools/list` page-size extension, the default and clamped page sizes, the opaque cursor and the view digest it carries, and the requests the server refuses. |
| [windows-store-paths.md](windows-store-paths.md) | The store paths Clio refuses on Windows: links and junctions at the database or sidecar names and above them, and store paths under a folder-mounted volume. |

## Reading paths

- An operator works through the compliance runbook, and opens the inventory when a tool result needs explaining.
- A maintainer adding an MCP output schema starts at the inventory, then follows the handler cited in the row.
- A reader checking a design against the product philosophy runs the philosophy evaluation, then reads the belief it names.
- An auditor runs the defensive audit checklist against one commit, and keeps the report outside the repository.
- A maintainer preparing stateless execution reads the session state inventory, then the candidate's tests.
