# Governed SQL

**Spec tier:** buildable **Serves:** `Local DBA`, `MCP operator` **Specification:** draft **Success metric:** BookiE's production composition roots issue `PolicyGuard` handles; governed operations record terminal outcomes once they enter the audit boundary, when required audit storage is available. A pre-dispatch cancellation or timeout may return before an audit operation exists.

## Purpose

The only path a consumer may hold to a live database. Token scopes and connection allowlists answer who and which connection. They never replace this capability.

## Scope

- Wrapping a driver `Connection` in `PolicyGuard` before the GUI, MCP or `bookie-agentd` issues a handle to a consumer.
- Per-statement order: classify, evaluate rules, request approval when required, write required audit intent, execute, mask eligible consumer results, then write the terminal audit outcome.
- Optional session query cursors for one read statement in a read-only snapshot. `PolicyGuard` authorizes once, masks each page, and records page and terminal outcomes under one operation. PostgreSQL is the only driver that supports cursors; the SQL editor uses this path for supported single-statement PostgreSQL `SELECT`s.
- MCP token scopes (`tools_read` / `tools_write`; stored tokens hold `read_only` / `read_write` permissions), per-token rate limits and connection allowlists.
- MCP tool safety annotations and structured operation/transaction outcomes for tool errors.
- Preview, transaction, retry and batch paths using the same rule, approval, intent and audit pipeline as direct execution. Session mode skips the shared-connection short-circuit.
- PostgreSQL backup and restore through explicit guarded administrative operations, with restore approval and unknown-outcome handling after dispatch.

## Out of scope

- Opening SSH tunnels and host-key trust ([ssh-transport](../ssh-transport/spec.md)).
- Secret Service storage of database and SSH credentials, plus GUI-issued MCP token plaintext ([secret-storage](../secret-storage/spec.md)).
- Grid page retention/display, browse paging and export snapshot rules ([database-workspace](../database-workspace/spec.md); ADRs 0011 and 0014).

## Core concepts

```mermaid
sequenceDiagram
    autonumber
    actor Consumer as GUI / MCP Consumer
    participant Guard as PolicyGuard
    participant Policy as Policy Rules Engine
    participant Approval as Approval Sink
    participant Journal as Audit Journal
    participant Driver as Driver Connection

    Consumer->>Guard: execute(statement, control)
    Guard->>Policy: classify & evaluate rules
    alt Require Approval
        Policy-->>Guard: Decision::RequireApproval
        Guard->>Approval: request_approval(rule, details)
        Approval-->>Guard: Approved / Denied
    end
    alt Denied
        Guard->>Journal: record_terminal(Outcome::Denied)
        Guard-->>Consumer: Err(PolicyDenied)
    else Allowed
        Guard->>Journal: record_intent(operation_id)
        Guard->>Driver: execute(statement, bound_params)
        Driver-->>Guard: raw_result
        Guard->>Guard: mask eligible returned values
        Guard->>Journal: record_terminal(Outcome::Succeeded)
        Guard-->>Consumer: Ok(masked_result)
    end
```

- **PolicyGuard.** The issued consumer-facing database handle (`PolicyGuard` in `crates/policy/src/guard.rs`). Production composition roots may keep a raw driver internally for reconnect; `DatabaseService::handle` and `agentd::guarded` wrap before return. The `ConnectionProvider` trait accepts `Arc<dyn Connection>` and does not encode this invariant in its type ([ADR 0016](../../docs/decisions/0016-governed-consumer-seam.md)).
- **Decision.** `Allow`, `RequireApproval` or `Deny`, each with a `rule` string (`Decision` in `crates/policy/src/verdict.rs`).
- **StatementClass.** Coarse class including `Unparseable`, which `is_write` treats as a write (`StatementClass` in `crates/policy/src/classify.rs`).
- **MCP pre-connection steps.** Tool dispatch checks the per-token rate limit and tool allowlist first. Connection-scoped tools then check required scope and the connection allowlist before requesting a handle from `ConnectionProvider`; `execute_write` checks `ToolsWrite` before connection setup, which also checks `ToolsRead`. `list_connections` checks `ToolsRead` and returns only connections in the token allowlist (`crates/mcp/src/tools.rs`, `crates/mcp/src/bridge.rs`).

## Data contracts

`McpToken` persisted by `TokenStore` (`crates/mcp/src/tokens.rs`):

