# 0061: Unified workspace and GPUI architecture

- **Status**: Accepted (2026-11-29)
- **Date**: 2026-11-29
- **Supersedes**: [0037](archive/0037-results-crate-split.md), [0039](archive/0039-gpui-source-for-experiments.md), [0040](archive/0040-multi-session-window-workspace.md), [0041](archive/0041-frontends-render-services-decide.md), [0049](archive/0049-command-event-bridge.md)
- **Related**: [0018](0018-headless-app-services-crate.md), [0057](0057-interactive-transactions-are-tab-owned-sessions.md), [0058](0058-gpui-primary-gtk-historical.md), [0059](0059-gpui-030-cutover.md)

## Context

0.3.0 needs one architecture story for the GPUI app and the shared crates. Several accepted records each covered a slice: pure results in `bookie-results` (0037), the `gpui-pre` / `gpui-kit` pin (0039), multi-session windows (0040), “frontends render / services decide” (0041), and a typed command/event bridge (0049). Meanwhile `apps/gpui` is still a second Cargo workspace, production still starts on synthetic tables, and `GridView` holds most window state. Contributors should not re-read five transitional ADRs to learn where a session, tab, result page or background job belongs.

## Decision

1. **One Cargo workspace.** Fold `apps/gpui` into the root workspace so one `Cargo.toml`, one `Cargo.lock`, one `[workspace.dependencies]` / `[patch.crates-io]` / `[workspace.lints]` / `[profile.*]` set, and one validation surface (`preflight.sh`, `cargo deny`, `cargo shear`, crate-boundary and bounded-operation guards) cover GPUI. Delete `apps/gpui/Cargo.lock` and `scripts/gpui-cargo.sh` in the same change that completes the fold. Until that change lands, the separate GPUI workspace remains an operational fact, not a second architecture.

2. **GPUI pins stay an exact pair.** Production GPUI continues on `gpui-pre` and `gpui-kit` (with `gpui-component`) as an exact pair, bumped together. Other GPUI forks and raw Zed git revisions stay out of the tree.

3. **Services decide; GPUI renders.** Behaviour that is not view geometry lives in UI-free crates (`bookie-core`, `bookie-results`, `bookie-app-services`, and the governed path through `PolicyGuard`). GPUI holds focus, scroll, selection, animation and chrome state, asks a service, and draws the answer. It does not own a second copy of paging, find, filter, edit tracking, driver capability rules or statement guarding.

4. **Results stay a `core`-only crate.** Compare, filter, find, predicate, scan, spool, page budget/index/window, exact values and the sidebar tree stay in `bookie-results` (depends only on `bookie-core`). `bookie-app-services` may re-export for callers that already import it. New pure result modules join `bookie-results` only when they have no dependency beyond `core`.

5. **Headless multi-session workspace.** A window may hold several `PolicyGuard`-backed connection sessions. Session membership, tab↔connection maps, front-session selection, close/save aggregation and open-sessions restore belong in UI-free code with display-free tests. The Latest package currently holds that module in `apps/linux/app` after GTK isolation ([#4107](https://github.com/cozyGarage/BookiE/issues/4107)). GPUI multi-session ([#3715](https://github.com/cozyGarage/BookiE/issues/3715)) adopts the same contracts through `bookie-app-services` and the workspace model below, not through view-local maps. A tab is born under one connection and never moves. Sessions are not shared across windows. MCP-opened sessions stay outside the user’s working session list. Uncertainty and audit obligations remain per live connection ([ADR 0008](0008-connection-and-session-ownership.md), [ADR 0016](0016-governed-consumer-seam.md)).

6. **Workspace model, not a god view.** GPUI window state targets a `WorkspaceModel`: multiple `ConnectionSession`s, each with per-tab `TableTabState` / `QueryTabState` that preserve filter, sort, page, cursor, scroll and staged edits when the user switches tabs. A `TaskSupervisor` keys work by `(Scope, JobKind)` with a stored `CancellationToken` and generation on one shared Tokio runtime. An overlay router owns dialogs and prompts. Decomposing today’s large `GridView` follows this split; new features must not grow a second ownership model beside it.

7. **Live data path.** Production GPUI launches without synthetic first-frame tables. Table browse and editor results use the shared stream/spool path (`StreamResultSpoolManager`, stream page budget) through app-services. Late replies never replace a newer generation ([ADR 0005](0005-server-side-cancellation.md)). Interactive transactions stay tab-owned ([ADR 0057](0057-interactive-transactions-are-tab-owned-sessions.md)).

8. **Typed commands and events.** Frontend-to-service traffic uses typed `Command` / `Event` values with an epoch (or equivalent generation) so a sink applies only current answers. Every command still goes through `PolicyGuard`. Writes need their own accepted path before a command may perform them. Composition roots may keep a temporary adapter while migrating callers; they must not invent a parallel ticket system.

9. **GPUI dependency allow-list.** `apps/gpui` may depend only on `bookie-core`, `bookie-results`, `bookie-app-services` and `bookie-driver-registry` (`scripts/check-crate-boundaries.py`). It must not depend on a driver, `bookie-storage`, `bookie-transport` or `bookie-policy` directly.

## Rationale

One workspace removes the split lockfile and the blind spots where GPUI skipped root guards. One workspace model and one service boundary stop filter/sort/page state and policy rules from forking per UI surface. Keeping results on `core` alone preserves a cheap DAG for any headless consumer. The transitional ADRs remain history under `archive/`; this record is the standing map.

## Alternatives considered

- **Keep two Cargo workspaces permanently:** rejected; it duplicates patches, lints and deny policy and leaves GPUI outside root preflight.
- **Put session maps only in GPUI view state:** rejected; blocks display-free tests and duplicates [ADR 0018](0018-headless-app-services-crate.md).
- **One shared PolicyGuard for every session in a window:** rejected; crosses connection ownership and audit generation.
- **A trait-based UI abstraction over toolkits:** rejected; shared services are enough once GPUI is the only live product UI path.
- **Leave synthetic startup tables in production:** rejected; they train wrong behaviour and hide live spool gaps.

## Consequences

- Workspace fold, `GridView` decomposition and full command-bridge adoption are implementation work tracked on the 0.3.0 milestone; acceptance of this ADR does not by itself prove they have shipped.
- New UI features target the workspace model and service crates first; chrome-only state stays in GPUI.
- Crate-boundary and bounded-operation checks must cover GPUI once it is in the root workspace.
- Latest-package `window_sessions` ownership under `#4107` is transitional for GTK retirement; GPUI must not copy Relm4 widget state as its session model.
- [ADR 0059](0059-gpui-030-cutover.md) owns package and tree cutover timing; this ADR owns the lasting architecture those changes leave behind.
