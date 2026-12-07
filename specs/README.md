# Capability specs

Behavior by capability, extracted from the current code. These specifications are drafts until reviewed. When a specification and the code disagree, check the code and update the specification. The specifications do not override [AGENTS.md](../AGENTS.md) or accepted ADRs.

Frontend-facing workspace and secret-storage drafts describe GPUI on Linux and macOS ([ADR 0058](../docs/decisions/0058-gpui-primary-gtk-historical.md), [ADR 0060](../docs/decisions/0060-erase-gtk-from-live-docs.md)). Shared policy and transport specs stay frontend-agnostic.

## Architect review, 2026-12-05

The four specs were reviewed against current `main`, relevant source and test code, and accepted ADRs. Accept them as code-derived behavior references, not as architecture authority; keep their draft labels. Accepted ADRs and [AGENTS.md](../AGENTS.md) remain authoritative. No ADR or policy rule changed in this review.

| Capability | Disposition | Review result |
|---|---|---|
| governed-sql | Accept as behavior reference; retain draft status | The spec states MCP dispatch order, pre-dispatch cancellation semantics, PostgreSQL-only backup/restore, and the untyped `ConnectionProvider` seam. Issues [#4089](https://github.com/cozyGarage/BookiE/issues/4089) and [#1065](https://github.com/cozyGarage/BookiE/issues/1065) track the consumer-boundary and advisory object-capability follow-ups. |
| ssh-transport | Accept as behavior reference; retain draft status | ADR 0023 governs the transport. The current two-hop OpenSSH test confirms both hops require host-key confirmation even when user SSH config tries to disable checking. |
| secret-storage | Revise; retain draft status | Clarify that an absent keyring item returns `Ok(None)` and is not itself a password prompt; a saved connection currently proceeds with an empty password. macOS installed-Keychain and audit-key recovery acceptance remain pending. |
| database-workspace | Revise; retain draft status | Update Home saved-connection search, color and last-used behavior, and use the visible `Table data` result-view label. The GPUI workspace remains an evolving implementation reference. |

These dispositions do not imply that any draft overrides an accepted decision or claims complete platform acceptance.

| Capability | Serves | Specification |
|---|---|---|---|
| [database-workspace](database-workspace/spec.md) | `Local DBA`, developer | draft (GPUI) |
| [governed-sql](governed-sql/spec.md) | `Local DBA`, `MCP operator` | draft |
| [ssh-transport](ssh-transport/spec.md) | `Local DBA` | draft |
| [secret-storage](secret-storage/spec.md) | `Local DBA`, `MCP operator` | draft (Linux Secret Service &amp; macOS Keychain implemented; native macOS acceptance pending) |
