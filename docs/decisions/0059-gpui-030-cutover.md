# 0059: 0.3.0 GPUI release cutover

- **Status**: Accepted (2026-11-30); amended 2026-12-05
- **Date**: 2026-11-29
- **Amends**: [ADR 0058](0058-gpui-primary-gtk-historical.md) (release artifacts and cutover)
- **Related**: [ADR 0060](0060-erase-gtk-from-live-docs.md) (live-doc erase only), [ADR 0061](0061-unified-workspace-and-gpui-architecture.md), [ADR 0062](0062-cross-platform-credential-store.md), [ADR 0063](0063-gpui-design-system.md), [ADR 0064](0064-auxiliary-tools.md)

## Context

[`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) is the last GTK release (GitHub Latest). [ADR 0058](0058-gpui-primary-gtk-historical.md) already makes GPUI the primary frontend and defines the installed accessibility, packaging and acceptance gate. Live docs already target GPUI ([ADR 0060](0060-erase-gtk-from-live-docs.md)). What remains is the release cutover itself: when GPUI becomes the primary download, how tags and packages change, how the GTK tree leaves the active workspace, and what must stay available for rollback. That work lands on its own integrated cutover change; this record states the decision without treating a preview build as a supported release.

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

4. **Package and CI cutover.** On the accepted 0.3.0 path, remove GTK acceptance jobs, native GTK toolkit dependencies and GTK package publication as their GPUI replacements land. Route the release path to a GPUI archive that ships the GUI binary plus `bookie-agentd`, `bookie-askpass`, `bookie-audit`, `LICENSE.md`, `THIRD_PARTY_NOTICES.md` and bundled theme licence notices ([ADR 0064](0064-auxiliary-tools.md)). The first supported GPUI release may attach the last GTK Linux package as an optional “Legacy GTK” asset; subsequent releases do not build or publish GTK packages unless the maintainer reopens this decision.

5. **Tree retirement.** After the supported GPUI artifact is the primary download for every platform it supports, remove `apps/linux/` and the GTK-only scripts, CI images, baselines and gettext-native path from the active workspace in the cutover change (or the immediate follow-up that the cutover checklist names). Preserve shared operation control, audit, policy, value fidelity, result ownership and persisted data. Verify existing connections and files with the installed candidate. [ADR 0061](0061-unified-workspace-and-gpui-architecture.md) owns the lasting workspace shape left behind.

6. **Credentials and paths.** Cutover requires the cross-platform credential and path seam ([ADR 0062](0062-cross-platform-credential-store.md)) on each platform claimed as supported. Linux keeps Secret Service; macOS Keychain access and audit-key recovery must pass on an installed macOS candidate before that platform is supported.

7. **Parity tracking.** Track parity and release readiness in [#4049](https://github.com/cozyGarage/BookiE/issues/4049) and [#4048](https://github.com/cozyGarage/BookiE/issues/4048). Record any feature intentionally deferred from 0.3.0 there and document the affected workflow. Multi-tab restore, live spool-backed browse/export and remaining deferred chrome stay issue-owned; they do not silently widen this ADR.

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
- This record is Accepted as the locked cutover decision. Execution (package and CI switch, GTK job removal, and `apps/linux/` deletion) remains gated by the cutover checklist on [#4328](https://github.com/cozyGarage/BookiE/pull/4328) and installed acceptance [#4048](https://github.com/cozyGarage/BookiE/issues/4048). Accepting does not merge that pull request, publish packages, or delete the GTK tree.
- Implementation stays on the dedicated cutover change; ordinary docs or feature pull requests must not delete `apps/linux/` “because 0059 exists.”

## Amendment (2026-12-05): GTK tree removed before installed acceptance closed

The maintainer removed `apps/linux/` and its GTK-only scripts, CI steps and packaging from the active workspace on 2026-12-05, before the installed-acceptance checklist in [#4048](https://github.com/cozyGarage/BookiE/issues/4048) closed. v0.3.0 had already shipped only the GPUI Linux archive, and CI no longer built the GTK app. This departs from decision items 5 and 8 and the gating in Consequences. Rollback for GTK users remains the [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) tag, whose own release workflow rebuilds its packages.
