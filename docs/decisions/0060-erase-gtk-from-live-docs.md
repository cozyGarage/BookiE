# 0060: Erase GTK from live documentation

- **Status**: Accepted (2026-11-29); amended 2026-12-06: the GTK documentation archive was deleted after the GTK frontend was removed in [#4913](https://github.com/cozyGarage/BookiE/pull/4913); live docs describe the GPUI app only
- **Date**: 2026-11-29
- **Related**: [ADR 0058](0058-gpui-primary-gtk-historical.md) (frontend direction and GPUI release gate); [ADR 0059](0059-gpui-030-cutover.md) (Accepted package and tree cutover; execution still gated)

## Context

[`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) is the last GTK release (GitHub Latest). Live pages still restate that GTK is “historical,” maintenance-only, or dual-frontend current. That filler repeats [ADR 0058](0058-gpui-primary-gtk-historical.md), bloats contributor context, and invites new GTK prose in the wrong place. GTK pages already live under `docs/archive/gtk/`. Code and package cutover remain a separate change; this decision covers documentation ownership only.

## Decision

1. **Last GTK ship.** Live documentation treats `linux-v0.2.12` as the last GTK release. It does not present GTK as an open ship line for 0.3.0 or later.
2. **Live docs are GPUI-targeted.** Contributor and product pages describe current work for GPUI, shared UI-free crates, and headless consumers. They do not narrate GTK as a second current frontend.
3. **GTK prose lives in the archive.** Until the GTK tree leaves the active workspace, GTK-specific documentation (Relm4 patterns, GTK widget tests, GTK UI review anti-patterns, GTK manual verification, and similar) lives only under `docs/archive/gtk/` (or a path that archive index names). Live pages may keep a short pointer to that archive when a reader needs those pages. They do not restate GTK maintenance policy, toolkit floors, or chrome steps that the archive already holds.
4. **No historical filler.** Contributors must not re-add GTK as “current,” “also supported,” or “historical” explanatory filler on live pages when [ADR 0058](0058-gpui-primary-gtk-historical.md) or this record already covers the point. Prefer delete or move into `docs/archive/gtk/` over a live “historical GTK” label.
5. **Facts that remain until cutover.** Path names, build commands, CI tiers and package install steps that still apply to in-tree GTK code or to the published `linux-v0.2.12` artifacts may stay on live pages as operational facts, without historical framing. When those paths leave the active workspace, remove or archive the matching docs in the same change.
6. **Scope boundary.** This decision does not retire `apps/linux/`, change release artifacts, or replace the GPUI supported-release gate in [ADR 0058](0058-gpui-primary-gtk-historical.md). Tree removal and package cutover stay on their own decision and pull request.

## Rationale

One accepted record is the place for the erase goal. Live pages then shrink toward GPUI without each file repeating the GTK end-of-line story. Archive retention keeps maintenance material reachable until code cutover without taxing everyday reading.

## Alternatives considered

- **Keep “historical GTK” labels on every live page:** rejected because it duplicates ADR 0058 and grows with every edit.
- **Delete all GTK documentation immediately, including the archive:** rejected because maintainers still need Relm4, widget and manual-verification pages while the tree remains.
- **Wait for code cutover before changing docs:** rejected because live-doc bloat already misleads 0.3.0 work; documentation erase can lead the tree retirement.

## Consequences

- New documentation for GTK-only behaviour goes under `docs/archive/gtk/`, not into the live map as a parallel product surface.
- Edits that only restate “GTK is historical” on a live page are out of scope; point at this ADR or delete the sentence.
- Later doc passes continue removing GTK filler and moving remaining GTK-only sections into the archive until live docs are GPUI-only aside from unavoidable path or package facts.
- [ADR 0059](0059-gpui-030-cutover.md) remains the place for workspace and package retirement; this record does not delete `apps/linux/` or publish packages.