| Field | Type | Meaning |
|---|---|---|
| `id` | UUID | Token identity used as the agent principal. |
| `name` | string | Shown to the operator; used as MCP client name. |
| `token_hash` | SHA-256 hex | `TokenStore` persists only the hash. GUI issuance returns plaintext once and attempts Secret Service storage; `bookie-agentd` emits it once to stdout or an explicitly selected owner-only file. |
| `permissions` | `read_only` or `read_write` | `full_access` deserializes as `read_write`. |
| `connection_allowlist` | list of connection UUIDs | Empty list denies connection use. |
| `created_at` | datetime | Issuance time. |
| `expires_at` | optional datetime | When set, authentication fails after this instant. |
| `tool_allowlist` | optional list of tool names | When set, the token may list and call only these tools; `None` allows every tool (`crates/mcp/src/tokens.rs`, `server.rs`, `rmcp_server.rs`). |
| `revoked` | bool | Revoked tokens do not authenticate. |

`Decision` (`crates/policy/src/verdict.rs`):

```text
Allow { rule }
RequireApproval { rule, reason, preview }
Deny { rule, message }
```

`AuditTerminalStatus` (`crates/policy/src/audit.rs`): `pending` is used for intent and non-final cursor-page records; final outcomes are `succeeded`, `failed`, `denied`, `cancelled`, `timed_out` or `unknown`.

`StatementClass` (`crates/policy/src/classify.rs`): `select`, `insert`, `update`, `delete`, `ddl`, `administrative`, `transaction`, `other`, `unparseable`. `is_write` is true for every class except `select` and `transaction`.

MCP tool errors include a stable `code`, `operation_outcome`, `transaction_outcome` and safe `message` in `structuredContent`. Tool safety annotations are declared from the server's read-only tool set; these hints do not replace scope, allowlist or policy checks.

## Interface contracts

### `PolicyGuard::authorize` / `authorize_analysis`

Source: `PolicyGuard` authorize family in `crates/policy/src/guard.rs`.

1. Classify the SQL (`analyze_statement`).
2. On a shared connection, `authorize_analysis` may return early from `shared_connection_decision` before categorical rules. Session mode calls `authorize_classified`, which skips that short-circuit and goes to `authorize_with_bound`.
3. On `Allow`, continue to execute; mask the returned result when `should_mask` applies (agent-only).
4. On `Deny`, write audit terminal `denied` with `AuditErrorCategory::Policy`, then return `DriverError::PolicyDenied`.
5. On `RequireApproval`, call `ApprovalSink::request` and wait. `ApprovalOutcome` is `AllowOnce`, `Deny`, `AllowAndRemember` or `UsedGrant` (`crates/policy/src/approval.rs`). `OperationControl` interrupts the wait on cancellation or deadline; the guard records the matching `cancelled` or `timed_out` audit outcome.

Audit intent is written before driver execution when `intent_is_required` is true. A failed required intent write returns `DriverError::PolicyDenied` mentioning that audit intent could not be persisted (`required_intent_failure_prevents_driver_execution`). Local or Dev human principals with `human_allow_unaudited_writes` may continue after a warning (`handle_intent_failure`).

### MCP scope check

`authorize_scopes(perms, required)` in `crates/mcp/src/auth.rs`:

- `read_only` grants `ToolsRead` only.
- `read_write` grants `ToolsRead` and `ToolsWrite`.
- Failure string is built in `authorize_scopes`. Tests assert the error mentions `scope`, not the exact format.
- Oracle data tools (`execute_query`, `export_data`, `explain_query`, `count_rows` and `browse_table`) additionally require a `read_write` token. An Oracle `SELECT` or view can invoke autonomous PL/SQL that commits independently of the caller. Metadata reads remain available to `read_only` tokens; this restriction stays until Oracle data reads have a verified server-enforced safety boundary.

### MCP allowlist check

`McpBridge::ensure_connection_allowed` in `crates/mcp/src/bridge.rs`:

- Empty allowlist: `token has an empty connection allowlist` (`empty_allowlist_denies_connection_access` asserts the error mentions `allowlist`).
- Connection not listed: `token is not allowed to access this connection`.
- `list_connections` with an empty allowlist returns an empty list rather than every saved connection (`McpBridge::list_connections`).

### Connection provider

`ConnectionProvider::connection` must return a policy-gated handle. `bookie-mcp` documents that there is no path to a raw driver connection from that crate (`crates/mcp/src/lib.rs`).

