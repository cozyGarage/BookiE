# Changelog fragments

A user-facing change adds one file here, in the same commit: `<slug>.<category>.md`, where the category is `added`, `changed`, `deprecated`, `removed`, `fixed` or `security`. The file holds one line of user impact (no paths, type or function names). A change with no user impact adds none. Tagged releases ship the GPUI preview, so a user-visible GPUI change adds a fragment whose line starts with `GPUI` ([ADR 0053](../docs/decisions/0053-changelog-fragments.md), [ADR 0058](../docs/decisions/0058-gpui-primary-gtk-historical.md)).

Example: `grid-column-widths.changed.md` containing `The grid starts each column at a width that suits its type.`

`python3 scripts/release-notes.py fragments` validates the files. `python3 scripts/release-notes.py release X.Y.Z YYYY-MM-DD` moves them into `CHANGELOG.md` and deletes them ([ADR 0053](../docs/decisions/0053-changelog-fragments.md)).
