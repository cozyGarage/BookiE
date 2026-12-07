# Platforms, toolchains and packaging

BookiE is a cross-platform native desktop application built exclusively with GPUI (`apps/gpui`) for Linux (`Vulkan`) and macOS (`Metal`) ([ADR 0058](decisions/0058-gpui-primary-gtk-historical.md); cutover [ADR 0059](decisions/0059-gpui-030-cutover.md); docs [ADR 0060](decisions/0060-erase-gtk-from-live-docs.md)).

## Platforms and published artifacts

| Platform | Graphics / Keyring | Status & artifact |
|---|---|---|
| Linux (`x86_64`) | Vulkan + Secret Service (`oo7`) | GPUI preview tarball `bookie-gpui-linux-x86_64-<version>.tar.gz`; verify `.sha256`, extract, then run `./bookie`. Installed acceptance remains open in [#4048](https://github.com/cozyGarage/BookiE/issues/4048). |
| macOS (`arm64`) | Metal + Keychain (`Security.framework`) | Release candidate may include an unsigned `BookiE.app` bundle as `bookie-gpui-macos-arm64-<version>.app.zip`; native installed and accessibility acceptance remains open in [#4048](https://github.com/cozyGarage/BookiE/issues/4048). First launch requires Privacy & Security -> Open Anyway or `xattr -cr BookiE.app`. |
| Windows | — | Unsupported |

From `0.3.0` onward, release tags use platform-neutral `vX.Y.Z` ([ADR 0059](decisions/0059-gpui-030-cutover.md)). The historical `linux-v0.2.12` tag and its GTK packaging archive remain untouched for rollback reference only.

The Linux candidate tarball (`bookie-gpui-linux-x86_64-<version>.tar.gz`) is built on Ubuntu 24.04 and requires glibc 2.39 or newer, Vulkan-capable graphics, and the runtime libraries listed in `INSTALL.txt`. The macOS candidate archive (`bookie-gpui-macos-arm64-<version>.app.zip`) contains an unsigned `BookiE.app` bundle built on macOS 15 (`arm64`) for Metal and Keychain (`Security.framework`); after downloading it through a browser, allow first launch via System Settings -> Privacy & Security -> Open Anyway or run `xattr -cr BookiE.app`. Candidate packages include `bookie`, `bookie-askpass`, `bookie-agentd`, `bookie-audit`, `LICENSE.md`, `THIRD_PARTY_NOTICES.md`, and bundled theme and icon licenses. Package contents do not establish platform support: the installed acceptance gate in [#4048](https://github.com/cozyGarage/BookiE/issues/4048) must pass independently for each supported platform. See [ADR 0058](decisions/0058-gpui-primary-gtk-historical.md) and [ADR 0059](decisions/0059-gpui-030-cutover.md).

## Rust toolchain

Rust 1.100 is the minimum supported version, declared in `rust-toolchain.toml`, `Cargo.toml` and `clippy.toml`. Use rustup to select the repository toolchain. On Arch, the `rust` and `rustup` packages conflict; install `rustup` instead:

```bash
sudo pacman -S rustup
rustup toolchain install 1.100.1 --profile minimal --component rustfmt,clippy
rustup toolchain install stable --profile minimal --component clippy
rustup default stable
```

In this repository, the pin selects 1.100. Use `cargo +stable clippy ...` for the forward-compatibility check.

## Source builds and accessibility

Build `bookie-gpui` directly from the workspace on Linux (`cargo run --locked -p bookie-gpui`) or macOS arm64 (with Xcode command-line tools and Rust 1.100). Keyboard and screen-reader checks in an installed session are part of the [#4048](https://github.com/cozyGarage/BookiE/issues/4048) support gate.

## Current release work

The [0.3.0 milestone](https://github.com/cozyGarage/BookiE/milestone/6) tracks release work. An open issue is not wholly unimplemented: check its acceptance and merged changes before starting another implementation. Implemented slices and their limits are in [known limitations](known-limitations.md).

Release qualification follows the [ADR 0058](decisions/0058-gpui-primary-gtk-historical.md) and [ADR 0059](decisions/0059-gpui-030-cutover.md) checks.

The session temporary-table engine matrix ([#3604](https://github.com/cozyGarage/BookiE/issues/3604)) remains open work. Managed database snapshots are implemented for PostgreSQL and SQL Server; SQLite and DuckDB remain unsupported until their file-copy contracts pass real-engine tests. Native acceptance for PostgreSQL and SQL Server, and the file-copy contracts, remain open under [#547](https://github.com/cozyGarage/BookiE/issues/547) and [ADR 0015](decisions/0015-database-snapshots.md).

Once the selected changes land, qualify one immutable candidate through the [validation playbook](validation-playbook.md#release-qualification) and [release process](#release-process). New runtime results and benchmarks must name that source and its package; older runs do not qualify a changed candidate. Keep measurements and run records outside the public source tree.

## Release process

Release tags use platform-neutral `vX.Y.Z` ([ADR 0059](decisions/0059-gpui-030-cutover.md)). The GitHub release workflow validates the source version, reads the committed `CHANGELOG.md` section and builds the release artifacts.

### Before tagging

Finish the selected [release scope](#current-release-work) before cutting a candidate. A merged change and a passing unit test do not replace installed runtime acceptance.

1. Merge the reviewed release change to `main`. Align the workspace and GPUI versions, regenerate the root Cargo lockfile, and add a `## [X.Y.Z]` section to `CHANGELOG.md`. Run `python3 scripts/check-release-version.py` and `python3 scripts/release-notes.py notes X.Y.Z`.
2. Write that section from `changelog.d` fragments with `python3 scripts/release-notes.py release X.Y.Z YYYY-MM-DD`; it moves them into `CHANGELOG.md` and deletes them ([ADR 0053](decisions/0053-changelog-fragments.md)). Only the release pull request edits `CHANGELOG.md`. The release workflow reads the committed section with `release-notes.py notes <version>` and fails when it is missing or empty. A wrong or missing fragment is fixed with a normal commit before the release is cut.
3. Confirm the merge commit is on `main` and required checks apply to its exact revision.

### Candidate runtime and benchmark baseline

Use one immutable source revision and checksum-identified package for a candidate pass. Record the source, package, toolchain, engine versions, fixture sizes, platform/session and commands in private verification records. Keep clean and dirty source runs separate. If a fix changes the candidate, re-run the affected acceptance layers and start a new measurement record.

Follow the [release qualification rules](validation-playbook.md#release-qualification) and [testing and profiling procedures](testing.md#real-driver-integration-tests). Verify connect, browse, edit/save, query/cancel, import/export, session switching and close on disposable data before interpreting performance results. Run the relevant driver and release layers; a headless pass does not certify native Wayland, Metal, focus or accessibility.

Measure cold and warm startup, first-page latency, large-catalog search, wide/large-cell results and repeated run/pin/export/close retention separately. Report median and tail latency, process RSS/peak and decoded-payload estimates as distinct quantities. Use the same source, dataset, engine settings and run count for comparisons. Driver-only or headless measurements do not establish GUI responsiveness. Source-pinned CI passes remain required; benchmarks do not replace correctness checks.

### Installed release checklist

- [ ] Extract and launch the GPUI release package (`bookie-gpui-linux-x86_64-<version>.tar.gz` or `bookie-gpui-macos-arm64-<version>.app.zip`). Verify XLSX import review dismissal with Escape, export scopes and independent row counts, and query cancellation followed by a successful query.
- [ ] Record the source revision and each asset checksum with the results. GPUI Linux CI uses Ubuntu 24.04 and GPUI macOS CI uses macOS 15 arm64.

The Linux release job launches the extracted archive under Xvfb, opens a disposable SQLite fixture, waits for a window, and checks that closing it exits cleanly. The macOS release job builds and verifies the zipped `BookiE.app` bundle layout, `Info.plist`, application icon, `.sha256` checksum, and system dynamic library linkage. Use the installed checklist for editor, accessibility, OS keyring, and native desktop behavior.

### Build and publish

1. Run `python3 scripts/release-notes.py tag X.Y.Z`. Create and push an annotated tag with that name on the merged `main` commit only after the applicable [ADR 0059](decisions/0059-gpui-030-cutover.md) and [#4048](https://github.com/cozyGarage/BookiE/issues/4048) platform gates pass.
2. Wait for the release workflow. It rejects a source version mismatch or incomplete release notes, builds the packages and drafts the GitHub release.
3. Review the draft and release-note categories. Verify each asset against `SHA256SUMS` and the build provenance. Complete installed and accessibility acceptance for every platform to be published as supported before publishing.
4. Publish the reviewed draft. Do not substitute pull-request artifacts for tag-run assets.

Artifact naming is listed in the platform table above.

### Recovering publication after successful package builds

The release workflow supports recovery when package builds succeed but draft creation fails. Dispatch `release.yml` with `artifact_run_id` and `release_tag` set to the original tag run. The recovery path validates the run and tagged commit, reuses only that run's artifacts, regenerates checksums and provenance, and does not move the tag or rebuild packages. Verify the original build identity and the workflow revision that finalized the assets.

### Fixing a bad release

Delete or unpublish the draft, fix the source on `main`, and cut the next patch version. Do not move a tag that users may have downloaded.
