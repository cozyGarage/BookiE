# BookiE user guide

BookiE is a native database client. This guide describes shared product behaviour (engines, connect, browse, query, policy and transfer) that both frontends implement where they ship a surface. Screenshots and many chrome steps reflect the last GTK ship, [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) (GitHub Latest). GPUI is the primary frontend for new work and the 0.3.0 path on `main`; its preview limits are in [known limitations](known-limitations.md#gpui-frontend-appsgpui-unsupported-preview) and the [GPUI README](../apps/gpui/README.md). The in-tree GTK app is historical maintenance only ([ADR 0058](decisions/0058-gpui-primary-gtk-historical.md)). Published artifacts and package requirements are in [platforms](platforms.md). Limits are in [known limitations](known-limitations.md). Per-engine capability detail is in the [driver maturity table](adding-drivers.md#driver-maturity). Developer documentation starts at [docs/README.md](README.md).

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

## Connect

![Saved connections with environment markers and quick actions](images/connections-light.png)

1. Click **New connection** (the `+` in the header), or use **Add Connection**, **Import from URL…**, or **Import connections…** on a fresh profile.
2. Pick the database engine, then enter host, port, database, and user (or select the database file for SQLite / DuckDB).
3. Click **Test** to verify connectivity, then **Connect**.

### Connection options

- **Socket connections**: For MySQL, MariaDB, or PostgreSQL, specify a local Unix socket file (e.g. `mysql://user@/db?socket=/run/mysqld/mysqld.sock`).
- **SSH tunneling**: Configure an SSH bastion host. BookiE verifies host keys against `$XDG_CONFIG_HOME/bookie/known_hosts` and prompts before trusting unknown keys. To go through more than one host, choose **Add jump host** in the SSH section; reorder or remove jump hosts with the buttons on each row. Jump hosts need the built-in SSH client. See [connections](connections.md#ssh-jump-hosts).
- **Several connections in one window**: Open another saved connection while one is open and its tabs join the same tab bar, labelled with the connection name. The selected tab decides which connection the header and sidebar show. Closing the window asks once about unsaved changes in every connection; **Disconnect** closes only the connection in front.
- **TLS verification**: Select verification strictness, up to **Verify full** (validates certificate authority and host identity).
- **Imported URLs**: **Import from URL…** saves the connection straight away. A URL that points at `localhost`, a loopback address or a socket is saved as **Local** without TLS. Any other host is saved as **Production**, with **Verify full** TLS for PostgreSQL, MySQL and MongoDB (the drivers whose URL can choose a TLS mode; the others keep TLS off until you edit the connection), because a pasted URL names no environment or certificate settings. If the server has no TLS or a self-signed certificate, add the driver's own option to the URL (`?sslmode=require` or `?sslmode=disable` for PostgreSQL, `?ssl-mode=REQUIRED` or `?ssl-mode=DISABLED` for MySQL and MariaDB, `?tls=true` or `?tls=false` for MongoDB), or edit the saved connection. An explicit TLS option in the URL is always kept.
- **Environment markers**: Tag connections as **Local**, **Dev**, **Staging**, or **Production**. Production connections display a red badge, a tinted header, and `[Production]` in the window title.
- **Keyring security**: Passwords stay in the desktop keyring (Secret Service via `oo7`). Plaintext connection files never store credentials.
- **CLI launch**: Open databases directly from a terminal: `bookie books.db` or `bookie postgres://user@host:5432/db`.
- **Attached SQLite databases**: The SQLite driver can use configured attachments, but the connection form does not currently provide controls to add or edit them. Existing attachment lists are preserved when editing the same connection.
- **Bundles**: Export or import connections with optional passphrase encryption to share configurations across machines.
- **Peer import**: Import connection drafts from DBX, DBeaver, DataGrip, Navicat, RESP.app or Another Redis Desktop Manager. DBX import reads connection settings only; saved SQL and credentials are not imported. Other peer importers do not import credentials. Save each draft to enter credentials through Secret Service. Unsupported engines and active transport settings are listed in the import preview.

## Browse a table

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/browse-dark.png">
  <img alt="BookiE browsing a table with column types, keys, and cell editors" src="images/browse-light.png" width="100%">
</picture>

Click any table in the sidebar to open it in a preview tab. Editing the table or selecting **Keep Tab** makes it permanent.

Navigation uses **First**, **Previous**, **Next**, and **Last**. Choose a page size from 1 to 5,000 rows on the pager; Preferences sets the default. The status line shows how long the current page took to load beside its row count. Unsorted tables with primary keys use fast keyset seeks.

![Structured filter presets and condition builder](images/filter-builder.png)

### Grid operations

- **Edit cells**: Double-click or press F2/Enter. Changes remain pending (marked with a dot on the tab) until saved with `Ctrl+S`. Preview the exact SQL changes before saving. Undo and redo with `Ctrl+Z` / `Ctrl+Y`.
- **Insert and delete**: Press `Ctrl+N` to insert a row, `Delete` to remove selected rows, and `Ctrl+Shift+N` to set a cell to NULL.
- **Filter and sort**: Press `Ctrl+F` to open the structured filter bar. The WHERE field, **Saved filters** menu, **Clear all**, and **Apply** share one row, with the rule editor available under disclosure. Save named filter presets per table. Right-click any cell to **Filter by This Value**. Click a column header to sort; click the same header again to reverse that key. Click another header to add a secondary local sort key on the loaded rows (the previous key becomes a tie-breaker). The active keys appear in order above the grid or on the browse pager; **Clear sort** (header menu or pager) removes them. Query-result sort stays local and does not re-run SQL.
- **Foreign key jumps**: Right-click a foreign key cell and choose **Go to Referenced Row** to open the target table filtered to that specific record.
- **Referencing rows**: Right-click a saved row in a table with detected incoming foreign keys and choose **Show Referencing Rows** to open matching child records with pre-populated filters. The action is unavailable for new draft rows; referenced values must be present and non-NULL.
- **Value choices**: Single-column foreign keys offer up to 100 candidate values in the cell editor. Scalar PostgreSQL enum and MySQL/MariaDB enum/set columns have choice popovers. Composite foreign keys do not have a candidate picker. Changes remain pending until Save.
- **Estimated totals**: An estimate marker distinguishes an engine estimate from an exact row count. Unfiltered PostgreSQL, MySQL/MariaDB and SQL Server tables use estimates when available; filtered tables or unavailable estimates use exact counts, which can take longer.
- **Select a column**: Choose **Select Column** in a column header menu, or press `Ctrl+Space` on a cell. **Add Column to Selection** and **Extend Selection to Column** build a multi-column selection. Selected columns are shaded, their headers are bold and underlined, and the status bar shows the column count with statistics. A column selection covers the loaded rows only. `Esc` or a click on a cell clears it, and so does loading another page.
- **Copy a selection**: `Ctrl+C` and **Copy as** act on the selected columns over the loaded rows. The selection count in the status bar opens **Copy TSV**, **Copy CSV**, **Copy JSON** and **Copy IN list**; nothing is sent to the database.
- **Set Cells to Value**: On an editable table, **Set Cells to Value…** (cell menu) or **Set Column to Value…** (column header menu) sets the selected rows, or the selected columns over the loaded rows, to one typed value or NULL. Key, generated and identity columns, NULL into a NOT NULL column and text that does not fit the column type are refused before anything is staged. The change is a pending edit and follows the normal Save path.
- **Copy as formats**: Right-click a row selection and choose **Copy as** to copy complete selected rows as **CSV**, **CSV (with headers)**, **Markdown**, **Text Table** (aligned ASCII borders with right-aligned numeric cells), **JSON Lines** (newline-delimited JSON objects), or **Values List** (multi-row SQL tuples with engine-specific escaping). Numeric columns are right-aligned across grid cells, inline editors, and Text Table / Markdown copies for easy magnitude comparison.
- **Paste rows**: Paste tab-separated spreadsheet data (`Ctrl+V`) directly into cells. Each value is type-checked before staging.
- **ENUM & SET pickers**: Double-click an ENUM or SET cell to open a dedicated item selection popover with an **Apply** button.
- **Long values & JSON**: Cells over 8 KiB show a preview and size. Right-click to **View Value** (up to 64 KiB text / 16 KiB hex) or **Edit Full Value…** (up to 1 MiB) with automated JSON formatting. **View Value** includes decoded previews for MessagePack and schema-less Protobuf payloads, and renders image previews for PNG, JPEG, GIF, and WebP bytes in binary columns.
- **Auto-refresh & sticky gutter**: Toggle the auto-refresh button in the bottom pager bar to refresh the current page every 15 seconds. The sticky row-number gutter remains visible while scrolling wide tables horizontally.
- **Row inspector & statistics**: View all columns and data types in the side inspector. Select multiple rows to view aggregate count, sum, average, min, and max.

## Show an ER diagram

Right-click a schema, or a table, in the sidebar and choose **Show ER Diagram**. The export button in the diagram window also offers **Export Data Dictionary…**, which saves the same tables, columns, indexes and foreign keys as a document. BookiE reads the tables of that schema (up to 150, with a notice if there are more) and draws each as a card with its columns, primary-key and foreign-key badges, and a line for every foreign key. Cancel the read with **Cancel** or by closing the window. Drag to pan; use **+**, **-**, **0**, the arrow keys or Ctrl+scroll to zoom and move; click a card or a name in the list on the left to select it and see what it references. Engines that do not report foreign keys show the tables without relations.

## Run SQL

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/sql-editor-dark.png">
  <img alt="BookiE SQL editor with query results in the light theme" src="images/sql-editor-light.png" width="100%">
</picture>

In a focused result grid, **Ctrl+Shift+J** opens **Jump to Column** and **Ctrl+Alt+F** opens **Find in Loaded Rows**. The dialog supports match case, whole words, regular expressions and a column scope. On keyed editable grids it also offers Replace and Replace all for text cells; read-only and undecodable cells are skipped and counted. **Ctrl+Home** and **Ctrl+End** navigate to the first and last loaded rows.

### Editor controls

- **Open editor**: Press `Ctrl+E` or `Ctrl+T` to open a SQL tab.
- **Name and tag tabs**: Use the tab context menu or `F2` to name a tab. Saved tags appear in the workspace tab overview and can be searched from Open Quickly (`Ctrl+P`).
- **Split editor**: Click **Split** in the toolbar to edit side-by-side with shared carets and independent scroll.
- **Code folding**: Press `Ctrl+Shift+[` inside any block to fold it; `Ctrl+Shift+]` or the gutter markers unfold blocks.
- **Line bookmarks**: Press `Ctrl+F2` to bookmark or clear the current line. Press `Ctrl+Shift+Down` or `Ctrl+Shift+Up` to jump between bookmarks in this editor. The bookmark toolbar menu can clear every bookmark in the buffer.
- **Autocompletion**: Context-aware suggestions for keywords, schemas, tables, and columns.
- **Bound parameters**: Write `:name` in your query; BookiE prompts for typed values before execution without string concatenation.

### Query execution

- **Execute**: Press `Ctrl+Enter` (or click **Run**) to run selected SQL or the full buffer. Press `Ctrl+Shift+Enter` to run only the statement under the cursor.
- **Cancel**: Press `Escape` to cancel a running query where the driver supports it.
- **Timeout retry**: If a query times out, click **Run again** in the toolbar to run with an extended deadline once.
- **Error navigation**: Click **Go to error** on a failed statement to jump directly to the character location in your SQL.

### Progressive streaming & spooling

Single-statement PostgreSQL `SELECT` queries stream progressively:
- The first page remains visible while more rows arrive. The result reports whether it is receiving rows, complete, cancelled, timed out or incomplete.
- **In-memory cache**: Each result cache keeps pages within an estimated 64 MiB row window. The GTK app shares a 256 MiB estimated page budget across streamed-result pages, including pages retained by pins and exports; this estimate is not a process RSS limit.
- **Encrypted disk spool**: Evicted pages write to a local encrypted spool (up to 4,096 pages, 1 GiB quota), keeping earlier pages navigable via **Previous page** without re-running the query.
- **Export all rows** is available once the query completes and reads the saved result without running the SQL again. For an incomplete result, export the available page instead.
- After a streamed query completes, **Continuous scrolling** switches from the page controls to a single scrollable grid. Pages load from temporary storage as rows come into view. The grid can retain two visible pages within its 64 MiB estimated row window and the shared 256 MiB page budget; if the visible range needs more memory, it offers the page view. If a page cannot be loaded, use **Retry loading pages** or return to the page view. Find in Loaded Rows is available in the page view.
- A completed streamed result also has **Find in all rows** in its header. Type text and press Enter to search every saved page in the background; use match case, whole words, regular expression and column scope as needed; use the match buttons to step through up to 10,000 matches; each match selects its row and moves the active cell there, even when the page is sorted locally, so the detail panel follows the match. **Show matching rows** opens the matches as a new result that you can page through, pin and export. **Cancel** stops a running search. Cells that cannot be read are skipped and counted, and NULL never matches text. Replace stays on the loaded page through **Find in Loaded Rows**, not through the spool.
- In a completed streamed result, right-click a cell and choose **Show All Rows Equal to This Value** or **Show All Rows Not Equal to This Value** to filter every saved page by that exact value, with the same new result as **Show matching rows**. The match is exact and typed: a NULL cell matches only NULL, empty text only empty text, and "not equal" keeps NULL rows. Values that cannot be read are refused. The older **Filter by This Value** still filters only the loaded page.
- **Compare…** in the editor toolbar compares two complete results from this connection. Pick the left and right result, optionally tick the key columns, and choose **Compare**. Without a key, whole rows are compared and row order is ignored. With a key, a changed row appears as a **Before** and **After** pair, and the cells whose value changed are highlighted (and described as Changed to screen readers) in both rows. The key must be unique and have no NULL values. Values hidden by policy masking compare as the text shown. The comparison reads saved results only, shows at most 100,000 differing rows or 64 MiB of them, whichever comes first (counts stay exact), and writes an entry to the audit journal. A comparison that cannot run, such as one with a duplicate or NULL key, keeps the dialog open with the reason so you can pick another key. **Compare…** is reachable with Tab and Enter. Results whose columns share a name, as in a join that returns two `id` columns, cannot be compared yet.
- Other statement shapes and database engines load capped results.

### Sessions, explain plans & history

- **Timeout retry**: When a query times out, click **Run again with a longer timeout** (4× duration) for an immediate one-shot extended run.
- **Side-by-side split & code folding**: Use **Split** to edit the query in two synced panes. Place the cursor and press `Ctrl+Shift+[` to fold a block, or use the toolbar's fold menu (`⋯`) to unfold.
- **Results & Errors switcher**: Results and Errors share a linked bottom switcher. Errors displays a badge count only when errors occur; click **Go to error** to jump directly to the failing statement position.
- **Session mode**: Toggle **Session** to bind the tab to a dedicated connection for transactions and temporary tables. PostgreSQL, SQLite and MariaDB temporary tables from the active editor session appear under **Temporary tables** when the server exposes their metadata; select one to show its rows in that session's results. These entries belong to that editor session, not other live sessions. MySQL, SQL Server and DuckDB temporary tables are not listed. Session-aware Structure editing is not available. When a transaction is active, use **Commit & close session** or **Roll back & close session**.
- **Explain plans**: Click **Explain** to inspect execution plans. PostgreSQL displays a visual **Tree** with cost-distribution bars alongside raw text; SQLite provides an indented tree.
- **Query history**: Press `Ctrl+H` to toggle the bottom history drawer. Statements containing secrets are automatically excluded.
- **Saved queries & Open Quickly**: Press `Ctrl+D` to save a query, `Ctrl+Shift+B` to browse queries, create folders, assign queries and keywords, and `Ctrl+P` for Open Quickly across tabs, saved queries, connections and up to 50 recent successful editor queries from the current connection. Choosing a past query opens it in a new editor tab. Search matches query names, SQL, and keywords. Deleting a folder leaves its queries available as unfiled.

## Search database values

Open the main menu and choose **Search Database Values…** to look for a value in every table of the connection.

1. Type the value. **Contains** matches part of a text column and ignores case where the engine allows it. **Equals the value exactly** matches whole values; turn on **Also match numbers and ids** to compare integer, decimal and UUID columns as well.
2. Press **Search**. Tables are read one at a time and the dialog names the table in progress. **Cancel** stops the search.
3. The result lists the tables with matches, how many rows matched and in which columns. **Open filtered** opens that table narrowed to the matching columns.

A search covers at most 200 tables, 24 columns in each table and 25 matching rows per table, and the result says when something was left out. It skips hidden schemas, binary and JSON columns, and never changes data. Each statement follows the connection's policy and is recorded in the audit log, so a policy denial or a timeout ends the search and is recorded. The feature is available on PostgreSQL, MySQL, MariaDB, SQLite, DuckDB and SQL Server.

## Import and export

![Export scope dialog choosing data scope before format](images/export-wizard.png)

- **Export**: Press `Ctrl+Shift+E`, or use Export Results from a result grid, to export the front tab. Select **Scope** before choosing your format: CSV, JSON, JSON Lines (`.jsonl`), Markdown, HTML, XML, SQL, or Excel (`.xlsx`). For a browse tab, Scope offers the current table page; for a SQL result it offers the visible page or the complete saved result. On PostgreSQL, **All matching table rows** exports the whole table, or the active filter and sort, from one consistent snapshot taken when the export starts. Other engines refuse a full-table export; export the current page or a query result instead.
- **JSON and JSON Lines** mark JSON cells with a `$bookie` type wrapper. `type: json` keeps parsed JSON nested; `type: json_text` stores the exact source text as a string, preserving whitespace, duplicate keys and number spelling. SQL NULL remains plain `null`. JSON Lines still writes one object per physical line, and the same encoding applies to Copy as JSON Lines.
- **Maximum rows (optional)**: Leave this empty to export the selected scope, or enter a whole number of at least 1. Export writes at most that many rows and reports when more source rows were omitted. This setting does not expand the chosen scope or enable full-table export on another engine. The dialog handles one table or result at a time.
- **Custom CSV delimiter**: Import and export accept 1 to 8 characters, such as `||` or `::`, without a quote or line break. Leave the custom field empty to use the selected standard separator. This changes CSV parsing and output, not the source values.
- **Import**: Right-click any table and choose **Import CSV…**, or import from a schema header to create a new table. Excel `.xlsx` files read the first populated sheet. Delimiters, headers, encodings (UTF-8, Windows-1252, UTF-16), and column mappings are detected automatically and can be remembered per table.
- **Update existing rows**: When you import into an existing table on PostgreSQL, SQLite, DuckDB, MySQL or MariaDB, **Existing rows** offers **Update the existing row**. Pick the key under **Match rows by**: the table's primary key or one of its unique indexes. A row in the file whose key is already in the table replaces the other mapped columns of that row, and a row with a new key is added. A table with no primary key or unique index cannot use this mode. The approval prompt and the audit record state that existing rows may change. Without this mode, a duplicate key stops the import.
- **Several files**: In the file chooser of **Import CSV…** for an existing table, select up to 20 files. You set the separator, header, mapping and write mode once, for the first file, and the same choices apply to the others, so every file needs the same columns in the same order. Each file asks for its own approval and is written in batches as for a single file. **Cancel** stops the file in progress and cancels the rest. The run stops at the first file that fails, and the final message lists every file as written, stopped, cancelled or not started. A run is limited to 256 MB of files and 2,000,000 rows.

## Preferences and updates

Open **Preferences** from the primary menu.

- **Default page size** sets how many rows a new browse tab loads (1 to 5,000).
- **Appearance** can set font family, size and weight independently for the application interface, SQL editor, result grid and error text. Blank family, size 0 and System weight restore each default. Row density modes (compact, comfortable, spacious) configure cell spacing, and system high-contrast mode (`prefers-contrast: more`) increases border and focus visibility.
- **Check for Updates** reports whether a newer release is available. The first launch of a new version shows a What's new dialog with that version's AppStream notes. A quieter startup check can show a dismissible banner when a newer release exists.

## Safety

BookiE checks every statement before it runs:

```mermaid
flowchart TD
    Statement[SQL Statement / Query] --> Guard[PolicyGuard]
    Guard --> Classify[Classify Statement Kind]
    Classify --> PolicyCheck{Rules Evaluation}
    PolicyCheck -->|Needs Approval| AskUser[Request Human Approval]
    AskUser -->|Approved| Intent[Write Audit Intent to Journal]
    PolicyCheck -->|Allowed| Intent
    PolicyCheck -->|Denied| AuditDeny[Audit Terminal Denied]
    Intent --> Driver[Database Driver Execution]
    Driver --> Mask[Mask Sensitive Data]
    Mask --> AuditSuccess[Write Terminal Audit Succeeded]
    AuditSuccess --> Result[Return Result to UI / MCP]
```

- Writes on a read-only connection are refused.
- Depending on the connection's environment and your policy, risky statements (for example a `DELETE` without `WHERE`, or schema changes in production) ask for your approval first. The time spent waiting for approval is not counted in the statement's elapsed time.
- BookiE records governed operation outcomes in a local audit journal when it is available. MCP and operations that require audit persistence are refused if the journal is unavailable. A Local or Dev policy may allow a human write to continue after audit-intent failure; that write may succeed without being recorded.

## Back up and restore PostgreSQL

From the app menu, choose **Back Up Database…** to save a custom-format `.dump` file, or **Restore from Backup…** to restore one. These actions are available for PostgreSQL connections and use the installed `pg_dump` and `pg_restore` tools. The tools' major version is checked against the server's: `pg_dump` must be the same major version as the server or newer, and `pg_restore` must be the same or older. With PostgreSQL 18 client tools and a version 16 server, a backup works and a restore is refused with "pg_restore 18 is newer than the server (16); install the matching client"; install client tools that match the server to restore. They work over the connection's configured SSH and TLS route. Restore requires a writable connection and approval; both operations are audited. Cancel stops the running tool. Cancelling a backup removes its partial file. If a restore is cancelled or fails after `pg_restore` starts, the result is unknown. BookiE records that outcome and keeps governed writes blocked on that connection, including after reconnect; other connections remain available. There is not yet an in-app action to reconcile it. Check the database state before deciding how to proceed.

## Snapshots

Database snapshots are not available. [ADR 0015](decisions/0015-database-snapshots.md) records the accepted design. PostgreSQL logical backup and restore are available separately; see [Back up and restore PostgreSQL](#back-up-and-restore-postgresql).

## AI agents (MCP)

BookiE can let an AI assistant use your saved connections through the Model Context Protocol. Open **Preferences → MCP** to create a token and choose whether it is read-only or can also write. A token created there covers the connections that exist at that moment and may call every tool its scope allows. `bookie-agentd --issue-token` can narrow a token to chosen connections with `--connection` and to chosen tools with `--tool`; a token with a tool list is refused every other tool, and the tool list shows it only those.

```mermaid
flowchart LR
    subgraph Client ["AI Agent / IDE"]
        MCP[MCP Tool Call]
    end
    subgraph Daemon ["bookie-agentd / GUI"]
        ScopeCheck{Token Scopes Valid?}
        AllowCheck{Connection Allowlisted?}
        Guard[PolicyGuard Engine]
    end
    subgraph Target ["Database"]
        DB[(Database Engine)]
    end

    MCP --> ScopeCheck
    ScopeCheck -->|No| Deny1[Deny Access]
    ScopeCheck -->|Yes| AllowCheck
    AllowCheck -->|No| Deny2[Deny Access]
    AllowCheck -->|Yes| Guard
    Guard --> DB
```

The token appears once; the dialog reports whether it was saved in the system keyring. If saving fails, copy it into your MCP client configuration before closing the dialog. Every agent statement goes through the same safety checks, and agent changes follow the approval rules of the connection's environment. `bookie-agentd` runs the same server without the window, for headless use.

**Connecting without a network port.** Besides the loopback address `127.0.0.1:17432`, the desktop app listens on a Unix socket at `$XDG_RUNTIME_DIR/bookie/mcp.sock`. Only your own user can open it, and the tokens work the same way. An MCP client that can start a command should use `bookie-agentd --connect-socket` as that command; it relays the client's standard input and output to the socket and needs no policy file. Pass a path after the flag for a socket in another place. MCP clients do not send a token on their own, so put one in the command's environment as `BOOKIE_MCP_TOKEN`; the relay adds it to every request that carries none, and a token the client sends itself wins. The same applies to `bookie-agentd --policy` over standard input, which reads `BOOKIE_MCP_TOKEN` as the default token, and to the HTTP endpoint, which accepts `Authorization: Bearer <token>` (for example Claude Code's `--header`). To close the TCP port completely, start BookiE with `BOOKIE_MCP_HTTP=off`; the socket stays available. The socket exists only while the desktop app is running, and **Preferences → MCP** shows its path.

Open **Audit Log** from the main menu to review persisted operation records. Each record shows its connection, principal, kind, outcome, row count and duration, and expands to its operation id, policy rule, stored statement and error. Statement text appears in the redacted form the journal keeps. A Local or Dev policy may allow a human write to continue after audit-intent failure without a persisted record; see [Safety](#safety).

The Audit Log, Server Activity, Explain plan, Table and Index Health and Catalog windows zoom their result view (not the buttons or headers) with Ctrl+scroll, Ctrl+plus, Ctrl+minus and Ctrl+0 (back to normal); the zoom applies to that window only and is not saved.

MCP data responses use the versioned `bookie-tagged-v1` format. Check `value_format` and decode each cell by `$type`; values are tagged even when they fit in a JSON number. A wide integer is returned like this:

```json
{"$type":"int64","value":"9007199254740993"}
```

Keep the digits as text or parse them with a lossless integer type. Parsed JSON uses nested tags, including `json_number` values whose digits stay strings. `json_text` contains the original JSON text; keep it as text when duplicate keys, whitespace or number spelling matter. Clients that expect primitive JSON cells must update their decoder. CSV exports keep their existing format.

Two read-only tools help an agent plan without guessing definitions. `routine_source` returns the definition text of one function or procedure on PostgreSQL or SQL Server, given its schema and name. For an overloaded PostgreSQL function it answers with the candidate signatures, and you repeat the call with `arguments` set to the identity arguments that `list_objects` shows inside the routine detail. A routine the connection's database role cannot execute (PostgreSQL) or view (SQL Server) is reported as not found, the same as one that does not exist. Aggregates have no definition text. Definitions are cut at 64 KiB and flagged `truncated`. `schema_context` returns a compact snapshot of the tables, columns and primary-key columns the token can reach, optionally for one schema. It stops at 200 tables, 100 columns per table, 5,000 columns or 64 KiB, and `truncated` and `limit` say which cap applied. Both tools need a token that may use the connection, and both are audited as metadata reads; the audit journal keeps the routine's name but never its definition text.

The tool list carries read-only and destructive hints for MCP clients. Only the table, metadata, routine and schema-context tools are marked read-only. Tools that run SQL are marked as able to change data, even when they preview first. The hints are advisory: they never grant a permission and the safety checks still decide every call.

## Keyboard shortcuts

Press Ctrl+? for the full list. The most used:

| Keys | Action |
|---|---|
| Ctrl+E / Ctrl+T | New SQL editor tab |
| Ctrl+Enter | Run the selection, or the script when nothing is selected |
| Ctrl+Shift+Enter | Run the statement at the cursor |
| Ctrl+S | Save pending changes (or the SQL file) |
| Ctrl+Z / Ctrl+Y | Undo / redo a pending change |
| Ctrl+F | Filter rows |
| Ctrl+Alt+F | Find in loaded rows |
| Ctrl+Shift+J | Jump to a column |
| Ctrl+Space | Select the column of the active grid cell |
| Ctrl+Shift+L | Reveal the open table in the sidebar |
| Ctrl+D | Save query as favorite |
| Ctrl+Shift+B | Open saved queries (favorites) |
| Ctrl+Shift+E | Export results from the front tab |
| Ctrl+Alt+G | Focus the active result grid (reopens a hidden Results panel) |
| Ctrl+Alt+E | Focus the SQL editor |
| Ctrl+P | Open Quickly |
| Ctrl+H | Query history |
| Ctrl+Tab | Most recently used tab |
| Ctrl+/ | Toggle a line comment |
| Ctrl+Shift+[ | Fold the SQL block at the cursor |
| Ctrl+Shift+] | Unfold all SQL blocks |
| Ctrl+F2 | Toggle a bookmark on the current line |
| Ctrl+Shift+Down / Up | Jump to the next or previous bookmark |
| F5 | Refresh the table |
| Ctrl+W | Close the tab |

### Results panel

Each SQL editor keeps its own bottom panel. **Results** or **Ctrl+J** hides or shows it from the SQL editor or result grid. Hiding preserves the loaded rows, selection and current result set; it does not run SQL. **Ctrl+Alt+G** focuses the visible result grid for the selected query or browse tab and reopens a hidden Results panel; **Ctrl+Alt+E** returns focus to the SQL editor. Neither chord runs a query. **Results** and **Errors** form a switcher with the active view marked: choosing **Results** while Errors is shown returns to the existing result selector, and choosing it again hides the panel. **Errors** shows a count when statements fail, listing errors with a **Go to error** action that jumps directly to the failing statement in the SQL buffer. Below statement results, a dedicated **Messages** section renders server-emitted notices, warnings, and `PRINT` output with severity markers and copy actions.

Drag the divider to resize the panel. **Maximize results** hides the SQL area; **Restore editor** returns to the previous divider position and SQL focus. Hiding a maximized panel also restores the editor. Panel size is retained within the open editor, not across an application restart. Closing the query releases its panel with the rest of that editor.

## What BookiE does not include

- No account, hosted service or paid tier.
- No browser interface and no runtime driver plugins.
- No database snapshots. [ADR 0015](decisions/0015-database-snapshots.md) records the accepted design; snapshots are not available in the current application.
- [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) is the last GTK package set ([platforms](platforms.md)). The 0.3.0 path is GPUI; that frontend ships as an unsupported Linux preview until it passes the release gate in [ADR 0058](decisions/0058-gpui-primary-gtk-historical.md).

Keyboard shortcuts are listed above. Limits are in [known limitations](known-limitations.md).

## Third-party license notices

The Arch package installs generated dependency notices at `/usr/share/doc/bookie/THIRD_PARTY_NOTICES.md`. Read the file with a text editor or `less /usr/share/doc/bookie/THIRD_PARTY_NOTICES.md`. The AppImage carries the notices in its bundled application tree. The generated source copy is [THIRD_PARTY_NOTICES.md](../apps/linux/packaging/THIRD_PARTY_NOTICES.md).

These notices describe the packaged Rust dependency graph. System libraries have their own distribution-provided license records; the generated file is not a complete inventory of those libraries. The About dialog shows BookiE's own license.
