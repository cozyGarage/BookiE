# Manual verification: grid, filters and data transfer

Part of the [manual verification checklist](manual-verification-0.2-features.md), which holds the setup and private recording rules for every item here.

## Editing PostgreSQL views

Create `items(id int primary key, name text)`, `v_items` as `SELECT id, name FROM items`, `v_names` as `SELECT name FROM items`, and `v_counts` as `SELECT name, count(*) FROM items GROUP BY name`.

- [ ] Open `v_items`. Edit a name and save. The change appears in `items`, and the audit journal shows the write against `v_items`. Delete a row and save; it disappears from `items`.
- [ ] Open `v_names`. The banner says the view does not expose the table's primary key; nothing is editable.
- [ ] Open `v_counts`. The banner says the view is not automatically updatable, which differs from the previous banner.
- [ ] Add an INSTEAD OF trigger to `v_items` and reopen it. It becomes read-only with the not-updatable banner.
- [ ] On a read-only connection `v_items` stays read-only.
- [ ] On SQL Server, use a candidate that declares `supports_updatable_views` before qualifying view edits (no no-primary-key banner on an eligible view). An eligible single-table view exposing the complete key must reach the metadata request and use staged Save for update/delete; computed columns stay read-only, inserts are disabled, and aggregate/grouped views remain read-only. A missing key is distinguished from a non-updatable view. Driver-only metadata tests do not prove this route.
- [ ] On MySQL and MariaDB, use a candidate containing the #3392 metadata repair and the `supports_updatable_views` declaration before qualifying view edits. Confirm the app requests editability metadata (no no-primary-key banner), then check an aliased composite key, computed-column read-only behavior, refusal of a computed key expression, base-table read-back after Save and cancellation of metadata reads. Record the exact candidate source.

## Export dialog

Open a result, then Export Results.

- [ ] Scope appears before Format. For a browse tab it offers the current table page; for a completed SQL result it offers the visible page and the complete saved result.
- [ ] The Format list offers CSV, JSON, JSON Lines, Markdown, HTML, XML, SQL and Excel. JSON and JSON Lines wrap JSON cells with `$bookie` type metadata: parsed values are nested, exact-source values retain their original text, and SQL NULL stays plain `null`. JSON Lines writes one object per physical line. Repeat through Copy as JSON Lines.
- [ ] Leave Maximum rows empty, then export with a positive cap smaller than, equal to and larger than the source row count. The output contains at most the cap and reports omitted rows only when more exist. Zero, negative, fractional and overflowing values disable Export. Repeat for a current page and a completed saved result; a cap never enables an unsupported full-table scope.
- [ ] Export CSV with `||` as the custom delimiter, including cells containing `||`, quotes, newlines and a delimiter prefix at the end. Reimport it and compare exact values. Quotes, line breaks and more than 8 characters in the delimiter are refused before export/import.
- [ ] SQL is absent for a MongoDB or Redis connection, present for the others.
- [ ] The CSV options group shows for CSV and hides for every other format.
- [ ] A SQL options group with an editable Table name shows only for SQL.
- [ ] For a browse tab the Table name is prefilled `schema.table`; for an editor tab it is the tab label, and editing it changes the emitted statements.
- [ ] The written `.xlsx` opens in LibreOffice and the `.html` in a browser.
- [ ] Cancelling a large export leaves any existing destination file untouched.
- [ ] An Excel export above the sheet row limit is refused, and the message names the limit.

## CSV import

Right-click a table in the sidebar, then Import CSV. Separately, use the second icon button in a schema header for Table from CSV.

