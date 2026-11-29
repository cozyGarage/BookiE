# 0016: PolicyGuard is the only consumer connection

- **Status**: Accepted
- **Date**: 2026-10-12

## Context

The GTK app, MCP tools and `bookie-agentd` all need a live database handle. Optional checks around a raw driver connection are easy to skip from a new screen, tool or import path. Later features must not open a second execute path or a second value model.

Behaviour extracted from the code lives in [the governed SQL spec](../../specs/governed-sql/spec.md). This record is the architecture choice. Cancellation is [ADR 0005](0005-server-side-cancellation.md). Panic containment is [ADR 0006](0006-driver-panic-containment.md). Values are [ADR 0007](0007-type-and-value-preservation.md). Identity and trust are [ADR 0008](0008-connection-and-session-ownership.md).

## Decision

`PolicyGuard` is the only `Connection` a consumer may hold. Composition roots may keep a raw driver internally for reconnect and monitoring. They wrap it before the GUI, MCP or `bookie-agentd` issues a handle. The current `ConnectionProvider` API returns `Arc<dyn Connection>` and does not encode this invariant in its type, so providers and composition roots must preserve it.

Three checks stay separate. None replaces another:

| Check | Question |
|---|---|
| MCP token scopes | Who may call which tools? |
| Connection allowlists | Which saved connections may that token use? |
| `PolicyGuard` | What SQL may run, how is it masked, and what is audited? |

A user SQL statement follows this order: classify, evaluate rules, request approval when required, write required audit intent, execute, mask eligible consumer results, then write the terminal audit outcome. Preview, transaction, retry and batch paths use the same policy and audit pipeline. When audit intent is required, a failed write prevents execution. Denied, failed, cancelled, timed-out and unknown outcomes still get a terminal audit state. Exact intent requirements and conditional agent masking stay in the governed SQL spec.

Metadata and browse fetches that do not carry user SQL still go through the guard. They do not invent a raw driver path.

Modularity means crate seams and capability flags, not a runtime driver ABI ([ADR 0001](0001-no-plugin-system.md)).

Future features may extend these workflows only when they stay on this seam:

- Presentation of read-only or production connections (colors, watermarks, confirmations). The presentation does not become a second gate, and an MCP or CLI path cannot widen a human unlock.
- Grid bandwidth: previews, hidden-column projection and cursor paging ([ADR 0011](0011-paged-query-results.md)) through the guard.
- One headless service facade that the GTK app and `bookie-agentd` both call, so a new tool cannot diverge from the GUI path.
- Optional engine capabilities, as in [ADR 0011](0011-paged-query-results.md) and [ADR 0015](0015-database-snapshots.md). Unsupported engines refuse or keep the existing capped path.

These stay rejected:

- Runtime driver plugins, OSGi JDBC bundles, or out-of-process JDBC/JSON-RPC agents ([ADR 0001](0001-no-plugin-system.md)).
- A browser or webview UI ([ADR 0002](archive/0002-rust-gtk4-libadwaita.md)).
- JSON or string cells as the value contract ([ADR 0007](0007-type-and-value-preservation.md)).
- Any execute path that skips `PolicyGuard`.

## Rationale

One typed handle covers every consumer. A new surface inherits classify, approval, masking and audit without a separate checklist. Capability flags and a shared facade let the product expose useful UI and paging behavior while preserving the governed execution path and typed value contract.

## Consequences

- A consumer that holds a raw driver `Connection` is a defect.
- MCP scope or allowlist work does not move SQL decisions out of `bookie-policy`.
- Cross-surface features (GUI and agent) change the guarded path once and update both callers.
- Performance work bounds pages and bytes through the guard. It does not remove classify or audit to go faster.

- An MCP request deadline bounds driver work, authorization and rollback, but not the durable audit append: abandoning it could leave an unconfirmed terminal state, so policy stays fail-closed while the request waits.
- Trusted production mutations, unattended MCP writes and a public package are not approved. Do not build them without amending this record.

## Amendment (2026-11-11): remembered approvals

Issue #2858 asks for an approval that stops asking again. The maintainer chose to record it here, in the ADR that owns the approval contract, rather than in a new one. This amendment lets a build add it; nothing is built yet.

1. **Scope.** A remembered approval covers one rule, on one connection, for one principal (the person at the GUI, or one named MCP token). It never covers another rule, connection or principal, and there is no "everything" option.
2. **Duration.** Until the connection closes. It is held in memory only: it is not written to the policy file, not exported with a profile, and gone after a restart.
3. **Never remembered.** Hard denials (`agent_admin_denied`, `agent_host_access_denied`, blast-radius limits) are denials, not approvals, and stay denials. A connection marked production keeps asking every time.
4. **Agents.** A person at the GUI may grant a remembered approval for a named MCP token; an agent cannot grant one for itself or for another token, and a grant for a token does not cover the person.
5. **Outcome.** `ApprovalOutcome` gains a remembered variant. The dialog offers it only where rules 1 to 3 allow.
6. **Audit.** Creating a grant is an audit event. Every use of a grant is audited with the rule and the grant that allowed it, and a use never skips the terminal audit state.
7. **Revocation.** The connection's settings list active grants and remove each one; closing the connection removes all of them.
8. **Tests** cover: a grant skips the prompt for the same rule, connection and principal only; a hard denial and a production connection are never skipped; revocation restores the prompt; an agent grant does not cover a person and the reverse.

A grant that lasts across restarts, or covers more than one rule, needs a further amendment.

## Alternatives considered

- **Safety as preferences on a normal connection.** Rejected. A new path can forget a preference. The type boundary cannot.
- **Policy only inside the GTK app.** Rejected. MCP and `bookie-agentd` would need a second implementation.
- **Copy a plugin or agent driver host for modularity.** Rejected in [ADR 0001](0001-no-plugin-system.md). Seams are crates and traits.
- **A second statement classifier or editor permission engine** (for example an editor "Safe Mode" classifier in `core`). Rejected. Shared lexical facts may inform the existing classifier, but one authorization path stays authoritative.
- **Treat a classification failure as a safe read.** Rejected. An unparseable statement keeps governed approval or refusal.
- **Masking by extending a list of serialization-function names.** Rejected as the only defence. Unknown source lineage is redacted, while allowed simple-column cases retain the value.
- **A read-only wrapper or a rollback around generated work as a policy substitute.** Rejected. It does not replace classification, approval, masking or the durable terminal audit.
- **Scripting hooks (Bash, Python, Lua) on connection lifecycle.** Declined. They would add an execution surface outside the guard.
- **A timed write unlock for production connections.** Not decided. The production marker is a display cue only. A timed unlock would change this safety contract, so it needs an amendment here first.
