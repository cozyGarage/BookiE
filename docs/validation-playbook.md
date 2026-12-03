# Validation playbook

Use this page to select checks and hand off work. The executable catalog is [test-layers.json](../scripts/test-layers.json). [Testing](testing.md) describes fixtures. A green layer certifies only its named scope.

## Current desktop target

New product work targets GPUI ([ADR 0058](decisions/0058-gpui-primary-gtk-historical.md)). GTK toolkit requirements apply only to historical `apps/linux/` builds and are recorded in the [packaging archive](archive/gtk/platforms-packaging.md) ([ADR 0021](decisions/archive/0021-toolkit-floor.md)).

## Start here

Run commands from the repository root with the toolchain required by the repository.

### Local pre-push gate

For a single broad release-style run, use:

```bash
bash scripts/ci-local.sh release
```

It runs the fast workspace checks, historical GTK widgets and safety flows, Docker driver and socket fixtures, SSH, app-server tests, TLS, keyring, PostgreSQL release checks, the ClickHouse/MySQL/MongoDB GTK fixtures, DuckDB and dependency checks. GTK checks here are local legacy validation; hosted 0.3.0 gates use GPUI. This command does not run the `values` or `b4-rollback` layers, historical GTK distro-floor and package-upgrade checks, nightly mutation/coverage/soak, or opt-in Kerberos tests. The GTK distro-floor checks are not part of the 0.3 GPUI release gate. Use the named-layer command below when the remaining contract layers are needed; the two paths overlap and do not need to be run together for every change.

On a local machine with Docker and the required native libraries, run a broad local regression pass before pushing:

```bash
set -e
python3 scripts/run-test-layer.py full app-server values drivers b4-rollback tls \
  postgres-release ssh keyring security-policy supply-chain widgets ui \
  workflow-lint harness packaging-contracts change-contracts
bash scripts/test-pg-dump.sh
```

This covers the fast workspace gate, app-server and cross-driver value contracts, Docker driver/rollback/TLS/PostgreSQL/SSH fixtures, keyring and dependency policy checks, plus the PostgreSQL dump/restore fixture. The named layers run sequentially and save the source revision, worktree state, tracked-diff digest and logs under `target/quality/`; `test-pg-dump.sh` runs separately. This does not cover historical GTK distro-floor and installed-package upgrade/rollback checks, nightly mutation or soak runs, or opt-in Kerberos and specialized GTK database fixtures. Those are separate legacy checks, not 0.3 GPUI release requirements. Store dated run records outside the public source tree.

Before opening a pull request, also run `bash scripts/preflight.sh` as required by `AGENTS.md`. It repeats unit and sandbox tests but adds the crate-boundary and comment-line checks that `ci-local.sh full` does not run.

Run `quick` for a short edit loop. Run the pre-push gate after changes that touch shared core/value paths or before handing shared core or value work to review. Keep the hosted workflow as the recorded platform/packaging check.

```bash
python3 scripts/run-test-layer.py --list
python3 scripts/run-test-layer.py harness
python3 scripts/run-test-layer.py quick
python3 scripts/run-test-layer.py change-contracts
python3 scripts/run-test-layer.py security-policy supply-chain
python3 scripts/run-test-layer.py drivers b4-rollback tls postgres-release
python3 scripts/run-test-layer.py widgets app-server keyring ui
python3 scripts/run-test-layer.py values
```

The `unit` job runs the source-pinned workspace unit archive and focused `change-contracts`; `sandbox` runs independently from the same `test-build` output. `guards` and `clippy` run in parallel with that build. The focused layer compares the checked-out commit with the pull request base or prior push commit, runs mapped exact regression tests for changed value-path files, and retains a report and per-command logs under `target/quality/`. Locally, check uncommitted work against `HEAD`, or compare a branch with its base explicitly:

```bash
python3 scripts/run-change-contract-tests.py
python3 scripts/run-change-contract-tests.py --base origin/main
```