- [ ] Separator and header-row detection are right for a comma file, a semicolon file, and a file with no header.
- [ ] The preview grid matches the file.
- [ ] On a large CSV, changing encoding or delimiter leaves the dialog responsive while the preview refreshes; Import stays disabled until the current settings finish previewing.
- [ ] An unreadable encoding shows a preview error and keeps Import disabled; choosing a valid encoding refreshes the preview and enables Import again.
- [ ] Column mapping is prefilled sensibly and can be changed.
- [ ] For an existing table, remember a mapping, reorder the CSV headers, restore it, and confirm values still target the named columns; added destination columns remain on Skip.
- [ ] Duplicate CSV headers are distinguishable, and a saved mapping refuses to restore if its selected header or destination column is missing or ambiguous.
- [ ] A mapping saved for one connection, database, schema or table is not offered for another; Forget removes only the current table mapping.
- [ ] With the header-row option off, saving or restoring a mapping is refused. No CSV row values appear in the saved mapping file.
- [ ] For SQLite `id INTEGER PRIMARY KEY`, a matching CSV `id` header is preselected when explicit auto-increment values are supported. The preview says those CSV values will be inserted when mapped, and source IDs 51 and 52 are preserved.
- [ ] Creating a table shows a name and an inferred type per column, both editable before anything runs.
- [ ] Approval is requested **once** for the whole import, not per batch.
- [ ] Import a 900,000-row CSV: a preparation dialog stays visible and the window continues responding while the file is read and its insert plan is built. Cancel during preparation: no approval is requested and no rows are written.
- [ ] Progress advances and Cancel stops it.
- [ ] A file with a bad row partway through stops the import and the message says how many rows were written.
- [ ] Import refuses to start on a read-only connection.
- [ ] On PostgreSQL, SQLite, MySQL or MariaDB, an existing-table import shows **Existing rows**. With **Update the existing row** and the primary key chosen, a CSV that repeats one existing id and adds a new id changes the existing row and adds the new one; typed values (numbers, dates, decimals) are unchanged by the round trip.
- [ ] The approval text for an update import says that existing rows may change, and the audit entry for the import names the table with the upsert note. A plain insert import shows neither.
- [ ] A table with no primary key or unique index shows the update mode greyed out with the reason. SQL Server and Oracle tables do not show the section.
- [ ] Choosing a key whose column is left on Skip refuses to start the import and names the column.
- [ ] Select three CSV files with the same columns in the file chooser: the dialog says the choices apply to two more files, each file asks for approval, the progress dialog names the file and its rows, and the final message counts all rows.
- [ ] Select a second file with different headers: the run stops at that file, the message names it, and the third file is reported as not started. Rows from the first file stay written.
- [ ] Press Cancel during the second of three files: that file ends cancelled, the third is cancelled without any approval prompt, and the audit journal has a cancelled entry for the second file and none for the third.
- [ ] Select 21 files: the import refuses to start and says the limit is 20 files.

## Structure tab, column comments

- [ ] Open an existing Structure tab and make an unsaved change: its title keeps the `· Structure` suffix alongside the dirty marker.
- [ ] SQLite: create a new table with a foreign key in the Structure tab and save; the table is created with the key. On an existing SQLite table, Add Foreign Key… is greyed out and says SQLite cannot add one to an existing table.
- [ ] A Comment row appears per column on PostgreSQL, MySQL, SQL Server and ClickHouse.
- [ ] On ClickHouse the field is populated but not editable for an existing column, with a tooltip saying why.
- [ ] No Comment row appears on SQLite or DuckDB.
- [ ] Adding, editing and clearing a comment all save and survive a reload.
- [ ] Renaming a column and editing its comment in the same save works.

## Active table cell close and preview paths

- [ ] Type into a table cell without pressing Enter, then close it with the tab button and Ctrl+W. Cancel keeps the editor and draft, Save stores the typed value, and Discard leaves the database unchanged.
- [ ] Repeat the pending cell edit through Close Other Tabs, Close Tabs to the Right, window close, quit and Disconnect. Each prompt or teardown decision must wait until the edit is staged; cancel preserves the connection and draft. GTK automation covers the tab button, Ctrl+W, save/discard, inactive-tab close, preview replacement, quit and Disconnect. Verify both tab context-menu actions by hand.
- [ ] Type into a preview table cell and open another table. The edited preview becomes a kept tab and retains the pending value. Repeat with a kept tab and with the edited tab inactive.
- [ ] Turn off **Reuse one tab when opening tables** in Preferences, then click three tables in the sidebar. Each opens its own kept tab with no preview icon, and clicking an already-open table selects its tab. Turn the setting back on: the next click opens a preview tab again, and restarting keeps the choice.
- [ ] Attempt closure while a cell editor has an active IME preedit or value popover. Closure is refused without discarding or replacing the in-progress input.
- [ ] Close a tab while its save is in flight, then deliver a late save completion after opening a replacement tab. The completion must not close or change the replacement.

## ENUM and SET pickers (PostgreSQL, MySQL and MariaDB)

