# Capability specs

Behavior by capability, extracted from the current code. These specifications are drafts until reviewed. When a specification and the code disagree, check the code and update the specification. The specifications do not override [AGENTS.md](../AGENTS.md) or accepted ADRs.

Frontend-facing workspace and secret-storage drafts describe GPUI on Linux and macOS ([ADR 0058](../docs/decisions/0058-gpui-primary-gtk-historical.md), [ADR 0060](../docs/decisions/0060-erase-gtk-from-live-docs.md)). Shared policy and transport specs stay frontend-agnostic.

| Capability | Serves | Specification |
|---|---|---|---|
| [database-workspace](database-workspace/spec.md) | `Local DBA`, developer | draft (GPUI) |
| [governed-sql](governed-sql/spec.md) | `Local DBA`, `MCP operator` | draft |
| [ssh-transport](ssh-transport/spec.md) | `Local DBA` | draft |
| [secret-storage](secret-storage/spec.md) | `Local DBA`, `MCP operator` | draft (Linux Secret Service; macOS Keychain backend implemented, platform acceptance pending) |
