# GTK async ownership

Relm4/GTK async ownership while `apps/linux/` remains. Live architecture points here ([ADR 0060](../../decisions/0060-erase-gtk-from-live-docs.md)).

### Relm4 / GLib path

```mermaid
sequenceDiagram
    autonumber
    box rgba(31, 79, 72, 0.15) GLib Main Context (GTK Thread)
        participant UI as GTK4 / Libadwaita Widgets
        participant Comp as Relm4 Component Model
    end
    box rgba(14, 36, 33, 0.25) Tokio Async Runtime (Threadpool)
        participant Cmd as Relm4 Async Command
        participant Guard as PolicyGuard
        participant Driver as Database Driver
    end

    UI->>Comp: User Action (e.g. Run Query, Seek Page)
    Comp->>Cmd: Spawn Command with Generation ID & CancellationToken
    Note over Comp,Cmd: GTK thread remains non-blocking & responsive
    Cmd->>Guard: Execute Statement
    Guard->>Driver: Run Query on Tokio Worker Pool
    Driver-->>Guard: Raw Stream / Paged Rows
    Guard-->>Cmd: Masked Result Set
    Cmd->>Comp: Component Message (Result, Generation ID)
    alt Generation ID Matches Current View
        Comp->>UI: Update RowStore (gio::ListModel) / GtkColumnView
    else Generation Stale (User switched tab / cancelled)
        Comp->>Comp: Drop Result (Prevents UI Desynchronization)
    end
```

### Result streaming and memory spooling

This diagram applies to the GTK SQL editor. GPUI materializes results instead ([trait boundaries](../../../ARCHITECTURE.md#trait-boundaries)).

```mermaid
flowchart TD
    subgraph Engine ["PostgreSQL Driver"]
        Cursor["Server-Side Cursor (SELECT)"]
    end

    subgraph MemoryBudget ["64 MiB In-Memory Budget"]
        PageNew["Newest Retained Page"]
        PageRecent["Recent Pages"]
    end

    subgraph DiskSpool ["Transient Result Spool (1 GiB quota)"]
        Spool["Process-Local Encrypted Spool<br/>(Up to 4,096 evicted pages)"]
    end

    subgraph UIView ["GTK ColumnView Grid"]
        Store["RowStore (gio::ListModel)"]
        Pager["Result Pager Controls<br/>(Previous / Next Retained Page)"]
    end

    Cursor -->|Stream Pages| MemoryBudget
    MemoryBudget -->|Over 64 MiB Budget| Spool
    Pager -->|Navigate Back| Spool
    Spool -->|Restore Page| UIView
    MemoryBudget --> UIView
```

| Rule | Detail |
|---|---|
| Threading | GTK objects stay on the GLib main context. DB and blocking work run on Tokio via Relm4 commands; results return as component messages. |
| Command scope | Component-scoped commands for tab/component lifetime. Detached Relm4 tasks only for independent persistence/cleanup. |
| Tabs | `AdwTabView` workspaces; Relm4 controllers keyed by tab UUID. Session membership, tab↔connection maps and open-sessions restore live in `apps/linux/app` `services::window_sessions` ([ADR 0061](../../decisions/0061-unified-workspace-and-gpui-architecture.md)); each live connection is a distinct `PolicyGuard`. |
| Browse grid | Bounded pages in `RowStore` (`gio::ListModel`); weakly cached `RowObject`s. |
| SQL editor results | Supported single-statement PostgreSQL `SELECT`s stream guarded cursor pages within a 64 MiB estimated-row budget; a newest page larger than the budget remains. Pins and overlapping snapshots may retain more. Other engines and query shapes use capped materialization; these estimates are not a process-memory ceiling ([ADR 0011](../../decisions/0011-paged-query-results.md)). |
| Identity | Sidebar refresh tokens hold a weak session reference. Tab results keep their tab UUID across connection switches. |

