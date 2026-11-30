# Documentation map

Rules for contributors are in [AGENTS.md](../AGENTS.md). Accepted ADRs define architecture and behavior; GitHub Issues with [Project #3](https://github.com/users/cozyGarage/projects/3) and the [0.3.0 milestone](https://github.com/cozyGarage/BookiE/milestone/6) own selected work and acceptance criteria.

Frontend direction and the GPUI release gate are in [ADR 0058](decisions/0058-gpui-primary-gtk-historical.md). The 0.3.0 cutover decision is [ADR 0059](decisions/0059-gpui-030-cutover.md) (Accepted; package and tree execution still gated). Live documentation targets GPUI; GTK pages belong under [`archive/gtk/`](archive/gtk/README.md) ([ADR 0060](decisions/0060-erase-gtk-from-live-docs.md)).

## Documents by audience

| Audience | Documents |
|---|---|
| People using BookiE | [User guide](user-guide.md), [platforms](platforms.md) (install, packages and release cut), [root README](../README.md) |
| Contributors | [AGENTS.md](../AGENTS.md), [CONTRIBUTING.md](../CONTRIBUTING.md), [contributor avatars](../CONTRIBUTORS.md), [architecture](../ARCHITECTURE.md), [GPUI app](../apps/gpui/README.md), [code conventions](code-conventions.md), [adding drivers](adding-drivers.md), [value contract rules](value-contract-rules.md), [connections](connections.md) (includes disconnect/cancel contracts), [storage](storage.md), [error handling](error-handling.md), [vendor patches](../vendor/README.md) |
| Testing | [Validation playbook](validation-playbook.md), [testing](testing.md) (includes CI contract and test design rules), [data-integrity suite](data-integrity.md) |
| GTK archive (not live product docs) | [GTK archive index](archive/gtk/README.md) |
| Design research archive | [Design archive](archive/design/README.md) (peer notes and [GPUI feature gaps](archive/design/gpui-feature-gaps.md); not DESIGN authority) |
| Current work | [Project #3](https://github.com/users/cozyGarage/projects/3), [0.3.0 milestone](https://github.com/cozyGarage/BookiE/milestone/6), [current release work](platforms.md#current-release-work), [known limitations](known-limitations.md), [changelog](../CHANGELOG.md) |
| Product and security | [PRODUCT.md](../PRODUCT.md), [personas](personas.md), [PRINCIPLES.md](../PRINCIPLES.md), [SECURITY.md](../SECURITY.md), [capability specs](../specs/README.md) |
| UI design | [DESIGN.md](../DESIGN.md) (sole visual authority: language and tokens), [UI design](ui-design.md) (building rules, surfaces, parts, review checklist) |
| Decisions and history | [ADRs](decisions/README.md) (archived records under [decisions/archive/](decisions/archive/)), [adopted-code attribution](adopted-code-attribution.md), [release history](../CHANGELOG.md) |

## Where each fact belongs

| Fact | Owner |
|---|---|
| Contributor rules | [AGENTS.md](../AGENTS.md) |
| Product constraints and user outcomes | [PRODUCT.md](../PRODUCT.md), [personas](personas.md), [PRINCIPLES.md](../PRINCIPLES.md) |
| Current behavior extracted from code | [specs](../specs/README.md); update a spec when it disagrees with code |
| Architecture or behavior decision | An [ADR](decisions/README.md) |
| Open work and acceptance criteria | GitHub Issues; status on [Project #3](https://github.com/users/cozyGarage/projects/3); release scope on the [0.3.0 milestone](https://github.com/cozyGarage/BookiE/milestone/6) |
| Build and test commands | [Validation playbook](validation-playbook.md) and [testing](testing.md) |
| User-visible restrictions | [Known limitations](known-limitations.md) |
| User guidance | [User guide](user-guide.md) and [root README](../README.md) (GPUI-first; Latest-only chrome in [gap inventory](archive/design/gpui-feature-gaps.md#linux-v0212-user-guide-chrome)) |
| Install, packages and release cut | [Platforms](platforms.md); Latest-package packaging and preferences detail in the [GTK packaging archive](archive/gtk/platforms-packaging.md) and [storage-gsettings](archive/gtk/storage-gsettings.md) |
| Visual language and tokens | [DESIGN.md](../DESIGN.md) |
| Building rules and UI checklist | [UI design](ui-design.md) |
| User-facing change note | One `changelog.d/<slug>.<category>.md` fragment per change, per [ADR 0053](decisions/0053-changelog-fragments.md) |

Run-specific evidence, profiling output, research notes and review records are maintained outside the public source tree. Keep reproducible tests, fixtures, test commands, stable product behavior and architecture decisions here. Do not commit machine-specific paths, credentials, customer data or raw run output.

Current-source documentation can describe changes newer than the latest published package. Release artifacts and notes identify what shipped; an accepted ADR or merged implementation does not by itself prove runtime acceptance. For the next release, start with [current release work](platforms.md#current-release-work) and qualify one immutable candidate.

## Adding documentation

- Update the existing owner document when possible; add a new file only for a distinct audience or concern.
- Put accepted architecture decisions in sequentially numbered ADRs and list them in the ADR index.
- Keep public testing instructions generic and reproducible. Store machine-specific results outside this repository and refer to the owning issue when public acceptance status matters.
- When a document becomes obsolete, remove or replace it and update its links. `scripts/check-doc-links.py` checks local links.
- Keep public file paths stable when scripts or workflows depend on them.
- When behavior changes, check the user guide, known limitations and owning capability spec together. Describe partial support by engine, session or scope instead of marking the whole feature absent or complete. Keep issue status in GitHub Issues and archived ADRs in their archive context. Do not add GTK filler to live pages ([ADR 0060](decisions/0060-erase-gtk-from-live-docs.md)).
