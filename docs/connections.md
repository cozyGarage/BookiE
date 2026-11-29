# Connection handling

[ADR 0008](decisions/0008-connection-and-session-ownership.md) owns identity and trust; [ADR 0005](decisions/0005-server-side-cancellation.md) owns cancellation. This guide describes the connection contracts.

## Shared assembly and ownership

GUI and agentd use `bookie-transport` to resolve saved configuration/secrets, assemble options, open the selected SSH route, and connect the driver. Consumers receive `PolicyGuard` handles. MCP scopes and connection allowlists apply in addition to SQL policy. Dedicated editor sessions retain their own physical identity; loss refuses subsequent SQL rather than using a pool or replaying it.

Saved UUID, live handle, editor session and namespace are distinct owners. The GUI monitor watches tunnel closure and driver fault signals as well as ping; replacement changes identity and invalidates old editor sessions. Stop visibility uses the driver's capability, not an engine-name list. Actual loss/cancellation outcomes and test ownership are in [Disconnect and cancellation contracts](#disconnect-and-cancellation-contracts).

GUI and agentd scope connection state to the live generation. Agentd creates an `AuditState` generation for each cached session and attaches a fault sink that retires only the matching session, even if its ping still succeeds. Journal failure remains shared across sessions.

After a connection attempt is classified, permanent login and database errors stop the reconnect loop: authentication failures (class 28, including a wrong password, unknown role or no `pg_hba.conf` entry) and a missing database (3D000) are not retried. A busy server (53300) and network faults remain retryable. PostgreSQL's initial SQLx pool startup can retry connection attempts until its acquire deadline before the driver returns an error; this is separate from the app's reconnect classification.

## TLS identity

The dial endpoint and authenticated service hostname are separate. SSH retains the saved service identity. Where supported, verifying connections forward a private Unix socket; other drivers must explicitly verify the original hostname over TCP or refuse. Local PostgreSQL sockets use a socket directory plus port. MySQL and MariaDB local sockets use the full socket-file path. Local sockets reject SSH and TLS; forwarded sockets retain the remote identity. Selecting a local socket never falls back to TCP.

Saved custom CA and client certificate/key paths are assembled through saved connections, bundles, GUI setup and agentd transport. PostgreSQL and MySQL drivers accept configured client identities; other drivers refuse them. TLS modes that can fall back to plaintext are rejected, and missing, partial, non-file or oversized identity material fails closed.

