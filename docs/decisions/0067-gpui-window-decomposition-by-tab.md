# 0067: GPUI window decomposition by tab

- **Status**: Accepted (2026-12-07)
- **Date**: 2026-12-07
- **Amends**: [ADR 0061](0061-unified-workspace-and-gpui-architecture.md) §5 and §6 (seam, order and rendering rule), [ADR 0063](0063-gpui-design-system.md) §4 (text field and dialog exceptions)
- **Related**: [0057](0057-interactive-transactions-are-tab-owned-sessions.md), [0005](0005-server-side-cancellation.md)

## Context

[ADR 0061](0061-unified-workspace-and-gpui-architecture.md) §6 names the target for GPUI window state: a `WorkspaceModel` with per-tab `TableTabState` / `QueryTabState`, a `TaskSupervisor` keyed by `(Scope, JobKind)`, and an overlay router. It does not say where decomposition starts, in what order, or how rendering is isolated. Since then, contributors have followed several different first steps:
- splitting chrome into child views;
- grouping fields into plain structs;
- adding more per-kind work tickets to `GridView`;
- caching the grid pane.

None of them reached the target, and `GridView` kept growing. One grid still serves every tab, so a load or edit that finishes after a tab switch can land on the wrong tab, and one window cannot hold several query tabs.

[ADR 0063](0063-gpui-design-system.md) §4 prefers `gpui-component` controls, including editor and dialog. The app keeps its own text field and dialog stack for safety reasons that were never recorded.

## Decision

1. **The tab is the seam.** Each open tab is a GPUI entity that owns its state. They are the 0061 `TableTabState` and `QueryTabState`.
   - A **table tab** owns:
     - its grid state: source, mode, pager, find, filter, selection, cell cursor, cell edit, compare and order;
     - its `TableState<GridDelegate>`;
     - its staged edits, sort and scroll.
   - A **query tab** owns its `EditorState`, its run slots and its result grid.
   - The window keeps only what spans tabs:
     - the live session and catalog;
     - chrome: sidebar, tab strip, toolbar and status bar;
     - the dialog stack.
   - Switching tabs shows another entity; it never reloads or swaps state.

2. **One order.** Work proceeds in this order:
   1. Table tab entity.
   2. Query tab entity and several query tabs in one window.
   3. `TaskSupervisor` replaces the per-kind work tickets, scoped per tab.
   4. Overlay router over the existing surface stack.
   5. Chrome entities.
   6. Several connection sessions per window (0061 §5).

   A step may start before the previous one merges only if it touches none of the same state.

3. **No second ownership model.**
   - Do not add per-tab state as new `GridView` fields. Until the table tab entity exists, tab-scoped state goes in the grid state, which becomes that entity's state.
   - Do not add new `Ticket` fields; extend the existing tickets until the `TaskSupervisor` replaces them.
   - Other decomposition plans (by visual part, by field grouping, or caching panes of the shared view) are superseded by this order.

4. **Rendering rule.**
   - The window renders the active tab as a child view.
   - A child view is wrapped in `.cached()` only when a render-count test shows its parent re-rendering it for changes it does not read.
   - A decomposition pull request must not raise any count in the GPUI render-count tests.
   - Chrome becomes separate entities (step 5) only when those tests show the cost.

5. **The grid renderer stays.** Tables keep `gpui-component` `DataTable` through `GridDelegate`. Replacing it with another table or a painted grid needs a new ADR backed by release-build frame-time measurements.

6. **Exceptions to 0063 §4.**
   - Single-line fields use BookiE's `TextInput`. It keeps no undo history for masked secrets, handles IME, and can be built without a `Window`, which the library input requires on every construction path.
   - Dialogs and prompts use BookiE's surface stack and `dialog_surface` parts. The stack blocks keys behind approval prompts and refuses Enter for destructive actions, and the library dialog stack does not enforce either rule.
   - The SQL editor and the table stay on `gpui-component`.
   - Moving either exception to the library needs a new ADR.

7. **Proof per step.** Each decomposition pull request:
   - adds tests that switching away and back keeps the moved state (filter, sort, page, cursor, scroll and staged edits, as they apply);
   - keeps the render-count tests at or below their counts;
   - removes the `GridView` fields it moved.

   Field counts are not a target.

## Clarifications for step 1 (2026-12-07)

These clarify how decision 1 to decision 7 apply to the table tab step. They do not change the target.

- **Pending edits no longer block tab changes.** Once each table tab owns its state, opening or switching tabs is allowed while another tab has unsaved edits. The edits stay in their tab until saved or discarded. This replaces the old rules that refused the change and reloaded on every switch.
- **"Never reloads" applies after a tab's first load.** A tab restored from the saved workspace loads the first time it is shown. An explicit refresh, or a reload after a save in that tab, is still allowed.
- **The run-slot swap stays until step 2.** Inside the query tab, run slots still move their source and edits into the query grid. Step 1 removes only the swap between the query side and table tabs.
- **In step 1 only the table body becomes a per-tab child view.** The control strip, filter row and compare bar keep rendering from the window until a later step moves their listeners.
- **Work tickets stay per window until step 3.** Opening a table while another table is loading may cancel that load, and saves stay one at a time. Results apply to the tab entity captured when the work started, never to whichever tab is current.
- **The window's list of tab entities is allowed.** Holding one entity handle per open tab is how the window owns its tabs; it is not a per-tab `GridView` field under decision 3. With one session per window, a tab is keyed by its table identity and entity handle; stable tab ids arrive with several sessions per window.

## Rationale

State is scoped to the tab: edits, loads, filters and transactions ([ADR 0057](0057-interactive-transactions-are-tab-owned-sessions.md)) belong to one tab. The defects of the shared grid come from storing tab-scoped state once per window, and splitting chrome first does not fix them. Peer GPUI clients that keep a thin root give each tab its own entity holding its editor and results.

Splitting by visual part is costly because many listener closures capture the whole view. A tab entity moves its own listeners with it. Giving each tab its own grid entity also isolates rendering, so typing in one surface no longer has to rebuild another. That makes a separate caching project unnecessary.

Keeping `DataTable` follows the evidence: no measurement shows the table renderer is the bottleneck.

## Alternatives considered

- **Split sidebar, palette, tab strip and status bar into entities first:** rejected. It does not fix tab-scoped defects, and those parts read and write `GridView` state through closures that would all need rewiring.
- **Cache the shared grid pane first:** rejected. It reduces renders but keeps one grid for every tab and its defects. Per-tab grid entities give the same isolation.
- **Keep one window entity and cache heavy sub-views:** rejected. It keeps tab-scoped state stored once per window.
- **Painted canvas grid:** rejected without release-build frame measurements showing `DataTable` is the bottleneck.
- **Move text fields and dialogs to the library now:** rejected. It drops the masked-field, approval key-blocking and destructive-Enter rules, or re-implements them around the library.
- **Several sessions per window first (0061 §5):** rejected. It multiplies the shared-grid problem across sessions.

## Consequences

- The window decomposition issues follow the order in decision 2.
- [ARCHITECTURE.md](../../ARCHITECTURE.md) and the GPUI README describe `GridView` as the current owner and this record as the target.
- [ADR 0061](0061-unified-workspace-and-gpui-architecture.md) §6 stays the target model; this record decides how to reach it. [ADR 0063](0063-gpui-design-system.md) §4 stays the default for new controls, with the two exceptions above.