| Endpoint | Status | errorCode | Message / condition |
|----------|--------|-----------|---------------------|
| PolicyGuard authorize | n/a | `PolicyDenied` | Rule denied the statement; audit terminal `denied`. |
| PolicyGuard authorize | n/a | `PolicyDenied` | Audit intent could not be persisted; execution skipped. |
| `authorize_scopes` | n/a | scope error | Token lacks `ToolsWrite` (or `ToolsRead`) for the tool. |
| `ensure_connection_allowed` | n/a | allowlist error | Empty allowlist, or connection UUID not listed. |
| Token authenticate | n/a | auth error | Unknown hash or revoked (`a_subprocess_issue_cannot_resurrect_a_revoked_token`); expired tokens are refused (`an_expired_token_is_refused`). |

## Algorithms & rules

1. Classify the statement. Parser rejection becomes `StatementClass::Unparseable` and is a write. A PostgreSQL `SELECT` with a row-locking clause (such as `FOR UPDATE` or `FOR SHARE`) is also treated as a write.
2. Evaluate policy for the principal, environment, `read_only` flag and connection-scoped `PolicyConfig`.
3. If the decision is `Deny`, persist terminal audit `denied` and return. Do not execute.
4. If the decision is `RequireApproval`, wait for `ApprovalOutcome` under `OperationControl`. A cancel during the wait writes terminal `cancelled`; a deadline writes `timed_out`; rejection writes `denied`.
5. Persist audit intent when required. On required-intent failure, return `PolicyDenied` and do not call the driver.
6. Execute through the inner `Connection`, honouring `OperationControl` cancellation and timeouts.
7. Apply masking to the returned result (`apply_masking`) when the principal requires it.
8. Persist the terminal audit outcome: `succeeded`, `failed`, `cancelled`, `timed_out`, or `unknown`. Audit failure after execution must not open a path around policy.
9. MCP dispatch checks `check_rate` and `ensure_tool_allowed` before tool-specific work. Connection-scoped read tools then call `authorize_scopes(ToolsRead)`, `ensure_connection_allowed` and `provider.connection`, which must return a guarded handle before SQL. `execute_write` also checks `ToolsWrite` before bridge setup; bridge setup checks `ToolsRead` and the connection allowlist before requesting the handle. `list_connections` checks read scope and returns only allowlisted connections.

## State machine

| From | To | Trigger | Guard |
|------|----|---------|-------|
| unclassified | classified | `analyze_statement` | always |
| classified | allowed | `Decision::Allow` | rules pass |
| classified | awaiting-approval | `Decision::RequireApproval` | rules require it |
| classified | denied | `Decision::Deny` | rules deny; audit `denied` |
| awaiting-approval | allowed | approval accepted | approval sink |
| awaiting-approval | denied | approval rejected | audit terminal `denied` |
| awaiting-approval | cancelled | `OperationControl` cancelled during wait | audit terminal `cancelled` |
| awaiting-approval | timed_out | `OperationControl` deadline during wait | audit terminal `timed_out` |
| allowed | intent-recorded | audit intent write | fail closed if the write fails |
| intent-recorded | succeeded | driver returns | audit `succeeded` |
| intent-recorded | failed | driver error | audit `failed` |
| intent-recorded | cancelled | `OperationControl` cancelled | audit `cancelled` |
| intent-recorded | timed_out | timeout | audit `timed_out` |
| intent-recorded | unknown | operation may have been applied without a confirmed outcome | audit `unknown`; governed writes may be blocked |

Terminal audit states: `succeeded`, `failed`, `denied`, `cancelled`, `timed_out`, `unknown`.

## Requirements

### Guard wrapping

- The system MUST wrap every issued consumer-facing database handle in `PolicyGuard`.
- MCP and `bookie-agentd` MUST NOT expose a raw driver connection through `ConnectionProvider`.
- Preview, transaction, retry and batch paths MUST use the same rule, approval, intent and audit pipeline as direct execution. Session statements MAY skip `shared_connection_decision`.
- `PolicyGuard::begin` and `begin_controlled` are transaction setup calls. They are allowed for read-only connections and agent principals, do not create a standalone audit event, and do not grant SQL authority. Each statement inside the transaction MUST pass the same policy and audit checks as a direct statement. Commit and rollback retain their transaction audit outcomes.

### MCP checks

- A token MUST present `ToolsRead` to call read tools and `ToolsWrite` to call write tools.
- A token with an empty `connection_allowlist` MUST NOT use a saved connection.
- A missing token, scope, allowlist entry or policy decision MUST deny access.

### Audit

- Denied, failed, cancelled and timed-out governed operations that reach the audit boundary MUST produce the matching terminal audit state when required audit storage is available.
- A pre-dispatch cancellation or timeout detected before an audit operation is created MAY return without a terminal audit record; no driver request was dispatched in that path.
- Operations with uncertain post-dispatch outcomes MUST be recorded as `unknown`; the client MUST NOT imply safe retry or replay.
- Audit failure MUST NOT open a path around policy.