MongoDB and Redis TLS backends have no CA-only mode, so `VerifyCa` also verifies the hostname. PostgreSQL and MySQL Verify CA and Verify Full use the operating system trust store when no custom authority is named; a named authority is added to those roots. MongoDB uses the operating system trust store when no CA file is configured; an explicit CA file defines its trust roots. Verify CA checks the certificate chain; Verify Full also checks the service hostname. Typed keyring failure propagates instead of becoming a missing password; see [storage](storage.md#secrets).

## SSH jump hosts

The SSH section of the connection form edits a chain of hosts. The first host uses the rows of the section. **Add jump host** appends further hosts in the order BookiE connects through them; each has its own host, port, user and authentication (password, private key or ssh-agent). The up and down buttons reorder jump hosts, and the trash button removes one. A chain has at most eight hosts, and a host cannot appear twice with the same name and port.

Passwords and key passphrases of jump hosts go to Secret Service, one entry per host and per credential revision, never into `connections.json`. When a saved connection is opened for editing the form shows whether a secret is stored and never its value; leave the field empty to keep it. Typing a new value stores it under the next revision, and the replaced entry is deleted once the connection is saved. If the save fails, the new entries are removed and the old ones stay. Removing a jump host deletes its entries. The first host keeps the older per-connection entries. Each host keeps its identity across edits, so saved trust decisions and secrets stay attached to it.

The system OpenSSH client refuses saved jump hosts, so the form disables the jump host list while that client is selected and refuses a save that keeps jump hosts with it.

## Built-in SSH trust

The GUI defaults to `UnknownHostKey::Refuse` and installs a prompter. An unknown key requires explicit consent before persistence; decline/cancel must write no key. A changed key is refused. Each hop owns its own trust decision. Agentd is unattended and refuses unknown keys. Built-in known hosts are distinct from OpenSSH's `~/.ssh/known_hosts`; running system `ssh` does not populate the built-in store. Manual scenarios are listed in the [verification checklist](archive/gtk/manual-verification-0.2-features.md).

## System OpenSSH

A saved tunnel can select `client: open_ssh`. Its ControlMaster/forward lives in a private runtime directory; `StrictHostKeyChecking=ask` applies to the destination and every `ProxyJump` hop. GUI prompts explicitly and agentd declines unanswered prompts. Saved passwords/passphrases answer only a matching destination/key prompt. Jump routing comes from `~/.ssh/config`/`ProxyJump`; effective `ProxyCommand` routes are refused. Saved per-hop chains are refused for this backend. Built-in SSH supports saved chains and ssh-agent.

Inside Flatpak, selecting system OpenSSH fails with an explicit message before resolving saved SSH credentials or dispatching the database driver. The client does not switch to built-in SSH; select that backend explicitly if it is wanted. Native Linux builds can use system OpenSSH outside Flatpak. Other targets refuse this backend because BookiE cannot guarantee its child exits when BookiE stops; select the built-in SSH client instead. The executable `bookie-askpass` helper must be installed beside the app or on PATH. Debian packages install it with the application binaries.

## Daemon session cache and DuckDB flat files

A `bookie-agentd` session key includes the saved transport fields plus a digest of Secret Service secret values and SSH private-key, TLS CA, and TLS client certificate and private-key contents. Rotating any of them opens a new session. Handles already issued keep the session they hold until released. If a secret or material file cannot be read, a new open is refused instead of serving the cache.

Read-only DuckDB connections accept a database file or a selected CSV, TSV, Parquet or JSON file. A flat-file connection exposes the selected input as a view in an in-memory database. The driver pins the selected regular file, creates a private alias on the same filesystem and allows DuckDB to read only that alias; setup fails closed if pinning cannot be applied. Read-only database files open without write access and with external-file access disabled. SQL writes and read-only in-memory connections are refused. These are DuckDB-level path restrictions, not an operating-system sandbox.

## Disconnect and cancellation contracts

This section maps connection-loss and cancellation expectations to the automated tests and runner layers that own them. A server that refuses a new connection remains `ConnectionRefused`; loss of an established connection is `Disconnected`. An interrupted query is not reported as a successful partial result.

### Driver behavior matrix

| Driver | Established server loss | Recovery after restart | Cancellation result and later use |
| --- | --- | --- | --- |
| PostgreSQL | Terminated query and mid-stream backend loss return `Disconnected`; the full result fails. | The existing pool reconnects after restart. | Server cancellation returns `Cancelled`; pool and session remain usable, and cancelled transactions can roll back. Every controlled call, including metadata reads, browse pages and grid saves, asks the server to stop when its deadline passes or the caller cancels. A stop the server confirms returns `TimedOut` or `Cancelled`; a stop it cannot confirm returns `OperationOutcomeUnknown` and retires that backend. |
| MySQL | Terminated query and mid-stream loss return `Disconnected`; the full result fails. | The existing pool reconnects after restart. | Server cancellation returns `Cancelled`; pool and session remain usable. A timed-out write is stopped and the pool recovers. Every controlled call that sends a statement, including metadata reads, browse pages, grid saves and transaction starts, asks the server to stop when its deadline passes or the caller cancels. A stop the server confirms returns `TimedOut` or `Cancelled`, and a stopped grid save returns it inside the rolled-back `Transaction` error so the audit record can say rolled back; a stop it cannot confirm returns `OperationOutcomeUnknown` and closes that connection. |
| ClickHouse | Hard stop during row streaming returns `Disconnected`; graceful stop preserves the server cancellation error. | The failed connection stays retired; a fresh connection works after restart. | The query is killed server-side, returns `Cancelled`, and the same client remains usable. |
| SQL Server | Loss during a multi-result stream returns `Disconnected` with no partial result. | A fresh connection works after restart. | Queries and statements send Attention through `cancel_query`; the server's acknowledgement gives `Cancelled` or `TimedOut` and the connection or session stays usable. A missing acknowledgement, catalog read or transaction batch returns `OperationOutcomeUnknown` and retires the handle. |
| MongoDB | Loss before an operation and loss during cursor `getMore` return `Disconnected`; no partial cursor result is returned. | The existing client recovers after restart at the same mapped endpoint. | Cancellation returns `OperationOutcomeUnknown(Cancelled)`; after cancellation the same client can list collections. |
| Redis | Loss during a browse page returns `Disconnected`; the incomplete page is rejected. | A later browse through the same driver object obtains a fresh operation-local connection and returns the complete row. | Local socket cancellation returns `OperationOutcomeUnknown`; ordinary commands remain usable and interrupted browse operations do not change their database selection. |

The session policies differ by protocol, so the expected result is recorded per driver. The tests check server state or returned values where available; they do not assume that every driver can cancel a server operation or reuse a physical socket after interruption.

#### Calls that stop on the server

A driver that reports server cancellation must stop the statement on the server for every controlled call, not only for editor statements. A call that falls back to the contract's default form only stops waiting: the statement keeps running, and the pooled connection is returned while its reply is still pending.

A caller that drops a controlled call's future, for example under its own shorter timeout, instead of passing a control, stops nothing on SQLite and DuckDB: the statement keeps running, a SQLite write keeps its lock, and on DuckDB every later call waits. Use the control's deadline or token.

| Driver | State |
| --- | --- |
| PostgreSQL | Every controlled call stops on the server. `every_controlled_call_of_the_contract_has_a_stop_case` fails when the contract gains a controlled call without a stop case. |
| MySQL | Every controlled call that sends a statement stops on the server through `KILL QUERY`, on a connection and inside an interactive transaction. `every_controlled_call_of_the_contract_has_a_mysql_stop_case` fails when the contract gains a controlled call without a stop case. |
| SQLite | Every controlled call that can run unboundedly stops inside SQLite through its interrupt: queries, writes, table pages, both transaction batches, and statements inside an interactive transaction. An interrupted write ends the transaction, because SQLite rolls it back, and the transaction object refuses further statements. A transaction takes no bound parameters, so its parameterised controlled calls refuse them and otherwise run the plain controlled call. A transaction that is dropped, or whose controlled rollback passes its deadline, finishes its rollback on its own task, including when SQL text inside the transaction already ended it, so the pooled connection is never returned with a stuck transaction. The catalog reads keep the default form and are listed with the reason in `every_controlled_call_of_the_contract_is_stoppable_or_bounded_with_a_reason`, which fails when the contract gains a controlled call that is in neither list. |
| DuckDB | The same for queries, writes, table pages and both transaction batches, through DuckDB's interrupt. DuckDB has one connection, so a statement that is not interrupted blocks every later call. The catalog reads keep the default form and are listed with the reason in the matching test. |
| ClickHouse | Every controlled call that sends a statement tags it with a query id and stops it on the server through `KILL QUERY`: queries, writes, metadata reads, table pages and the sequential batch. A batch is not atomic: a stop in a later statement reports the earlier statements as applied. A stopped `ALTER ... UPDATE` or `DELETE` can still be applied, because the driver waits for the mutation and a kill only ends the wait, so that outcome is reported as unknown. The calls that send no statement are listed with that fact in `every_controlled_call_of_the_contract_has_a_clickhouse_stop_case`, which fails when the contract gains a controlled call that is in neither list. |

PostgreSQL, MySQL and SQL Server sessions are retired when an established backend is lost. A session must not reconnect transparently and present a replacement backend as the same session, because temporary tables, settings and transaction state no longer match.

### Test ownership

Run the six Docker-backed driver suites, including ignored fixtures, with:

```sh
python3 scripts/run-test-layer.py drivers
```

The runner invokes `scripts/ci-local.sh integration`, which executes the full PostgreSQL, MySQL, SQL Server, ClickHouse, Redis and MongoDB integration targets with `--include-ignored --test-threads=1`. The focused connection-loss, mid-stream, restart and server-cancellation cases are included in those targets.

Redis cancellation uses a local RESP fixture in the separate `cancellation` integration target. It is owned by the sandbox layer:

```sh
python3 scripts/run-test-layer.py sandbox
```

That layer runs `scripts/test-sandbox.sh`, which invokes the Redis cancellation target explicitly after the sandbox crate tests. MongoDB's cancellation and same-client recovery cases can be run individually:

```sh
cargo test --locked -p bookie-driver-mongodb --test integration a_lost_mongodb_server_is_reported_as_disconnected -- --ignored --exact --test-threads=1
cargo test --locked -p bookie-driver-mongodb --test integration a_cancelled_mongodb_read_leaves_the_client_usable -- --ignored --exact --test-threads=1
```

These suites are separate from the strict shared value-contract filter. A green value layer alone does not prove disconnect, cancellation, or reconnect behavior.
