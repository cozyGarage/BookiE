# State management with Relm4

The `bookie-app` crate (`apps/linux/app`) uses [Relm4](https://relm4.org) on top of gtk4-rs. The choice is recorded in [ADR 0003](../../decisions/archive/0003-relm4-architecture.md). This file describes the patterns used inside the codebase. Read the official Relm4 book first; this document only covers the conventions specific to BookiE.

This page covers the Relm4/GTK app in `apps/linux/`. The GPUI app (`apps/gpui`) does not use Relm4. It keeps view state in `GridView` (`apps/gpui/src/main.rs`) and guards background work with its own `Ticket` generations ([UI and async ownership](../../../ARCHITECTURE.md#ui-and-async-ownership)). GTK async diagrams: [async-ownership.md](async-ownership.md). `window_sessions`, the change and structure tracker registries and the GSettings adapters described below are used by the GTK app only. Shared modules such as `mcp_service` and `driver_error_presentation` serve desktop and headless consumers.

GTK-free service modules live in `bookie-app-services` under [ADR 0018](../../decisions/0018-headless-app-services-crate.md). The app re-exports those modules from `services` so callers keep their paths. What remains under `apps/linux/app/src/services/` is shell-owned: GTK / glib / gio / Relm4 / gettext adapters, `DatabaseService` composition, and thin re-exports.

Multi-session window membership, tab↔connection maps, front-session selection, close/save aggregation and the open-sessions record shape live in `apps/linux/app` `services::window_sessions` ([ADR 0061](../../decisions/0061-unified-workspace-and-gpui-architecture.md)). The app writes the record to `open-sessions.json` on every session open and close and restores every window's sessions at startup ([storage](../../storage.md)). Live connections in the model are `PolicyGuard` handles only. Relm4 owns tab chrome and dialogs; it must not keep a second source of truth for which tab belongs to which connection.

`App.connection_id` is the front connection and follows the selected tab. It is the right scope for chrome that acts on the selected tab (header actions, the sidebar, the connection badge). Work that carries a tab id, such as loading a page, saving a browse or structure tab, exporting, persisting the workspace or closing tabs, resolves the connection through `WindowSessions::resolve_tab_connection` instead. A tab is linked to its connection when it is created. A tab without a recorded connection, or whose session has closed, is refused with a toast, never run against the front connection. `window_sessions::plan_dirty_tabs` groups unsaved tabs by their own connection so the window close prompt can name each one, and `disconnect_scope` limits a disconnect to the tabs and editor sessions of one connection. Workspace tab records are written per connection from that connection's own tabs. MCP requests only reach connections the window already holds and never add to the working list or the restore record. Acceptance for the multi-connection window is tracked in [#2499](https://github.com/cozyGarage/BookiE/issues/2499).

Change and structure tracker registries live in `app-services`. Each GTK window owns its change and structure tracker registries and shares them with its tabs, grid and close handlers.

Scoped filter presets and import mappings, preference data, quick-switcher ranking and reconnect classification/backoff also live in app-services. GSettings access, style application, translated labels, registered actions and connection-monitor runtime wiring stay in the app.

GTK and GPUI share `bookie-app-services::mcp_service` for local server lifecycle and token persistence. Each frontend supplies its active `DatabaseService`; MCP still receives only `PolicyGuard` handles, and token scopes and connection allowlists remain in `bookie-mcp`.

### Error text mapper

`bookie-app-services::driver_error_presentation` classifies `DriverError` values into a typed, UI-free model, including TLS guidance and transaction outcome details. The Latest-package adapter keeps `crate::tr!` localization and renders that model into user-facing text (`apps/linux/app/src/services/error_text.rs`); error classification does not depend on GTK or localization. Live error-handling rules for GPUI stay on [error-handling](../../error-handling.md#ui-display).

## When to use which component flavour

| Flavour | Use when |
|---|---|
| `Component` | Synchronous init, no async work in `update`. Default choice. |
| `AsyncComponent` | Loading data on init or in update is the core of the component. Connection list, table content viewer. |
| `SimpleComponent` | A leaf widget with no `Output` to its parent. Avoid; very few cases. |
| `Factory` (`FactoryComponent`) | A homogeneous list of children driven by a model. Connection sidebar entries, tab strip items. |
| `Worker` | Background unit that does not own widgets. Unused today: services are `Arc`-shared structs and async work runs through component commands. |

If you find yourself adding a global singleton for application state, you are not using the framework. Stop and re-read the model.

## Component structure

Use [the existing editor component](../../../apps/linux/app/src/ui/editor/mod.rs) for the message/command shape. Commands return `Result` outcomes to the update loop; a failed storage read must remain visible rather than becoming an empty model.

Naming:

- Model: `<Thing>Model`. Holds private state.
- Input: `<Thing>Input`, an enum. Every UI interaction is a message.
- Output: `<Thing>Output`, an enum. Only the messages a parent should react to.
- Command output: `<Thing>Cmd`, an enum. Async work finishes by sending one of these back.

## Late results and request tickets

Async loads must not apply a reply after a newer request has started. Latest-package helpers live in `apps/linux/app` `services::request_generation` and `services::single_flight` ([#4107](https://github.com/cozyGarage/BookiE/issues/4107)). Relm4 commands should ask these helpers whether a reply is still current; do not add a second sequencer API in the shell. GPUI keeps its own request generations on connection forms and live sessions.

| Helper | Use when |
|---|---|
| `Generation` / `is_current` | Exact match: only the latest ticket for one load path may apply. |
| `LatestApplied` | Ordered apply: a newer ticket may land first; older tickets must not overwrite it. |
| `RevisionedGeneration` | Exact match plus a revision stamp that invalidates pending work when the editor content changes. |
| `replace_in_flight` / `replace_scoped_in_flight` | Cancel the previous in-flight token when starting a replacement load. |
| `SingleFlight` | Refuse a second overlapping operation until the first finishes. |
| `after_mutation` | Run a refresh only after its mutation, without letting a later mutation overtake an earlier refresh. |

Grid, editor and sidebar loads keep attaching a ticket at start and dropping stale replies in the update path.

## Column widths: policy vs measure

`bookie-app-services::column_widths` owns remembered widths and the numeric sizing **policy**: monospace cell counts (CJK double-width), type and empty-table defaults, and which painted strings a shell should measure. Persistence stays in the same module (`ColumnWidthStore`).

Font **measurement** stays in the shell. The Linux app measures those strings with Pango in the font the grid paints. A future GPUI (or other) shell supplies its own text metrics and calls the same policy; it must not fork CJK, cap, or type-default rules into UI code.

## Async work via commands

Components do not call `tokio::spawn` directly. They issue commands:

```rust
sender.command(|out, shutdown| {
    shutdown
        .register(async move {
            let result = some_async_work().await;
            out.send(MyCmd::Done(result)).ok();
        })
        .drop_on_shutdown()
})
```

The command runs on the Tokio runtime Relm4 owns, and is cancelled when the component is destroyed. **Always use `drop_on_shutdown`** unless the work is critical to complete (rare; saving user data is the main case).

## Talking to drivers

Driver interaction is centralised in `app::services::database_service::DatabaseService`. Components never call `core::DriverRegistry` directly.

The service is not a Relm4 `Worker` and has no request/reply enums. It is a plain struct the application owns as an `Arc` and passes explicitly into the windows and dialogs that need it. It owns the connection map, health, the reconnect monitor, the audit runtime and the policy configuration, and it hands out a guarded connection handle:

```rust
let Some(conn) = self.window_connection() else {
    return;
};
sender.command(move |_, shutdown| {
    shutdown
        .register(async move {
            let control = operation_control::bounded(timeout_secs);
            let result = conn
                .fetch_rows_controlled(schema.as_deref(), &table, offset, limit, &control)
                .await;
            // route the outcome back through an Input message
        })
        .drop_on_shutdown()
});
```

`DatabaseService::get` and `handle` wrap the live connection in a `PolicyGuard` before returning it, so a component cannot reach a raw driver connection even by accident. Classification, approval, masking, audit and driver-panic containment all happen inside that handle.

Why centralise: connection lifecycles, retries, health pings, cancellation and policy are concerns the interface must not reimplement.

Editor failures carry only audit receipts returned by the exact guarded statement, including streamed cursor operations. A receipt is available only after its journal write succeeds. The error view offers a link for each receipt and opens the Audit Log filtered to that operation; it never guesses from the newest journal row. If the operation has left the recent-record window, the viewer reports that it is unavailable. Without a receipt, the existing error view has no Audit Log action.

## State that does not belong in a component

The GTK editor validates streamed-page order, row width, schema and offsets before updating its page cache. Shared result storage and page accounting live in `bookie-results`.

Some state outlives any single component: open connections, user preferences, query history, the workspace cache and the MCP bridge. The application owns these as `Arc`s and passes them explicitly into each window, tab and dialog that needs them. They were global singletons before explicit ownership was introduced, and the `Arc` handles replaced them.

`apps/linux/app` `services::workspace` owns each window's tab membership, preview status, open-table decisions and save-before-close counters. The collection accepts app-owned payloads; it has no GUI dependency. The GTK adapter owns controllers, page order, dialogs and the `AdwTabView` close handshake. The app adapter writes the existing `services::workspace_state` record format and identifiers.

Workspace serialization, restoration, draft files and the background writer live in `apps/linux/app` `services::workspace_state` (with `tab_mark` and `workspace_disk`). The app supplies configuration and draft-directory paths at store creation. GTK page ordering, snapshot collection and persistence timers remain in the app; the saved format and directory names are unchanged.

Each GTK window owns its editing registries and passes their `Rc<RefCell<_>>` handles to its tabs. The GTK app owns the structure draft registry and the per-tab read cancellation scopes. Closing a tab cancels its reads, and disconnecting cancels all reads in that workspace. Shared row-edit types and operations remain in `bookie-app-services::change_tracker`; the GTK adapter delivers edit events to Relm4. The separate GTK window registry tracks windows on the main thread.

## Two persistence primitives, deliberately not one

`services::state_file::StateFile<T>` and `services::workspace_state::WorkspaceStore` both own a background writer thread, which makes them look like duplicates. They are not, and merging them would lose a guarantee.

| | `StateFile<T>` | `WorkspaceStore` |
|---|---|---|
| Unit of write | the whole `T` | per-connection entries |
| Write shape | serialize the owned value | reload from disk, merge the pending entries, save |
| Concurrency | one owner, revision coalescing | in-process lock, sequence-ordered; other processes are excluded only by the single-instance lock, which is skipped when its runtime directory is unavailable |
| On failure | settles waiters with a write error | restores the pending entries for the next attempt |
| Errors | `String` | typed `WorkspaceFlushError` |

The read-modify-write under a file lock is the point: two windows save different connections at the same time, and a whole-value write would drop whichever landed first. `StateFile` is correct for a single owned document such as preferences; `WorkspaceStore` is correct for a map many windows write into. Use `StateFile` for new whole-document state, and do not port `WorkspaceStore` onto it.

## Anti-patterns to flag in review

- `gtk::glib::clone!` capturing `&mut` references to model fields. Use `ComponentSender` and route via `Input`.
- Async work spawned with raw `tokio::spawn` from inside a component. Use `sender.command`.
- A new global singleton for state the application could own and pass in. Pass it via `Init` or parent to child `Input`. Existing `thread_local!` registries are constrained to current GTK main-context callers; they are not a precedent to extend, especially from `app-services` worker code.
- A `Component` doing async work in its `init`. Promote to `AsyncComponent`.
- One enormous `Input` enum with 30 variants. Split the component.
- Seeding an edit from a widget's display label. A text or JSON cell over 40,000 bytes shows a truncated value with a "… (+N more chars)" marker, and an edit seeded from the label could persist the marker. Carry the full value in the model and never read it back from the label.
- Deciding what a control does from an engine name. The Stop button reads the connection's cancellation capability, including session execution, so adding a new engine does not require editing a name list.

## Testing components

Relm4 ships test helpers but they require a running GTK main loop, which requires a display fixture in CI. BookiE's policy:

- Test pure logic by extracting it into plain Rust functions or a separate `services` module. Test those.
- Do not write component-level tests until a reproduced defect requires that layer of coverage.
- Prefer integration tests at the driver layer and unit tests at the model layer.

## Regression cases: browse planning and metadata identity

Browse SQL planning is pure and shared between counts and pages. A validation error clears the count through the existing request-generation failure path and surfaces the error; it cannot fall back to an unfiltered total. Delayed sidebar metadata is accepted only for the same connection allocation, so reconnecting the same saved UUID does not make an old response current. The planner and its pure tests live in `bookie-app-services::browse_query`; real-database fixtures stay in the app test tier. Connection identity tests remain in `services/database_service.rs`.

Completion identity and reconnect behavior are described in [architecture](../../../ARCHITECTURE.md) and constrained by ADR 0008.

Workspace metadata destinations are validated before draft staging. Reused draft files retain private permissions, and a missing published body is staged under a new UUID. Prepared files remain available if an error occurs after metadata publication begins.

## Function-size exception for Relm4 construction

While `apps/linux/` remains, Relm4 `init`, `update`, and `build_*` functions may accumulate widget wiring that has no natural seam. Splitting them arbitrarily produces helpers that are called once and read worse than the original. The exception covers only widget construction and message dispatch, not logic inside them. New UI work targets GPUI and does not use it.

The baseline file does not distinguish these from the rest, on purpose. A UI file at its baseline still cannot grow.

## Unsafe sites

Current Latest-package `unsafe` sites in `apps/linux/app` are forced by native APIs: `qdata` access, `libc::flock` and locale initialisation. Keep each block to the one call, behind a safe function, and cover the wrapper with a test. Live code-convention rules stay on [code conventions](../../code-conventions.md#lints-unsafe-and-the-toolchain).
