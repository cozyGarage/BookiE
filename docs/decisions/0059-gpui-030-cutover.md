# 0059: 0.3.0 GPUI release cutover

- **Status**: Accepted (2026-11-30); amended 2026-12-05
- **Date**: 2026-11-29
- **Amends**: [ADR 0058](0058-gpui-primary-gtk-historical.md) (release artifacts and cutover)
- **Related**: [ADR 0060](0060-erase-gtk-from-live-docs.md) (live-doc erase only), [ADR 0061](0061-unified-workspace-and-gpui-architecture.md), [ADR 0062](0062-cross-platform-credential-store.md), [ADR 0063](0063-gpui-design-system.md), [ADR 0064](0064-auxiliary-tools.md)

## Context

[`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) is the last GTK release. [ADR 0058](0058-gpui-primary-gtk-historical.md) makes GPUI the primary frontend and defines the platform qualification criteria. Live docs target GPUI ([ADR 0060](0060-erase-gtk-from-live-docs.md)). This record defines the 0.3.0 release cutover: platform-neutral `vX.Y.Z` tags, cross-platform Linux and macOS GPUI packages, GTK tree retirement, and keeping `linux-v0.2.12` intact for rollback.

## Decision

1. **One cutover candidate.** Develop GPUI parity, package replacement, workspace cleanup and validation on one cutover line. Qualify one immutable candidate per supported platform. Compile tests, headless tests and screenshots of an uninstalled build do not substitute for installed acceptance ([ADR 0058](0058-gpui-primary-gtk-historical.md)).

2. **Platform-neutral tags from 0.3.0.** Use `vX.Y.Z` tags so every published platform shares the same release identity. Keep the `linux-v0.2.12` tag, assets, source and build instructions available for rollback. Do not retag 0.2.12.

3. **GPUI becomes the primary artifact when the gate passes.** For each platform named as supported, the candidate must:
   - pass the required CI checks for the exact source revision;
   - exercise security invariants through app-services (policy denial, approval, audit terminal outcomes, typed values, credential boundaries);
   - pass keyboard and screen-reader accessibility checks with findings and environment recorded;
   - provide a packaged artifact and pass installed launch, connection, query, browse, safe-write, export and update or removal checks applicable to that platform;
   - complete the release-candidate manual acceptance issue with no unresolved release-blocking correctness, security, data-loss or accessibility defects.

   Linux and macOS are approved independently. Additional platforms need the same evidence before they are listed as supported.

4. **Package and CI cutover.** Remove GTK acceptance jobs, native GTK toolkit dependencies and GTK package publication. The release workflow may build GPUI Linux (`x86_64` tarball) and macOS (`arm64` `BookiE.app` `.zip` bundle) candidate artifacts containing the GUI binary plus `bookie-agentd`, `bookie-askpass`, `bookie-audit`, `LICENSE.md`, `THIRD_PARTY_NOTICES.md` and bundled icon/theme licence notices ([ADR 0064](0064-auxiliary-tools.md)). A candidate artifact does not establish support: publish a platform as supported only after its gate passes. Releases do not build or publish GTK packages unless the maintainer reopens this decision.

5. **Tree retirement.** After the supported GPUI artifact is the primary download for every platform it supports, remove `apps/linux/` and the GTK-only scripts, CI images, baselines and gettext-native path from the active workspace in the cutover change (or the immediate follow-up that the cutover checklist names). Preserve shared operation control, audit, policy, value fidelity, result ownership and persisted data. Verify existing connections and files with the installed candidate. [ADR 0061](0061-unified-workspace-and-gpui-architecture.md) owns the lasting workspace shape left behind.

6. **Credentials and paths.** Cutover requires the cross-platform credential and path seam ([ADR 0062](0062-cross-platform-credential-store.md)) on each platform claimed as supported. Linux keeps Secret Service; macOS Keychain access and audit-key recovery must pass on an installed macOS candidate before that platform is supported.

7. **Parity and acceptance tracking.** Track feature readiness in [#4049](https://github.com/cozyGarage/BookiE/issues/4049) and installed release acceptance in [#4048](https://github.com/cozyGarage/BookiE/issues/4048). Record any feature intentionally deferred from 0.3.0 in #4049 and document the affected workflow. Multi-tab restore, live spool-backed browse/export and remaining deferred chrome stay issue-owned; they do not silently widen this ADR.

8. **Failure.** If a GPUI release candidate fails the gate for a platform, keep the last GTK Linux artifact primary for Linux users, do not announce cutover for that platform, and do not delete the GTK tree until the gate passes.

9. **Scope boundary.** [ADR 0060](0060-erase-gtk-from-live-docs.md) covers live documentation only. This ADR does not by itself delete `apps/linux/` or publish packages; the implementing cutover pull request carries those changes after the gate evidence exists.

## Rationale

A single cutover record keeps tag, package, tree and gate rules together so ADR 0058’s direction has an executable release shape. Separating it from live-doc erase (0060) and from architecture (0061) avoids mixing “what we write” with “what we ship” and “how the crates fit.”

## Alternatives considered

- **Switch downloads immediately without installed acceptance:** rejected by ADR 0058.
- **Delete the GTK tree before GPUI passes the gate:** rejected; users still depend on `linux-v0.2.12` and rollback must stay real.
- **Keep publishing GTK packages indefinitely beside GPUI:** rejected; it doubles release ownership after GPUI is supported.
- **Invent a second cutover number beside this record:** rejected; 0059 is reserved for this decision.

## Consequences

- The 0.2.12 workflow keeps the release contract of its tag.
- A failing GPUI installed acceptance check blocks publishing the affected supported artifact.
- This record is Accepted as the release cutover decision, alongside the implementation in [#4328](https://github.com/cozyGarage/BookiE/pull/4328). Publishing a platform as supported remains gated by [#4048](https://github.com/cozyGarage/BookiE/issues/4048).
- Release builds can produce GPUI Linux (`x86_64`) and macOS (`arm64`) candidate packages under `vX.Y.Z`; package availability alone does not qualify either platform.

## Amendment (2026-12-05): GTK tree removed

The maintainer removed `apps/linux/` and its GTK-only scripts, CI steps and packaging from the active workspace on 2026-12-05. v0.3.0 shipped a GPUI Linux preview archive, CI no longer builds the GTK app, and this change adds GPUI macOS candidate bundle packaging to `.github/workflows/release.yml`. The Linux/macOS support gates remain recorded in [#4048](https://github.com/cozyGarage/BookiE/issues/4048); rollback for GTK users remains the [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) tag, whose own release workflow rebuilds its packages.
