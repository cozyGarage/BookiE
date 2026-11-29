# Testing

Start with the [validation playbook](validation-playbook.md) for the executable layer catalog, local commands, CI ownership, contributor handoffs and regression intake. Run-specific test records are maintained outside the public source tree.

## Executable gates

```mermaid
flowchart TD
    subgraph Tiers ["BookiE Validation Tiers"]
        Installed["Installed GTK & Wayland Suite<br/>(scripts/test-gtk-safety.sh)"]
        Keyring["Keyring & Secret Service<br/>(scripts/test-secret-service.sh)"]
        Widgets["GTK Widgets Isolated<br/>(scripts/test-gtk-widgets.sh)"]
        Release["PostgreSQL Release Fixture<br/>(scripts/test-postgres-release.sh)"]
        TLS["Driver TLS Fixture<br/>(scripts/test-driver-tls.sh)"]
        Drivers["Driver Integration (Docker)<br/>(scripts/ci-local.sh integration)"]
        Sandbox["Sandbox Integration (No DB/Display)<br/>(scripts/test-sandbox.sh)"]
        Unit["Unit Tier (nextest)<br/>(scripts/preflight.sh)"]
    end

    Unit --> Sandbox
    Sandbox --> Drivers
    Drivers --> TLS
    TLS --> Release
    Release --> Widgets
    Widgets --> Keyring
    Keyring --> Installed
```

`scripts/ci-local.sh` remains the shared local/CI entry for full, widgets and integration modes. Registrations for isolated GTK and keyring tests live in `scripts/isolated-tests.json`; zero selected tests is a failure. Each run saves its HEAD, worktree status, tracked diff digest, untracked input paths and digest, tool versions and logs under `target/quality/`. The runner hashes non-ignored untracked file paths and contents; Git-ignored build outputs are excluded. A clean tree skips the untracked scan. Reports still do not archive untracked file contents, so commit tested changes before handing them off for exact-source acceptance. Release mode does not certify package installation, Wayland, upgrade/rollback or retry-free candidate soak. See the [packaging guide](../apps/linux/packaging/README.md) and [manual checklist](archive/gtk/manual-verification-0.2-features.md).

The script harness checks selected documented Rust declarations against source and generates the gettext template in memory and fails if extraction breaks. The template (`bookie.pot`) and `POTFILES.in` are build outputs, ignored by git; run `python3 scripts/update-translations.py` to write them. The catalog check needs GNU `xgettext` and does not load GTK GIR bindings or a desktop session.

Test-layer reports are written under the ignored `target/quality/` directory. They capture the tested revision and command outcomes for local diagnosis; they are not committed run records or release evidence. Public CI results are associated with their exact source revision by the hosting service.

## What a container run proves

Database fixtures, GTK scenarios and distro-floor jobs run in containers or virtual displays. A pass there shows behavior against a disposable database; it does not establish a host connection path. Unix sockets, IPv6 loopback, desktop portals and the Secret Service can behave differently across containers and desktop sessions. Verify those paths with an installed package in the target native desktop session and follow the [manual checklist](archive/gtk/manual-verification-0.2-features.md).

## Remote lab and connection-fault checks

Use a separate BookiE profile and disposable database or dataset when checking a workstation-to-lab connection. Route only that profile through a TCP fault proxy such as Toxiproxy to test added latency, timeouts, and dropped connections. Do not use host-wide network fault rules for this; they can disrupt unrelated SSH, CI, and development traffic. The PostgreSQL release fixture already uses Toxiproxy for deterministic proxied-path tests.

A proxy fault checks BookiE's response to a broken network path; it does not test cluster election or replication. Test real failover only in an isolated cluster using its documented failover procedure. A write whose response is lost may already have committed, so verify the stored result and ensure reconnect does not replay it. Keep such checks on disposable data.

## Why value tests extend beyond the driver

Value tests cover the path from the native driver through each relevant consumer, such as result display, grid editing, parameter binding, and export. Driver decoding alone cannot show that later code preserves the value. JSON or formatted text can display a value while hiding distinctions such as BSON integer width, exact decimal precision, or SQL `NULL` versus an empty value. A correct-looking display alone does not establish round-trip fidelity.

The PostgreSQL snapshot export fixture runs in the consumers layer. It checks concurrent changes, cancellation, per-table limits and publication without replacing a file created during export. Drivers without a verified snapshot path are refused by multi-table export.

The [data-integrity suite](data-integrity.md) is the server-refereed corpus for these values: each case is stored with the engine's own SQL, rendered by the server and compared with what BookiE reads through its governed routes.

[ADR 0007](decisions/0007-type-and-value-preservation.md) defines the outcomes: exact typed support, exact text fallback, explicit refusal, or untested. This is a data-correctness contract, not a requirement for one universal cross-engine type system. Use the selected case and its concrete consumer to decide what must be proven.

## Test runner

The sandbox tier selects `--test '*'` so every integration target in its crate list is discovered, including new files. Library and binary unit tests belong to the unit tier; Cargo's broader `--tests` flag also selects those targets and would execute them twice.

