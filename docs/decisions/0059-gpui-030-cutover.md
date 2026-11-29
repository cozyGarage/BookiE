# 0059: Retire GTK in the GPUI 0.3 cutover

- **Status**: Proposed (2026-11-29)
- **Date**: 2026-11-29
- **Amends**: ADR 0058, release artifacts and cutover

## Context

The 0.2.12 release is the planned final GTK release. BookiE needs one integrated 0.3 candidate to verify the ports, storage compatibility, packages and release workflow together.

## Decision

- Develop the GPUI parity work and GTK retirement on one draft cutover branch. Keep the final GTK tag, artifacts, source and build instructions available for rollback.
- Use platform-neutral `vX.Y.Z` tags from 0.3.0 so every published platform can share the same release.
- Run 0.3 candidate acceptance on GPUI. Remove GTK acceptance jobs, native toolkit dependencies and package publication from the active 0.3 paths as their replacements land. Remove the GTK source from the active workspace in the cutover.
- Preserve shared operation control, audit, policy, value fidelity, result ownership and persisted data. Verify existing connections and files with the installed candidate.
- Amend [ADR 0004](0004-libsecret-secret-storage.md) for macOS: store credentials in the system Keychain with the same missing, locked, cancelled and unavailable distinctions. Linux retains Secret Service and its existing schema and migration. Verify keychain access and audit-key recovery on an installed macOS candidate before supporting that platform.
- Keep the supported-platform gate in [ADR 0058](0058-gpui-primary-gtk-historical.md). Approve Linux and macOS independently using their packaged candidates. Additional platforms require the same evidence before they can be listed as supported.
- Track parity and release readiness in [#4049](https://github.com/cozyGarage/BookiE/issues/4049) and [#4048](https://github.com/cozyGarage/BookiE/issues/4048). Record any feature intentionally deferred from 0.3 there and document the affected workflow.

The GTK editor can use the shared generation types directly during the cutover. This replaces the GTK-specific `request_ticket` export retained by [ADR 0049](0049-command-event-bridge.md).

## Consequences

The 0.2.12 workflow keeps the release contract of its tag. GTK remains available through the final legacy release. A failing GPUI installed acceptance check blocks publishing the affected supported artifact.
