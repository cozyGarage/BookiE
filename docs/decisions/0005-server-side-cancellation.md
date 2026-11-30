# 0005: Cancellation must reach the database

- **Status**: Accepted
- **Date**: 2026-08-21

## Context

`OperationControl` carries a cancellation token and an optional deadline into every `*_controlled` driver call. When a driver does not implement server-side cancellation, the default in `bookie-core` races the operation against the token with `tokio::select!` and drops the losing future.

Dropping a future closes the client side of the statement. It does not stop the server. The statement can keep holding locks, keep writing rows, and keep consuming a worker until it finishes on its own. Because the caller cannot know what happened, the default returns `OperationOutcomeUnknown`, and `PolicyGuard` treats that as poisoning: one Stop or one timeout on a write disabled governed writes for the rest of the session while the write was possibly still in flight.

This can produce two user-visible faults at once: a Stop button that did not stop, and a session that refused further writes after using it.

## Decision

A driver that offers `*_controlled` must ask the server to stop the statement, and must report a terminal outcome only when the server confirms it.

Three rules follow.

**One shared interruption sequence.** `bookie_core::run_server_cancellable` owns the sequence: run the operation; on cancel or deadline, dispatch the engine's cancellation request; wait for the operation to settle; classify the result. Drivers supply only the three engine-specific parts — how to identify the running session, how to ask the server to stop it, and which error proves the server stopped it. The timings (2s to set up, 2s to dispatch, 5s of grace) are shared so behaviour does not drift between engines.

**Only the engine's own abort error is a terminal outcome.** `Cancelled` and `TimedOut` are returned when the statement fails with the error the engine raises for a statement it aborted: SQLSTATE `57014` on PostgreSQL, `70100` (`ER_QUERY_INTERRUPTED`) on MySQL. Any other error, and any statement that does not settle within the grace period, stays `OperationOutcomeUnknown`. A cancellation request that is dispatched but unconfirmed is not proof.

This is deliberately strict. If the operation wins the initial race, its result is returned. Once cancellation or timeout wins, a later normal result is still `OperationOutcomeUnknown`; it does not prove whether a write committed.

**SQLite interrupts in process.** It has no second session to kill from, so the driver keeps the raw `sqlite3` handle for the life of the operation and calls `sqlite3_interrupt`, which SQLite documents as safe from another thread. sqlx's progress handler was rejected as the mechanism: it only fires between virtual-machine instructions, so it cannot stop a statement waiting on a database lock, which is one of the cases a Stop has to cover. The unsafe call is isolated in one module holding one pointer and one function.

**SQL Server sends a TDS Attention.** When cancellation or the deadline wins, the driver drops the running request, then calls the vendored Tiberius `cancel_query`, which sends Attention and drains the stream until the server's `DONE_ATTN` acknowledgement. Only that acknowledgement yields `Cancelled` or `TimedOut`; the connection or session stays usable. If the acknowledgement does not arrive within the dispatch timeout, BookiE returns `OperationOutcomeUnknown` and retires the handle. Real SQL Server tests cover a read, a lock-blocked write and a session that keeps its temporary tables. Attention aborts the current batch, but statements of a multi-statement autocommit batch that already finished stay committed. Catalog reads and transaction batches still retire the handle on interruption.

**A driver declares the capability.** `Connection::supports_server_cancellation` defaults to false. Where it is false the outcome of an interrupted operation is genuinely unknown, poisoning is correct, and the UI must not offer a Stop that cannot stop.

## Rationale

The PostgreSQL path provides the reference sequence for the shared cancellation coordinator.

Engines use different cancellation mechanisms. PostgreSQL sends `pg_cancel_backend` through a separate single-connection control pool. MySQL uses `KILL QUERY` through a separate single-connection pool. ClickHouse tags the request with a unique query id and sends `KILL QUERY` through its client. SQLite calls `sqlite3_interrupt` in-process. SQL Server sends a TDS Attention on the same connection. Redis, MongoDB and DuckDB do not report confirmed server cancellation. The shared coordinator still enforces the same ordering and confirmation rule.

