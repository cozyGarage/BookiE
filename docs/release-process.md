# Release process

Releases from 0.3.0 use `vX.Y.Z` tags on the protected `main` branch. The legacy 0.2 releases use `linux-vX.Y.Z`. The GitHub release workflow validates the source version, reads the committed `CHANGELOG.md` section and builds the release artifacts.

## Before tagging

Finish the selected [release scope](backlog.md#current-release-work) before cutting a candidate. A merged change and a passing unit test do not replace installed runtime acceptance.

1. Merge the reviewed release change to `main`. Align the workspace and GPUI versions, regenerate the active Cargo lockfiles, and add a `## [X.Y.Z]` section to `CHANGELOG.md`. For a legacy GTK release, also align Meson and AppStream and regenerate the GTK dependency notices. Run `python3 scripts/check-release-version.py` and `python3 scripts/release-notes.py notes X.Y.Z`.
2. Write that section from `changelog.d` fragments with `python3 scripts/release-notes.py release X.Y.Z YYYY-MM-DD`; it moves them into `CHANGELOG.md` and deletes them ([ADR 0053](decisions/0053-changelog-fragments.md)). Only the release pull request edits `CHANGELOG.md`. The release workflow reads the committed section with `release-notes.py notes <version>` and fails when it is missing or empty. A wrong or missing fragment is fixed with a normal commit before the release is cut.
3. Confirm the merge commit is on `main` and required checks apply to its exact revision.

## Candidate runtime and benchmark baseline

Use one immutable source revision and checksum-identified package for a candidate pass. Record the source, package, toolchain, engine versions, fixture sizes, platform/session and commands in private verification records. Keep clean and dirty source runs separate. If a fix changes the candidate, re-run the affected acceptance layers and start a new measurement record.

Follow the [release qualification rules](validation-playbook.md#release-qualification), [manual checklist](archive/gtk/manual-verification-0.2-features.md) and [testing and profiling procedures](testing.md#real-driver-integration-tests). Verify connect, browse, edit/save, query/cancel, import/export, session switching and close on disposable data before interpreting performance results. Run the relevant driver and release layers; an Xvfb pass does not certify native Wayland, focus or accessibility.

Measure cold and warm startup, first-page latency, large-catalog search, wide/large-cell results and repeated run/pin/export/close retention separately. Report median and tail latency, process RSS/peak and decoded-payload estimates as distinct quantities. Use the same source, dataset, engine settings and run count for comparisons. Driver-only or headless measurements do not establish GUI responsiveness. Source-pinned CI passes remain required; benchmarks do not replace correctness checks.

## Installed release checklist

- [ ] For a legacy GTK release, install the candidate Arch package and launch the candidate AppImage. Verify connection and keyring behavior, query and cancellation recovery, and one reviewed save plus a denied write against disposable data.
- [ ] Extract and launch the GPUI preview tarball. Verify XLSX import review dismissal with Escape, export scopes and independent row counts, and query cancellation followed by a successful query.
- [ ] Record the source revision and each asset checksum with the results. The Debian testing package remains a CI fixture for the toolkit floor, separate from the published assets.

The preview release job launches the extracted archive under Xvfb, opens a disposable SQLite fixture, waits for a window, and checks that closing it exits cleanly. Use the installed checklist for editor, accessibility and native desktop behavior.

The 0.3 draft workflow currently assembles the Linux GPUI archive with its SSH prompt, MCP and audit tools. Supported assets require platform acceptance under [ADR 0058](decisions/0058-gpui-primary-gtk-historical.md).

## Build and publish

1. Run `python3 scripts/release-notes.py tag X.Y.Z`. Create and push an annotated tag with that name on the merged `main` commit.
2. Wait for the release workflow. It rejects a source version mismatch or incomplete release notes, builds the packages and drafts the GitHub release.
3. Review the draft and release-note categories. Verify each asset against `SHA256SUMS` and the build provenance. Install and launch at least one package before publishing.
4. Publish the reviewed draft. Do not substitute pull-request artifacts for tag-run assets.

Artifact naming for the Arch package and AppImage, the historical 0.2.4 Debian and Flatpak assets, and installation notes are in the [platform guide](platforms.md).

## After publishing

For legacy GTK releases, the `AUR recipe` job runs `scripts/update-aur-recipe.py` for the tag and uploads the result as the `aur-recipe` artifact. It sets `pkgver`, `pkgrel=1` and `_commit` from the tag. To refresh the in-tree copy, run `python3 scripts/update-aur-recipe.py linux-vX.Y.Z` and open a pull request, or download the artifact. Build it with `makepkg` and push the same file to the AUR repository.

## Recovering publication after successful package builds

The release workflow supports recovery when package builds succeed but draft creation fails. Dispatch `release.yml` with `artifact_run_id` and `release_tag` set to the original tag run. The recovery path validates the run and tagged commit, reuses only that run's artifacts, regenerates checksums and provenance, and does not move the tag or rebuild packages. Verify the original build identity and the workflow revision that finalized the assets.

## Fixing a bad release

Delete or unpublish the draft, fix the source on `main`, and cut the next patch version. Do not move a tag that users may have downloaded.
