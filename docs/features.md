# BookiE features

This page describes current BookiE behavior in the historical GTK Linux app, which remains the supported release until GPUI passes its gate ([ADR 0058](decisions/0058-gpui-primary-gtk-historical.md)). GPUI is the primary frontend for new work and is an unsupported preview; its limits are in [known limitations](known-limitations.md#gpui-frontend-appsgpui-unsupported-preview) and the [GPUI README](../apps/gpui/README.md). Published artifact versions and package requirements are listed in [platforms](platforms.md). Steps and shortcuts are in the [user guide](user-guide.md). Limits are in [known limitations](known-limitations.md). Per-engine capabilities are in the [driver maturity table](adding-drivers.md#driver-maturity).

## Databases

| Engine | Maturity | Notes |
|---|---|---|
| PostgreSQL | Stable | Broadest test coverage, including server-confirmed cancellation and verified TLS through SSH. |
| MySQL and MariaDB | Stable | Unix socket connections are supported. |
| SQLite | Stable | File based. Additional database files can be attached under custom schema aliases. |
| SQL Server | Stable | Kerberos sign-in is available. Stop sends a TDS Attention and keeps the connection for queries and statements. |
| ClickHouse | Stable | Mutations are awaited, so saved edits show up in the grid. |
| MongoDB | Experimental | Collections, find and aggregate. An optional authentication database can be set. |
| Redis | Experimental | One host and port. Sentinel and Cluster are not supported. |
| DuckDB | Experimental | Built in. |
| Cassandra / ScyllaDB | Experimental | Read-only browsing and SELECT queries over plain TCP, on the one node you connect to. TLS, writes, row offsets beyond 100,000 and server-side cancel are not available. |
| Oracle Database | Experimental | Read-only browsing and SELECT queries over plain TCP. TLS, writes and server-side cancel are not available. |

Drivers are linked at build time. There is no plugin system ([ADR 0001](decisions/0001-no-plugin-system.md)).

![Saved connections, with the environment marker for each](images/connections-light.png)

## Connect

- The welcome screen offers up to three recently opened connections, with their driver and environment shown on each card.
- Saved connections keep passwords in the desktop keyring (Secret Service), not in BookiE's own files.
- SSH tunnels use the built-in client. Native Linux builds can also use system OpenSSH. BookiE asks before trusting an unknown host key; backend and jump-chain limits are in [known limitations](known-limitations.md#editing-and-connections).
- The built-in SSH client can go through a chain of up to eight hosts. Add, reorder and remove jump hosts in the connection form; their passwords and key passphrases are kept in the desktop keyring, one entry per host.
- One window can hold several open connections. Opening another saved connection adds its tabs to the same tab bar, and each tab says which connection it belongs to while more than one is open. The selected tab decides which connection the header, the sidebar and Safe Mode show. Saving, loading and exporting from a tab always use that tab's own connection. Closing the window asks once about unsaved changes in every connection and names them; Save writes each tab to its own connection and Cancel keeps every connection open. Disconnect closes one connection and its tabs. A connection that fails to open reports the error without disturbing the others. Each window reopens its connections at the next start.
- TLS has several strictness levels, up to checking both the certificate authority and the host name.
- Each connection has an environment: Local, Dev, Staging or Prod. A Prod connection shows a red badge, a tinted header and `[Production]` in the window title.
- A read-only connection refuses every change. On older MySQL-compatible servers without session-level read-only transaction support, BookiE relies on its policy guard to refuse changes.
- SQLite connections support attaching additional database files under custom schema aliases, enabling cross-schema queries and unified catalog browsing.
- The sidebar Catalog group lists functions, procedures and triggers (and the other catalog kinds the engine supports). Click a kind to load its objects under it, up to 200 shown; schemas hidden in the sidebar filter stay hidden. Click an object, or "Show all in Catalog…", to open the Catalog dialog on that kind.
- A connection can be filled from a URL such as `postgres://user@host:5432/db`.
- Connections can be exported and imported. An export encrypted with a passphrase includes stored credentials. A plaintext export contains none.
- Connection drafts can be imported from DBX `dbx.db`, DBeaver `data-sources.json`, DataGrip `dataSources.xml`, Navicat `.ncx`, RESP.app `connections.json` and Another Redis Desktop Manager exports. DBX import reads supported connection settings only; it does not import saved SQL or credentials. The other peer importers do not import credentials. Unsupported engines and active transports are listed in the import preview. Save each draft to enter credentials through Secret Service. DBeaver and DataGrip folders become nested connection groups when present.
- Saved connections can live in nested groups (for example `Prod / EU`). The welcome list shows the hierarchy and can collapse or expand each folder. Organisation stays in the local sidecar beside `connections.json`; connection files never gain secrets.

## Browse and edit tables

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/browse-dark.png">
  <img alt="Browsing a table in BookiE with column types and key marks" src="images/browse-light.png" width="100%">
</picture>

- Click a table or view in the sidebar to open it in a preview tab. Edit or keep the tab to make it permanent.
- Tables are read in bounded pages. The pager accepts a custom page size from 1 to 5,000 rows (Preferences sets the default). The status line shows how long the current page took to load beside its row count. Deep forward navigation uses primary-key seeks where supported; previous-page, last-page and explicitly sorted paths may use offsets on some engines. See [known limitations](known-limitations.md#data-and-values).
- Toggle **Auto-refresh** in the bottom pager bar to automatically refresh the current page every 15 seconds while monitoring live data changes.
- Edit a cell with a double-click, F2 or Enter. Edits stay pending, with a dot on the tab, until Ctrl+S. Undo and redo apply to pending edits.
- Sticky row-number gutter keeps row numbers visible as columns scroll horizontally.
- Eligible PostgreSQL views exposing a complete base-table primary key use the same staged edits, approval and audit as tables. Computed columns stay read-only and inserts are offered only when the view accepts them. MySQL/MariaDB and SQL Server views use the same path; see [view-editing limits](known-limitations.md#editing-and-connections).
- Insert rows, delete rows and set a cell to NULL. Changes are saved in one transaction where the engine supports it.
- NULL, empty text and unsupported values look different. Booleans show a check box with a third state for NULL. Sparse document fields that an object lacks show as (missing) and remain distinct from NULL.
- The header shows the column name and exact engine type. Primary key columns have a key mark and foreign key columns a link mark; comments are available in Column details. Numeric columns (integers, floats, decimals) are right-aligned across grid cells, inline editors, and formatted copies.
- Filter with the filter bar, and save filters by name per table. Sort by clicking a header; click further headers to add local secondary sort keys on the loaded page, and clear sort from the header menu or pager.
- Foreign key navigation is bidirectional: **Go to Referenced Row** opens the parent table, and **Show Referencing Rows** navigates to matching child records in referencing tables with pre-populated filters.
- Single-column foreign keys offer a bounded candidate-value picker. Scalar PostgreSQL enum and MySQL/MariaDB enum/set columns have choice popovers. Paste tab-separated cells with Ctrl+V. Unfiltered PostgreSQL, MySQL/MariaDB and SQL Server tables use estimated row counts when available; estimates are marked separately from exact counts.
- Copy selections in multiple formats: CSV, CSV with headers, Markdown, Text Table (aligned ASCII borders with right-aligned numeric cells), JSON Lines, and Values List (SQL multi-row tuples with dialect-specific syntax).
- Select whole columns from the header menu or with Ctrl+Space. Copy, **Copy as** and the selection statistics then act on those columns over the loaded rows, and the status bar offers TSV, CSV, JSON and IN list copies of the current selection.
- **Set Cells to Value** stages one typed value or NULL into the selected cells of a keyed, editable browse table. Key and generated columns, NULL into NOT NULL columns and values that do not fit the column type are refused before anything is staged; the change then follows the normal Save path. Query result grids support column selection and Copy as but not Set Cells to Value.
- Row density modes (compact, comfortable, spacious) adapt vertical cell padding to preference and display scaling, while high-contrast mode (`prefers-contrast: more`) boosts focus ring visibility, border delineation, and pending-state indicators.
- **Table and Index Health** (PostgreSQL only, next to Server Activity in the main menu) runs fixed read-only reports from built-in statistics: dead rows with size and last vacuum and analyze, estimated bloat, unused indexes, duplicate or overlapping indexes and tables read mostly by sequential scans. Each report shows at most 50 rows, can be cancelled by closing the dialog, goes through the same policy and audit path as any read and skips schemas hidden in the sidebar and objects the role cannot see. A row can copy a ready-made `VACUUM` or `DROP INDEX CONCURRENTLY` statement or open it in an editor tab. The statement is never run for you.
- Hide and reorder columns, and reset dragged column widths. The choice is remembered per table.
- Long cells over 8 KiB show a preview and byte count. **View Value** displays up to 64 KiB rendered text or 16 KiB hex. **Copy Value** copies complete values. Eligible text and JSON cells can be edited in the full-value dialog with semantic JSON formatting.
- **View Value** adds a read-only **Decoded** section below the hex dump when binary bytes are valid MessagePack, or look like schema-less Protobuf (shown by field number, as a best guess). Other bytes show the hex dump only. The preview never replaces the bytes that **Copy Value** copies.
- The row inspector lists every column and its type. Selection statistics show count, sum, average, min, and max across numeric columns.

### Filters and search

![Structured filter rule editor](images/filter-builder.png)

![Filter applied in the data grid](images/filter-applied.png)

- **Search Database Values** (main menu, next to Back Up Database) finds a value across the tables of the current connection on PostgreSQL, MySQL and MariaDB, SQLite, DuckDB and SQL Server. **Contains** matches text columns and ignores case where the engine allows; **Equals** matches whole values and can include integer, decimal and UUID columns. It reads one table at a time, at most 200 tables, 24 columns per table and 25 rows per table, skips hidden schemas, and every statement goes through the usual policy checks and audit log. Each table that matches has **Open filtered**, which opens its table tab narrowed to the matching columns. Cancel stops the search and the result says how many tables were not searched.

## Write SQL

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/sql-editor-dark.png">
  <img alt="The SQL editor in BookiE, with query result below" src="images/sql-editor-light.png" width="100%">
</picture>

- Ctrl+E opens an editor tab. Ctrl+Enter runs the selected text, or the whole script when nothing is selected. Ctrl+Shift+Enter runs the statement at the cursor. Escape cancels a running query when the server supports it. Ctrl+Alt+G focuses the active query or browse result grid (and reopens a hidden Results panel); Ctrl+Alt+E returns focus to the SQL editor.
- Syntax highlighting, code folding, line bookmarks and a side-by-side split of the same query.
- Server messages: PostgreSQL `NOTICE` and `WARNING`, SQL Server `PRINT` and low-severity `RAISERROR`, and MySQL or MariaDB warnings show in a Messages section under the statement's result, with severity, code and text, a Copy button and a count in the status line. The status line tooltip shows the run time and any approval wait. See [known limitations](known-limitations.md#interface) for the bounds.
- Completion offers keywords, tables after `FROM` and `JOIN`, and the columns of the tables named in the statement. `alias.` and `table.` narrow the list. Chosen names are inserted quoted for the engine.
- Bound parameters: Write `:name` in queries; BookiE prompts for typed values before execution without string concatenation.
- Progressive streaming: Single-statement PostgreSQL `SELECT`s stream within an estimated 64 MiB row budget; overflow pages spill to a local encrypted spool so previous pages remain revisitable without re-running SQL. The first page stays selected while rows arrive, and the result shows whether it is receiving, complete or incomplete. The newest page and the page currently being viewed remain in memory while later pages arrive; if a stream times out or is cancelled, received pages stay selected. After successful completion, Export all rows reads the stored result without executing the query again.
- Local sort and filter: Sorting and filtering loaded query results are local and do not re-execute SQL. Multiple column headers stack as local sort keys on the loaded rows; clear sort restores load order.
- Whole-result Find and Filter: Once a streamed result is complete, **Find in all rows** searches every saved page in the background (up to 10,000 matches, with Cancel), with match case, whole words, regular expression and column scope. It steps through matches with the match buttons and loads the page that holds each one. **Show matching rows** copies the matching rows into a new encrypted result with its own paging, continuous scrolling, pinning and Export all rows. Neither runs SQL again. Page-local Replace for keyed editable text cells is available from **Find in Loaded Rows**.
- Cell filter: the cell menu of a completed streamed result filters all saved rows to those equal, or not equal, to the cell's exact typed value.
- Compare results: **Compare…** diffs two complete results from one connection. Without a key it compares whole rows and ignores order; with chosen key columns it also shows changed rows as Before and After and highlights the cells that changed. NULL, empty text and empty bytes stay different, and a comparison records an entry in the audit journal.
- Session mode binds tabs to dedicated connections for temporary tables and transactions, displaying live transaction state. PostgreSQL and SQLite temporary tables from the active editor session appear in a separate sidebar group and open in that editor's results. Session-aware Structure editing and other-engine support remain limited; see [known limitations](known-limitations.md#editing-and-connections).
- Visual explain plans: PostgreSQL displays execution trees with relative cost bars; SQLite displays indented trees.
- Timeout retry: Queries that hit timeouts offer an instant extended retry button.
- Query history & saved queries: Toggle history with `Ctrl+H`, save queries with `Ctrl+D`, organize them into folders and search keywords with `Ctrl+Shift+B`, and use Open Quickly with `Ctrl+P`. Open Quickly also lists up to 50 recent successful editor queries from the current connection; choosing one opens it in a new editor tab.

### Split editor and streaming

![Split SQL query editor with side-by-side execution](images/sql-split-editor.png)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/stream-pager-dark.png">
  <img alt="Stream result pager showing retained row range" src="images/stream-pager-light.png" width="100%">
</picture>

## Tables and structure

![The table menu in the sidebar](images/table-menu-light.png)

The sidebar table menu has Edit Structure, Show CREATE TABLE, Show ER Diagram, Import CSV, Rename Table, Truncate Table and Drop Table.

- Edit Structure has tabs for columns, indexes and foreign keys, and an SQL Preview tab. On PostgreSQL, Show CREATE TABLE and structure changes keep expression, partial, descending, INCLUDE and non-btree indexes as the server defines them.
- Rename Table is refused while the table has open tabs, so no pending change is lost.
- Truncate Table asks for confirmation and runs through the same guard as every other statement. SQLite does not support it.
- Drop Table asks for confirmation and names the tables that reference it before you confirm.
- Show ER Diagram (also on a schema row) draws the schema's tables as cards with their columns, key badges and foreign-key relations. It reads at most 150 tables with the connection's metadata calls, under the operation timeout, and can be cancelled. Pan by dragging, zoom with the buttons or Ctrl+scroll, and pick a table in the list to centre it. Cards are laid out automatically and cannot be moved. Copy the diagram as Mermaid or DBML text, or use the export button in the diagram window and choose **Export Data Dictionary…** to save the schema's tables, columns, indexes and foreign keys through the usual export dialog. It reads through the policy-guarded connection, can be cancelled, stops at 100,000 metadata rows, and is refused when the catalog read was truncated or skipped objects.

![The structure view of a table](images/structure-light.png)

![Structure view with foreign keys and metadata](images/structure-foreign-keys.png)

## Import and export

![Export scope dialog choosing data scope before format](images/export-wizard.png)

- Export a table page or a query result as CSV, JSON, JSON Lines, Markdown, HTML, XML, SQL or an Excel workbook. Ctrl+Shift+E exports the front tab. For a SQL result, Scope can target the visible page or the complete saved result. On PostgreSQL, a table can also be exported in full from one consistent read snapshot. **Maximum rows (optional)** limits the chosen scope and reports when more source rows were omitted; it does not enable unsupported full-table export.
- **Export Tables as CSV** saves up to 256 selected tables as separate files in a chosen folder. Each table uses its own consistent read snapshot, and an optional limit applies independently to each table. The summary reports limited, failed and unstarted tables. Existing files are not replaced. The action is available only for drivers that support consistent snapshot export.
- JSON and JSON Lines exports mark JSON cells with a `$bookie` type wrapper. Parsed JSON stays nested under `type: json`; exact-source JSON stays as its original text under `type: json_text`. SQL NULL remains plain `null`. CSV import and export accept custom delimiters of 1 to 8 characters without quotes or line breaks.
- CSV export can protect cells that start like formulas, and can keep plain numbers unprotected so they import back into numeric columns.
- Import CSV into an existing table, or create a new table from a CSV file. Separator, header row and column mapping are detected and can be changed. The quote character, backslash escaping and file encoding (UTF-8, Windows-1252, UTF-16) can be set.
- Import accepts Excel `.xlsx` files. The first worksheet with data is read.
- Import into an existing table can update rows that already exist. On PostgreSQL, SQLite, DuckDB, MySQL and MariaDB, choose **Update the existing row** and a key (the primary key, or a unique index without a condition); rows with a new key are inserted and rows with an existing key are changed. The approval and the audit record say that existing rows may be updated. Other engines offer insert only.
- Import into an existing table can take up to 20 files in one run. The first file's separator, header and column choices apply to every file, each file must have the same columns, and each file asks for its own approval. One Cancel stops the file in progress and the rest. The run stops at the first file that fails, and the report names it. Together the files can hold up to 256 MB and 2,000,000 rows.
- Mappings can be remembered per connection and table.

## Preferences and updates

![Application preferences and connection safety configuration](images/preferences.png)

- Preferences set the default browse page size and independent font family, size and weight for the application interface, SQL editor, result grid and error text.
- **Check for Updates** in the primary menu reports whether a newer release is available. The first launch of a new version shows a What's new dialog with the AppStream notes for that version. A quieter startup check can show a dismissible banner when a newer release exists.

## Safety and records

- Every statement is checked before it runs. Writes on a read-only connection are refused.
- Depending on the environment and policy, risky statements ask for approval first.
- Governed operations record terminal outcomes in a local audit journal. Operations that require audit persistence are refused when it is unavailable; an explicit Local/Dev policy can allow a human write after audit-intent failure, so that write may not be recorded.
- Values are never silently changed. An unsupported value stays visible as unsupported ([ADR 0007](decisions/0007-type-and-value-preservation.md)).

## PostgreSQL backup and restore

Back Up Database and Restore from Backup in the app menu use the installed `pg_dump` and `pg_restore`. They use the connection's configured SSH and TLS route. Restore requires a writable connection and approval, and both operations are audited.

## AI agents (MCP)

BookiE can let an AI assistant use saved connections through the Model Context Protocol. A token is created in Preferences. It is read-only or read and write, and it covers the connections that exist when it is created. `bookie-agentd` can also limit a token to chosen connections and, with `--tool`, to chosen tools; a token without a tool list may call every tool its scope allows. Besides listing and describing objects, agents can read a routine definition (`routine_source`) and a bounded schema snapshot (`schema_context`). Every MCP request goes through the same policy guard as the desktop app. The headless `bookie-agentd` process serves MCP without a window. Data responses use a tagged value format that keeps wide integers exact ([user guide](user-guide.md#ai-agents-mcp)).

## What BookiE does not include

- No account, hosted service or paid tier.
- No browser interface and no runtime driver plugins.
- No database snapshots. [ADR 0015](decisions/0015-database-snapshots.md) records the accepted design; snapshots are not available in the current application.
- Supported packages are Linux GTK builds ([platforms](platforms.md)). The GPUI frontend ships only as an unsupported Linux preview until it passes the release gate in [ADR 0058](decisions/0058-gpui-primary-gtk-historical.md).

Detailed behavior, keyboard shortcuts, and limits are documented in the [user guide](user-guide.md) and [known limitations](known-limitations.md).
