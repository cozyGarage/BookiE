# GTK Latest package packaging notes

Archived from the live [platforms](../../platforms.md) guide ([ADR 0060](../../decisions/0060-erase-gtk-from-live-docs.md)). These notes apply to the published Latest line [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) (Arch package and AppImage) and to building `apps/linux/`. Live platforms keeps the artifact table, GPUI preview boundary, toolchain, glibc floor sentence and release process.

## Latest-package UI crate pins

Verify in the `apps/linux/` manifests before calling APIs; do not invent methods. Current pins used by that tree: gtk4 0.11, libadwaita 0.9, relm4 0.11, glib 0.22, sourceview5 0.11.

## Tree layout extras

`apps/linux/` still contains leftover `flatpak/` metadata beside `app/`, `data/`, `po/` and `packaging/`. It is not a published delivery path ([ADR 0032](../../decisions/archive/0032-stop-publishing-the-flatpak.md)).

## Packaged application icon

The packaged mark lives at `apps/linux/flatpak/icons/scalable/com.bookie.linux.svg`. The file name matches the application ID so Arch and AppImage installers (and older Flatpak/Debian trees) can resolve it. It renders identically to [`docs/brand/bookie-mark.svg`](../../brand/bookie-mark.svg), which carries a title and description for web use. Brand colours and wordmark rules stay on the live [brand](../../brand/README.md) page.

## Latest-package preferences and updates