Cancellation tests must check server state or returned values rather than treating a client-side error as proof that execution stopped.

## Consequences

Accepted:

- PostgreSQL and MySQL use a separate single-connection pool for cancellation requests, so a busy query cannot block the request that stops it. ClickHouse uses its client to send a second request; SQLite interrupts its active connection in-process.
- Server cancellation is best-effort. An engine that refuses the request, or a statement that ignores it, still yields `OperationOutcomeUnknown` and still poisons governed writes. That is the honest outcome, not a regression.
- Verifying a driver needs a real server. These paths cannot be proven by unit tests.

Gained:

- On engines with confirmed cancellation, Stop and query timeouts stop the statement rather than only the client's interest in it.
- A cancelled or timed-out operation no longer disables governed writes for the session on the engines that implement it.
- Drivers report `Cancelled` or `TimedOut` only after the server confirms the abort. An unconfirmed result stays `OperationOutcomeUnknown`; stateful connections are discarded where required, and `PolicyGuard` blocks governed writes after an ambiguous write.

## Alternatives considered

**Server-side statement timeouts only** (PostgreSQL `statement_timeout`; MySQL `max_execution_time` or its `MAX_EXECUTION_TIME(N)` hint for supported `SELECT`s). Rejected as the primary mechanism: deadline controls do not handle a user pressing Stop, and MySQL's hint does not cover every statement type. They may still be useful as a second layer ([MySQL optimizer hints](https://dev.mysql.com/doc/refman/8.4/en/optimizer-hints.html), [MySQL system variables](https://dev.mysql.com/doc/refman/8.4/en/server-system-variables.html)).

**Treating a dispatched cancellation as confirmation.** Rejected. It would clear the poison flag while a write might still be running, which is the failure mode the audit rules exist to prevent.

**Leaving non-PostgreSQL drivers on the dropped-future default and hiding Stop.** Rejected for PostgreSQL, MySQL, ClickHouse and SQLite, where a real mechanism exists. Retained for Redis, MongoDB, and DuckDB, which declare the capability as false.