The unit and sandbox tiers run under [cargo-nextest](https://nexte.st), one process per test. `scripts/ensure-nextest.sh` downloads the pinned release and verifies its SHA-256. `.config/nextest.toml` disables retries so flaky tests fail instead of passing on a hidden retry, and stops a test that runs for five minutes. Driver, release, GTK and keyring tiers remain on `cargo test`. Shared database fixtures require explicit ownership and isolation before they can run one process per test. GitHub `Build Linux` and Forgejo `lab-ci` run the same required job graph and test layers; provider-specific setup differs for hosted images, runner labels and artifact actions. The GTK app unit tier (`bookie-app` library and binary targets) is part of `unit`. `scripts/ci-local.sh full` remains the single local workspace gate. Doc tests are not part of these tiers.

`apps/gpui` is its own workspace, so it has its own `apps/gpui/.config/nextest.toml`. Tests that open a SQLite fixture or a live session run in the `sqlite-live` group, at most four at a time, and a test that runs for two minutes is stopped. CI runs the GPUI tests with `--profile ci`, which writes `target/nextest/ci/junit.xml`, keeps it as an artifact when the job fails, and retries only the live, save and transaction UI tests up to twice. Such a retry shows as flaky in the summary. Run the same profile locally with `scripts/gpui-cargo.sh nextest run --profile ci`.

Container images are not part of that retry rule: a dropped image download is not a flaky test. Before running a test group that uses containers, use `scripts/prepull-test-images.sh <group>` to fetch the images listed for it in `ci/test-images.txt`. Each group must list exactly the images its tests start, including the default image a testcontainers module uses when a test sets no tag; `scripts/tests/test_prepull_test_images.py` fails when a group and its tests differ. When you add a fixture or change an image tag, update the group in the same change.

## Local checks and fixtures

Select Cargo test targets deliberately: `bookie-app` puts UI and service tests in the `bookie_app` library, while `agentd` has library, binary and integration tests. DuckDB is part of the default workspace gate; its integration tests run with the other drivers. Contributor lint and test-target rules live in [AGENTS.md](../AGENTS.md).

DuckDB's bundled engine is compiled from C++ by `libduckdb-sys`. On Linux, `cc-rs` can route those compiler invocations through `sccache` when `RUSTC_WRAPPER` names the installed `sccache` executable. For repeated builds, set `RUSTC_WRAPPER=sccache` and keep the sccache directory between runs. Matching C++ compilation units can then be reused when DuckDB's source, compiler, and build flags are unchanged, even if Rust application code changes or Cargo uses a fresh target directory. Cargo still performs the final link for each build, and a DuckDB source, compiler, or flag change requires the affected units to compile again.


`scripts/test-harness.sh` checks `apps/linux/packaging/THIRD_PARTY_NOTICES.md` with `cargo-about`, and it takes that tool from `scripts/ensure-cargo-about.sh` the same way: the pinned 0.9.2 release, its SHA-256 checked, cached beside nextest. It ignores any `cargo-about` already on `PATH`, because the notices are generated by that exact version and another one produces different license text. Arch's packaged 0.8.4, for example, makes the check report the notices as stale when they are not. On a machine other than x86_64 Linux, install 0.9.2 yourself and set `CARGO_ABOUT` to it.

Locally, `scripts/test-harness.sh` is faster than it is in CI. It runs the script tests one file per process in parallel (`scripts/run-script-tests.py`, jobs from `BOOKIE_SCRIPT_TEST_JOBS`, at most 8 by default) and reruns any file that failed in parallel once, alone, naming it, so a timing-sensitive test that only fails under load is visible and not hidden. It also skips the license-notice check when the hash of the files that check reads matches a run that already passed on this machine, using a marker under `~/.cache/bookie-tools`. The hash covers every `Cargo.toml` and `Cargo.lock`, every license, copying and notice file, `rust-toolchain` and `.cargo/config` files, `about.toml`, `deny.toml`, the notice file, the script and the `cargo-about` version. A new kind of input to that check has to be added to `input_digest`, or the check stays skipped for it. When `CI`, `GITHUB_ACTIONS`, `GITEA_ACTIONS` or `FORGEJO_ACTIONS` is set the harness runs the serial `unittest discover` and the uncached notice check, as before. Set `BOOKIE_SERIAL_SCRIPT_TESTS=1` to run the serial command locally.

### Running one driver's Docker suite

`bash scripts/run-driver-group.sh <driver>` runs one driver's integration target, and its conformance target when the driver has `tests/conformance.rs`, the way CI does: it pulls that driver's pinned images, runs the targets with `--include-ignored --test-threads=1`, and removes the containers it started. `<driver>` is one of `mssql`, `mysql`, `postgres`, `clickhouse`, `mongodb`, `redis`, `cassandra`, `duckdb` or `oracle`. `core`, `analytics` and `extended` run the three CI groups.

Prefer it to a plain `cargo test` for a whole suite. The PostgreSQL and MySQL fixtures share one server and reset its database between tests only when all of these hold: `BOOKIE_TEST_RUN_ID` is set (the script sets it, together with the cleanup that goes with it), the run uses `--test-threads=1`, and it has no test-name filter. Otherwise every test starts its own container. On one machine the full PostgreSQL target took 256 to 274 s with the shared server and 811 s without it. A filtered run always starts one container per test, about 2 to 3 s each, which is the right trade for a handful of tests. If you set `BOOKIE_TEST_RUN_ID` yourself, remove the containers afterwards with `python3 scripts/cleanup-testcontainers.py <id>`.

## Optional features and ignored tests

JSON and Parquet extensions are bundled; tests disable extension installation/loading when checking availability. Flat-file tests cover CSV/TSV/JSON/Parquet, quoted filenames and malformed/missing files. The ignored-test inventory records each declaration, prerequisite and activation layer. It is generated rather than committed; the harness rejects unmapped tests or stale isolated-test registrations.

## Unit tests

Place focused tests beside the Rust module under `#[cfg(test)]`. Pure parsing, SQL generation, policy, mapping, persistence, and state-transition behavior should be tested without GTK where possible.

Driver value fixtures can live in `tests/support/value_contracts.rs` as modules of `tests/integration.rs`. Keep the module declaration in that target: support files are not independent Cargo test targets. PostgreSQL and MySQL use this layout; SQL Server unit tests live in `src/tests.rs` under `#[cfg(test)]`. Run the ignored-test inventory generator after moving tests so its links stay correct.

The full `--lib --bins` command builds and runs tests from library crates and binary crates. Application service and UI logic tests are included through the `bookie_app` library target.

## Contract guardrails

A guardrail test pins a contract that other code relies on but that no feature test exercises on its own, so a refactor cannot break it silently. Each one names the invariant it protects, and each was checked by injecting the regression it guards against and watching it fail. When a guardrail fails, the change broke the contract: fix the change, not the test. Weakening or removing a guardrail needs the owner of the contract (the ADR or the maintainer) to agree in the pull request.

| Contract | Test | Where |
| --- | --- | --- |
| A finished call, successful or failed, never cancels its caller's operation control, so the next statement can reuse it | `a_finished_call_leaves_the_callers_token_usable_for_the_next_call` | `crates/core/src/operation.rs` |
| A completed call never asks the server to stop it | `a_completed_operation_never_dispatches_server_cancellation` | `crates/core/src/operation.rs` |
| A cancel after dispatch is an unknown outcome, never a clean cancel | `a_cancel_after_dispatch_is_an_unknown_outcome_not_a_clean_cancel` | `crates/core/src/operation.rs` |
| Guarded queries, writes and transactions leave the caller's control usable, after success or failure | `guarded_calls_leave_the_callers_control_usable_for_the_next_statement`, `a_failed_guarded_call_never_cancels_the_callers_control` | `crates/policy/src/guard_tests_passthrough.rs` |
| The guard cancels the caller's token only when the approval deadline passes | `an_approved_controlled_write_never_cancels_the_callers_token` | `crates/policy/src/guard_tests_gating.rs` |
| Every controlled call of the driver contract has a PostgreSQL stop case, so a new call cannot skip the server stop | `every_controlled_call_of_the_contract_has_a_stop_case` | `crates/drivers/postgres/tests/support/server_stop_class.rs` |
| A stopped PostgreSQL call asks the server to stop and never returns an uncertain backend to the pool | `a_stopped_call_asks_postgres_to_stop_and_retires_the_uncertain_backend`, `a_save_stopped_while_it_waits_for_a_lock_is_rolled_back_on_the_server`, `a_browse_page_stopped_behind_a_table_lock_leaves_no_waiting_backend` | `crates/drivers/postgres/tests/support/server_stop_class.rs` |
| Every controlled call of the driver contract is either stopped inside SQLite or listed as bounded with a reason, and a stopped call leaves the connection usable and writes nothing | `every_controlled_call_of_the_contract_is_stoppable_or_bounded_with_a_reason`, `a_call_stopped_by_its_deadline_is_stopped_inside_sqlite_and_leaves_the_connection_usable`, `a_caller_cancel_stops_a_checked_batch_and_nothing_is_written` | `crates/drivers/sqlite/tests/support/server_stop_class.rs` |
| A SQLite transaction whose write was interrupted is ended, so a later statement cannot run on its own and commit; one whose read was interrupted stays usable | `a_stopped_write_in_a_sqlite_transaction_ends_the_transaction`, `a_stopped_read_in_a_sqlite_transaction_leaves_the_transaction_usable`, `a_checked_batch_still_commits_and_still_refuses_a_row_that_changed`, `a_sqlite_transaction_refuses_bound_parameters_without_running_anything` |
| A SQLite transaction or batch stopped by an interrupt leaves its pooled connection clean: SQLite has already rolled the transaction back, so the next transaction starts with `BEGIN`, a rollback really ends it, and acknowledged writes are visible to another connection | `a_stopped_write_in_a_sqlite_transaction_leaves_the_pool_clean_for_later_transactions`, `a_stopped_batch_leaves_the_pool_clean_for_later_transactions`, `a_stopped_unchecked_batch_leaves_the_pool_clean_for_later_transactions`, `a_write_that_cannot_be_interrupted_in_time_leaves_the_pool_clean_once_it_ends`, `a_transaction_ended_by_its_own_text_leaves_the_pool_clean` | `crates/drivers/sqlite/tests/support/server_stop_class.rs` | `crates/drivers/sqlite/tests/support/server_stop_class.rs` |
| Every controlled call of the driver contract is either stopped inside DuckDB or listed as bounded with a reason, and a stopped call leaves the single connection usable and writes nothing | `every_controlled_call_of_the_contract_is_stoppable_or_bounded_with_a_reason`, `a_call_stopped_by_its_deadline_is_stopped_inside_duckdb_and_leaves_the_connection_usable`, `a_caller_cancel_stops_a_checked_batch_and_nothing_is_written`, `a_checked_batch_still_commits_and_still_refuses_a_row_that_changed` | `crates/drivers/duckdb/tests/support/server_stop_class.rs` |
| Every controlled call of the driver contract has a ClickHouse stop case or is listed as sending no statement, and a stopped call sends a `KILL QUERY` naming the query id it started | `every_controlled_call_of_the_contract_has_a_clickhouse_stop_case`, `a_stopped_call_asks_clickhouse_to_kill_the_query_it_started` | `crates/drivers/clickhouse/tests/support/server_stop_class.rs` |
| A ClickHouse page read stopped by its deadline is killed on the server, and the controlled metadata, page and batch calls still return their data | `a_page_read_stopped_by_its_deadline_is_killed_on_the_server`, `a_controlled_clickhouse_batch_and_metadata_still_return_their_data` | `crates/drivers/clickhouse/tests/support/server_stop_class.rs` |
| Every controlled call of the driver contract has a MySQL stop case, and a call listed as sending no statement sends none | `every_controlled_call_of_the_contract_has_a_mysql_stop_case`, `a_stopped_call_asks_mysql_to_stop_and_retires_the_uncertain_connection` | `crates/drivers/mysql/tests/support/server_stop_class.rs` |
| A PostgreSQL transaction whose write or rollback was abandoned never returns to the pool open, so a later transaction cannot commit that write. The driver relies on two layers: the transaction closes its connection on drop, and the pool's release hook runs `DISCARD ALL`, which fails inside a transaction | `an_abandoned_postgres_write_and_rollback_never_leave_an_open_transaction_on_the_pool`, `an_abandoned_controlled_postgres_write_never_leaves_an_open_transaction_on_the_pool` | `crates/drivers/postgres/tests/support/server_stop_class.rs` |
| A PostgreSQL batch stopped while its commit runs, held by a slow deferred trigger, is reported `TimedOut` and nothing is applied, so a bare cancel error from the commit is correctly "not applied" | `a_batch_stopped_while_its_commit_runs_is_not_applied` | `crates/drivers/postgres/tests/support/server_stop_class.rs` |
| A MySQL save stopped behind a lock is rolled back on the server, and a controlled transaction still begins, writes and ends | `a_mysql_save_stopped_while_it_waits_for_a_lock_is_rolled_back_on_the_server`, `a_controlled_mysql_transaction_begins_writes_and_ends`, `a_write_in_a_mysql_transaction_stopped_behind_a_lock_leaves_the_transaction_usable` | `crates/drivers/mysql/tests/support/server_stop_class.rs` |
| A MySQL transaction whose statement or ending was abandoned never returns to the pool open, so a later transaction cannot commit its write | `an_uncertain_write_in_a_mysql_transaction_is_never_committed_later` | `crates/drivers/mysql/tests/support/server_stop_class.rs` |
| A completed MCP HTTP request delivers its response and never cancels | `a_completed_http_request_delivers_its_response_and_never_cancels` | `crates/mcp/src/server.rs` |
| An expired MCP token never authenticates | `an_expired_token_is_refused` | `crates/mcp/src/tokens.rs` |
| Only the token hash is stored; the plaintext never reaches the token file or Debug output | `the_token_file_and_debug_never_hold_the_plaintext` | `crates/mcp/src/tokens.rs` |
| Every MCP tool refuses a connection outside a non-empty allowlist before opening one | `every_tool_refuses_a_connection_outside_a_nonempty_allowlist` | `crates/mcp/tests/enforce_policy.rs` |
| The MCP HTTP body is bounded by the same limit as stdio | `an_http_body_over_the_request_limit_is_refused` | `crates/mcp/src/server.rs` |
| MCP tool JSON payloads stay within their encoded byte limit, across truncation and result sets | `escaped_text_does_not_exceed_the_serialized_tool_response_budget`, `response_budget_keeps_a_prefix_across_result_sets_and_marks_each_cut` | `crates/mcp/src/response_budget.rs`, `crates/mcp/tests/response_bytes.rs` |
| Every audited read ends in exactly one terminal outcome, on success and failure, controlled or not | `every_audited_read_ends_in_exactly_one_terminal_outcome`, `no_read_under_a_cancelled_control_writes_two_outcomes` | `crates/policy/src/guard_tests_passthrough.rs` |
| An undecodable value stays visible and distinct from NULL in every export format and in copy; SQL export refuses it | `value_contract_every_export_keeps_undecodable_distinct_from_null` | `crates/core/src/export/stream_tests.rs` |
| Every driver that joins the shared suite refuses writes on a read-only connection and keeps its rows, and returns NULL, empty text and integers beyond 2^53 unchanged | `conformance_*` | `crates/drivers/shared/tests/conformance.rs`, run by `crates/drivers/sqlite/tests/conformance.rs` and `crates/drivers/duckdb/tests/conformance.rs`, and on real PostgreSQL 16, MySQL, ClickHouse and SQL Server containers by `crates/drivers/{postgres,mysql,clickhouse,mssql}/tests/conformance.rs` (docker) |
| A key-value driver reports exact values, key types, TTL and complete browse pages, and a read-only connection keeps its keys (the Redis driver does not refuse writes itself, so that case checks reads only) | `keyspace_conformance_*` | `crates/drivers/shared/tests/keyspace_conformance.rs`, run on a real Redis 7.4 container by `crates/drivers/redis/tests/conformance.rs` (docker) |

Add a row here when you add a guardrail.

## Storage tests

Storage tests use temporary directories and explicit file paths for JSON and audit behavior. Query-history tests use SQLite. The Secret Service round-trip test is ignored by default because it needs a keyring. `scripts/test-secret-service.sh` always creates an isolated D-Bus/keyring session, even when invoked from a desktop session. It first runs the `keyring-fresh` tests against a keyring daemon that has no default collection yet (reading or deleting a missing password must not create one), then unlocks a test keyring for the `keyring` tests.

Tests that change XDG environment variables must avoid racing with other tests. Prefer internal functions that accept a path when the module already provides them.

Certificate rejection tests open and ping a trusted control before testing the rejected configuration, then require a TLS error or explicit certificate-verification reason. MySQL unwraps rustls verification details from SQLx I/O errors so rejected certificates retain the TLS classification. Wrong-authority cases exercise both verifying modes across all six TLS fixture drivers; fixture outages and authentication errors cannot stand in for certificate rejection.

The `VerifyCa` hostname matrix records current behavior when the server presents a certificate signed by the configured CA but the connection uses an IP address or an SSH tunnel with a mismatched service identity:

| Engine | `VerifyCa` checks the hostname | Wrong identity by IP and through SSH |
| --- | --- | --- |
| PostgreSQL | No; CA chain only | Accepted |
| MySQL / MariaDB | No; CA chain only | Accepted |
| MongoDB | Yes; the TLS client has no CA-only mode | Rejected |
| Redis | Yes; the TLS client has no CA-only mode | Rejected |
| ClickHouse | Yes; rustls verifies the server name | Rejected |
| SQL Server | Yes; Tiberius verifies the configured server name | Rejected |

`verify_ca_hostname_behavior_by_ip_matches_each_tls_engine` and `verify_ca_hostname_behavior_through_ssh_matches_each_tls_engine` in `tests/driver-tls/tests/verify_ca_hostname.rs` pin this table with real servers. SQLite and DuckDB use local files, and Cassandra and Oracle do not currently implement TLS, so they have no hostname result in this matrix.

Run the driver TLS fixtures with `bash scripts/test-driver-tls.sh`. The tier checks service identity through the built-in SSH tunnel for every TLS fixture driver and refuses invalid certificates without plaintext fallback.

SQL Server Kerberos is an opt-in local fixture because its Samba AD domain controller needs privileged Docker execution. Run `bash scripts/test-mssql-kerberos.sh` to verify a real Kerberos ticket, SQL Server service keytab, SPN refusal, and `VerifyFull` TLS through the BookiE driver. The fixture uses Samba AD DC and does not replace a Windows AD lab.

## Real-driver integration tests

Run all configured Docker suites with:

```bash
./scripts/ci-local.sh integration
```

This gate also runs the MCP MongoDB Extended JSON target and PostgreSQL policy session rollback/commit regressions. The app parser, typed grid-edit and mixed BSON metadata contracts need GTK build libraries as well as Docker:

```bash
python3 scripts/run-test-layer.py app-server
```

The exact driver list and supplementary targets are owned by [`ci-local.sh::run_integration`](../scripts/ci-local.sh). It includes six network drivers, MCP BSON, policy PostgreSQL sessions, Unix sockets and SSH. Reuse that script rather than a copied list that can omit newly registered targets.

To find UI-thread stalls while profiling or testing by hand, set `BOOKIE_UI_STALL_MS=50` (any positive number of milliseconds). The app then logs a `UI thread stalled` warning with the stall length whenever the GTK main loop is late by at least that long. It is off by default and logs no content. It reports that a stall happened, not its cause; pair it with a profiler.

The synthetic SQL completion benchmark measures catalog sizes and script sizes at early, middle and end cursor positions:

```bash
cargo run --release -p bookie-app-services --example completion_benchmark
```

It reports host lookup timings without GTK rendering, database access or catalog loading. Use repeated fresh processes for comparisons; these numbers do not establish interactive GTK latency.

Every clickable control on the SQL editor screen must have a registered keyboard path in `apps/linux/app/tests/keyboard_paths.py`: a shortcut, a menu entry, a tab stop, or a `gap:` entry naming what is missing. The GTK scenario `sql_editor_clickables_all_have_a_keyboard_path` fails when a new button appears without an entry. Add an entry rather than widening a pattern.

Disposable PostgreSQL fixtures use tmpfs and disable `fsync`, `synchronous_commit` and `full_page_writes`. MySQL and MariaDB use tmpfs and disable transaction-log, doublewrite and binlog syncing; SQL Server uses tmpfs with writable permissions for its non-root service account. Lost-ack, crash and restart cases use durable containers so they still exercise persistent storage. The Docker tests assert the database settings and mounted filesystem.

These tests require Docker or a compatible Podman API socket. Keep each container handle alive for the full test because dropping it stops the container.

PostgreSQL integration coverage includes controlled cancellation and timeout against a real server. The tests confirm the query appears in `pg_stat_activity`, trigger cancellation or a deadline, confirm the query leaves server activity, and verify that the pool remains usable. Transaction cancellation is followed by rollback and a data check.

## PostgreSQL release fixture

Run the PostgreSQL release fixture with:

```bash
./scripts/test-postgres-release.sh
```

The script generates fixture certificates and SSH keys, starts PostgreSQL 16 with TLS, an OpenSSH bastion, and Toxiproxy, builds the `bookie-askpass` helper, verifies that agentd refuses an unknown system OpenSSH host key before allowing a guarded PostgreSQL query, then runs `bookie-release-tests` with `--include-ignored --test-threads=1`. Only Toxiproxy publishes host ports, so the database is reachable through the proxied path or the bastion and either path can be cut during a test.

The suite verifies certificate hostname and authority checks, tunnelled access to a database with no published port, that a tunnelled `VerifyFull` verifies the original database hostname while a TCP-forwarded one refuses to verify the local dial address, read-only denial of data-changing CTEs and administrative functions, batch and interactive rollback, activity and blocking-lock queries, and direct and SSH reconnect.

Driver-only PostgreSQL catalog profiles use the release-test examples `column_metadata_benchmark` and `catalog_listing_benchmark`. They emit one JSON object per sample and create and remove their own schema in the disposable fixture. Start a uniquely named fixture project and build the examples:

```bash
bash tests/fixtures/postgres-release/generate-materials.sh
docker compose --project-name bookie-meta-profile --project-directory tests/fixtures/postgres-release -f tests/fixtures/postgres-release/docker-compose.yml up -d --build --wait --wait-timeout 300
export BOOKIE_FIXTURE_POSTGRES_RELEASE=1
export BOOKIE_FIXTURE_MATERIALS="$PWD/tests/fixtures/postgres-release/materials"
cargo build --release --locked -p bookie-release-tests --example column_metadata_benchmark --example catalog_listing_benchmark
```

Run `target/release/examples/column_metadata_benchmark 1024 rich` or `target/release/examples/catalog_listing_benchmark 5000`. These measurements cover driver calls and decoding, not GTK sidebar construction, accessibility or painting. Stop only the fixture project started for the profile:

```bash
docker compose --project-name bookie-meta-profile --project-directory tests/fixtures/postgres-release -f tests/fixtures/postgres-release/docker-compose.yml down --volumes --remove-orphans
```

`tests/fixtures/postgres-release/README.md` documents the topology, generated materials, and `BOOKIE_FIXTURE_KEEP_UP=1` for keeping the containers running.

The CPU-only `bookie-app-services` sidebar search benchmark measures tree construction and repeated filtering separately from GTK and database access:

```bash
BOOKIE_SIDEBAR_PROFILE_OUTPUT="$PWD/target/quality/sidebar-search-5000.jsonl" \
  cargo bench --locked -p bookie-app-services --bench sidebar_search -- 5000
BOOKIE_SIDEBAR_PROFILE_OUTPUT="$PWD/target/quality/sidebar-search-50000.jsonl" \
  cargo bench --locked -p bookie-app-services --bench sidebar_search -- 50000
```

It runs 101 samples for a specific match, a schema-prefix match, and a broad match. The output includes the number of visible nodes and median/p95 time in nanoseconds. It measures the tree algorithm only; use the GTK profile below to measure GTK model readiness, created list-item objects and accessibility.

The opt-in GTK scenario `postgres_sidebar_catalog_profile` measures connected-window availability, sidebar model readiness, search-filter accessibility, tree-model construction time, created `GtkListView` item objects, UI-thread stalls, and app process memory before and after loading a synthetic catalog. Its JSON also reports estimated active-sidebar and session-catalog payload bytes separately from RSS/PSS, using metadata struct sizes and string capacities; these estimates omit collection allocations, GTK objects and allocator overhead. It enables the existing 16 ms UI-stall monitor and samples the model and item-object metrics before the search measurement. Start a disposable PostgreSQL database containing the named target table, then run:

```bash
BOOKIE_GTK_POSTGRES_PORT=15432 \
BOOKIE_GTK_CATALOG_TARGET=profile_schema_0001.profile_table_00001 \
BOOKIE_GTK_CATALOG_TABLES=1000 \
BOOKIE_GTK_PROFILE_OUTPUT="$PWD/target/quality/sidebar-catalog.json" \
BOOKIE_GTK_SCENARIO=postgres_sidebar_catalog_profile \
bash scripts/test-gtk-safety.sh
```

`BOOKIE_GTK_CATALOG_TARGET` must use the schema-qualified accessible row name. The scenario searches for this row after measuring the unfiltered model. The memory sample is the BookiE process RSS/PSS and private pages; the GTK scenario runs with AT-SPI enabled, so compare runs under the same test environment. The connected-window timing is an accessibility-observed window-title milestone, not a native presentation timestamp. This is an end-to-end GTK measurement and is separate from the driver-only catalog benchmark above.
The app logs the sidebar node count, tree-model construction time and number of list-item objects created by the factory at debug level; the GTK scenario records these values in its JSON output.

The opt-in `postgres_multi_table_export_writes_each_selected_table` scenario exercises the GTK selection, folder chooser, row limit, completion message and CSV output against PostgreSQL. Use a disposable `bookie_test` database containing exactly two public tables, `export_alpha` and `export_beta`, each with a single `value text` column. Insert two `alpha` rows into the first and two `beta` rows into the second; row order is unspecified. Supply its port and password through `BOOKIE_GTK_POSTGRES_PORT` and `BOOKIE_GTK_POSTGRES_PASSWORD`, then run with `BOOKIE_GTK_MULTI_TABLE_FIXTURE=1` and `BOOKIE_GTK_SCENARIO=postgres_multi_table_export_writes_each_selected_table`. The test exports into its isolated temporary home; do not point this fixture at a real database.

## Local PostgreSQL smoke test

For a PostgreSQL server you already run:

```bash
./scripts/smoke-postgres.sh
```

The ignored smoke test creates and drops `bookie_smoke_items`. Use a disposable database. Configure another target with `SMOKE_PG_HOST`, `SMOKE_PG_PORT`, `SMOKE_PG_USER`, `SMOKE_PG_PASS`, and `SMOKE_PG_DB`.

For the deterministic direct Unix-socket fixture:

```bash
./scripts/test-postgres-socket.sh
```

It exposes a PostgreSQL 16 socket directory from a disposable container and verifies query, write, pre-dispatch cancellation, close, and reconnect without opening a TCP database port.

For the backup and restore runner:

```bash
./scripts/test-pg-dump.sh
```

It runs `pg_dump` and `pg_restore` from the `postgres:18-alpine` image through wrappers, so the host needs Docker but no PostgreSQL client. Set `BOOKIE_PG_DUMP_IMAGE` to test another client version.

## Manual verification

The [manual checklist](archive/gtk/manual-verification-0.2-features.md) records installed GTK workflows and layouts that need visual acceptance. Unit and widget tests do not establish installed desktop behavior. Keep run results in private verification records.

The [GPUI app](../apps/gpui/README.md) has its own tests. Run them when changing it; headless tests do not replace installed accessibility, packaging or database acceptance. On GitHub, the `gpui` layer runs in the Linux gate; [gpui-macos.yml](../.github/workflows/gpui-macos.yml) also builds and tests `apps/gpui` on macOS when that tree changes. The GTK frontend is historical and receives security, data-integrity and release-blocking fixes. GPUI becomes the supported primary release only after the gate in [ADR 0058](decisions/0058-gpui-primary-gtk-historical.md) passes.

## Regression case selection

Select regressions from the changed behavior and current known defects. Failure reports are hypotheses, not confirmed product defects. Trace the matching code path and reproduce a candidate against current source before changing code.

## File-size guard

`scripts/check-file-size.sh` enforces the Rust source limits recorded in `baselines/file-size-baselines.txt`:

| Limit | Lines | Result |
|---|---:|---|
| Limit | 5000 | Unlisted files fail |
| Ratchet | Recorded maximum | A listed oversized file may not grow past its baseline |

Lower a baseline in the same change when an oversized file shrinks.

When inline unit tests push a production module over the limit, move them to a sibling `tests.rs` and declare it with `#[cfg(test)] mod tests;`. Import the parent with `use super::*;` so private behavior stays directly testable without carrying the test bodies in the production file.

## Test design rules

Rules that earlier audits paid for. Each one names the failure it prevents. The test layers and gates are in the [validation playbook](validation-playbook.md) and this page.

### Ownership and execution

- **An ignored or isolated test has an owner.** Registering it in the inventory is not enough: a job must run it. When adding or auditing an `#[ignore]` test, name the script and CI job that executes it, and keep a workflow regression that fails if the runner is disconnected.
- **A green workflow proves only its own scope.** A packaging run that builds both profiles and runs no regression suite says nothing about behaviour. Say which suite ran when quoting a result.

### Runners and evidence parsers

- **A runner test must reject wrong input.** Cover a wrong test name, repeated output, an ignored count, a nonzero exit and a registration that never ran.
- **Parse stdout and stderr separately.** Retain both; parse only the test's stdout. Driver and graphics diagnostics can interleave with unfinished lines and break a strict parser.
- **Never mark an unavailable path as passed.** If raw evidence is missing, retrieve the exact-SHA artifact or rerun the gate. A hash cannot recover missing output, and a passing diagnostic probe is not a passing regression.

### Oracles and assertions

- **A parser is not its own oracle.** Testing a lexer or decoder only against itself hides shared mistakes. Take expected values from the engine or another independent source ([ADR 0007](decisions/0007-type-and-value-preservation.md)).
- **Assert concrete boundaries and both branches.** Mutation checks exposed symbolic constants in assertions and tests that exercised only one branch. Use the literal boundary value, and test the refusal as well as the accepted case.
- **Unviable mutants are not catches.** A mutant that does not compile is neither a coverage success nor an equivalent mutant; report it separately, and report a missing mutation report as unavailable, not as zeros.
- **A negative test proves a trusted control first.** For TLS and similar failures, show the same setup succeeds, then assert the specific error. `is_err()` lets an unrelated failure pass.
- **Test the race, not only the error.** For cancellation and similar features, cover caller drop, a deadline during dispatch, a delayed stop after completion, a transport failure, pool reuse and shutdown, and assert the server's behaviour as well as the returned error ([ADR 0005](decisions/0005-server-side-cancellation.md)).

### Escaping and decoding

- **Every dialect's literal rendering needs a hostile-value test.** A rendered INSERT that escaped only quotes let a value ending in a backslash close the literal early on MySQL and ClickHouse, and MySQL evaluated the rest as SQL. Test backslashes, quotes and each dialect's escape modes against a real server.
- **Fix a loss at its source, not by accepting the symptom.** Every SQLite column with no declared type once decoded as NULL, so expressions such as `count(*)` showed an empty cell (same record). Do not make a test pass by treating the empty result as expected.

### Changing a test or guard

- **Do not delete a test that pins a wrong expectation.** Amend it, and say in the commit why the expectation changed. Write the failing regression first. Crate-boundary checks must keep permitted dev edges (driver to policy) distinct from forbidden GUI edges.
- **Weakening a contract guardrail needs the contract owner's agreement** ([AGENTS.md](../AGENTS.md)).

## CI checks

This page summarizes the contributor-facing CI contract. Test tiers and local commands are listed in the [validation playbook](validation-playbook.md#ci-tiers).

Required pull-request checks apply to the exact proposed commit. Passing a fast check does not certify test tiers it did not run. A skipped, pending or failed required check is not a pass. Maintainers confirm acceptance and handle merging.

CI results apply only to the source revision they tested. Keep fixtures and test inputs isolated, and include any needed test or workflow changes in the pull request.

### Nightly workflow

`.forgejo/workflows/nightly.yml` runs every night at 23:00 UTC (`schedule`) and can also be started with `workflow_dispatch`.

A first `plan` job runs `scripts/ci-nightly-plan.py` and every other job reads its result. The planner looks up the last green nightly through the Forgejo API using `FORGEJO_API` and `FORGEJO_TOKEN`; if the API URL is missing or the lookup fails, the nightly runs everything planned for the weekday. It skips the run when nothing changed since then or only Markdown, `docs/` or `changelog.d/` changed. Unit-tier coverage runs every night, Docker driver coverage and mutation shards rotate by weekday, and Sunday runs everything. Mutation for a crate with a baseline in `baselines/mutants/` is limited to its changed files.

- Edit the rotation in the tables at the top of `scripts/ci-nightly-plan.py`; `scripts/tests/test_ci_nightly_plan.py` fails when a driver or mutation shard is missing or repeated.
- Every matrix runs at most `MAX_PARALLEL` jobs (3) at a time. The workflow repeats the number as a literal, and `scripts/tests/test_ci_workflow.py` fails if the two differ. Jobs run in stages (coverage, Docker, mutation, then the Sunday extras), so the nightly holds at most three runners.
- Time budget, as the sum of each stage's job timeouts, which the planner checks: weeknights 7 hours, Sunday 16 hours. A new nightly cancels the one still running for the same ref.
- Runner use: the nightly may hold at most 7 of the 15 runners (50%) at once. Its jobs use `runs-on: ${{ vars.NIGHTLY_LABEL || 'any-host' }}`, so they run on any `any-host` runner until the variable is set. The widest stage is 5 jobs, and a contract test fails if the stages sum to more than 7.
- To confine the nightly to a reserved set: label 7 runners `nightly` in the Forgejo runner settings, then set the repository variable `NIGHTLY_LABEL` to `nightly`. Set the variable only after the runners carry the label, because a job that asks for a label no runner has waits and is cancelled.
- Dispatch with `full` to run everything, or with `plan_only` to print the plan in the `plan` job log and start nothing else.

## Other test documents

- [Validation playbook](validation-playbook.md) (executable layer catalog and required checks)
- [Historical GTK tests](archive/gtk/testing-gtk.md)
- [Historical GTK manual verification](archive/gtk/manual-verification-0.2-features.md)
- [Data-integrity suite](data-integrity.md)

## Recording classification expectations

Run `BOOKIE_RECORD=1 cargo test -p bookie-policy --test classification_corpus` to record intentional classification changes. Review the diff before committing. Recording is refused when `CI` is set; more than 20 changed lines additionally require `BOOKIE_RECORD_FORCE=1`.


## GTK grid abort diagnosis

On a disposable Debian testing desktop with GDB installed, point `BOOKIE_GTK_BINARY`
at the installed candidate. Run the affected scenarios with retries disabled:

```bash
BOOKIE_GTK_NATIVE_BACKTRACE=1 BOOKIE_GTK_SCENARIO_RETRIES=0 BOOKIE_GTK_SCENARIO=active_cell_edit_escape_cancels_uncommitted_text,paste_past_the_loaded_rows_changes_nothing BOOKIE_GTK_BINARY=/usr/bin/bookie bash scripts/test-gtk-safety.sh
```

For the CI-built Debian fixture, use the same environment variables with
`DISTRO_FLOOR_PACKAGE` set to the source-pinned package and run
`bash scripts/test-distro-floor.sh debian:testing`. That disposable container
installs GDB only in diagnostic mode.

Repeat under the same package and record its source SHA and checksum. If the
inferior stops on a signal, the captured application log includes native thread
stacks. Attach the sanitized stack and failing scenario to issue #4271. A clean
soak does not establish the cause of the intermittent failure.