Published Latest Preferences can set font family, size and weight independently for the application interface, SQL editor, result grid and error text. Blank family, size 0 and System weight restore each default. Row density modes (compact, comfortable, spacious) configure cell spacing through CSS classes on the result grid. System high-contrast mode (`prefers-contrast: more`) increases border and focus visibility. **Check for Updates** from the primary menu reports whether a newer release is available; a quieter startup check can show a dismissible banner. Live GPUI Settings stay on the [user guide](../../user-guide.md#preferences-and-updates).

## Release version sync (Meson and AppStream)

A Latest-package release change sets the Meson project version and the newest AppStream release entry to the same `X.Y.Z` as the Cargo workspace version. On first launch of a new installed version, the What's-new dialog shows that version's AppStream notes.

## Toolkit floor

Building the Latest package line from source needs GTK 4.24, libadwaita 1.10, GtkSourceView 5.22 and GLib 2.88 or newer ([ADR 0021](../../decisions/archive/0021-toolkit-floor.md)). Example package sets:

```bash
# Debian testing
sudo apt install -y build-essential pkg-config libgtk-4-dev libadwaita-1-dev \
  libgtksourceview-5-dev libsecret-1-dev libkrb5-dev libsqlite3-dev clang

# Fedora (on a release that meets the toolkit floor)
sudo dnf install -y gcc pkg-config gtk4-devel libadwaita-devel \
  gtksourceview5-devel libsecret-devel krb5-devel clang

# Arch
sudo pacman -S --needed base-devel pkg-config gtk4 libadwaita \
  gtksourceview5 libsecret krb5 sqlite clang
```

```bash
pkg-config --modversion gtk4 libadwaita-1 gtksourceview-5
```

## Arch package and AppImage chrome

The Arch package uses the host GTK 4 and libadwaita stack. The AppImage bundles Debian-testing GTK and libadwaita through linuxdeploy, so chrome and spacing can differ from an Arch install on the same machine. The AppImage launch path does not force `GTK_THEME=Adwaita`, so libadwaita CSS and the application colour-scheme preference apply.

The AppImage includes native dependency notices at `usr/share/doc/bookie/appimage-native-notices/`. Its manifest identifies the bundled ELF files, their Debian binary packages and versions, source copyright-file paths, and SHA-256 checksums. The included Debian copyright files preserve the package copyright and license text, including referenced files from `/usr/share/common-licenses/`. These notices are separate from the Rust dependency notices in `THIRD_PARTY_NOTICES.md`.

## AppImage glibc and launch

The AppImage requires glibc 2.43 or newer. Ubuntu 24.04 LTS provides glibc 2.39 and is below this floor ([Ubuntu package](https://packages.ubuntu.com/noble/libc6)); Ubuntu 26.04 LTS provides glibc 2.43 ([Ubuntu package](https://packages.ubuntu.com/resolute/libc6)). The AppImage build checks the versioned glibc symbols required by every bundled ELF file and fails when any requires a newer version than the floor in `scripts/appimage-glibc-floor.txt`. Passing this check establishes the glibc boundary only; desktop, portal, keyring and database acceptance remain tracked in [#2207](https://github.com/cozyGarage/BookiE/issues/2207).

AppImage launch smoke: `scripts/test-appimage-launch.sh <AppImage>` extracts the image, installs only desktop-level host libraries (X11, Mesa, fontconfig, freetype, harfbuzz, fribidi, Wayland client; no GTK 4, libadwaita or GtkSourceView) in `ubuntu:26.04`, `fedora:latest` and `archlinux:latest` containers, starts `AppRun` under Xvfb and requires `main window activated`. The 0.2.6 image passed on Ubuntu 26.04.1, Fedora 45 and Arch Linux on X11. On Ubuntu with no GtkSourceView files on the host, SQL tokens in the editor were still coloured, so highlighting does not depend on host GtkSourceView data. The image does not bundle those desktop-level libraries, so a bare container without them fails to load `libfribidi.so.0`. Start the application through `AppRun` (the AppImage itself). Running `usr/bin/bookie` directly with the bundled libraries first on `LD_LIBRARY_PATH` while the distribution's GTK 4 is installed overflows the stack at startup, because GTK then loads the distribution's modules (see [#2815](https://github.com/cozyGarage/BookiE/issues/2815)); `AppRun` sets `GTK_PATH` and `GTK_EXE_PREFIX` to the bundled modules.

## Portals and Secret Service

The AppImage does not provide desktop-session services. BookiE uses GTK `FileDialog` for file operations; GTK relies on the session's XDG Desktop Portal interfaces for these dialogs. A running `xdg-desktop-portal` with a configured FileChooser backend must be available on the session bus. The dialog implementation and appearance depend on the desktop session ([GTK maintainer discussion](https://discourse.gnome.org/t/problem-with-gtk-file-dialog-gtk4/25568), [FileChooser portal interface](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.FileChooser.html)).

Saved database passwords and SSH secrets use Secret Service on the session bus. The AppImage does not bundle or start a Secret Service provider. A session provider, such as GNOME Keyring or KeePassXC with Secret Service integration, must be running and unlocked to read or store saved secrets. BookiE reports keyring failures when the service is unavailable, locked or cannot be unlocked.

## Community AUR recipe

`apps/linux/packaging/aur/PKGBUILD` builds the released source of one `linux-vX.Y.Z` tag on the user's own machine. The release `.pkg.tar.zst` is built in CI against current Arch packages, so it needs the same library versions that image had; the AUR recipe compiles against whatever is installed and only needs the toolkit floor above, so it is the path for an Arch system that has not caught up. Both install `bookie`, `bookie-agentd` and `bookie-askpass`, keep the application ID and keyring schema, and replace the legacy `tablepro` package.

The recipe follows the tag and pins the commit the tag must resolve to; a moved tag fails the build. It checks GTK 4.24, libadwaita 1.10, GtkSourceView 5.22 and GLib 2.88 with `pkg-config` before compiling and stops with the version it found. Release tags are annotated but not yet GPG-signed, so the recipe cannot use `?signed` until the maintainer signs them. The recipe holds no secrets and downloads only the tag and the locked crates.

It is not published until the maintainer pushes it to the AUR. The release workflow produces a copy pointed at each new tag, and the in-tree file is the source for that repository.

After a `linux-vX.Y.Z` tag, the release workflow's `AUR recipe` job runs `scripts/update-aur-recipe.py` and uploads the `aur-recipe` artifact with `pkgver`, `pkgrel=1` and `_commit` (the tagged commit) set from the tag. To refresh the in-tree copy, run `python3 scripts/update-aur-recipe.py linux-vX.Y.Z` and open a pull request, or download the artifact. Then build it with `makepkg` and push the same file to the AUR repository. Nothing in CI pushes to the AUR and CI holds no AUR key.

## TLS runtime libraries

Current `apps/linux/` builds use rustls for database TLS and do not link or depend on system OpenSSL. The Arch and AUR recipes therefore omit `openssl`, `libssl.so=4-64` and `libcrypto.so=4-64`. Published Latest [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) still linked OpenSSL 4; that release's Arch package required those sonames.

The AppImage is built on Debian testing and bundles the native libraries it links from that build host. Prefer the Arch package on Arch or Omarchy when the toolkit floor is met; use the AppImage when the host libraries do not match the Arch package.

## Stopped Debian and Flatpak publishing

From 0.2.5 the release workflow no longer publishes a Debian package ([ADR 0031](../../decisions/archive/0031-stop-publishing-the-debian-package.md)) or a Flatpak bundle ([ADR 0032](../../decisions/archive/0032-stop-publishing-the-flatpak.md)). The [0.2.4 release](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.4) still carries both (`bookie.flatpak` and a `.deb`). Debian tooling remains an internal AppImage staging input; it is not a published delivery path. Data left under `~/.var/app/com.tablepro.linux` (or `com.bookie.linux`) from an older Flatpak install must be moved by hand into the XDG paths; rename migration does not copy that tree ([ADR 0027](../../decisions/0027-complete-bookie-rename.md)).

## Flatpak system OpenSSH (0.2.4 and earlier)

On a Flatpak install of an older release, selecting system OpenSSH fails with an explicit message before resolving saved SSH credentials or dispatching the database driver. The client does not switch to built-in SSH; select that backend explicitly if it is wanted.
