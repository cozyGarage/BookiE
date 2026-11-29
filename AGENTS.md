# Agent and contributor rules

These rules apply to every coding agent and every contributor. `CLAUDE.md` points here; tool-specific files must not restate or contradict this page.

## Project

**BookiE** is a native database client. GPUI is the primary frontend for new work and the 0.3.0 path on `main`. [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) is the last GTK release (GitHub Latest). The in-tree GTK app is historical maintenance only ([ADR 0058](docs/decisions/0058-gpui-primary-gtk-historical.md)). The product repository is [`cozyGarage/BookiE`](https://github.com/cozyGarage/BookiE). Work happens on the `main` branch in the Rust 1.98 Cargo workspace at the repository root (`crates/`, `apps/linux/`, `tests/`, `scripts/`, `docs/`). `apps/gpui` is a separate Cargo workspace with its own `Cargo.lock`; build and test it through `scripts/gpui-cargo.sh`.

The Forgejo mirror may retain a separate `linux` branch until that service is migrated. Specify the remote and branch explicitly for mirror operations; GitHub PRs and canonical development use `main`.

- The rename is complete ([ADR 0027](docs/decisions/0027-complete-bookie-rename.md)): Cargo packages, binaries, crates, environment variables, application ID, paths and keyring schema are `bookie-*` / `BOOKIE_*` / `com.bookie.linux`. Legacy `tablepro` names appear only for upstream attribution and for reading old state. Do not reintroduce `tablepro` identifiers.
- The primary frontend for new product work is GPUI in `apps/gpui`; GTK4, libadwaita, GtkSourceView and Relm4 form the historical Linux frontend that ends at 0.2.12 for new ships. GTK receives security, data-integrity and release-blocking fixes, not new features or parity work. The GPUI supported-release gate and GTK package cutover are defined by [ADR 0058](docs/decisions/0058-gpui-primary-gtk-historical.md). Database drivers are static workspace crates registered at compile time.
- Every shipped feature works without an account, license key, subscription, paid tier or remote entitlement check.
- The root [LICENSE](LICENSE) applies. User-facing changes add a `changelog.d` fragment ([changelog and commits](#changelog-and-commits)).

## Where to start

1. [docs/README.md](docs/README.md): the documentation map and where each fact belongs.
2. [BookiE Project #3](https://github.com/users/cozyGarage/projects/3) and the [0.3.0 milestone](https://github.com/cozyGarage/BookiE/milestone/6): open work and status. GitHub Issues are the tracker; there is no separate markdown ledger.
3. The ADR that governs your change ([index](docs/decisions/README.md)). Every type or value change follows [ADR 0007](docs/decisions/0007-type-and-value-preservation.md).

Accepted ADRs constrain architecture. Project #3 and the milestone own selected work order; each issue owns its acceptance. Private verification records support review but do not override current decisions.

## Product context and specs

[PRODUCT.md](PRODUCT.md) says what BookiE is and is not, [docs/personas.md](docs/personas.md) says who it serves, and [PRINCIPLES.md](PRINCIPLES.md) holds the standing principles. [specs/](specs/README.md) describe current behaviour extracted from the code. They are drafts until reviewed: this file and accepted ADRs rank above them, and when a spec and the code disagree, check the code and fix the spec.

## Worktrees and branches

- Pick open work from [Project #3](https://github.com/users/cozyGarage/projects/3) or the [0.3.0 milestone](https://github.com/cozyGarage/BookiE/milestone/6).
- When you finish work, close or move the GitHub issue on the project.
- Each agent works in its own git worktree (a sibling directory named for the topic, for example `bookie-<topic>`), never in another agent's checkout. Branch from the latest `main` on [`cozyGarage/BookiE`](https://github.com/cozyGarage/BookiE). Name branches `<type>/<topic>`.

## Workflow

The [`fix-issue` skill](.claude/skills/fix-issue/SKILL.md) runs these steps in order for an agent. It holds the order only; the rules stay on this page.

1. Write the failing test first, then the fix, in one commit.
2. Run the checks in [Validation](#validation) locally. Run each script directly; piping `bash scripts/preflight.sh` through `tail` reports `tail`'s status, not the script's.
3. Merge the latest BookiE `main` branch from GitHub `cozyGarage/BookiE` into the branch (do not rebase a shared branch). Resolve generated files such as `Cargo.lock` by regenerating them.
4. **Required checks.** Every pull request must pass the required checks for its exact source revision. Missing, skipped, cancelled or failed checks are not passes; maintainers confirm acceptance before merging.
5. **Pull requests and merge.** Open pull requests against `main`. Merge only after required checks and maintainer review pass for the reviewed source. Keep one open pull request per theme: when you already have one open, push the next fix to that branch instead of opening another, and hold a fix that is not urgent for the next one. A pull request for one small change costs a full validation run, so batch related fixes into one.
6. **Documentation-only changes.** Run `python3 scripts/check-doc-links.py` and `inventory-ignored-tests.py --check`, then commit directly to `main` without a pull request. Rule changes (`AGENTS.md`, accepted ADRs) and anything that touches code, workflows or packages still go through a pull request and the applicable full validation.

7. **Isolated test inputs.** Keep mutable fixtures, display sessions and build inputs isolated between test runs. Check isolation before attributing overlapping-run failures to product code.
8. **Required check status.** Check results must apply to the exact proposed revision. Skipped checks do not pass. CodeQL and SonarCloud are reference scans, not gates.
9. **Protected branch.** Merge only through the protected `main` branch. Do not force-push or delete it. Resolve a non-fast-forward rejection by including the latest base before retrying.

10. Never leave a background job, container or temporary resource running that you did not start, and never stop one you did not start. On shared systems, stop only resources you own.
11. Keep the diff to the requested behaviour. No drive-by refactors, renames, formatting of untouched files, or unrelated edits to sprint or policy files.
12. **Validate once per batch.** While developing, run only the narrow test for the code you touch. Run `scripts/preflight.sh` and any Forgejo acceptance run once, when the branch is ready for review. Every push to a pull request restarts its required checks, so keep commits local until the batch is complete, and merge `main` into the branch only when it conflicts or just before that final run.

## Reuse before building

1. Before writing a UI control, grid, editor, settings page or protocol client, check the ready-made crate or component already in the dependency graph: `gpui-component` (table, editor, setting, tree, dialog, sidebar) for the GPUI app, and the GTK stack for the GTK app. Read its installed source; do not invent its API.
2. Adopt a component through its crate. Our code is only the adapter: it maps our `ResultSource`, `Connection` and policy types onto the component. Do not copy component source into this repository.
3. Adopting a component that is not yet a dependency needs an ADR and the licence and advisory review in [Validation](#validation), in the same pull request.
4. A replacement lands as one pull request. It adds the adapter, moves every caller, deletes the code it replaces, and keeps the tests that proved the old behaviour. Two paths for the same feature are not allowed after a merge.
5. The size rules apply to every change: no baseline raised, no function over 120 lines, and every changed behaviour has a test.

## Principles

1. Security comes first. Validate input at system boundaries and deny unsafe operations by default.
2. Fix root causes. Reproduce or trace a defect before changing code.
3. Keep dependencies one-directional and preserve crate boundaries.
4. Use clear names, small functions, early returns and explicit error paths.
5. Do not add comments. Code, types, tests and module boundaries express intent. Record only what an external system forces on us and no name can say.
6. Every testable behaviour change needs a regression test.
7. Keep changes focused. Do not mix unrelated cleanup into a fix.
8. No feature gates based on accounts, licenses, subscriptions, payment or remote access checks.

## Workspace architecture

The workspace manifest is `Cargo.toml`. [ARCHITECTURE.md](ARCHITECTURE.md) has the data flow.

- `crates/core`: domain types, driver traits, query results, filters, transactions and the `DriverRegistry` type. Depends on no other workspace crate.
- `crates/registry`: registers every static driver in `default_registry()` for the composition roots. Depends on `core` and the driver crates.
- `crates/policy`: statement classification, rules, approvals, masking, blast-radius checks and audit types. Depends on `core` only.
- `crates/storage`: saved connections, Secret Service access, query history and the audit journal.
- `crates/ssh`: SSH tunnels through built-in `russh` or system OpenSSH.
- `crates/transport`: connection assembly for the GUI and `agentd`: driver options, SSH chain, tunnel and the service endpoint used for certificate verification.
- `crates/results`: pure result logic (compare, filter, find, predicate, scan, result page, grid cursor, highlight and text match, sidebar tree, stream page budget, index and window, stream result spool, UUID display and exact values) that depends only on `crates/core` ([ADR 0037](docs/decisions/0037-results-crate-split.md)); `crates/app-services` re-exports it.
- `crates/app-services`: UI-free application logic shared by both frontends and `bookie-audit` (result copy formats and TSV in `result_copy`, `tr!`/`trn!` in `i18n`), first moved out of `apps/linux/app/src/services` in stages ([ADR 0018](docs/decisions/0018-headless-app-services-crate.md)); it must not depend on `gtk4`, `libadwaita`, `glib`, `relm4` or `gpui`.
- `crates/dump`: vendor-tool supervision and PostgreSQL dump and restore requests. Depends on `core` only.
- `crates/checks`: TCP reachability checks and their result history. No workspace dependency.
- `crates/pg-sessions`: the PostgreSQL session list query and its row type. Depends on `core` only.
- `crates/kafka-browser`: read-only Kafka topic listing and bounded record tail. No workspace dependency.
- `crates/avro-container`: bounded Avro object container decoding ([ADR 0050](docs/decisions/0050-avro-container-decode.md)). No workspace dependency.
- `crates/mcp`: MCP authentication, scopes, connection allowlists, rate limits, tools and transport.
- `crates/agentd`: headless MCP process and composition root without GTK.
- `crates/audit`: the local `bookie-audit` command for unknown write outcomes ([ADR 0056](docs/decisions/0056-audited-reconciliation-of-unknown-write-outcomes.md)). Depends on `app-services` only.
- `crates/drivers/*`: one static crate per engine, implementing `core` traits, never depending on the app.
- `apps/linux/app`: the historical GTK application and composition root.
- `apps/gpui`: the primary GPUI application and composition root, in its own Cargo workspace. It may depend only on `core`, `results`, `app-services` and `driver-registry` (`scripts/check-crate-boundaries.py`).
- `tests/release` and `tests/driver-tls`: test-only crates for the release fixture and driver TLS fixtures.

Dependencies point toward `core`. Domain and driver crates never import GTK or Relm4. A new engine is a driver crate implementing the `core` contracts, added to `crates/registry`, with documented maturity ([adding drivers](docs/adding-drivers.md)) and tests against a real engine.

## UI and async rules

- Before changing UI, read [docs/ui-design.md](docs/ui-design.md) (including its review checklist) and [DESIGN.md](DESIGN.md). Write a UI pattern twice if needed; the third copy becomes one shared part in the same pull request. Spacing comes from the scale and UI state is passed in, never read from a global.
- GTK widgets belong to the glib main context. Database and blocking work never run on the GTK thread.
- Relm4 messages drive state transitions; component-scoped commands own work whose lifetime belongs to a component. Async outcomes return to the update loop before touching widgets. Keep logic out of widget construction so it can be unit-tested.
- Production GTK UI code does not wait synchronously with `std::thread::sleep` or `block_on`; `scripts/check-gtk-blocking.py` checks this boundary and excludes `#[cfg(test)]` code.
- Cancellation and timeouts reach the database operation (ADR 0005). A dropped future is not proof that a driver stopped.
- Late results never replace state from a newer connection, query or request: use a generation or request id.

## Security invariants

These apply to the GUI, the MCP server and `bookie-agentd`.

- Every connection exposed to a consumer is wrapped by `PolicyGuard`. MCP and agent code never sees a raw driver connection.
- MCP token scopes say who may call a tool, connection allowlists say which connections a token may use, `PolicyGuard` says what SQL may run. All three are required.
- Preview, transaction, retry and batch paths pass the same policy checks as direct execution.
- Statement handling classifies and evaluates rules, requests approval when required, records required audit intent, executes, masks eligible consumer results, then writes the terminal audit outcome.
- Denied, failed, cancelled and timed-out operations produce their terminal audit state. Audit failure never opens a path around policy.
- MCP input, saved connection files, imported files, environment variables and database metadata are untrusted.
- Bind values through driver parameters. Validate and dialect-quote identifiers. Never build SQL by joining untrusted text.
- Database passwords and SSH secrets live in Secret Service through `bookie-storage`. GUI-issued MCP token plaintext is returned once and Secret Service storage is attempted; issuance still succeeds if that save fails. Headless `bookie-agentd` issuance emits the token once to stdout or an explicitly selected owner-only file. Never put secrets in connection JSON, command-line arguments, traces, errors or audit fields. Keep database and SSH secrets in `secrecy` types until their consumer boundary.
- Bound request sizes, query limits, timeouts and rate limits at external interfaces. No unbounded queues or collections controlled by callers.
- MCP tools use least-privilege scopes and deny access when a token, scope, allowlist entry or policy decision is missing.
- New dependencies need a license and advisory review against `deny.toml`.

## Rust code style

`rustfmt.toml`, `clippy.toml` and the workspace lints are authoritative; [code conventions](docs/code-conventions.md) settles function length, parameters, naming and extraction.

- Rust edition 2024, Rust 1.98, line width 120.
- Stack versions (verify in root `Cargo.toml` before calling APIs; do not invent methods):
  gtk4 0.11, libadwaita 0.9, relm4 0.11, glib 0.22, sourceview5 0.11,
  sqlx 0.9, russh 0.65, thiserror 2, tokio 1, secrecy 0.10.
- Prefer borrowing (`&str`, `&[T]`) over owned inputs. Do not add `.clone()`, `Arc`, or `Rc`
  only to silence the borrow checker; change the signature or stop and ask.
- Do not erase types to compile (`serde_json::Value` or `Box<dyn Any>` through a typed
  boundary). Do not invent crate APIs; read this workspace or the installed crate sources.
- Do not raise size, comment-line or panic-site baselines. Do not add `#[allow(...)]` to
  dodge Clippy; fix the code. A narrow `#[expect(lint, reason = "...")]` is the last resort.
- Done means the Validation scripts that apply to the change have been run (or named as
  blocked). `cargo check` alone is not done. Never hand-edit `Cargo.lock`; regenerate it.
- No comments or doc comments, except the external-system rule above. A Rust file may not gain comment lines (`check-comment-lines.py`, baselines in `baselines/comment-line-baselines.txt`); after deleting comments run `python3 scripts/check-comment-lines.py --update` to lower them.
- Early returns; at most three levels of indentation in a function body.
- A function body is at most 120 lines (`check-function-size.py`, baselines in `baselines/function-size-baselines.txt`: lower a count when you split, never raise one). Rust files stay under 5,000 lines (`check-file-size.sh`, baselines in `baselines/file-size-baselines.txt`: split before growing a listed file).
- Small public APIs; private by default.
- No `unwrap`, `expect`, `panic!`, `todo!` or `unimplemented!` in production paths. A new integration test file under `tests/` starts with `#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]`.
- Typed `thiserror` errors across crate boundaries, with context but no secrets.
- Avoid `unsafe`; isolate it behind the smallest safe interface when a native API forces it.
- Do not suppress Clippy lints locally to avoid fixing code.
- Logs use `tracing` fields; `print!` and friends are denied. Never log SQL parameters, credentials, tokens, connection strings or unmasked results.

## Tests

Unit tests sit next to pure logic; integration tests live in each crate's `tests/`. Driver behaviour is tested against a real database (testcontainers or an isolated local database); filesystem tests use `tempfile`. Policy and MCP changes test denied and allowed cases, scopes, allowlists, approval, masking, timeouts and audit terminal states. GTK-only behaviour that automation cannot reach gets manual steps in [manual verification](docs/archive/gtk/manual-verification-0.2-features.md). Never change a test to accept incorrect behaviour; confirm a new regression test fails on the unfixed code.

[Contract guardrail tests](docs/testing.md#contract-guardrails) pin invariants other code relies on. When one fails, fix the change, not the guardrail; weakening one needs the contract owner's agreement.

Rules for pull requests that add tests (any agent):

- Assert observable behaviour, such as an outcome, a stored value or an error kind, and not rule names, message text or internal identifiers that the code owner may rename.
- A test pull request does not change product rules. When a rule looks wrong, tell the maintainer and leave the rule alone.
- A new test fails on the code before the fix, or its commit says it pins existing behaviour.
- Merge the latest BookiE `main` branch into the branch and run `scripts/preflight.sh` before opening the pull request.
- Do not edit sprint text or product rule files (for example `policy/src/rules.rs`); those edits are what conflict.
- Check the open pull requests for the same files first. When two change the same map or sentinel (for example `change-test-map.json`), say which one lands first and rebase the other.
- Say in the pull request which validation layers apply; maintainers confirm the exact-head acceptance results.

Every test belongs to one tier with one script and one gate. Use the [validation playbook](docs/validation-playbook.md) to pick layers and `python3 scripts/run-test-layer.py --list` to discover commands.

| Tier | Contents | Script |
|---|---|---|
| unit | `--lib --bins` on the non-GTK crate list in `preflight.sh` (skips `bookie-app`), run by nextest | `scripts/preflight.sh` |
| gtk-unit | `bookie-app` `--lib --bins` and Clippy, run after the non-GTK unit tier in GitHub CI | `python3 scripts/run-test-layer.py gtk-app` |
| sandbox | integration targets needing no Docker, database or display, run by nextest | `scripts/test-sandbox.sh` |
| driver | `crates/drivers/*/tests/integration.rs`, SSH and socket fixtures | `scripts/ci-local.sh integration` |
| driver-tls | `tests/driver-tls` | `scripts/test-driver-tls.sh` |
| release | `tests/release` against PostgreSQL | `scripts/test-postgres-release.sh` |
| gtk-widgets | `#[ignore]` widget tests listed in `scripts/isolated-tests.json` under `gtk` | `scripts/test-gtk-widgets.sh` |
| keyring | `#[ignore]` tests listed under `keyring`, after those under `keyring-fresh` (run before any default keyring exists) | `scripts/test-secret-service.sh` |
| gtk | `apps/linux/app/tests/gtk_safety.py` on an installed build | `scripts/test-gtk-safety.sh` |

CI runs these tiers according to the change and acceptance requirements. New gtk-widgets and keyring tests must be added to `isolated-tests.json`, and the ignored-test inventory regenerated, or the tier fails. A new crate goes into the crate lists in `preflight.sh` and `test-sandbox.sh`.

## Validation

From the repository root, narrow test first, then:

```bash
bash scripts/preflight.sh            # size, panic, bounded-operation and crate-boundary guards, fmt, clippy, unit, sandbox
bash scripts/test-gtk-widgets.sh     # when GTK code changed
python3 scripts/check-doc-links.py             # when docs changed
cargo deny check                           # from the repository root, when dependencies changed
bash scripts/forgejo-gate.sh <branch>      # when the change requires Forgejo acceptance
```

Driver integration tests need Docker. If a prerequisite is missing, say which check could not run and why.

## Changelog and commits

- Release notes ([ADR 0053](docs/decisions/0053-changelog-fragments.md)): do not edit `CHANGELOG.md` except in a `chore(release)` pull request. A user-facing change adds one file `changelog.d/<slug>.<category>.md` in the same commit. `<category>` is one of `added`, `changed`, `deprecated`, `removed`, `fixed`, `security` ([Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/)). The file holds one line of user impact, with no paths, type or function names. Test coverage, evidence runs and audits are not changelog entries; keep run-specific reports and research outside the public source tree. Do not add a `fixed` fragment for a defect introduced and fixed before release. A change with no user-visible effect adds no fragment. Tagged releases ship the GPUI preview ([ADR 0058](docs/decisions/0058-gpui-primary-gtk-historical.md)), so a user-visible GPUI change adds a fragment whose line starts with `GPUI`. Preflight runs `python3 scripts/release-notes.py fragments`. The release cut moves fragments into `CHANGELOG.md` with `python3 scripts/release-notes.py release X.Y.Z YYYY-MM-DD`.
- Conventional Commits with a single-line subject and no body on branch commits (a squash commit's body is the PR description). Types: `feat`, `fix`, `refactor`, `perf`, `test`, `docs`, `build`, `ci`, `chore`, `style`, `revert`, `security`. Scopes such as `app`, `core`, `policy`, `mcp`, `agentd`, `storage`, `ssh`, `drivers`, `driver-postgres`.
- A public API change updates every caller and test in the same commit.

## Documentation rules

The [documentation map](docs/README.md) says where each fact lives and where a new document goes. In short: decisions in ADRs, open work in GitHub Issues with Project #3 and the milestone, release completion in the sprint, and generic commands and behavior in contributor documentation. Keep run-specific proof and research outside the public source tree. Write each fact once and link to it. Keep file paths stable; scripts and other contributors depend on them.

## Writing style

Short, plain sentences. Be specific. No em dashes, sales language or generic praise. User-facing text describes behaviour and next steps without internal errors or secrets. Public documentation uses neutral, impersonal language. Describe behavior and evidence without judging people or organizations; retain factual source attribution.