Use the remote that tracks [`cozyGarage/BookiE`](https://github.com/cozyGarage/BookiE) for `--base` (often `origin` after cloning BookiE).

Changes under `crates/core/src/`, `crates/core/tests/`, `apps/linux/app/src/`, `crates/mcp/src/`, and database-driver `src/` paths select focused exact regressions where mapped, otherwise the changed package's unit or integration tests. Edit `scripts/change-test-map.json` when adding a focused value regression. Driver integration-test files stay in the Docker `drivers` layer, which executes those server fixtures. The runner fails if Cargo returns success without a passing test summary or if an expected exact test does not appear exactly once as passed, with a single summary, no ignored or measured tests, and matching counts. The named-test runners share `scripts/rust_test_evidence.py`; full workspace summaries allow ignored fixture tests because their owning layers execute them.

Choose the layers affected by the change; the examples are separate invocations, not a requirement to repeat overlapping unit suites. The runner executes selected layers sequentially. Independent steps and later layers still run after a failure; the overall result remains failed. Nothing retries automatically. Layers can compose existing tiers; each test keeps its original tier ownership.

Each invocation writes `target/quality/<UTC timestamp>-layers/report.json` and one log per step. It records the commit, dirty status, tracked-diff digest, untracked input paths and their content digest, exact arguments, elapsed time, exit code and status. The untracked digest uses sorted repository-relative Git paths and file bytes; regular files also contribute executable status, and symlinks contribute their link target. Git-ignored build outputs are excluded, and a clean tree skips this scan. A dirty-tree report is development evidence, not reproducible release-candidate evidence: commit the tested changes before handing them off. The runner does not archive untracked file contents. Inspect a live log with `tail -f` in another terminal; do not pipe the test command through a command that discards its exit status.

For the standalone security and workflow layers, match the hosted tool versions:

```bash
cargo install cargo-deny --locked --version 0.20.2
cargo install cargo-audit --locked --version 0.22.2
go install github.com/rhysd/actionlint/cmd/actionlint@v1.7.12
```

Put Go's bin directory on PATH and install ShellCheck for `workflow-lint`. Advisory databases remain live even with pinned tools; a later advisory failure is new evidence, not a reason to freeze or suppress the database.

Missing tools, nonzero exits, timeouts, cancellations and absent required test summaries cannot produce a pass. Cargo layers require at least one executed test and no failed summaries. The Python harness requires one nonempty unittest summary and one plain `OK` outcome. Failed, skipped or additional suite summaries cannot be hidden by another success line, even when the command exits zero. Environment-specific ignored tests still belong to their dedicated fixture layers. Value and isolated-test runners enforce stricter per-test execution contracts. Process exit alone is used for non-test tools and scripts that enforce their own evidence contract; it is not a coverage claim. SIGKILL, power loss or a runner crash can leave `status: running`; treat that as incomplete, never passed. Review every step status, not just the final log line.

## Layers and boundaries

| Layer | What it verifies | Prerequisites / boundary |
| --- | --- | --- |
| `harness` | Failure handling, workflow wiring, test runner and function-size regressions | Python 3; no Cargo build |
| `workflow-lint` | Action schemas, expressions and embedded shell | actionlint v1.7.12 and ShellCheck |
| `packaging-contracts` | Candidate archive and Debian package validator behavior | Git, tar, `dpkg-deb`; no actual install or upgrade |
| `change-contracts` | Focused regressions or package tests selected from changed core, app, MCP and driver source paths | Rust 1.100; changed driver integration tests remain in the Docker `drivers` layer |
| `quick` | Guards, formatting, shared-crate Clippy, units and sandbox | Rust 1.100 and shared-crate native libraries |
| `full` | Default workspace checks for GTK and GPUI | GTK and GPUI native development libraries; no display automation or DuckDB |
| `gtk-app` | GTK app Clippy and library/binary unit tests | GTK 4.24 development stack |
| `gpui` | GPUI model and simulated interaction tests (Linux gate job `gpui-tests`; macOS build/test in [gpui-macos.yml](../.github/workflows/gpui-macos.yml) when `apps/gpui` changes) | GPUI native build libraries; no display |
| `no-default-features` | Shared crates and their test targets compile without the default Kerberos feature (`cargo check`, no tests run) | Native dependencies for shared workspace crates; `test-build` on both providers |
| `sandbox` | Integration tests without external servers or a display | Local sockets/processes must be allowed |
| `drivers` | PostgreSQL, MySQL, MSSQL, ClickHouse, Redis, MongoDB, DuckDB, Oracle, Cassandra, MCP BSON, policy sessions, PostgreSQL socket and SSH | Docker and OpenSSH; SQLite is in sandbox |
| `b4-rollback` | MySQL failed-batch rollback and PostgreSQL rollback-failure handling | Docker and native TLS build dependencies |
| `values` | Exact values across eight drivers, core, app and MCP | Docker, native driver build dependencies and DuckDB build; strict selected-test counts |
| `tls` | CA, hostname, encryption and plaintext refusal against real servers | Docker Compose and generated private fixture certificates |
| `ssh` | SSH agent authentication and OpenSSH sessions | Docker and OpenSSH client tools |
| `postgres-release` | Policy, TLS/SSH, lock, cancellation, rollback and reconnect | Docker Compose, keyring/D-Bus and generated materials |
| `security-policy` | Policy/MCP permissions, allowlists, bounds and audit behavior | Non-GTK dependencies; does not prove every server authorization mode |
| `supply-chain` | Advisory, license and dependency-source policy | `cargo-deny`, `cargo-audit`, network; repository exceptions remain explicit |
| `widgets` | Historical GTK widget regressions in isolated processes; local only | GTK 4.24, Xvfb and private D-Bus |
| `app-server` | App parser, grid-edit, MCP preview safety and large MySQL text preview contracts | Docker and source-pinned consumers bundle; `consumers` on both providers |
| `keyring` | Registered Secret Service contracts | Private D-Bus, gnome-keyring and libsecret tools |
| `ui` | Historical GTK application actions and database postconditions via AT-SPI; local only | GTK 4.24, Xvfb, PyAT-SPI; X11 automation, not Wayland acceptance |
| `mssql-kerberos` | SQL Server integrated authentication, SPN refusal and verified TLS against an isolated test domain | Docker Compose with privileged-container support; opt-in local fixture |
| `gtk-clickhouse` | Installed GTK Enum16 grid edit and Structure metadata notices against ClickHouse | GTK 4.24, Docker, Xvfb, Secret Service and AT-SPI; local release layer |
| `gtk-mysql-approval` | Approval and dispatch behavior against MySQL | GTK 4.24, Docker, Xvfb, Secret Service and AT-SPI; local release layer |
| `gtk-mongodb` | Installed GTK MongoDB cursor visibility and grid edits | GTK 4.24, Docker, Xvfb, Secret Service and AT-SPI; local release layer |

Build/package, mutation, coverage and acceptance retain their existing entrypoints:

| Scope | Entry point | Completion evidence |
| --- | --- | --- |
| Mutation | The configured mutation workflow | Review selected, caught, missed, timed-out and unviable mutants for the exact source revision |
| Coverage | The configured coverage workflow | Review the report and configured coverage floor for the exact source revision |
| Arch / AppImage candidate; Debian staging | [Packaging guide](../apps/linux/packaging/README.md) and packaging scripts | Immutable SHA, package checksum, validator output; Debian staging is not a published release artifact |
| GTK soak | `bash scripts/test-gtk-safety.sh` | Record the tested revision and outcomes in a private verification record. |
| Installed acceptance | [Manual feature checklist](archive/gtk/manual-verification-0.2-features.md) | VM/desktop version, Wayland session, package checksum, steps, result and screenshots in a private verification record |

## Hosted checks

Check every required result against the exact commit under review. A skipped check is not a pass, and a green fast tier does not certify tests that only run in a separate acceptance tier.

Treat static-analysis findings as evidence to review. Fix valid findings in a focused change. For a confirmed false positive or accepted exception, record a short reason in the tool; keep a reusable explanation here only when it helps other contributors.

Open work lives in GitHub Issues with [Project #3](https://github.com/users/cozyGarage/projects/3) and the release milestone. There is no separate markdown ledger to reconcile.

Use isolated fixtures with synthetic data and credentials. Do not put credentials, customer data, personal file paths, internal host names or machine-specific instructions in source, test output or committed evidence. Keep untrusted change validation isolated from production data and personal sessions.

## Build reuse and safe parallel work

Reuse the existing build cache, lockfile and toolchain. Do not run `cargo clean` to fix a test failure. Feature, profile and compiler-flag changes can trigger rebuilds; run the narrow reproducer before wider layers.

Avoid concurrent builds or fixture runs that share mutable state. Use the repository's layer runner and fixture isolation rules. Do not stop or remove resources owned by another task.

## Agent task template

Copy this and fill in every field:

```text
Repository and branch: <name>; expected full SHA: <sha>
Goal: <one invariant or failure>; issue: <issue id>
Allowed edits: <paths>; other agent-owned paths: <paths>
Run layers: <catalog names>; narrow reproducer: <exact command>
Available test prerequisites: <relevant tools or fixtures>
Shared resource reservation: <owner/time or isolated setup>
Fix authorization: <test only / reproduce then fix>; push authorization: <yes/no>
Return: initial failure, cause, patch, tests before/after, report paths, SHA,
        skipped/blocked/not-run scopes, unresolved risks and hosted run URLs.
Do not weaken assertions, ignore survivors, retry into green, raise size baselines,
or count a missing fixture as passed. Preserve unrelated changes.
```

An agent must read `AGENTS.md`, inspect status and confirm the SHA before editing. If the environment is blocked, return the failing prerequisite and evidence; do not replace a real server test with a mock and claim equivalent coverage. All reports must distinguish local results, hosted results and installed acceptance.

## Turn every finding into a regression

1. Record origin: user report, external issue or commit, mutation, fuzz case or CI run.
2. State the invariant and smallest input; record engine/version and expected type as well as value. Preserve a minimized sanitized fixture, never customer data.
3. Add the lowest-tier reproducer and demonstrate failure before changing code.
4. Fix the cause; cover valid, invalid and exact-boundary neighbors. Test each affected consumer: decode, binding, formatting, grid editing, export and re-import.
5. Add real-server or UI evidence where pure tests cannot prove the behavior. Assert database state and returned values, not merely absence of an error.
6. Register ignored GTK/keyring tests in `isolated-tests.json`; regenerate the ignored-test ledger. New tiers need a catalog entry, local runner and hosted gate.
7. Run focused mutation checks with a nonzero selected count and independent expected values. Document each equivalent survivor with a concrete argument; leave unresolved survivors/timeouts open.
8. Update scenario evidence and the owning issue or board. Keep the test with the fix.

Use current source behavior and the change acceptance criteria to select value cases. Apply the [test design rules](testing.md#test-design-rules) to each regression. Examples:

| Encountered scenario | Permanent regression home | Next edge to investigate |
| --- | --- | --- |
| Rounded wide integers/decimals | Shared value corpus, core XLSX, PostgreSQL numeric contracts | Consumer edits and remaining numeric representations |
| Time 24:00 became midnight | PostgreSQL temporal units and real-server contracts | Temporal arrays, infinities and intervals |
| PostgreSQL BC/year 10000 spelling differs between consumers | Core SQL literal and export units, app-services and GTK display tests, PostgreSQL filter round-trip | Remaining driver-specific calendar limits and temporal arrays |
| Decoder and oracle shared the same bug | Array size literal and numeric variant assertions | Independent oracles for other driver decoders |
| Green CI omitted eight SSH tests | SSH runner, ignored-test inventory and workflow regression | Audit new ignored targets whenever added |
| Empty/failed mutation report looked complete | Mutation summary fixtures and workflow regression | Triage survivors and timeouts from the exact run report; counts vary by source revision, so do not carry an old total forward |
| Test process failed, hung or never ran | Layer-runner negative tests | Keep adding actual infrastructure failure modes |

Secure connection coverage is engine-specific. Track valid auth, rejected auth, wrong CA/hostname, no plaintext fallback, cancellation during connect/read/write, disconnect/reconnect, pool reuse, partial streams, malformed lengths, NULL/empty distinctions, Unicode/binary boundaries and authorization on every consumer. An unchecked scenario is a backlog item, not an implied capability or a pass.

## Release qualification

For each release candidate, maintainers select the applicable platform checks. Correctness qualification requires regressions for resolved findings; installed-package, Wayland, upgrade/rollback and soak claims require evidence from those environments. Docker supplies deterministic servers and Xvfb supplies automated GTK interaction. Xvfb and widget passes cannot certify native desktop behavior. All required release checks must pass before publication.

## Static-analysis triage

Confirm framework-specific findings against the framework's documented behavior before changing source. Record a concise disposition for confirmed false positives and avoid adding source suppressions unless the analyzer cannot express the exception another way.

Confirmed GTK CSS selector triage for SonarCloud lives in the [GTK test archive](archive/gtk/testing-gtk.md#sonarcloud-gtk-css-node-selectors).


## CI tiers

CI is split into fast feedback and slower integration or acceptance checks. Read [AGENTS.md](../AGENTS.md) for current requirements. A pull request is ready only when its required checks pass at the current head SHA. Skipped, cancelled, timed-out or unavailable checks are not passes. Scheduled runs and local results can add evidence, but do not replace a required check on the reviewed commit.

### Build Linux

[`build-linux.yml`](../.github/workflows/build-linux.yml) and Forgejo's [`ci.yml`](../.forgejo/workflows/ci.yml) pin the tested revision and run the same gate graph on pull requests and pushes to `main` (docs-only path filters still skip the whole workflow). Pull requests, schedules and manual dispatches run the full T1 gate; pushes to `main` run the lighter T0 profile. Forgejo runs its scheduled full gate hourly; GitHub keeps a weekly backup run. Provider setup differs, but job names, dependencies, timeouts, matrices, supported event names and selected test layers are checked by `scripts/tests/test_ci_workflow.py`. `current-stable-clippy` is a scheduled/manual GitHub-only check outside the required regression gate.

| Job | Runs on |
|---|---|
| Required on every gate: `pin-revision`, `guards`, `clippy`, `test-build`, `unit`, `sandbox`, `gpui-build`, `gpui-tests`, `driver`, `driver-tls`, `b4-rollback`, `security-policy`, `consumers`, `pg-release`, `keyring`, `supply-chain` | pull_request, push, schedule, workflow_dispatch |

GTK and distro-floor scenarios are historical local checks, not hosted gates. GitHub runs GPUI Linux tests on Ubuntu 24.04; the Debian testing image used by shared backend checks is only a build/test environment. Neither establishes compatibility with other distributions or replaces installed-package acceptance.
| `regression-gate` | always; requires every required job to succeed or be an allowed pull-request skip |
| `ensure-ci-build-image` | GitHub-only headless build image preparation; not a regression job |
| `current-stable-clippy` | GitHub-only scheduled/manual check; outside the regression gate |

Changing this table also updates `scripts/check-ci-jobs.py` and `scripts/tests/test_ci_workflow.py` in the same change.

`scripts/forgejo-gate.sh` requires the requested local ref to resolve to the checked-out `HEAD`, ensures that commit exists on its gate ref, then dispatches `ci.yml` for that exact SHA. Check out the exact revision before running it. Before dispatching, it cancels any earlier queued or running gate on the same ref for a different commit, so a branch that moves does not leave stale runs waiting on the serial runner (never on `main`). Because a newer revision supersedes a gate on the same ref, use one gating owner per PR branch. The helper prints the Forgejo run URL and both the repository run number and API id. Do not pipe its output through `tail` or `head`: the script's exit status is the gate verdict, and a pipeline can hide it unless the caller enables `pipefail`. API lookup failures report an unknown verdict and exit non-zero. The workflow's push trigger is limited to `main`, but the helper uses `workflow_dispatch` and always starts a full run, even if a push run for that SHA already succeeded. The helper will not update protected Forgejo `main`; use a task ref to gate a main commit that has not been pushed to Forgejo. Hosted Forgejo gates require GPUI build and tests and retain shared driver, security and headless coverage; they do not run the GTK or distro-floor layers. The Forgejo driver matrix includes every workspace driver crate, with the fixture image list checked against each driver's tests.

### Docker tests no hosted job runs

`scripts/inventory-ignored-tests.py --check` proves every `#[ignore]` test is registered, not that a hosted job runs it. Checked against `scripts/run-driver-group.sh`, `.forgejo/workflows/nightly.yml` and the `--test it` filters in `ci.yml` and `build-linux.yml` on 2026-12-01, these Docker-backed test targets are not run by any hosted job:

| Target | Why it is missed |
|---|---|
| `crates/drivers/postgres/tests/`: `catalog_exclusion_scale`, `catalog_shadowing`, `commit_resolution`, `json_source`, `round_trips`, `routine_definition` | The driver groups run only `--test integration` and `--test conformance`, and the nightly Docker coverage job runs `--lib --test integration` for PostgreSQL |
| `crates/kafka-browser/tests/live.rs`, `crates/pg-sessions/tests/live.rs`, `crates/mcp/tests/restricted_role_mcp_metadata.rs`, `crates/policy/tests/bulk_import_postgres.rs` | The nightly crate job runs `--tests` without `--include-ignored`, and no script names them |
| `crates/app-services/tests/it/`: `view_edit_postgres`, `data_compare_engines`, `value_path`, `schema_compare_postgres`, `browse_long_text_preview`, `bulk_import_mysql_baseline` | CI runs `--test it` only with module filters (`value_search_postgres::`, `snapshot_export_postgres::`, `data_dictionary_postgres::`, `database_backup_postgres::` and one long-text test) |

Other drivers' standalone files (for example ClickHouse `commit_resolution`, Redis `pubsub_sample`, MySQL `round_trips`) run in the nightly Docker coverage job with `--tests -- --include-ignored`, but not on pull requests. A new Docker test must be named in a hosted job or added to a target one already runs; running it locally once is not coverage. Wiring the missing targets into the nightly job needs a Forgejo nightly run to confirm they pass and fit the time budget.

### Pull request hygiene checks

These pull-request checks provide fast feedback for the exact revision and need no database or GTK. Passing them does not certify acceptance tiers they did not run.

`Linux PR readiness` ([workflow](../.github/workflows/linux-pr-readiness.yml), `scripts/check-pr-readiness.py`) waits for the exact head's applicable check runs. It treats absent, pending, skipped, cancelled, timed-out and failed checks as not ready. A successful `Forgejo regression gate` commit status on the exact head also satisfies `Linux regression gate`; `scripts/forgejo-gate.sh` posts that status (success or failure) through `gh` when `gh` is signed in, and only warns when it cannot. Set `FORGEJO_GATE_GITHUB_REPO=` to skip posting. The `protect main` ruleset does not require it: GitHub Actions is too slow to gate every pull request, so code changes are accepted through the Forgejo train and `scripts/forgejo-gate.sh`. A maintainer may still wait for the readiness report on a risky pull request. CodeQL and SonarCloud stay reference scans.

| Check | What it enforces |
|---|---|
| `PR title` ([workflow](../.github/workflows/pr-title.yml), `scripts/check-pr-title.py`) | The title is a Conventional Commits subject, because it becomes the squash commit subject. Only a `chore(release)` pull request may edit the frozen `CHANGELOG.md`. User-facing notes live in `changelog.d` fragments ([ADR 0053](decisions/0053-changelog-fragments.md)); preflight validates them. |
| `unused-dependencies` ([workflow](../.github/workflows/linux-ci-contracts.yml)) | `cargo shear` 1.13.4: no unused or misplaced dependency. It cannot see a dependency kept only to switch on a feature, or a test file included by path from another crate; list those under `[package.metadata.cargo-shear] ignored` with the reason beside it. Its unlinked-file warnings are not failures: test modules pulled in with a path attribute look unlinked to a static scan. |
| `workflow-lint` and `workflow-security` ([workflow](../.github/workflows/linux-ci-contracts.yml)) | `actionlint` checks GitHub and Forgejo workflows. `zizmor` audits GitHub Actions workflows offline at medium severity and confidence; it uses GitHub's token-permission model and cannot validate Forgejo's server-managed token scope. Forgejo token scope remains a separate instance acceptance check. Every checkout sets `persist-credentials: false`; a workflow value goes through `env`, not into a script. |
