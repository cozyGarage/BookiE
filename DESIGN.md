# Design

Sole visual authority for BookiE's GPUI look and language. Building rules, surface placement, shared parts and the review checklist: [docs/ui-design.md](docs/ui-design.md). Decision: [ADR 0063](docs/decisions/0063-gpui-design-system.md).

Near-monochrome neutrals, thin borders, compact density. Quiet chrome: icons before words, few labels, one primary action per surface. Token values live in `apps/gpui` themes (`src/theme.rs`); sizes are theme tiers, not scattered literals.

## Look and language

| Part | Rule |
| --- | --- |
| Toolbar | Icons with tooltips. A text label only for the one primary action (Run) or where an icon would be ambiguous. Secondary actions go in one overflow (⋮) menu. |
| Buttons | One filled button per surface (the primary action). Other text buttons (Cancel, Test, Commit, Browse…) are unfilled with a thin border so they read as buttons; icon buttons and menu items stay borderless. Destructive actions are red text and sit last in a menu. |
| Mode switches | A segmented control (Data / Structure, Tree / Text), never two separate buttons. |
| Dropdowns | A popover menu: icon, short label, shortcut on the right, a check for the current choice, separators between groups, at most seven items per group. |
| Colour | Semantic tokens only: background, surface, border, text, muted text, info, success, warning, destructive. The filled button is neutral; the system accent is for focus and selection only. No other blue, no raw hex in widget code. |
| Text | Sentence case, one to two words on a control, the explanation goes in the tooltip. An error says what happened and what to do next. |
| Badges | Small, one per fact (the environment, read-only). |
| Density | Two scales: 32 px form controls, 24 px compact toolbars, tabs and menus with 14 px icons. One scale per surface. Table rows compact by default. |
| Zoom | Result views zoom (Ctrl+scroll, Ctrl+plus, Ctrl+minus, Ctrl+0). Chrome does not. |
| Grid | Compact rows; numeric values and row numbers align to the right; NULL is muted italic. |

## Decisions

- **The filled button is neutral**, near-black in light and light grey in dark. The system accent is for focus, text selection and the connection-environment dots only. Blue is not decoration.
- **Two control scales:** form controls and dialog buttons are 32 px; toolbars, tab bars, tree rows and menus are compact at 24 px with 14 px icons. A surface uses one scale.
- **Toolbar icons are muted foreground**, never tinted per feature.
- **GPUI expresses sizes as theme tokens** (size tiers), not literal pixels; its radius and font defaults are overridden to 4 and 6.

## Colour

| Role | Light | Dark |
| --- | --- | --- |
| Background | `#ffffff` | `#131416` |
| Surface (card, dialog) | `#ffffff` | `#1b1b1e` |
| Popover | `#ffffff` | `#1e1e20` |
| Sidebar | `#fafafa` | `#19191c` |
| Bars (toolbar, tab bar) | `#f5f5f5` | `#1b1b1e` |
| Border | `#e5e5e5` | `#6e6e72` at 28% |
| Text | `#0a0a0a` | `#d7d7db` |
| Muted text | `#6b6b6b` | `#97989d` |
| Muted fill | `#f5f5f5` | `#2a2a2d` |
| Filled button, its text | `#171717`, `#fafafa` | `#d0d0d6`, `#131416` |
| Hover and selected fill | `#f5f5f5` | `#2e2f33` |
| Success | `#16a34a` | `#4ade80` |
| Warning | `#b45309` | `#fbbf24` |
| Info | `#2563eb` | `#60a5fa` |
| Destructive | `#b91c1c` | `#f3625f` |
| Focus ring | `#8a8a8a` | `#85868b` |

Status tints are the colour mixed into the background at 12% (light) or 16% (dark). The connection-environment palette is the only literal colour set in widget code: blue `#3584e4`, teal `#2190a4`, green `#3a944a`, yellow `#c88800`, orange `#ed5b00`, red `#e62d42`, pink `#d56199`, purple `#9141ac`, slate `#6f8396`.

## Shape and size

| Token | Value |
| --- | --- |
| Radius, control | 4 px |
| Radius, surface | 6 px |
| Radius, badge | full |
| Control height, form | 32 px (28 small, 24 extra small) |
| Control height, compact | 24 px, icon 14 px |
| Toolbar bar | 36 px, 4 px gap, 12 px side padding |
| Tab, tree row | 28 px (24 px compact) |
| Grid row | 26 px |
| Segmented control | 20 px segments in a 2 px padded 24 px group |
| Badge | 20 px high, 12 px icon, 8 px side padding |
| Spacing scale | 2 optical, 4 inside a control, 8 related controls, 12 one group, 16 groups, 24 sections, 32 regions |
| Type | UI 14 px, grid 12.5 px with tabular numbers, labels and shortcuts 12 px, status bar 0.9 em |
| Motion | 0, 120, 180, 280 ms; honour reduced motion |

## States

| State | Treatment |
| --- | --- |
| Hover | muted fill; icon buttons and menu items get no border (text buttons keep their thin border) |
| Pressed or menu open | accent-neutral fill; a menu button stays pressed while its menu is open |
| Focus | 1 px ring colour plus a 3 px ring at 50%; never removed |
| Selected | the item's own fill and stronger text; no side bar |
| Disabled | 50% opacity, no hover |
| Tooltip | inverted colours, 12 px, carries the name and the shortcut |
| Elevation | none, except popover, menu and dialog (1 px ring, soft shadow) |

## Provenance

This page is the sole visual authority. Adopted token values, type-colour pairs and related notices are recorded only in [adopted-code attribution](docs/adopted-code-attribution.md). Starting-point history: [ADR 0042](docs/decisions/archive/0042-dbx-visual-reference-for-gpui.md) and [ADR 0054](docs/decisions/archive/0054-one-visual-language.md); standing decision [ADR 0063](docs/decisions/0063-gpui-design-system.md). Peer product names are not standing guides for new UI work.
