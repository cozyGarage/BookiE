# Historical GTK UI review checklist

Archived from the live [UI design](../../ui-design.md) review list. These items apply only to the Relm4/GTK Linux app that last shipped as [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12). New UI work targets GPUI; use the live checklist there.

## Anti-patterns (GTK only)

- [ ] A text-only, linked, suggested or destructive button in a GTK header bar.
- [ ] A hand-drawn widget where libadwaita has one.
- [ ] A destructive action confirmed only with a toast undo and no named-object dialog when the action needs a dialog.

## Historical notes

GTK used libadwaita widgets restyled to the shared tokens in `apps/linux/data/resources/style.css`. Relm4 patterns for that shell live in [state-management.md](state-management.md). Current visual language is [DESIGN.md](../../../DESIGN.md); GPUI building rules and checklist are in [docs/ui-design.md](../../ui-design.md).