- [ ] Double-click an ENUM cell: a list of the declared members opens with the current one highlighted; choosing another shows a pending change and Save writes that member.
- [ ] Choose the (empty) member of an ENUM that declares one: the cell shows empty and the stored value is the empty string, not NULL.
- [ ] Double-click a SET cell: each member has a check; toggling and pressing Apply writes the members in declared order; with none checked the stored value is the empty set, not NULL.
- [ ] Set to NULL from the cell menu still works on a nullable ENUM or SET.
- [ ] On PostgreSQL, an enum column offers its labels in declared order; a column of an enum array type still opens the text editor.

## Paste into cells

- [ ] Copy a 2 by 2 block from a spreadsheet, click a cell in a browsed table with at least two rows and columns below and right of it, press Ctrl+V: four cells show as pending changes and the unsaved-change count reads 4.
- [ ] Paste a block that runs past the last loaded row or column: a toast says so and nothing changes.
- [ ] Paste a value that does not parse for its column type: a toast names the column and row and nothing changes.
- [ ] Paste with no cell focused: a toast asks you to click a cell first.

## Go to Referenced Row

- [ ] In a table with a foreign key, right-click a non-empty value in the key column: Go to Referenced Row opens the referenced table with one filter rule on the referenced column.
- [ ] On a cell of a column that is not a foreign key, or on a NULL key, the item is greyed out.
- [ ] With the referenced table already open, the same action switches to that tab and replaces its filter.
- [ ] A composite key filters every referenced column from the same row; with one of its columns hidden, a toast says so.

## Result grid font zoom

Focus a browse or SQL result grid. Editor font size in Preferences must stay unchanged.

- [ ] With the result grid focused, Ctrl+= / Ctrl++ increases the grid value font; Ctrl+- decreases it; Ctrl+0 resets to the default. The same chords leave the SQL editor font unchanged when the editor is focused.
- [ ] Fixed column widths grow and shrink with the zoom so headers stay aligned with values; user-saved widths are not written during a zoom step.
- [ ] Zoom persists for the rest of the session across result grids and does not change the SQL editor font. Restart restores the default grid size.
- [ ] Repeat under Wayland and X11 at 100% and a fractional scale.

## Filter by This Value / Exclude This Value

- [ ] Right-click a cell in a browsed table: Filter by This Value narrows the rows and the filter strip shows the new rule.
- [ ] Exclude This Value adds a not-equal (or is-not-null) rule through the same filter strip path.
- [ ] On a NULL cell, Filter uses IS NULL and Exclude uses IS NOT NULL.
- [ ] Empty-string cells stay distinct from NULL for both actions.
- [ ] Doing either action again on another value of the same column replaces that column's rule.
- [ ] A JSON or binary cell shows "Values of this type can't be used as a filter".
- [ ] On a SQL editor result grid, both actions filter the loaded rows only; Clear filter restores the prior loaded page.

## Named browse filters

- [ ] On one table, build and apply two structured filters, save them under different names, and switch between them without editing the rules.
- [ ] Rename one preset and delete the other; restart BookiE and confirm the renamed preset remains scoped to the same connection, schema and table.
- [ ] Save a preset with raw SQL, an empty name, an overlong name and beyond the per-table limit; each is refused with a useful message.
- [ ] Open the preset on a table whose columns changed; the invalid saved rule is not applied silently.

## MongoDB sorted browse

Use a stable collection with enough documents to browse multiple pages. Pages outside the ascending `_id` keyset path use offset pagination. Keep performance measurements in private verification records.

- [ ] Sort by a supported field in ascending and descending order; each page follows the selected order.
- [ ] Apply a filter and sort, then move across several pages; each page keeps the requested order and contains the expected rows.
- [ ] Repeat with a sort other than ascending `_id` and a deep offset; correct ordering is required, but keyset performance is not implied.

## Grid previews for long values

In browse and SQL result grids, text and JSON cells display at most 512 Unicode characters. Text and JSON text show their exact byte count. Parsed JSON larger than 8 KiB shows `More than 8192 bytes total`; the preview stops counting once it proves the serialized value exceeds the sample budget. This bounds GTK/Pango work for long values in wide grids. Text, JSON text and binary previews over 8 KiB show their exact original byte count. SQL result grids are editable when a single SELECT reads one base table and includes that table's full primary key; otherwise they stay read-only and show why. In an editable browse or SQL result grid, confirm that a long text cell opens for inline editing with the full value, not the displayed preview. **View Value** shows a bounded rendering. **Copy Value** copies complete text and JSON values; binary values copy the complete bytes as a hexadecimal string. Text and JSON cells over 8 KiB and up to 1 MiB can be edited in the bounded full-value dialog. Use values just below and just above the 512-character and 8 KiB thresholds, plus a value over 1 MiB for the read-only view.

