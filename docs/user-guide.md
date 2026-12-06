# BookiE user guide

BookiE is a native database client. This guide describes shared product behaviour (engines, connect, browse, query, policy and transfer) for the GPUI 0.3.0 path ([ADR 0058](decisions/0058-gpui-primary-gtk-historical.md)). Preview limits and chrome that GPUI does not yet expose are in [known limitations](known-limitations.md#gpui-frontend-appsgpui-unsupported-preview), the [GPUI README](../apps/gpui/README.md) and the [gap inventory](archive/design/gpui-feature-gaps.md). Screenshots may still match the legacy GTK package [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12). Published artifacts and package requirements are in [platforms](platforms.md). Per-engine capability detail is in the [driver maturity table](adding-drivers.md#driver-maturity). Developer documentation starts at [docs/README.md](README.md).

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

You can also pass a SQLite or DuckDB file, a `.sql` script or a connection URL as the first argument when you start BookiE: a database file opens as a connection, a script opens in the SQL editor, and a URL opens the New connection form filled in for you to review. A script opened before you connect appears in the editor once you connect.

### Screen sharing

In GPUI, choose **More → Privacy mode** or press `Ctrl+Shift+F12` to mask connection details while sharing your screen. The setting survives restart. Other open BookiE windows check for changes once a second. Look for **Privacy mode on** in each window before sharing it.

BookiE shows aliases for saved connections and hides connection form fields, history and audit previews, diagnostic details, and built-in server activity results. Turn privacy mode off to review the original diagnostic or verify a pending SSH host key. User SQL and ordinary query results remain visible. Clipboard, exports, saved profiles, and SQL execution keep their original values.

### Connection options

- **Socket connections**: For MySQL, MariaDB, or PostgreSQL, specify a local Unix socket file (e.g. `mysql://user@/db?socket=/run/mysqld/mysqld.sock`).
- **SSH tunneling**: Configure an SSH bastion host. BookiE verifies host keys against `$XDG_CONFIG_HOME/bookie/known_hosts` and prompts before trusting unknown keys. To go through more than one host, choose **Add jump host** in the SSH section; reorder or remove jump hosts with the buttons on each row. Jump hosts need the built-in SSH client. See [connections](connections.md#ssh-jump-hosts).
- **TLS verification**: Select verification strictness, up to **Verify full** (validates certificate authority and host identity).
- **Imported URLs**: **Import from URL…** saves the connection straight away. A URL that points at `localhost`, a loopback address or a socket is saved as **Local** without TLS. Any other host is saved as **Production**, with **Verify full** TLS for PostgreSQL, MySQL and MongoDB (the drivers whose URL can choose a TLS mode; the others keep TLS off until you edit the connection), because a pasted URL names no environment or certificate settings. If the server has no TLS or a self-signed certificate, add the driver's own option to the URL (`?sslmode=require` or `?sslmode=disable` for PostgreSQL, `?ssl-mode=REQUIRED` or `?ssl-mode=DISABLED` for MySQL and MariaDB, `?tls=true` or `?tls=false` for MongoDB), or edit the saved connection. An explicit TLS option in the URL is always kept.
- **Timeouts**: The **Timeouts** section of the connection form sets a connect timeout and a query timeout in whole seconds (1 to 3600). Empty uses the default.
- **Environment markers**: Tag connections as **Local**, **Dev**, **Staging**, or **Production**. Production connections display a red badge, a tinted header, and `[Production]` in the window title.
- **Keyring security**: Passwords stay in the desktop keyring (Linux Secret Service or macOS Keychain). Plaintext connection files never store credentials.
- **Attached SQLite databases**: The SQLite driver can use configured attachments, but the connection form does not currently provide controls to add or edit them. Existing attachment lists are preserved when editing the same connection.
- Multi-connection windows and CLI `bookie …` launch live on the legacy GTK package; GPUI opens one live connection per window today ([gap inventory](archive/design/gpui-feature-gaps.md#linux-v0212-user-guide-chrome)).
- **Bundles**: Export or import connections with optional passphrase encryption to share configurations across machines.
- **Peer import**: Import connection drafts from DBX, DBeaver, DataGrip, Navicat, RESP.app or Another Redis Desktop Manager. DBX import reads connection settings only; saved SQL and credentials are not imported. Other peer importers do not import credentials. Save each draft to enter credentials through Secret Service. Unsupported engines and active transport settings are listed in the import preview.

## Browse a table

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/browse-dark.png">
  <img alt="BookiE browsing a table with column types, keys, and cell editors" src="images/browse-light.png" width="100%">
</picture>

Click any table in the sidebar to open it. In GPUI, reopening a table that is already open reloads from the live session rather than restoring prior filter, sort, page or cursor state. Preview tabs and **Keep Tab** belong to the legacy GTK package ([gap inventory](archive/design/gpui-feature-gaps.md#linux-v0212-only-interface-notes)).

Navigation uses **Previous** and **Next** (and First/Last where the pager offers them). In GPUI, choose a page size from the paging menu (500, 1,000, 5,000 or 20,000 rows). Shared default page size on the legacy GTK package is a product preference (1 to 5,000). The status line shows how long the current page took to load beside its row count. Unsorted tables with primary keys use fast keyset seeks where the path supports them.

![Earlier structured filter builder (before the GPUI funnel)](images/filter-builder.png)

### Grid operations

- **Edit cells**: Double-click or press F2/Enter. Changes remain pending (marked with a dot on the tab) until saved with `Ctrl+S`. Preview the exact SQL changes before saving. Undo and redo with `Ctrl+Z` / `Ctrl+Y`.
- **Row edit mode**: On a writable table, choose **Row** from the edit modes. Moving to a different row opens SQL review for the edited row. **Save** applies the changes. **Cancel** leaves them staged. Use Classic for edits that span multiple rows. Resolve pending edits before switching modes.
- **Draft edit mode**: Choose **Draft** on a writable table with a primary key. **Queue draft** or `Ctrl+S` keeps the proposed changes in the window so you can switch tables. Open **Drafts** in the top bar and select a draft to review its SQL. **Apply draft** runs it and **Cancel** keeps it queued. Resolve a table's queued draft before queuing more changes for that table.
- **Replace text**: **Replace text…** (cell menu or command palette) on an editable table finds text in the loaded rows and replaces it, with Match case, Whole word and Regex options and a choice of all columns or the active column. Only text cells change, and primary key columns are never touched. The replacements are pending edits (marked in the grid): review and save them, or Discard.
- **Duplicate a row**: Choose **Duplicate row…** in the cell menu to open the New row form filled with the active row's values; nothing is inserted until you review and confirm.
- **Auto-refresh**: **Auto-refresh** (grid menu or command palette) reloads the table every 15 seconds while no edit, form or save is pending. Choose it again to stop.
- **Insert and delete**: Press `Ctrl+N` to insert a row, `Delete` to remove selected rows, and `Ctrl+Shift+N` to set a cell to NULL.
- **Filter and sort**: The funnel above the grid opens one menu: **Filter by column rule…**, **Filter with SQL WHERE…** (tables only), **Filter loaded rows…**, **Clear all filters**, and sort ascending, descending or clear for the selected column. The funnel shows how many filters are active. The rule dialog takes one or more conditions, each a column, an operator that fits the column's type and a value; **+ Add condition** adds a row and **All conditions** or **Any condition** decides how they combine. On a table the conditions run on the server as a WHERE filter; on a query result they filter the loaded rows only. **Write SQL instead** switches the dialog to the WHERE row. Save named filter presets per table. Right-click a cell to **Filter by value** or **Exclude value**. You can also sort from a column's header menu; the strip above the grid shows "Sorted by …" and **Clear sort** removes it. Query-result sort stays local and does not re-run SQL.
- **Foreign key jumps**: Right-click a foreign key cell and choose **Go to Referenced Row** to open the target table filtered to that specific record.
- **Referencing rows**: Right-click a saved row in a table with detected incoming foreign keys and choose **Show Referencing Rows** to open matching child records with pre-populated filters. The action is unavailable for new draft rows; referenced values must be present and non-NULL.
- **Value choices**: Single-column foreign keys offer up to 100 candidate values in the cell editor. Scalar PostgreSQL enum and MySQL/MariaDB enum/set columns have choice popovers. Composite foreign keys do not have a candidate picker. Changes remain pending until Save.
- **Estimated totals**: An estimate marker distinguishes an engine estimate from an exact row count. Unfiltered PostgreSQL, MySQL/MariaDB and SQL Server tables use estimates when available; filtered tables or unavailable estimates use exact counts, which can take longer.
- **Select a column**: Choose **Select Column** in a column header menu, or press `Ctrl+Space` on a cell. **Add Column to Selection** and **Extend Selection to Column** build a multi-column selection. Selected columns are shaded, their headers are bold and underlined, and the status bar shows the column count with statistics. A column selection covers the loaded rows only. `Esc` or a click on a cell clears it, and so does loading another page.
- **Copy a selection**: `Ctrl+C` and **Copy as** act on the selected columns over the loaded rows. The selection count in the status bar opens **Copy TSV**, **Copy CSV**, **Copy JSON** and **Copy IN list**; nothing is sent to the database.
- **Set Cells to Value**: On an editable table, **Set Cells to Value…** (cell menu) or **Set Column to Value…** (column header menu) sets the selected rows, or the selected columns over the loaded rows, to one typed value or NULL. Key, generated and identity columns, NULL into a NOT NULL column and text that does not fit the column type are refused before anything is staged. The change is a pending edit and follows the normal Save path.
- **Copy as formats**: Right-click a row selection and choose **Copy as** to copy complete selected rows as **CSV**, **CSV (with headers)**, **Markdown**, **Text Table** (aligned ASCII borders with right-aligned numeric cells), **JSON Lines** (newline-delimited JSON objects), or **Values List** (multi-row SQL tuples with engine-specific escaping). Numeric columns are right-aligned across grid cells, inline editors, and Text Table / Markdown copies for easy magnitude comparison.
- **Copy as SELECT**: Select table rows, then choose **Copy as SQL** → **Copy as SELECT** in the row menu, or find **Copy as SELECT** in the command palette. BookiE copies one statement per row using its primary key. The copy limit is 5,000 rows.
- **Copy as upsert**: On PostgreSQL or SQLite, select rows and choose **Copy as SQL** → **Copy as upsert**. The generated statement inserts the row or updates by its full primary key. Primary-key values are preserved and the destination computes generated columns.
- **Paste rows**: Paste tab-separated spreadsheet data (`Ctrl+V`) directly into cells. Each value is type-checked before staging.
- **ENUM & SET pickers**: Double-click an ENUM or SET cell to open a dedicated item selection popover with an **Apply** button.
- **Long values & JSON**: Cells over 8 KiB show a preview and size. Right-click to **View Value** (up to 64 KiB text / 16 KiB hex) or **Edit Full Value…** (up to 1 MiB) with automated JSON formatting. **View Value** includes decoded previews for MessagePack and schema-less Protobuf payloads. Image previews for PNG, JPEG, GIF and WebP bytes are on the legacy GTK package ([gap inventory](archive/design/gpui-feature-gaps.md)).
- **Sticky gutter**: The sticky row-number gutter remains visible while scrolling wide tables horizontally.
- **Row inspector & statistics**: View all columns and data types in the side inspector where the chrome offers it. Select multiple rows to view aggregate count, sum, average, min, and max.

## Show an ER diagram

In GPUI, open the schema diagram from **Commands** on a live connection (layout save, Mermaid/DBML export, and guarded create/add actions on eligible writable connections: [GPUI README](../apps/gpui/README.md#schema-diagrams)). On the legacy GTK package, right-click a schema or table in the sidebar and choose **Show ER Diagram**; that window also offers **Export Data Dictionary…**. BookiE reads the tables of that schema (up to 150, with a notice if there are more) and draws each as a card with its columns, primary-key and foreign-key badges, and a line for every foreign key. Cancel the read with **Cancel** or by closing the window. Drag to pan; zoom and move with the controls the surface offers. Engines that do not report foreign keys show the tables without relations.

## Run SQL

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/sql-editor-dark.png">
  <img alt="BookiE SQL editor with query results in the light theme" src="images/sql-editor-light.png" width="100%">
</picture>

In a focused result grid, find and jump actions are available from the toolbar or shortcuts (Find, Jump to Column where the chrome offers them). Match case, whole words, regular expressions and column scope apply where the find dialog supports them. **Ctrl+Home** and **Ctrl+End** navigate to the first and last loaded rows on the current page. Find/replace in cells and other legacy-GTK-only grid chrome: [gap inventory](archive/design/gpui-feature-gaps.md).

### Editor controls

- **Tab menu**: Right-click a tab for **Close tab**, **Close other tabs** and **Close tabs to the right**. The Home tab stays.
- **Open editor**: In GPUI, `Ctrl+T` opens or focuses the single Query tab. `Ctrl+E` opens a new SQL tab on the legacy GTK package.
- **Sequences and processes**: Right-click a sequence in the sidebar catalog (PostgreSQL) and choose **Set next value…** to write an `ALTER SEQUENCE … RESTART WITH` statement into the editor for you to review and run. **Cancel a server query by process id…** (command palette; PostgreSQL and MySQL) asks for the id and then asks you to confirm.
- **Snippets**: **Insert a saved snippet…** (command palette) inserts one. **Save the editor text as a snippet…** asks for a name and saves the editor text; saving under an existing name replaces that snippet. **Delete a saved snippet…** removes one. Use `$0` for the final cursor position and `${1:default}` / `${1}` for tab stops. Escape a literal dollar sign by doubling it: `$$1` inserts `$1`, and `$$$$` inserts PostgreSQL's `$$` delimiter.
- **Autocompletion**: Context-aware suggestions for keywords, schemas, tables, and columns (`Ctrl+Space` in GPUI).
- **Bound parameters**: Write `:name` in your query; BookiE prompts for typed values before execution without string concatenation.
- **Line bookmarks**: `Ctrl+F2` bookmarks the current line; `Ctrl+Shift+Up` and `Ctrl+Shift+Down` jump between bookmarks. A reopened closed query keeps them.
- Tab rename/tags, split panes, code folding and Open Quickly folders are legacy GTK editor chrome ([gap inventory](archive/design/gpui-feature-gaps.md#linux-v0212-user-guide-chrome)).

### Query execution

- **Execute**: Press `Ctrl+Enter` to run a non-blank selection when one exists, otherwise the statement at the caret. Press `Ctrl+Shift+Enter` to run the whole buffer (at most 64 statements in GPUI; the run stops at the first failure).
- **Cancel**: Press `Escape` (or **Stop query**) to cancel a running query where the driver supports it.
- **Timeout retry**: If a query times out, use the toolbar retry action where the chrome offers an extended deadline.
- **Error navigation**: Use **Go to error** on a failed statement to jump to the character location when the position still maps.

### Results, streaming and compare

GPUI table browsing loads bounded pages. SQL results use either bounded materialization or cursor streaming: materialized results stop at 100,000 rows and also obey decoded-byte and cell budgets, while eligible single-statement PostgreSQL `SELECT`s stream from a cursor.

Streamed PostgreSQL results show pages as they arrive and keep the complete result in an encrypted spool when it fits the storage limits. Page navigation, Find in all rows, filtering and full-result export use those saved pages without rerunning the query. A cancelled, failed or incomplete stream is reported as incomplete and is not offered as a complete export. The resident-page and spool limits, and the remaining native profiling and lifecycle acceptance, are described in [known limitations](known-limitations.md#data-and-values) and tracked in [#4071](https://github.com/cozyGarage/BookiE/issues/4071).

For materialized results, Find and local filtering operate on loaded rows; Find caps its matches at 10,000. Whole-result operations on a complete streamed result can scan its saved pages. **Compare table data…** compares two tables on the same connection by shared primary key where offered. Other statement shapes and engines use bounded materialized results.

### Sessions, explain plans and history

- **Transactions**: In GPUI, query tabs are read-only outside the explicit transaction flow (Begin, run, then Commit or Rollback). Browse of session temporary tables in the GPUI sidebar is tracked in [#3783](https://github.com/cozyGarage/BookiE/issues/3783).
- **Explain plans**: Use **Explain** where the chrome offers it. PostgreSQL can show a visual tree alongside raw text on the legacy GTK package; GPUI surfaces plan output in the result views when available.
- **Clear history**: **Clear history…** on the History tab asks first, then deletes every statement that is not pinned.
- **Query history**: History is available from the Home tab and shortcuts in GPUI; the docked bottom history drawer is legacy GTK chrome. Statements containing secrets are excluded. Statements larger than 1 MiB are also excluded, including inline PostgreSQL COPY data. The history limit does not change whether a statement can run.
- **Saved queries**: GPUI can save, load and delete favorites; folders, rename and Open Quickly across tabs/connections are legacy GTK chrome ([gap inventory](archive/design/gpui-feature-gaps.md)).

## Find a value in all tables

Open the main menu and choose **Find a value in all tables…** to look for a value in every table of the connection.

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

In GPUI, open **Settings** from the palette or the chrome menu. Pages cover Appearance (colour theme and Dark theme), Fonts (UI and editor family and size), Keyboard (shortcuts) and MCP (local server and tokens). Fonts and theme save under `$XDG_CONFIG_HOME/bookie-gpui/`; details and limits: [known limitations](known-limitations.md#gpui-frontend-appsgpui-unsupported-preview).

GPUI chooses page size from the paging menu. Shared default page size (1 to 5,000 rows for a new browse tab) remains a legacy GTK product preference. Legacy GTK Preferences chrome, row density, contrast queries, Check for Updates and What's-new: [packaging archive](archive/gtk/platforms-packaging.md#latest-package-preferences-and-updates).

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
- In GPUI the approval dialog names who is asking (you, or an agent client with a shortened token fingerprint) and shows the request's place in the queue (`Request 2 of 3`). A request that lapses or is withdrawn before you answer leaves an unread entry in the notification centre. **Settings → Appearance → Alert when a write needs approval** asks the desktop to mark the window when a request arrives while BookiE is in the background.
- BookiE records governed operation outcomes in a local audit journal when it is available. MCP and operations that require audit persistence are refused if the journal is unavailable. A Local or Dev policy may allow a human write to continue after audit-intent failure; that write may succeed without being recorded.

## Back up and restore PostgreSQL

From the app menu, choose **Back Up Database…** to save a custom-format `.dump` file, or **Restore from Backup…** to restore one. These actions are available for PostgreSQL connections and use the installed `pg_dump` and `pg_restore` tools. The tools' major version is checked against the server's: `pg_dump` must be the same major version as the server or newer, and `pg_restore` must be the same or older. With PostgreSQL 18 client tools and a version 16 server, a backup works and a restore is refused with "pg_restore 18 is newer than the server (16); install the matching client"; install client tools that match the server to restore. They work over the connection's configured SSH and TLS route. Restore requires a writable connection and approval; both operations are audited. Cancel stops the running tool. Cancelling a backup removes its partial file. If a restore is cancelled or fails after `pg_restore` starts, the result is unknown. BookiE records that outcome and keeps governed writes blocked on that connection, including after reconnect; other connections remain available. There is not yet an in-app action to reconcile it. Check the database state before deciding how to proceed.

## Snapshots

On a GPUI PostgreSQL connection, open the Command Palette and choose **Manage database snapshots**. The tab lists named snapshots and restore safety copies for that database. Enter an optional label and choose **Take snapshot** to create one; choose **Restore** or **Delete** beside an item and confirm the named action.

PostgreSQL requires the source database to have no other active sessions and the current role to have `CREATEDB` plus authority to copy the source and reapply its saved owner, grants and database settings. BookiE refuses actions that the connection policy does not allow, and records the administrative outcome. A restore keeps the database being replaced as a safety copy. A database can have up to five managed snapshots and safety copies combined; deleting is explicit and there is no automatic retention. If an operation is interrupted, BookieE blocks further snapshot mutations and offers recovery review. When the target database cannot be opened, choose **Review snapshot recovery** on the failed saved connection. BookieE connects read-only through a PostgreSQL maintenance database to inspect the exact server inventory; it does not repeat the interrupted operation.

Managed snapshots are currently supported only in GPUI for PostgreSQL. SQL Server and SQLite/DuckDB snapshots are not implemented yet. PostgreSQL logical backup and restore are available separately; see [Back up and restore PostgreSQL](#back-up-and-restore-postgresql). See [ADR 0015](decisions/0015-database-snapshots.md) for engine-specific contracts and recovery requirements.

## AI agents (MCP)

BookiE can let an AI assistant use your saved connections through the Model Context Protocol. In GPUI, open **Settings → MCP** to create a token and choose whether it is read-only or can also write. On the legacy GTK package the same controls live under Preferences → MCP. A token created there covers the connections that exist at that moment and may call every tool its scope allows. `bookie-agentd --issue-token` can narrow a token to chosen connections with `--connection` and to chosen tools with `--tool`; a token with a tool list is refused every other tool, and the tool list shows it only those.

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

**Connecting without a network port.** Besides the loopback address `127.0.0.1:17432`, the desktop app listens on a Unix socket in its private runtime directory. It uses `$XDG_RUNTIME_DIR/bookie/mcp.sock` when the runtime directory is available, or a private temporary path otherwise. Only your own user can open it, and the tokens work the same way. An MCP client that can start a command should use `bookie-agentd --connect-socket` as that command; it relays the client's standard input and output to the socket and needs no policy file. Pass a path after the flag for a socket in another place. MCP clients do not send a token on their own, so put one in the command's environment as `BOOKIE_MCP_TOKEN`; the relay adds it to every request that carries none, and a token the client sends itself wins. The same applies to `bookie-agentd --policy` over standard input, which reads `BOOKIE_MCP_TOKEN` as the default token, and to the HTTP endpoint, which accepts `Authorization: Bearer <token>` (for example Claude Code's `--header`). To close the TCP port completely, start BookiE with `BOOKIE_MCP_HTTP=off`; the socket stays available. The socket exists only while the desktop app is running, and **Settings → MCP** shows its path.

For either agentd mode, `BOOKIE_MCP_TOKEN_FILE` may name a regular UTF-8 file containing the exact token, up to 4096 bytes. Set only one of `BOOKIE_MCP_TOKEN` and `BOOKIE_MCP_TOKEN_FILE`. An unreadable, empty or oversized file stops startup.


Open **Audit Log** from the main menu to review persisted operation records. Each record shows its connection, principal, kind, outcome, row count and duration, and expands to its operation id, policy rule, stored statement and error. Statement text appears in the redacted form the journal keeps. A Local or Dev policy may allow a human write to continue after audit-intent failure without a persisted record; see [Safety](#safety).

On the legacy GTK package, the Audit Log, Server Activity, Explain plan, Table and Index Health and Catalog windows zoom their result view (not the buttons or headers) with Ctrl+scroll, Ctrl+plus, Ctrl+minus and Ctrl+0; the zoom applies to that window only and is not saved.

MCP query and export responses include `server_messages`, containing an `items` array of severity, optional code and text, and an `omitted` count for messages the provider releases. In the standard agent service, PolicyGuard suppresses server messages and their counts because they may contain sensitive data. An empty array and zero count therefore do not prove the database sent no messages. Messages are separate from the `truncated` result flag. A response whose metadata exceeds the configured response budget is refused.

The MCP `list_tables` tool returns `{ "tables": [...], "truncated": false }` and caps the listing at 10,000 tables. Check `truncated` before treating the returned list as complete. `schema_context` has its own smaller output limits and also reports when the underlying catalog listing was capped.

MCP data responses use the versioned `bookie-tagged-v1` format. Check `value_format` and decode each cell by `$type`; values are tagged even when they fit in a JSON number. A wide integer is returned like this:

```json
{"$type":"int64","value":"9007199254740993"}
```

Keep the digits as text or parse them with a lossless integer type. Parsed JSON uses nested tags, including `json_number` values whose digits stay strings. `json_text` contains the original JSON text; keep it as text when duplicate keys, whitespace or number spelling matter. Clients that expect primitive JSON cells must update their decoder. CSV exports keep their existing format.

Two read-only tools help an agent plan without guessing definitions. `routine_source` returns the definition text of one function or procedure on PostgreSQL or SQL Server, given its schema and name. For an overloaded PostgreSQL function it answers with the candidate signatures, and you repeat the call with `arguments` set to the identity arguments that `list_objects` shows inside the routine detail. A routine the connection's database role cannot execute (PostgreSQL) or view (SQL Server) is reported as not found, the same as one that does not exist. Aggregates have no definition text. Definitions are cut at 64 KiB and flagged `truncated`. `schema_context` returns a compact snapshot of the tables, columns and primary-key columns the token can reach, optionally for one schema. It stops at 200 tables, 100 columns per table, 5,000 columns or 64 KiB; `truncated` and `limit` describe its output cap, while `catalog_truncated` says the source catalog listing was capped. Both tools need a token that may use the connection, and both are audited as metadata reads; the audit journal keeps the routine's name but never its definition text.

The tool list carries read-only and destructive hints for MCP clients. Only the table, metadata, routine and schema-context tools are marked read-only. Tools that run SQL are marked as able to change data, even when they preview first. The hints are advisory: they never grant a permission and the safety checks still decide every call.

## Keyboard shortcuts

In GPUI, open **Settings → Keyboard** for overrides and the command palette (`Ctrl+Shift+P`) for the full command list. With an empty search the palette lists your five most recent palette commands first; letters that match your search are shown in bold. A shortcut must use Ctrl, Alt or a function key, so recording a plain letter is refused, and one invalid entry in a saved keymap no longer resets the others. Common chords:

| Keys | Action |
|---|---|
| Ctrl+T | Open or focus the Query tab (GPUI) |
| Ctrl+Enter | Run the selection, or the statement at the caret when nothing is selected |
| Ctrl+Shift+Enter | Run all statements in the buffer (GPUI; at most 64) |
| Ctrl+S | Save pending changes (or the SQL file) |
| Ctrl+Z / Ctrl+Y | Undo / redo a pending change |
| Ctrl+F | Find in the SQL editor when it has focus; otherwise filter loaded rows |
| Ctrl+Space | SQL/catalog suggestions (GPUI); column selection on some legacy GTK grids |
| Ctrl+B | Toggle the sidebar (GPUI). In a window too narrow for the sidebar, the grid and the detail panel together, the sidebar steps aside while the detail panel is open; showing it again closes the detail panel. |
| Ctrl+J | Toggle the results panel |
| Ctrl+D | Save query as favorite |
| Ctrl+Shift+B | Open saved queries (favorites) |
| Ctrl+Shift+E | Export results from the front tab |
| Ctrl+H | Find and replace in the SQL editor (editor focused) |
| F5 | Refresh the table |
| Ctrl+W | Close the tab |

Legacy-GTK-only chords (Open Quickly, fold, Jump to Column, Results/Errors focus chords, Ctrl+?): [gap inventory](archive/design/gpui-feature-gaps.md#linux-v0212-user-guide-chrome).

### Results panel

Each SQL editor keeps a bottom results area. **Ctrl+J** hides or shows it; hiding preserves loaded rows and selection and does not run SQL. In GPUI, failures and server messages land in the Messages result view (with **Go to error** when a position still maps); there is no separate Errors switcher. Drag the divider to resize. Panel size is retained within the open editor, not across an application restart. legacy GTK Results/Errors switcher and maximize chrome: [gap inventory](archive/design/gpui-feature-gaps.md#linux-v0212-user-guide-chrome).

## What BookiE does not include

- No account, hosted service or paid tier.
- No browser interface and no runtime driver plugins.
- No managed database snapshots outside GPUI PostgreSQL. SQL Server and SQLite/DuckDB snapshot support remain unimplemented; see [ADR 0015](decisions/0015-database-snapshots.md).
- GPUI ships as an unsupported Linux preview until it passes the release gate in [ADR 0058](decisions/0058-gpui-primary-gtk-historical.md). Published packages are listed in [platforms](platforms.md).

Keyboard shortcuts are listed above. Limits are in [known limitations](known-limitations.md).

## Third-party license notices

The GPUI Linux archive carries generated dependency notices in `THIRD_PARTY_NOTICES.md` at its top level, beside `LICENSE.md`. Read the file with a text editor or `less THIRD_PARTY_NOTICES.md` from the extracted directory. The release build generates it with `scripts/update-third-party-notices.py`.

These notices describe the packaged Rust dependency graph. System libraries have their own distribution-provided license records; the generated file is not a complete inventory of those libraries. The About dialog shows BookiE's own license.
