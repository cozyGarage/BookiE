# GTK documentation archive

GTK-specific pages live here only ([ADR 0060](../../decisions/0060-erase-gtk-from-live-docs.md)). They support maintenance of `apps/linux/` until code cutover and are not the live documentation map for GPUI work ([ADR 0058](../../decisions/0058-gpui-primary-gtk-historical.md)). Published Latest remains [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12).

| Document | Role |
|---|---|
| [state-management.md](state-management.md) | Relm4 patterns, error mapper, construction-size exception and unsafe sites in `apps/linux/app` |
| [async-ownership.md](async-ownership.md) | Relm4/GLib async diagrams and result-spool rules |
| [testing-gtk.md](testing-gtk.md) | Installed safety suite, gettext catalog check, profiles, CSS triage, isolated widget registration, structure/connect consumers and grid abort diagnosis |
| [ui-review-checklist.md](ui-review-checklist.md) | GTK-only UI review anti-patterns (no GPUI value) |
| [manual-verification-0.2-features.md](manual-verification-0.2-features.md) | Index of installed GTK manual checks |
| [manual-verification-connections.md](manual-verification-connections.md) | Connections and SSH checks |
| [manual-verification-editor.md](manual-verification-editor.md) | SQL editor and session checks |
| [manual-verification-grid.md](manual-verification-grid.md) | Grid, filter and transfer checks |
| [manual-verification-app.md](manual-verification-app.md) | Catalog, sidebar and shell checks |
| [platforms-packaging.md](platforms-packaging.md) | Toolkit floor, UI crate pins, packaged icon path, Preferences/Updates chrome, Meson/AppStream version sync, AppImage host notes, AUR recipe, TLS runtime libraries, and stopped Debian/Flatpak publishing for the Latest package line |
| [storage-gsettings.md](storage-gsettings.md) | GSettings preferences and window geometry for the Latest package line |

GPUI gap inventory (not GTK prose): [archive/design/gpui-feature-gaps.md](../design/gpui-feature-gaps.md).