- [ ] Values up to 512 Unicode characters display in full; longer text shows a byte-count suffix, while oversized parsed JSON shows a `More than 8192 bytes total` suffix. Copy Value retains the complete source value; View Value applies its display cap.
- [ ] Values over the threshold show a prefix and an accurate size notice (`N bytes total` for known lengths and `More than 8192 bytes total` for parsed JSON when size counting stops); SQL result cells and binary/unsupported browse values do not offer inline editing. Editable browse text opens with the full value.
- [ ] View Value shows up to 64 KiB of rendered text or JSON and indicates when longer content is truncated.
- [ ] Short values wrap without display-only hyphens. Long values use horizontal scrolling so GTK does not spend excessive time laying out one unbroken line.
- [ ] Copy Value copies the complete text or JSON rather than the displayed preview.
- [ ] Repeat with a binary value over the threshold; the preview reports the original byte count and View Value shows at most the first 16 KiB of source bytes as hex with the total byte count.


## Grid cell editing: long text and JSON

Use a keyed table with a nullable text column and values above 8 KiB. Include CRLF, Unicode, trailing spaces and a value near 1 MiB.

- [ ] The cell shows a shortened preview and byte count. Right-click it and choose **Edit Full Value…**; the dialog contains the complete value.
- [ ] Cancel stages no change. Reopen the dialog, change the final character and choose **Apply**; save and reload to confirm the exact text.
- [ ] Apply empty text and confirm it remains empty. Use **Set to NULL** separately and confirm the stored value is SQL NULL.
- [ ] Edit a draft text row, save it, and discard a separate pending edit.
- [ ] A value over 1 MiB is refused. Non-text, generated, key and read-only cells do not offer the action.
- [ ] Edit JSON and JSONB values with reordered keys, duplicate source-text keys, large integer lexemes, JSON `null`, and SQL NULL. Apply valid input and reload to confirm the correct stored carrier; invalid input leaves the dialog open and stages no change.
- [ ] **Format JSON** visibly formats semantic JSON values. Source-text JSON has no lossy formatter; its exact text stays intact until edited. Confirm empty text, JSON `null`, text `null`, and SQL NULL remain distinct.

## Server activity view: binary values

- [ ] Open a connection's activity/session view while a query on a `bytea` or `varbinary` column is visible. A binary value shows as `<N bytes>`, not as a value that reads like a hexadecimal escape (for example not `\x10 bytes`).

## Result headers, selection statistics, error copy and connection strip

- [ ] Browse a table: each column header shows its name, a key marker for primary and foreign keys, and the exact engine type spelling beneath it, in light and dark.
- [ ] In Browse and SQL result grids, text headers align left with their cells and numeric headers align right with numeric values; verify this with active sort indicators and after moving or hiding a column.
- [ ] Select several rows of a numeric column: the selection badge popover lists the column's count, sum, average, min and max, and Copy summary copies them. A text column is not listed.
- [ ] Run a failing statement in the editor: Copy error places the exact error text on the clipboard.

## Clipboard export formats (Copy as...)

- [ ] Select multiple rows in a result grid, right-click, and choose **Copy as > Text Table**: the clipboard receives complete selected rows in an ASCII-rendered table with header names, border delimiters `+---+`, column dividers `|`, and right-aligned numbers.
- [ ] Select multiple rows, right-click, and choose **Copy as > JSON Lines**: the clipboard receives newline-delimited JSON objects with one object per row and column names as keys.
- [ ] Select multiple rows in a SQL-supported connection, right-click, and choose **Copy as > Values List**: the clipboard receives a comma-separated SQL tuple list `(val1, val2), (val3, val4)` with engine-specific escaping (`TRUE`/`FALSE` or `1`/`0`, `N'...'` on SQL Server).
- [ ] On MongoDB and Redis connections, the Values List action is omitted or disabled.

## Foreign key navigation (Referenced and Referencing rows)