**`KILL <spid>` for SQL Server.** Deferred, not rejected. It ends the session and rolls back transactions still associated with it, which can take time ([Microsoft documentation](https://learn.microsoft.com/en-us/sql/t-sql/language-elements/kill-transact-sql)). It cannot prove an autocommit write had not committed before the kill took effect. The session's disappearance from `sys.dm_exec_sessions` would confirm the session ended, but Stop would cost the user their connection and a write outcome could remain unknown. Both need deciding before it ships.

**Switching database client libraries as a cancellation shortcut.** Rejected when the change would lose native type metadata or alter transaction, TLS, session, cursor or policy contracts.

**Returning a connection to the pool before its stop settles.** Rejected. A connection-scoped stop can arrive late and hit the next request. Cancellation tests cover the race matrix and assert server and reuse behaviour, not only the returned error: caller drop, deadline during cancel dispatch, a delayed stop after the work completed, stop transport failure, pool reuse and shutdown .

## Amendment (2026-11-25): the read deadline does not cancel writes

Status of this section: accepted by merging the proposal for #3910; the guard change is described under "What was built".

**Problem.** `OperationControl` carries one deadline, built from the connection or global query timeout (`bookie_app_services::operation_control::bounded`). `run_server_cancellable` treats a deadline like a Stop: it dispatches the engine's cancel and waits. For a read that is the intent. For a write or DDL it is not: a slow `UPDATE` or `ALTER` that passes the read timeout is cancelled mid-flight, and when the engine does not confirm the abort the outcome is unknown, which disables governed writes until the user resolves it (ADR 0056).

**Rule.**

1. **The read deadline applies to reads.** The caller that builds the control chooses the deadline from the statement class that policy already computes (`StatementClass`, `facts.writes()`), not the driver. A statement that writes, runs DDL, or cannot be parsed (vendor DDL counts as DDL) gets no read deadline.
2. **An optional per-connection write timeout only stops waiting.** When set and exceeded, the client gives up and reports an unknown outcome. It never sends a cancel, so it cannot abort half of a statement.
3. **Stop is unchanged.** Pressing Stop cancels every kind of statement through the server-side mechanism in this ADR and reports a terminal outcome only when the engine confirms it.
4. **Transactions.** A statement inside an interactive transaction (ADR 0057) follows the same split: a read can time out, a write does not get the read deadline.

**What stays the same.** The shared interruption sequence, the rule that only the engine's own abort error is a terminal outcome, the capability flag, and the poisoning of a session after an unknown outcome.

**Consequences.**

- One place decides the deadline per statement, next to the policy classification, instead of every driver treating a deadline as a cancel.
- Per-engine tests: a slow `UPDATE` and a slow `ALTER` past the read timeout run to completion, a slow `SELECT` past it is cancelled with the engine's abort error, and Stop still cancels all three.
- A write can now run past the read timeout. The GPUI editor reports when an operation remains active at the 30-second read deadline, explains that writes can outlive it, and keeps Stop available. This is a status signal, not a write timeout; the optional per-connection write timeout is not built.
- Additional slow-write integration tests for every driver are not added. The deadline exemption is decided in the shared `PolicyGuard` before dispatch, so repeating the same timed write test for every driver would duplicate the policy test. SQLite, PostgreSQL and MySQL retain representative real-server coverage; driver cancellation tests remain separate.
- A separate DDL `lock_timeout` remains deferred. Lock-wait limits have engine-specific behavior and can abort DDL; no cross-engine setting has been accepted. Stop remains the user-controlled interruption path.

**What was built (#3910, closed).** `Authorization::rearm` in `crates/policy/src/guard.rs` drops the deadline for a statement that a person runs and that writes or is unparseable, so the driver never sees a deadline to cancel on. `person_write_control` applies the same rule to a person's `COMMIT` after an interactive transaction, to each bulk import batch, and to the blast-radius estimate that runs before a governed DML statement:

- **Unparseable statements** count as writes (no read deadline).
- **A deadline that has already passed before dispatch** is kept, so the write is refused before it starts. Nothing ran, so this is safe, and it keeps the existing "expired control refuses the write" behaviour.
- **Administrative operations** (backup, restore and the other `StatementClass::Administrative` work) keep their deadline and their unknown-outcome handling.
- **Agents** (MCP and agentd principals) keep the deadline on writes, because no person is watching.
- **COMMIT** after governed writes drops the read deadline for a person. A slow commit is no longer cancelled mid-flight into an unknown outcome; Stop still cancels.
- **Bulk import batches** drop the caller's read deadline for a person after the pre-dispatch check, so a long batch is not cancelled mid-statement.
- **The blast radius estimate** that runs before a DML statement also drops a still-future read deadline for a person, so a large `UPDATE` or `INSERT … SELECT` is not refused only because counting rows was slow. Stop still cancels the estimate. When no caller control is passed, the estimate keeps its own short bound.
- **The optional write timeout** is not built; the editor does not claim a write has timed out when it passes the read deadline.
- **The editor status** and notification-centre signal for an operation that remains active past the read deadline are implemented in GPUI. The notification records that the query crossed the deadline and does not claim it is still active after completion.
- **Additional per-engine slow-write tests** are deliberately not added beyond SQLite, PostgreSQL and MySQL because the shared PolicyGuard makes the deadline decision before driver dispatch.
- **DDL `lock_timeout`** remains deferred for a future engine-specific design; it is outside [#4369](https://github.com/cozyGarage/BookiE/issues/4369).

Tests: a read past the deadline is still `TimedOut`, an `ALTER TABLE` past the read deadline keeps running, and Stop still cancels it (`a_write_does_not_get_the_read_deadline_but_a_read_does`). A person's `COMMIT` after writes and a bulk import batch outlive the read deadline and still stop on cancel (`a_commit_after_writes_does_not_get_the_read_deadline`, `an_import_batch_does_not_get_the_read_deadline`). SQLite, PostgreSQL and MySQL have representative slow-write tests. GPUI tests confirm that overdue queries and interactive transaction statements show a running state, notify once, and remain stoppable.
