# UI design

Read this before changing any widget, dialog, toolbar or colour in the GPUI app (the 0.3.0 path). It is short on purpose. Decision: [ADR 0054](decisions/0054-one-visual-language.md). Values: [DESIGN.md](../DESIGN.md). The [review checklist](#review-checklist) below is for every pull request that touches a GPUI widget. GTK-only review items for the historical frontend that ended at [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) live in the [GTK archive checklist](archive/gtk/ui-review-checklist.md).

## The look and the language

The look is dbx: near-monochrome neutrals, thin borders, 4 px control radius, 6 px surface radius, compact density. The language is TablePro and macOS: quiet, icon first, few words.

| Part | Rule |
| --- | --- |
| Toolbar | Icons with tooltips. A text label only for the one primary action (Run) or where an icon would be ambiguous. Secondary actions go in one overflow (⋮) menu. |
| Buttons | One filled button per surface (the primary action). Everything else is flat. Destructive actions are red text and sit last in a menu. |
| Mode switches | A segmented control (Data / Structure, Tree / Text), never two separate buttons. |
| Dropdowns | A popover menu: icon, short label, shortcut on the right, a check for the current choice, separators between groups, at most seven items per group (a BookiE rule; GNOME allows 3 to 12 per menu). |
| Colour | Semantic tokens only: background, surface, border, text, muted text, info, success, warning, destructive. The filled button is neutral, as in dbx; the system accent is for focus and selection only. No other blue, no raw hex in widget code. |
| Text | Sentence case, one to two words on a control, the explanation goes in the tooltip. An error says what happened and what to do next. |
| Badges | Small, one per fact (the environment, read-only). |
| Density | Two scales: 32 px form controls, 24 px compact toolbars, tabs and menus with 14 px icons. One scale per surface. Table rows compact by default. |
| Zoom | Result views zoom (Ctrl+scroll, Ctrl+plus, Ctrl+minus, Ctrl+0). Chrome does not. |

GPUI takes the tokens from its theme and follows `gpui-component`'s design and coding guides. The historical GTK app restyled libadwaita from `apps/linux/data/resources/style.css`; see the [GTK archive](archive/gtk/README.md).

## Building rules

1. **Write it twice, extract it the third time.** The first and second copy may be written in place. The third copy is the signal to write one shared part, in the same pull request that removes the copies. Do not build the part before the third use.
2. **Shared parts have one home.** Dialog shell, result view (text, list, table), list row, status line, notification centre. Zoom, the output font and spacing live in the part, not in each caller.
3. **Spacing comes from the scale:** `ui::spacing` holds 2, 4, 8, 12, 16, 24 as named constants. A margin or spacing is written as a constant, never a number; a new size is a new constant with a reason in the pull request.
4. **State is passed in.** No new `thread_local!` or static in UI code. A component takes the few inputs it needs, not the application object.
5. **One owner per visible fact.** A fix to a message, a font or a zoom lands once, in the part that owns it.
6. **Frontends render, services decide** ([ADR 0041](decisions/0041-frontends-render-services-decide.md)). GPUI (and the historical GTK shell) share vocabulary and rules through app-services, not widget code.

## Where content goes (GPUI)

This section is the one source for where a GPUI surface opens. Other documents link here instead of restating it. A pull request that adds a surface names its row in this table.

| Content | Surface |
| --- | --- |
| Work: tables, queries, Settings, history, audit, diagram, server views | A tab in the editor area. |
| Home | The house button at the far left of the top bar shows Home in the editor area. It is not a tab, and it shows when no work tab is open. |
| Cell and row details, foreign-key peek | The right detail sidebar. |
| Commands | The command palette, anchored to the top of the window. |
| New connection, edit connection | A centred dialog. Test results show inside it. |
| Human approval | A centred dialog that nothing else can be typed behind. |
| One-shot steps: export to a file, import, SQL review before saving, structure changes, Set cells, the row form | A centred dialog. Escape and Cancel close it and change nothing. |
| Import and export menus | The top bar's Import / Export is for connections. File import and export (SQL files, results, CSV or Excel into a table) sit in the query editor toolbar and the grid strip. |
| Destructive actions: drop or empty a table, delete rows, drop a column | A centred dialog that names the object, shows the SQL and has no default button. A Prod connection also asks for approval. |
| Pending edits | A slim marker in the grid strip with the count, Save and Discard. It describes state, so it is not a dialog. |
| Messages: saved, imported, failed, unknown write outcome, transaction left open | The notification centre: an indicator with a count at the bottom right of the status bar that opens the list. |
| A warning before a write runs, such as "will change N rows" | Inside the dialog that reviews the write. |
| The result of a run: rows affected, lines changed, time taken | The status line of that result, as today. |

The notification centre:

- A success shows in the status bar for about 5 seconds, then stays in the list as read.
- An error, an unknown write outcome and an idle open transaction stay unread, and the count turns destructive, until the user resolves or dismisses them.
- A notification carries its own action: Retry, Resolve outcome, Commit and Roll back. Resolving opens the matching dialog.
- The list is reachable from the keyboard and the palette, and focus returns to where it was when it closes.

Nothing pushes the grid down to show a message: no banner rows, no toasts. A bar that stays above the grid (Find, filter, WHERE, compare) holds input, never a message.

## GPUI parts

In `apps/gpui`, these jobs have exactly one constructor in `surfaces.rs`. A view never builds its own, and never calls the library `Button::new` for them.

| Job | Part | Rules |
| --- | --- | --- |
| Icon-only button | `icon_button(id, icon, tooltip)` | The tooltip is required and is also the accessible name. Its size follows the bar it sits in. |
| Text button | `button(kind, id, label)` | Primary, Ghost or Destructive. One line, ending in an ellipsis. Busy and disabled states show the reason as a tooltip. Paired buttons share a minimum width. |
| Dropdown trigger | `menu_button(id, MenuTrigger::new(tooltip, bar).icon(..).leading(..).label(..).accessible_name(..), theme)`; `select_button(id, label, tooltip, bar)` for a picker that shows the current choice | A ghost button with the library caret. Height and minimum width come from the bar; an icon-only trigger is square. The part renders the text label on one line and truncates it with an ellipsis. `leading` takes a custom element such as a status dot. The accessible name defaults to the tooltip. |
| Menu entries | `menus::item(label, icon, shortcut, checked)`, `menus::destructive_item(label, icon, shortcut)`, `menus::select(menu, options, selected, on_pick)` | The shortcut comes from the keymap and sits on the right. A check marks the current choice. Destructive items are red and last. |
| One-of-N choice | `segmented(options, selected)` | Selection is a fill, never a ring, never blue. |
| Dialog and overlay | `scrim` and `dialog_surface(width)` | 6 px radius, a shadow, a scrim from the theme. Pages are flat and cast no shadow. Used for every centred dialog in the table above. |
| Task content | `task_bar(title)` | Fields, then the primary action, then Cancel, always in that order. One-shot steps put it inside a dialog. |
| Section caption | `section_header(caption)` | Sentence case, muted, small. |
| Empty, loading, failed | `list_state(...)` | One sentence, at most one action. Errors use the destructive colour; warnings use warning. |
| Tooltip | `tip(text)` | The one tooltip builder. Views never call the library tooltip directly. |
| Fixed-width text | `truncated(id, text)` | One line, an ellipsis and `min_w_0`. The full text is always the tooltip, except for blank text, because the layout decides whether it is cut. |
| List row | `list_row(id, selected)` | Compact padding and the control radius. Selected rows take the selection fill; other rows take it on hover. Callers add the height and content. |
| Clickable chip | `picker_chip(id, icon, label, tooltip)`; `badge(text, colour)` for a fact that is not clickable | Small control height, thin border, muted text, the label truncated. The tooltip names the current value and is the accessible name. |
| Shortcut | `shortcut(keys)` | A keycap from the keymap label. No binding draws nothing, never the word "None". |
| Card and grouped rows | `card()`; `group(caption, rows)` | Surface radius and a border. `group` puts a section caption above rows split by thin dividers. |

- **One primary per bar or dialog**, and it comes before Cancel.
- **One height per bar.** Every control in a bar has the bar's control height. A bar is its control height plus padding from the scale.
- **Truncation.** A fixed-width label is one line with an ellipsis and a tooltip holding the full text. Secondary text (host, type) gives way before the primary name.
- **Colour roles only.** No `rgb(0x…)`, `rgba(0x…)` or `hsla(` outside `theme.rs`. Blue (`info`) marks a link and nothing else.
- **Contrast.** Text roles reach 4.5:1 and indicators 3:1 on every surface, in both themes (tested in `theme.rs`).
- **Screenshots.** A pull request that changes GPUI layout attaches light and dark screenshots at 1500 and 760 px.

`scripts/check-ui-patterns.py` holds rules 3 and 4, and hand-built dialog frames, at their current counts in `baselines/ui-pattern-baselines.txt`. For GPUI it also counts literal px sizes, raw colours, `text_xs`/`text_sm`, buttons with an empty label, `theme.info` and shadows outside `surfaces.rs`. It also counts `.on_click(` chains with no accessible name: build a clickable from one of the parts above, or give it a `role` and an `aria_label`. GPUI tests cannot read the accessibility tree yet, so this count stands in for a rendered check. Lower a count when you remove one; never raise it.

## Review checklist

Use it on every pull request that touches a GPUI widget. A reviewer ticks what applies; an unchecked item needs a reason in the pull request. Tokens: [DESIGN.md](../DESIGN.md). Sources include BookiE (`AGENTS.md`), gpui-component, dbx and Apple's HIG, restated in our words. GTK-only items are in the [archive checklist](archive/gtk/ui-review-checklist.md).

### Every view

Layout
- [ ] Colours are tokens; no hex in widget code except the environment palette and data colours.
- [ ] Radii and spacing come from the tokens and the scale.
- [ ] Related controls sit closer than groups, groups closer than sections. Siblings share one leading inset.
- [ ] No card inside a card. Hairlines and fills separate regions; only popovers, menus and dialogs cast a shadow.
- [ ] Each region has a minimum, a default and a rule for surplus space. A restored split size is clamped.
- [ ] Density is set for the whole surface, not one control. Text, icon, padding and hit target move together.

State and data
- [ ] Background work uses the one task spawner. A view holds the session, never a connection.
- [ ] One request per kind is current per tab; a reply to a replaced request is dropped; closing the tab cancels.
- [ ] A refresh never clears what it refreshes. Spinner only until the first load, then the stale content stays and the failure goes to the notification centre with Retry.
- [ ] Saving goes through the one save route; Cancel on the review dialog shows nothing.

Interaction
- [ ] Every control has rest, hover, pressed, open, focus, selected, disabled, loading and error states.
- [ ] Every command is reachable by keyboard; focus returns after an overlay closes.
- [ ] An icon-only control has an accessible name and a tooltip with the shortcut.
- [ ] Status is never colour alone. Disabled and read-only look different.
- [ ] High contrast and reduced motion are honoured.
- [ ] A destructive action is confirmed in a centred dialog that names the object.
- [ ] Content opens in the surface that [Where content goes](#where-content-goes-gpui) gives it.

Copy
- [ ] Sentence case, no final period; `…` only where the control opens a dialog or needs more input.
- [ ] The button names the result (`Delete`, `Discard changes`); `Cancel` leaves; no "Are you sure".
- [ ] An error says what happened and what to do next.
- [ ] Strings go through translation; no concatenated fragments.

### Anti-patterns to flag

- [ ] A filled button because it is the only action. Filled means one commitment per surface.
- [ ] Tinted toolbar icons per feature, or a row of multicolour badges.
- [ ] A strip of hover-only buttons instead of a menu; or everything hidden in menus so the main action disappears.
- [ ] Icon plus label on a button outside a header bar or toolbar.
- [ ] A segmented control mixing icons and text, or mixing selection with actions.
- [ ] A menu over twelve items, a nested submenu, or actions mixed with check items in one group.
- [ ] Zoom by font size alone; a fixed-height button with a larger label.
- [ ] A custom height without moving the size tier.
- [ ] `thread_local!` or static view state; blocking work on the UI thread; a strong clone of a view in a callback the view owns.
- [ ] Theme colour on chrome or on a container of selectable rows.
- [ ] A box-shadow on base control chrome; it erases the focus ring.
- [ ] A disabled control that still reacts to hover.
- [ ] GPUI app code with a literal `px(..)` or `rounded_*()`; use the theme tiers.
