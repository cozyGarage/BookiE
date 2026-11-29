# Latest-package GSettings preferences

Archived from the live [storage](../../storage.md) guide ([ADR 0060](../../decisions/0060-erase-gtk-from-live-docs.md)). These notes apply to the published Latest line (`bookie` / `apps/linux/app`). GPUI stores fonts, theme and window geometry under `$XDG_CONFIG_HOME/bookie-gpui/` and does not use GSettings.

## Preferences and window geometry

Preferences and window geometry use GSettings when its schema is installed; the development build has a separate `com.bookie.linux.Devel` schema. The last connection id remains in `window.json`. On first use, legacy `preferences.json` and `window.json` are copied to private `*.before-gsettings.json` files before migration. Every later save also writes the JSON files, so an older package can read current values after rollback. Preferences validate migration writes by reading them back, refuse future migration versions, and block edits when a legacy source is malformed. A failed JSON mirror write rolls back the preferences update. Cargo compiles the same schema used by packages for source-tree runs. If the schema is unavailable, the JSON files remain the source of both settings.

To restore the original pre-migration values, copy `preferences.before-gsettings.json` over `preferences.json` after closing BookiE, then restart the newer package; it imports the restored JSON values. For window state, use the matching `window.before-gsettings.json` backup and reset `window-migrated`.

GSettings values stored only under a legacy schema path are not copied on rename; `preferences.json` carries the rest ([ADR 0027](../../decisions/0027-complete-bookie-rename.md)). Older Flatpak data under `~/.var/app/…` is not part of this migration; see [packaging archive](platforms-packaging.md#stopped-debian-and-flatpak-publishing).
