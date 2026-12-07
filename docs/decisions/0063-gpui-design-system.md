# 0063: GPUI design system

- **Status**: Accepted (2026-11-29)
- **Date**: 2026-11-29
- **Supersedes**: [0042](archive/0042-dbx-visual-reference-for-gpui.md), [0054](archive/0054-one-visual-language.md)
- **Amended by**: [ADR 0067](0067-gpui-window-decomposition-by-tab.md) (text field and dialog exceptions to §4)
- **Related**: [0058](0058-gpui-primary-gtk-historical.md), [0060](0060-erase-gtk-from-live-docs.md), [0061](0061-unified-workspace-and-gpui-architecture.md)

## Context

Early GPUI work used an external client as a visual starting point ([ADR 0042](archive/0042-dbx-visual-reference-for-gpui.md)) and later required one language across toolkits ([ADR 0054](archive/0054-one-visual-language.md)). Live documentation now treats [DESIGN.md](../../DESIGN.md) as the sole visual authority, and [ADR 0060](0060-erase-gtk-from-live-docs.md) keeps GTK chrome out of live pages. A standing design ADR must match that: BookiE’s own tokens and language, GPUI as the only live product UI path, and process rules that do not restate peer products as current guides.

## Decision

1. **Sole visual authority.** [DESIGN.md](../../DESIGN.md) owns BookiE’s look and language: colour roles, radii, density, control scales, toolbar and button rules, text voice, grid presentation and motion. Widget code reads those values from GPUI theme tokens (`apps/gpui` themes), not from scattered literals or a second design doc.

2. **Process stays in `docs/ui-design.md`.** Building rules (write twice, extract the third time), surface placement, shared parts and the review checklist live in [docs/ui-design.md](../ui-design.md). That file must not redefine colours, radii or chrome language that DESIGN already states.

3. **GPUI is the design surface.** New and changed UI follows DESIGN for GPUI. There is no live “both apps” visual programme. Historical toolkit chrome belongs under `docs/archive/` when someone still needs it ([ADR 0060](0060-erase-gtk-from-live-docs.md)).

4. **Reuse through adapters.** Prefer ready-made `gpui-component` controls (table, editor, setting, tree, dialog, sidebar). BookiE code is the adapter that maps `ResultSource`, connection and policy types onto those components. Do not copy component source into this repository. Adopt a new dependency only with licence and advisory review in the same pull request ([AGENTS.md](../../AGENTS.md)).

5. **Shared parts.** A third copy of the same UI pattern becomes one shared part in the same pull request that removes the copies. Spacing comes from the named scale. UI state is passed in; no new `thread_local!` or static for view state.

6. **Attribution, not authority.** Values or notices copied under licence stay recorded in [docs/adopted-code-attribution.md](../adopted-code-attribution.md). Peer research and historical inspiration live under `docs/archive/design/`. Live product docs and DESIGN do not cite external clients as the current design guide.

## Rationale

One authority stops DESIGN, ui-design and ADR text from drifting. GPUI-only scope matches the primary frontend and the live-doc erase rule. Keeping process separate from tokens lets contributors change checklist wording without rewriting the palette.

## Alternatives considered

- **Keep ADR 0042 / 0054 as the living design decisions:** rejected; they still frame an experiment or dual-toolkit programme and name external clients as the guide.
- **Merge DESIGN into ui-design.md:** rejected; tokens and building rules serve different edit rates and audiences.
- **Draw every control by hand in GPUI:** rejected; `gpui-component` already supplies accessible, themeable pieces BookiE should adapt.

## Consequences

- DESIGN and ui-design point at this ADR for the decision link.
- A pull request that changes look or language updates DESIGN (and theme tokens) in the same change; process-only edits touch ui-design only.
- [ADR 0042](archive/0042-dbx-visual-reference-for-gpui.md) and [ADR 0054](archive/0054-one-visual-language.md) remain historical starting points and are superseded by this record.