- [ ] Edit a single-column foreign key: up to 100 candidate values are offered and choosing one stages a change without writing until Save. A composite foreign key does not offer the candidate picker; navigation remains separately available.
- [ ] Open an unfiltered PostgreSQL, MySQL/MariaDB or SQL Server table with statistics: the total is marked estimated. Apply a filter and confirm an exact count is requested. A failed count leaves the total unknown without hiding loaded rows.
- [ ] In a table browse tab, right-click a foreign key cell and choose **Go to Referenced Row**: opens a tab for the referenced parent table filtered to `parent_pk = <fk_value>`.
- [ ] On a table referenced by inbound foreign keys (e.g. `customers` referenced by `orders.customer_id`), right-click any persisted row and choose **Show Referencing Rows**: a sub-menu lists referencing child tables. Selecting a target opens that table in a new tab filtered to matching child rows (`customer_id = <id>`).
- [ ] On an unpersisted newly inserted row or a table with no inbound foreign keys, **Show Referencing Rows** is absent or greyed out.

## Column selection, selection copy and Set Cells to Value

Use a keyed, editable table with at least four columns and some rows. Run BookiE with isolated `XDG_*` and `HOME`.

1. Open the header menu of a column and choose **Select Column**. The column cells are shaded with side bars, the header is bold with an underline, and the status bar reads `1 column selected` with loaded-row statistics.
2. Choose **Add Column to Selection** on another header, then **Extend Selection to Column** on a third. The count and shading follow.
3. Press Esc. The shading and the count disappear. Select a column again and click a cell. The selection clears. Select again and go to the next page. The selection clears.
4. Click a cell and press Ctrl+Space. That cell's column is selected. While a cell is open for editing, Ctrl+Space and Esc must still act on the editor.
5. With a column selected, press Ctrl+C and paste into a text editor. Only the selected columns and the loaded rows appear. Repeat with **Copy as** in the cell menu for CSV, JSON and IN Clause.
6. Open the status bar selection button. **Copy TSV**, **Copy CSV**, **Copy JSON** and **Copy IN list** copy the selection. With row selection and no column selection the same buttons copy the selected rows.
7. Select a text column and choose **Set Column to Value…**, type a value, and confirm. Every loaded row shows a pending edit and the pending bar counts the cells. **Preview SQL** lists one UPDATE per row. Save runs the normal approval and audit path.
8. Try the same on a primary key column, a NOT NULL column with **Set to NULL** ticked, and an integer column with `abc`. Each shows a message and stages nothing.
9. Select two rows, right-click a cell and choose **Set Cells to Value…**. Only the selected rows change. In a query result grid the item is not offered.
10. On a page of 10,000 rows, set a column to a value. The window stays responsive.

## Decoded preview in View Value

Use a table with a `bytea` or `blob` column. Run BookiE with isolated `XDG_*` and `HOME`.

1. Store the MessagePack bytes `82 a1 61 01 a1 62 c3` in a row and open **View Value** on the cell. The hex dump shows, and a **Decoded as MessagePack** section below it shows `"a": 1` and `"b": true`. The section cannot be edited.
2. Click **Copy Value** and paste. The clipboard holds the original bytes, not the decoded text.
3. Store the bytes `08 96 01 12 07` followed by `testing`. The section reads **Decoded as Protobuf without a schema** and lists field `1` as 150 and field `2` as `testing`.
4. Store `de ad be ef`, plain text and an image. No **Decoded** section appears.
5. Store a MessagePack array over 64 KiB. No **Decoded** section appears and the hex dump still shows.

## Search database values

Open the main menu on a connection with several tables and choose Search Database Values.

- [ ] Searching for a name that appears in one text column of two tables lists both tables with the matching rows and columns; **Open filtered** opens the table narrowed to that column.
- [ ] A term with `%` or `_` matches those characters literally.
- [ ] **Equals** with a number finds nothing until **Also match numbers and ids** is on, then finds the matching integer column.
- [ ] Cancel during a search on a database with many tables stops it quickly; the result says how many tables were not searched.
- [ ] A hidden schema is not searched. A connection with more than 200 tables says some tables were left out.
- [ ] A Redis, MongoDB or ClickHouse connection says the search is not available.
- [ ] After a search, the audit log shows one read per table searched with the bound value not shown in the SQL.
