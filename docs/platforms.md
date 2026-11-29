# Platforms, toolchains and packaging

BookiE is a native desktop application. The 0.3.0 path is GPUI ([ADR 0058](decisions/0058-gpui-primary-gtk-historical.md)). Published Latest is [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12). Toolkit floor, AppImage host notes, AUR recipe and OpenSSL soname detail for that package line: [GTK packaging archive](archive/gtk/platforms-packaging.md).

## Published artifacts

[`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) is the current GitHub Latest release (Arch package and AppImage). The release workflow may also attach an unsupported GPUI Linux x86_64 preview tarball on tagged runs. Artifact names follow `bookie-<version>-1-x86_64.pkg.tar.zst`, `BookiE-<version>-x86_64.AppImage` and `bookie-gpui-linux-x86_64-<version>.tar.gz`.

| Target | Architecture | Artifact pattern | Install or launch |
|---|---|---|---|
| Arch Linux | x86_64 | `bookie-<version>-1-x86_64.pkg.tar.zst` | Install with `pacman` |
| AppImage | x86_64 | `BookiE-<version>-x86_64.AppImage` | Run the downloaded file |
| GPUI Linux preview | x86_64 | `bookie-gpui-linux-x86_64-<version>.tar.gz` | Verify the adjacent `.sha256` file, extract, enter the directory, then run `./bookie-gpui` |

The GPUI Linux preview is a plain tarball, not an AppImage or a supported platform release. It is built on Ubuntu 24.04 and requires glibc 2.39 or newer, Vulkan-capable graphics, and the runtime libraries listed in the archive's `INSTALL.txt`. It supports guarded writes (table edits, row inserts and deletes, structure changes and imports) on saved connections not marked read-only; database permissions and policy still apply, and query tabs are read-only outside the explicit transaction flow. Its keyboard and screen-reader accessibility are not verified. The About view displays its version. See [ADR 0058](decisions/0058-gpui-primary-gtk-historical.md) for the preview boundary.

From 0.2.5 the release workflow no longer publishes a Debian package ([ADR 0031](decisions/archive/0031-stop-publishing-the-debian-package.md)) or a Flatpak bundle ([ADR 0032](decisions/archive/0032-stop-publishing-the-flatpak.md)). The [0.2.4 release](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.4) still carries both (`bookie.flatpak` and a `.deb`). The workflow builds the Arch package against current Arch packages and the AppImage against Debian testing. AppImage requires glibc 2.43 or newer; portal, keyring and launch constraints are in the [packaging archive](archive/gtk/platforms-packaging.md).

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

The Arch package installs `bookie`, `bookie-agentd` and `bookie-askpass`. It replaces the legacy `tablepro` package; the first start copies legacy state, as described in the [storage guide](storage.md). Community AUR recipe and OpenSSL soname notes: [packaging archive](archive/gtk/platforms-packaging.md). After each tag, refresh the in-tree AUR copy per [release process](#release-process).

## Accessibility

GPUI accessibility is part of the [ADR 0058](decisions/0058-gpui-primary-gtk-historical.md) supported-release gate. Manual checks for the published Latest package line are in the [GTK archive](archive/gtk/manual-verification-0.2-features.md).

## Current release work

The [0.3.0 milestone](https://github.com/cozyGarage/BookiE/milestone/6) owns the next release. That release path is GPUI. An open issue is not wholly unimplemented: check its acceptance and merged changes before starting another implementation. Implemented slices and their limits are in [known limitations](known-limitations.md).

GPUI becomes a supported release only after it passes the ADR 0058 gate.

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

- [ ] Install the candidate Arch package and launch the candidate AppImage. Verify connection and keyring behavior, query and cancellation recovery, and one reviewed save plus a denied write against disposable data.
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
