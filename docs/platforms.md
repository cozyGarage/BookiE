# Platforms, toolchains and packaging

BookiE is a native desktop application. GPUI is the primary frontend for new work and the 0.3.0 path, with Linux and macOS as its first targets. [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) is the last GTK release (GitHub Latest). The in-tree GTK app is historical maintenance only until the GPUI supported-release cutover ([ADR 0058](decisions/0058-gpui-primary-gtk-historical.md)). Current Linux GTK source builds require GTK 4.24, libadwaita 1.10, GtkSourceView 5.22 and GLib 2.88 or newer ([ADR 0021](decisions/archive/0021-toolkit-floor.md)). Arch Linux and Debian testing provide the native toolkit floor. Older native toolkit versions are unsupported.

## Published artifacts

[`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) is the last GTK ship and the current GitHub Latest release. Its Arch package and AppImage are the last GTK artifacts. The release workflow may also attach an unsupported GPUI Linux x86_64 preview tarball on tagged runs. Artifact names follow `bookie-<version>-1-x86_64.pkg.tar.zst`, `BookiE-<version>-x86_64.AppImage` and `bookie-gpui-linux-x86_64-<version>.tar.gz`.

| Target | Architecture | Artifact pattern | Install or launch |
|---|---|---|---|
| Arch Linux | x86_64 | `bookie-<version>-1-x86_64.pkg.tar.zst` | Install with `pacman` |
| AppImage | x86_64 | `BookiE-<version>-x86_64.AppImage` | Run the downloaded file |
| GPUI Linux preview | x86_64 | `bookie-gpui-linux-x86_64-<version>.tar.gz` | Verify the adjacent `.sha256` file, extract, enter the directory, then run `./bookie-gpui` |

The GPUI Linux preview is a plain tarball, not an AppImage or a supported platform release. It is built on Ubuntu 24.04 and requires glibc 2.39 or newer, Vulkan-capable graphics, and the runtime libraries listed in the archive's `INSTALL.txt`. It supports guarded writes (table edits, row inserts and deletes, structure changes and imports) on saved connections not marked read-only; database permissions and policy still apply, and query tabs are read-only outside the explicit transaction flow. Its keyboard and screen-reader accessibility are not verified. The About view displays its version. See [ADR 0058](decisions/0058-gpui-primary-gtk-historical.md) for the preview boundary.

From 0.2.5 the release workflow no longer publishes a Debian package ([ADR 0031](decisions/archive/0031-stop-publishing-the-debian-package.md)) or a Flatpak bundle ([ADR 0032](decisions/archive/0032-stop-publishing-the-flatpak.md)). The [0.2.4 release](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.4) still carries both (`bookie.flatpak` and a `.deb`). The workflow builds the Arch package against current Arch packages and the AppImage against Debian testing. Current source requirements are listed above.

The Arch package uses the host GTK 4 and libadwaita stack. The AppImage bundles Debian-testing GTK and libadwaita through linuxdeploy, so chrome and spacing can differ from an Arch install on the same machine. The AppImage launch path does not force `GTK_THEME=Adwaita`, so libadwaita CSS and the application colour-scheme preference apply.

The AppImage includes native dependency notices at `usr/share/doc/bookie/appimage-native-notices/`. Its manifest identifies the bundled ELF files, their Debian binary packages and versions, source copyright-file paths, and SHA-256 checksums. The included Debian copyright files preserve the package copyright and license text, including referenced files from `/usr/share/common-licenses/`. These notices are separate from the Rust dependency notices in `THIRD_PARTY_NOTICES.md`.

The AppImage requires glibc 2.43 or newer. Ubuntu 24.04 LTS provides glibc 2.39 and is below this floor ([Ubuntu package](https://packages.ubuntu.com/noble/libc6)); Ubuntu 26.04 LTS provides glibc 2.43 ([Ubuntu package](https://packages.ubuntu.com/resolute/libc6)). The AppImage build checks the versioned glibc symbols required by every bundled ELF file and fails when any requires a newer version than the floor in `scripts/appimage-glibc-floor.txt`. Passing this check establishes the glibc boundary only; desktop, portal, keyring and database acceptance remain tracked in [#2207](https://github.com/cozyGarage/BookiE/issues/2207).

AppImage launch smoke: `scripts/test-appimage-launch.sh <AppImage>` extracts the image, installs only desktop-level host libraries (X11, Mesa, fontconfig, freetype, harfbuzz, fribidi, Wayland client; no GTK 4, libadwaita or GtkSourceView) in `ubuntu:26.04`, `fedora:latest` and `archlinux:latest` containers, starts `AppRun` under Xvfb and requires `main window activated`. The 0.2.6 image passed on Ubuntu 26.04.1, Fedora 45 and Arch Linux on X11. On Ubuntu with no GtkSourceView files on the host, SQL tokens in the editor were still coloured, so highlighting does not depend on host GtkSourceView data. The image does not bundle those desktop-level libraries, so a bare container without them fails to load `libfribidi.so.0`. Start the application through `AppRun` (the AppImage itself). Running `usr/bin/bookie` directly with the bundled libraries first on `LD_LIBRARY_PATH` while the distribution's GTK 4 is installed overflows the stack at startup, because GTK then loads the distribution's modules (see [#2815](https://github.com/cozyGarage/BookiE/issues/2815)); `AppRun` sets `GTK_PATH` and `GTK_EXE_PREFIX` to the bundled modules.

The AppImage does not provide desktop-session services. BookiE uses GTK `FileDialog` for file operations; GTK relies on the session's XDG Desktop Portal interfaces for these dialogs. A running `xdg-desktop-portal` with a configured FileChooser backend must be available on the session bus. The dialog implementation and appearance depend on the desktop session ([GTK maintainer discussion](https://discourse.gnome.org/t/problem-with-gtk-file-dialog-gtk4/25568), [FileChooser portal interface](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.FileChooser.html)).

Saved database passwords and SSH secrets use Secret Service on the session bus. The AppImage does not bundle or start a Secret Service provider. A session provider, such as GNOME Keyring or KeePassXC with Secret Service integration, must be running and unlocked to read or store saved secrets. BookiE reports keyring failures when the service is unavailable, locked or cannot be unlocked.

## Rust toolchain

Rust 1.98 is the minimum supported version, declared in `rust-toolchain.toml`, `Cargo.toml` and `clippy.toml`. Use rustup to select the repository toolchain. On Arch, the `rust` and `rustup` packages conflict; install `rustup` instead:

```bash
sudo pacman -S rustup
rustup toolchain install 1.98.0 --profile minimal --component rustfmt,clippy
rustup toolchain install stable --profile minimal --component clippy
rustup default stable
```

In this repository, the pin selects 1.98. Use `cargo +stable clippy ...` for the forward-compatibility check.

## Package builds

Use the [packaging guide](../apps/linux/packaging/README.md) to build Arch packages from the current source. The Arch builder retains checksummed sources and validates package contents. Its command does not create a release tag. The Debian builder remains as an internal staging step for the AppImage.

The Arch package installs `bookie`, `bookie-agentd` and `bookie-askpass`. It replaces the legacy `tablepro` package; the first start copies legacy state, as described in the [storage guide](storage.md).

## Community AUR recipe

`apps/linux/packaging/aur/PKGBUILD` builds the released source of one `linux-vX.Y.Z` tag on the user's own machine. The release `.pkg.tar.zst` is built in CI against current Arch packages, so it needs the same library versions that image had; the AUR recipe compiles against whatever is installed and only needs the toolkit floor above, so it is the path for an Arch system that has not caught up. Both install `bookie`, `bookie-agentd` and `bookie-askpass`, keep the application ID and keyring schema, and replace the legacy `tablepro` package.

The recipe follows the tag and pins the commit the tag must resolve to; a moved tag fails the build. It checks GTK 4.24, libadwaita 1.10, GtkSourceView 5.22 and GLib 2.88 with `pkg-config` before compiling and stops with the version it found. Release tags are annotated but not yet GPG-signed, so the recipe cannot use `?signed` until the maintainer signs them. The recipe holds no secrets and downloads only the tag and the locked crates.

It is not published until the maintainer pushes it to the AUR. The release workflow produces a copy pointed at each new tag, and the in-tree file is the source for that repository ([release process](#release-process)).

## OpenSSL

The Arch package links OpenSSL 4 (`libssl.so.4`, `libcrypto.so.4`) and depends on those sonames (`libssl.so=4-64`, `libcrypto.so=4-64`), so a system still on OpenSSL 3 cannot install it. Builds from source need OpenSSL 4 development headers.

The AppImage is built on Debian testing and bundles the libraries it links, including OpenSSL from that build host, so it can run when the Arch package cannot install because of an OpenSSL soname mismatch. Prefer the Arch package on Arch or Omarchy when OpenSSL 4 is available; use the AppImage when the host OpenSSL does not match.

## Accessibility

Historical GTK packages use GTK and libadwaita controls. Manual checks for keyboard navigation, screen readers, high contrast, text scaling and native desktop interaction for that frontend are listed in the [GTK archive manual verification checklist](archive/gtk/manual-verification-0.2-features.md). GPUI accessibility remains part of the [ADR 0058](decisions/0058-gpui-primary-gtk-historical.md) supported-release gate.

## Current release work

The [0.3.0 milestone](https://github.com/cozyGarage/BookiE/milestone/6) owns the next release. That release path is GPUI; [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) closed the GTK ship line. An open issue is not wholly unimplemented: check its acceptance and merged changes before starting another implementation. Implemented slices and their limits are in [known limitations](known-limitations.md).

New UI work targets the GPUI app in `apps/gpui`. The GTK app receives only security, data-integrity and release-blocking fixes; GTK-only issues use the `gtk-historical` label ([ADR 0058](decisions/0058-gpui-primary-gtk-historical.md)). Issues in shared crates do not get that label only because GTK also uses the code. GPUI becomes a supported release only after it passes the ADR 0058 gate.

The session temporary-table engine matrix ([#3604](https://github.com/cozyGarage/BookiE/issues/3604)) and database snapshots ([#547](https://github.com/cozyGarage/BookiE/issues/547)) remain backlog feature work. A file copy alone does not satisfy the snapshot design.

Once the selected changes land, qualify one immutable candidate through the [validation playbook](validation-playbook.md#release-qualification) and [release process](#release-process). New runtime results and benchmarks must name that source and its package; older runs do not qualify a changed candidate. Keep measurements and run records outside the public source tree.

## Release process

A release is a tag named `linux-vX.Y.Z` on the protected `main` branch. The GitHub release workflow validates the source version, reads the committed `CHANGELOG.md` section and builds the release artifacts.

### Before tagging

Finish the selected [release scope](#current-release-work) before cutting a candidate. A merged change and a passing unit test do not replace installed runtime acceptance.

1. Merge the reviewed release change to `main`. It sets the workspace version, Meson version and newest AppStream entry to the same `X.Y.Z` value, regenerates `Cargo.lock` with `cargo update --workspace` and `apps/linux/packaging/THIRD_PARTY_NOTICES.md` with `python3 scripts/update-third-party-notices.py` (preflight fails on stale notices once the version changes), and adds a `## [X.Y.Z]` section to `CHANGELOG.md`. Run `python3 scripts/check-release-version.py` and `python3 scripts/release-notes.py notes X.Y.Z`.
2. Write that section from `changelog.d` fragments with `python3 scripts/release-notes.py release X.Y.Z YYYY-MM-DD`; it moves them into `CHANGELOG.md` and deletes them ([ADR 0053](decisions/0053-changelog-fragments.md)). Only the release pull request edits `CHANGELOG.md`. The release workflow reads the committed section with `release-notes.py notes <version>` and fails when it is missing or empty. A wrong or missing fragment is fixed with a normal commit before the release is cut.
3. Confirm the merge commit is on `main` and required checks apply to its exact revision.

### Candidate runtime and benchmark baseline

Use one immutable source revision and checksum-identified package for a candidate pass. Record the source, package, toolchain, engine versions, fixture sizes, platform/session and commands in private verification records. Keep clean and dirty source runs separate. If a fix changes the candidate, re-run the affected acceptance layers and start a new measurement record.

Follow the [release qualification rules](validation-playbook.md#release-qualification), [manual checklist](archive/gtk/manual-verification-0.2-features.md) and [testing and profiling procedures](testing.md#real-driver-integration-tests). Verify connect, browse, edit/save, query/cancel, import/export, session switching and close on disposable data before interpreting performance results. Run the relevant driver and release layers; an Xvfb pass does not certify native Wayland, focus or accessibility.

Measure cold and warm startup, first-page latency, large-catalog search, wide/large-cell results and repeated run/pin/export/close retention separately. Report median and tail latency, process RSS/peak and decoded-payload estimates as distinct quantities. Use the same source, dataset, engine settings and run count for comparisons. Driver-only or headless measurements do not establish GUI responsiveness. Source-pinned CI passes remain required; benchmarks do not replace correctness checks.

### Installed release checklist

- [ ] Install the candidate Arch GTK package and launch the candidate AppImage. Verify connection and keyring behavior, query and cancellation recovery, and one reviewed save plus a denied write against disposable data.
- [ ] Extract and launch the GPUI preview tarball. Verify XLSX import review dismissal with Escape, export scopes and independent row counts, and query cancellation followed by a successful query.
- [ ] Record the source revision and each asset checksum with the results. The Debian testing package remains a CI fixture for the toolkit floor, separate from the published assets.

The preview release job launches the extracted archive under Xvfb, opens a disposable SQLite fixture, waits for a window, and checks that closing it exits cleanly. Use the installed checklist for editor, accessibility and native desktop behavior.

### Build and publish

1. Create and push an annotated `linux-vX.Y.Z` tag on the merged `main` commit.
2. Wait for the release workflow. It rejects a source version mismatch or incomplete release notes, builds the packages and drafts the GitHub release.
3. Review the draft and release-note categories. Verify each asset against `SHA256SUMS` and the build provenance. Install and launch at least one package before publishing.
4. Publish the reviewed draft. Do not substitute pull-request artifacts for tag-run assets.

Artifact naming for the Arch package and AppImage, the historical 0.2.4 Debian and Flatpak assets, and installation notes are in the this page.

### After publishing

The tag run's `AUR recipe` job runs `scripts/update-aur-recipe.py` for the new tag and uploads the result as the `aur-recipe` workflow artifact. The file has `pkgver`, `pkgrel=1` and `_commit` (the commit the tag points at) set from the tag and nothing else changed. To refresh the in-tree copy, run `python3 scripts/update-aur-recipe.py linux-vX.Y.Z` and open a pull request, or download the artifact. Then build it with `makepkg` and push the same file to the AUR repository. Nothing in CI pushes to the AUR and CI holds no AUR key.

### Recovering publication after successful package builds

The release workflow supports recovery when package builds succeed but draft creation fails. Dispatch `release.yml` with `artifact_run_id` and `release_tag` set to the original tag run. The recovery path validates the run and tagged commit, reuses only that run's artifacts, regenerates checksums and provenance, and does not move the tag or rebuild packages. Verify the original build identity and the workflow revision that finalized the assets.

### Fixing a bad release

Delete or unpublish the draft, fix the source on `main`, and cut the next patch version. Do not move a tag that users may have downloaded.
