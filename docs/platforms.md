# Platforms, toolchains and packaging

BookiE is a native desktop application. The 0.3.0 path is GPUI ([ADR 0058](decisions/0058-gpui-primary-gtk-historical.md)). The cutover decision is [ADR 0059](decisions/0059-gpui-030-cutover.md) (Accepted). Published Latest remains [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) until the 0.3.0 draft is smoke-checked and undrafted after [#4048](https://github.com/cozyGarage/BookiE/issues/4048). Toolkit floor, AppImage host notes, AUR recipe and TLS runtime-library notes for the GTK package line: [GTK packaging archive](archive/gtk/platforms-packaging.md).

## Published artifacts

[`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) is the current GitHub Latest release (Arch package and AppImage). From 0.3.0, release tags are platform-neutral `vX.Y.Z` ([ADR 0059](decisions/0059-gpui-030-cutover.md)); the release workflow builds the GPUI Linux x86_64 archive as the primary artifact for those tags and does not build the GTK Arch package or AppImage. Keep `linux-v0.2.12` available for rollback; do not retag it. Artifact names follow `bookie-<version>-1-x86_64.pkg.tar.zst`, `BookiE-<version>-x86_64.AppImage` (legacy `linux-v*` only) and `bookie-gpui-linux-x86_64-<version>.tar.gz`.

| Target | Architecture | Artifact pattern | Install or launch |
|---|---|---|---|
| Arch Linux (legacy `linux-v*`) | x86_64 | `bookie-<version>-1-x86_64.pkg.tar.zst` | Install with `pacman` |
| AppImage (legacy `linux-v*`) | x86_64 | `BookiE-<version>-x86_64.AppImage` | Run the downloaded file |
| GPUI Linux (`v*` from 0.3.0) | x86_64 | `bookie-gpui-linux-x86_64-<version>.tar.gz` | Verify the adjacent `.sha256` file, extract, enter the directory, then run `./bookie-gpui` |

The GPUI Linux archive is a plain tarball, not an AppImage. It is built on Ubuntu 24.04 and requires glibc 2.39 or newer, Vulkan-capable graphics, and the runtime libraries listed in the archive's `INSTALL.txt`. It supports guarded writes (table edits, row inserts and deletes, structure changes and imports) on saved connections not marked read-only; database permissions and policy still apply, and query tabs are read-only outside the explicit transaction flow. Supported-platform status for a `vX.Y.Z` release waits on the [#4048](https://github.com/cozyGarage/BookiE/issues/4048) installed acceptance gate. The About view displays its version. See [ADR 0058](decisions/0058-gpui-primary-gtk-historical.md) and [ADR 0059](decisions/0059-gpui-030-cutover.md).

The workflow builds the Arch package against current Arch packages and the AppImage against Debian testing. AppImage requires glibc 2.43 or newer; portal, keyring, launch constraints and stopped Debian/Flatpak publishing notes are in the [packaging archive](archive/gtk/platforms-packaging.md).

## Rust toolchain

Rust 1.100 is the minimum supported version, declared in `rust-toolchain.toml`, `Cargo.toml` and `clippy.toml`. Use rustup to select the repository toolchain. On Arch, the `rust` and `rustup` packages conflict; install `rustup` instead:

```bash
sudo pacman -S rustup
rustup toolchain install 1.100.1 --profile minimal --component rustfmt,clippy
rustup toolchain install stable --profile minimal --component clippy
rustup default stable
```

In this repository, the pin selects 1.100. Use `cargo +stable clippy ...` for the forward-compatibility check.

## Package builds

Use the [packaging guide](../apps/linux/packaging/README.md) to build Arch packages from the current source. The Arch builder retains checksummed sources and validates package contents. Its command does not create a release tag. AppImage staging inputs: [packaging archive](archive/gtk/platforms-packaging.md#stopped-debian-and-flatpak-publishing).

The Arch package installs `bookie`, `bookie-agentd` and `bookie-askpass`. It replaces the legacy `tablepro` package; the first start copies legacy state, as described in the [storage guide](storage.md). Community AUR recipe, post-tag refresh and TLS runtime-library notes: [packaging archive](archive/gtk/platforms-packaging.md).

## Accessibility

GPUI accessibility is part of the [ADR 0058](decisions/0058-gpui-primary-gtk-historical.md) supported-release gate. Manual checks for the published Latest package line are in the [GTK archive](archive/gtk/manual-verification-0.2-features.md).

## Current release work

The [0.3.0 milestone](https://github.com/cozyGarage/BookiE/milestone/6) owns the next release. That release path is GPUI. [ADR 0059](decisions/0059-gpui-030-cutover.md) locks the cutover shape; it does not by itself publish packages or delete `apps/linux/`. An open issue is not wholly unimplemented: check its acceptance and merged changes before starting another implementation. Implemented slices and their limits are in [known limitations](known-limitations.md).

GPUI becomes a supported release only after it passes the ADR 0058 gate and the ADR 0059 cutover checklist.

The session temporary-table engine matrix ([#3604](https://github.com/cozyGarage/BookiE/issues/3604)) and database snapshots ([#547](https://github.com/cozyGarage/BookiE/issues/547)) remain backlog feature work. A file copy alone does not satisfy the snapshot design.

Once the selected changes land, qualify one immutable candidate through the [validation playbook](validation-playbook.md#release-qualification) and [release process](#release-process). New runtime results and benchmarks must name that source and its package; older runs do not qualify a changed candidate. Keep measurements and run records outside the public source tree.

## Release process

From 0.3.0, tags are platform-neutral `vX.Y.Z` and the release workflow ships the GPUI Linux archive as the primary artifact ([ADR 0059](decisions/0059-gpui-030-cutover.md)). Published Latest stays on [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) until the 0.3.0 draft passes installed acceptance ([#4048](https://github.com/cozyGarage/BookiE/issues/4048)) and is undrafted. Keep `linux-v0.2.12` available for rollback; do not retag it. Legacy `linux-v*` tags remain the contract for GTK Arch and AppImage assets.

The GitHub release workflow validates the source version, reads the committed `CHANGELOG.md` section and builds the release artifacts.

### Before tagging

Finish the selected [release scope](#current-release-work) before cutting a candidate. A merged change and a passing unit test do not replace installed runtime acceptance.

1. Merge the reviewed release change to `main`. Align the workspace and GPUI versions, regenerate the root Cargo lockfile, and add a `## [X.Y.Z]` section to `CHANGELOG.md`. For a legacy GTK release, also align Meson and AppStream and regenerate the GTK dependency notices. Run `python3 scripts/check-release-version.py` and `python3 scripts/release-notes.py notes X.Y.Z`.
2. Write that section from `changelog.d` fragments with `python3 scripts/release-notes.py release X.Y.Z YYYY-MM-DD`; it moves them into `CHANGELOG.md` and deletes them ([ADR 0053](decisions/0053-changelog-fragments.md)). Only the release pull request edits `CHANGELOG.md`. The release workflow reads the committed section with `release-notes.py notes <version>` and fails when it is missing or empty. A wrong or missing fragment is fixed with a normal commit before the release is cut.
3. Confirm the merge commit is on `main` and required checks apply to its exact revision.

### Candidate runtime and benchmark baseline

Use one immutable source revision and checksum-identified package for a candidate pass. Record the source, package, toolchain, engine versions, fixture sizes, platform/session and commands in private verification records. Keep clean and dirty source runs separate. If a fix changes the candidate, re-run the affected acceptance layers and start a new measurement record.

Follow the [release qualification rules](validation-playbook.md#release-qualification), [manual checklist](archive/gtk/manual-verification-0.2-features.md) and [testing and profiling procedures](testing.md#real-driver-integration-tests). Verify connect, browse, edit/save, query/cancel, import/export, session switching and close on disposable data before interpreting performance results. Run the relevant driver and release layers; an Xvfb pass does not certify native Wayland, focus or accessibility.

Measure cold and warm startup, first-page latency, large-catalog search, wide/large-cell results and repeated run/pin/export/close retention separately. Report median and tail latency, process RSS/peak and decoded-payload estimates as distinct quantities. Use the same source, dataset, engine settings and run count for comparisons. Driver-only or headless measurements do not establish GUI responsiveness. Source-pinned CI passes remain required; benchmarks do not replace correctness checks.

### Installed release checklist

- [ ] For a legacy GTK release, install the candidate Arch package and launch the candidate AppImage. Verify connection and keyring behavior, query and cancellation recovery, and one reviewed save plus a denied write against disposable data.
- [ ] Extract and launch the GPUI preview tarball. Verify XLSX import review dismissal with Escape, export scopes and independent row counts, and query cancellation followed by a successful query.
- [ ] Record the source revision and each asset checksum with the results. GTK toolkit-floor checks are historical local validation, not a hosted GPUI CI gate; GPUI Linux CI uses Ubuntu 24.04 and makes no claim about other distributions.

The preview release job launches the extracted archive under Xvfb, opens a disposable SQLite fixture, waits for a window, and checks that closing it exits cleanly. Use the installed checklist for editor, accessibility and native desktop behavior.

### Build and publish

1. Run `python3 scripts/release-notes.py tag X.Y.Z`. Create and push an annotated tag with that name on the merged `main` commit, after the applicable ADR 0059 gate.
2. Wait for the release workflow. It rejects a source version mismatch or incomplete release notes, builds the packages and drafts the GitHub release.
3. Review the draft and release-note categories. Verify each asset against `SHA256SUMS` and the build provenance. Install and launch at least one package before publishing.
4. Publish the reviewed draft. Do not substitute pull-request artifacts for tag-run assets.

Artifact naming for the Arch package and AppImage is in the table above. Older Debian/Flatpak assets and AUR recipe refresh for legacy GTK releases: [packaging archive](archive/gtk/platforms-packaging.md).

### After publishing

For legacy GTK releases, refresh the in-tree AUR recipe and push it to the AUR when ready. Steps: [packaging archive](archive/gtk/platforms-packaging.md#community-aur-recipe).

### Recovering publication after successful package builds

The release workflow supports recovery when package builds succeed but draft creation fails. Dispatch `release.yml` with `artifact_run_id` and `release_tag` set to the original tag run. The recovery path validates the run and tagged commit, reuses only that run's artifacts, regenerates checksums and provenance, and does not move the tag or rebuild packages. Verify the original build identity and the workflow revision that finalized the assets.

### Fixing a bad release

Delete or unpublish the draft, fix the source on `main`, and cut the next patch version. Do not move a tag that users may have downloaded.