## Invariants

- An issued consumer handle MUST be a `PolicyGuard`. Composition roots MAY hold a raw driver internally for reconnect.
- An empty MCP allowlist MUST deny connection use.
- `Unparseable` SQL MUST be treated as a write.
- A failed audit-intent write MUST prevent execution when intent is required.
- An operation with an unknown post-dispatch outcome MUST preserve that uncertainty for consumers.

## Guarded query cursors

`PolicySession` admits a cursor only inside a read-only snapshot and for one read statement. It applies policy before opening the driver cursor, masks every fetched page, and writes the intent and page outcomes with one operation ID. A failed or cancelled fetch closes the driver cursor and records its outcome. Other drivers return `Unsupported`; the caller keeps the materialized path.

## Config & flags

| Flag | Effect |
|------|--------|
| connection `read_only` | Categorical deny of writes before eligible-write evaluation. |
| `TokenPermissions` | `read_only` or `read_write` on the MCP token. |
| `PolicyConfig` / blast-radius max rows | Eligible writes may require a row estimate and approval. |

## Edge cases

- `full_access` on a stored token deserializes as `read_write`.
- Shared-connection decisions short-circuit categorical evaluation (`shared_connection_decision` in `crates/policy/src/guard.rs`).
- A dropped UI future is not proof the driver stopped. Cancellation must reach the database (ADR 0005).
- Drivers can return per-object `ObjectWriteCapabilities` through the guarded metadata API. This is advisory UI metadata, defaults to `Unknown` when unavailable, and does not authorize or deny SQL; every write still passes `PolicyGuard`. PostgreSQL currently supplies this metadata, while the other drivers use the unknown default. Engine/object coverage, freshness and UI integration remain open in [#1065](https://github.com/cozyGarage/BookiE/issues/1065).

## Trust boundaries

- MCP input, saved connection files, imported files, environment variables and database metadata are untrusted.
- Token plaintext is returned once at issuance; `TokenStore` persists only `token_hash`. GUI issuance attempts Secret Service storage, while `bookie-agentd` emits the token once to stdout or an explicitly selected owner-only file.
- SQL parameters are bound, not concatenated. Identifiers are dialect-quoted.
- Policy decisions are evaluated inside `bookie-policy`. MCP may ask whether a statement needs write scope; it does not evaluate rules or write audit records itself.

## Cross-capability interactions

### ssh-transport

Transport opens the tunnel and preserves the TLS service identity. This capability starts after a driver `Connection` exists.

## Acceptance criteria

- **Guard is the handle.** GIVEN a GUI, MCP or agentd consumer WHEN a handle is issued THEN it is a `PolicyGuard`.
- **Deny audits.** GIVEN a statement the rules deny WHEN authorize runs THEN the caller receives `DriverError::PolicyDenied` AND the journal has terminal status `denied`.
- **Audit intent fail-closed.** GIVEN required audit intent that cannot persist WHEN authorize would otherwise allow THEN execution does not run AND the error mentions that audit intent could not be persisted. Local or Dev human writes may use the configured `human_allow_unaudited_writes` exception.
- **Read-only token.** GIVEN `TokenPermissions::ReadOnly` WHEN a write tool is called THEN `authorize_scopes` fails and no connection is opened for that write.
- **Empty allowlist.** GIVEN a token whose `connection_allowlist` is empty WHEN `ensure_connection_allowed` runs THEN connection use is denied. The refusal is explicit and does not open a database connection.
- **Unparseable is a write.** GIVEN SQL the parser rejects WHEN classify runs THEN `StatementClass` is `Unparseable` AND `is_write` is true.
- **PostgreSQL locking reads are writes.** GIVEN a `SELECT` with a row-locking clause WHEN classification runs THEN policy treats it as a write. This includes row-locking clauses in nested queries.
- **Cancel still audits.** GIVEN a pending approval or governed bulk finish WHEN work is cancelled THEN the journal records terminal `cancelled`. A cancellation returned by `check_pre_dispatch` before the audit operation is created has no terminal record and dispatches no database request.
- **Cursor pages stay governed.** GIVEN a single read in a read-only snapshot WHEN pages are fetched THEN every page is masked and all records share one operation ID. A page failure, cancellation or timeout closes the cursor and records the terminal outcome.
- **Unsupported cursor stays refused.** GIVEN a driver without cursor support WHEN a cursor is opened THEN it returns `Unsupported` without materializing the query.
