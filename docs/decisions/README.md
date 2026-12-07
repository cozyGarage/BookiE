# Architecture decision records

These documents record the reasons behind major technical choices. Accepted decisions stay stable. A later decision may supersede an earlier one by linking to it explicitly.

This index lists every decision with its status. Superseded and GTK-era records live under [`archive/`](archive/) while the index keeps a stable link. Active safety, type, policy and GPUI decisions stay in this directory. Live documentation must not re-add GTK filler; see [ADR 0060](0060-erase-gtk-from-live-docs.md).

## Lifecycle

```mermaid
stateDiagram-v2
    direction LR
    [*] --> Proposed: Author new decision
    Proposed --> Accepted: Maintainer review & approval
    Accepted --> Superseded: Replaced by subsequent ADR (e.g. 0002 -> 0021)
    Accepted --> Deprecated: Capability or architectural path retired
    Superseded --> [*]
    Deprecated --> [*]
```

## Format

```markdown
# 000N: Title

- **Status**: Proposed | Accepted | Superseded by 000M | Deprecated
- **Date**: YYYY-MM-DD

## Context

What requires a decision.

## Decision

The selected approach.

## Rationale

Why it fits the project constraints.

## Consequences

Costs and benefits accepted by the project.

## Alternatives considered

Other options and why they were rejected.
```

## Index

| # | Title | Status | Summary |
|---|---|---|---|
| [0001](0001-no-plugin-system.md) | Database drivers are statically linked | Accepted | Driver crates are registered at compile time. |
| [0002](archive/0002-rust-gtk4-libadwaita.md) | Rust, GTK4, and libadwaita | Superseded: GTK frontend removed; archived | Native Linux UI with a virtualized data grid. |
| [0003](archive/0003-relm4-architecture.md) | Relm4 for application architecture | Superseded: GTK frontend removed; archived | Typed component state and async message flow. |
| [0004](archive/0004-libsecret-secret-storage.md) | Secret Service through oo7 | Superseded by 0062; archived | Linux-only Secret Service via `oo7`; replaced by the cross-platform credential store. |
| [0005](0005-server-side-cancellation.md) | Cancellation must reach the database | Accepted | Drivers report cancellation only when the engine confirms it; unsupported or unconfirmed operations remain unknown. |
| [0006](0006-driver-panic-containment.md) | A driver panic is contained, not trusted away | Accepted | The guard converts a panic to a typed failure; the GUI wakes its monitor, and agentd retires its cached session for replacement on the next acquisition. |
| [0007](0007-type-and-value-preservation.md) | Native type and value preservation | Accepted | One outcome, conversion and proof standard across every driver and consumer. |
| [0008](0008-connection-and-session-ownership.md) | Connection/session ownership and trust | Accepted | Distinct live identities, no pool/replay/security fallback, and scoped uncertainty with durable audit obligations. |
| [0009](archive/0009-persistence-and-identity-compatibility.md) | Durable identity and recoverable state | Superseded by 0027 for identifiers; archived | Stable identifiers, compatible adapters, recoverable migrations and distinct persistence writer contracts. |
| [0010](0010-administrative-action-audit.md) | Audit confirmed bundle administration | Accepted | Bundle import/export use durable, paired aggregate audit records and fail closed before side effects. |
| [0011](0011-paged-query-results.md) | Page large editor results through a cursor | Accepted | PostgreSQL editor SELECTs stream with a 64 MiB per-cache window and shared 256 MiB estimated page budget on the Latest package path; GPUI materializes within its row cap ([0058](0058-gpui-primary-gtk-historical.md)). |
| [0012](archive/0012-sidebar-object-tree.md) | Show database objects in a collapsible sidebar tree | Superseded: GTK frontend removed; archived | A `GtkListView` virtualizes rows over a `GtkTreeListModel`; schema and object groups remain collapsible. |
| [0013](0013-multiple-query-result-sets.md) | Preserve every result set from a query | Accepted | Ordered result batches keep SQL Server's later sets under one shared budget; the editor uses a result-set dropdown, MCP preserves sets, and GUI export handles one set |
| [0014](0014-full-table-export-snapshot.md) | Full table exports use one read snapshot | Accepted | Paged exports must read one guarded database snapshot or refuse before publishing a file |
| [0015](0015-database-snapshots.md) | Database snapshots and restore | Accepted | GPUI implements guarded PostgreSQL template-copy and SQL Server native-snapshot lifecycles; SQLite/DuckDB and live recovery acceptance remain open |
| [0016](0016-governed-consumer-seam.md) | PolicyGuard is the only consumer connection | Accepted | Composition roots wrap consumer connections in `PolicyGuard`; the `Arc<dyn Connection>` interface does not encode that invariant as a distinct type |
| [0017](0017-mcp-sdk-behind-the-governed-seam.md) | Official Rust MCP SDK behind the governed seam | Superseded | The `rmcp` prototype was removed; the hand-written protocol layer stays, with tokens, allowlists, approval and audit in BookiE's code. |
| [0018](0018-headless-app-services-crate.md) | Headless application-services crate | Accepted | GTK-free services have moved into `bookie-app-services`; the GTK app's remaining shell-owned adapters left the tree with it. |
| [0019](0019-database-tooling-without-sidecars.md) | Database tooling without sidecars | Accepted | DuckDB for file conversion, `refinery` behind `PolicyGuard` for migrations, supervised vendor dump tools for backup; no sidecar binaries |
| [0021](archive/0021-toolkit-floor.md) | Support only the newest GTK toolkit | Superseded: GTK frontend removed; archived | GTK 4.24, libadwaita 1.10 and GtkSourceView 5.22 at startup, build, package and CI; older distributions are unsupported |
| [0022](archive/0022-release-notes-from-merge-commits.md) | Release notes come from merge commits | Superseded by 0053; archived | A `Release-Note:` trailer on each squash commit replaces edits to `CHANGELOG.md`; notes are assembled at release. |
| [0023](0023-system-openssh-transport-boundaries.md) | System OpenSSH transport boundaries | Accepted | Askpass answers only exact prompts, forced client options, no global state, and no `core` dependency in the ssh crate. |
| [0024](0024-keyed-grid-writes-check-what-they-overwrite.md) | Keyed grid writes check what they overwrite | Accepted | Relational updates compare edited columns' original values and must affect exactly one row; MongoDB guards by field and row; deletes and ABA are limits. |
| [0027](0027-complete-bookie-rename.md) | Complete the BookiE rename and copy legacy state forward | Accepted | Every identifier becomes `bookie`; legacy state, keyring entries and bundles are carried forward without rewriting. |
| [0028](archive/0028-isolated-frontend-experiments.md) | Isolate frontend experiments from the shipped application | Superseded by 0052; archived | Synthetic frontend experiments remain separate from the shipped GTK application and real data. |
| [0025](0025-transient-result-page-spool.md) | Keep fetched result pages in a transient spool | Accepted | A private, bounded, encrypted spool makes every fetched PostgreSQL page revisitable without retaining all rows in RAM or rerunning SQL. |
| [0029](0029-whole-result-operations-on-the-spool.md) | Operate on a completed streamed result through the spool | Accepted | Find and Filter scan the encrypted spool without SQL; a filter writes its own derived spool. |
| [0030](0030-audit-local-result-comparison.md) | Audit local result comparison | Accepted | A confirmed result comparison writes a paired aggregate audit record without values. |
| [0031](archive/0031-stop-publishing-the-debian-package.md) | Stop publishing the Debian package | Packaging history; archived (Flatpak path ended by 0032) | Releases stop building the Debian package because the toolkit floor excludes stable Debian and Ubuntu; the staging builder stays for the AppImage. |
| [0032](archive/0032-stop-publishing-the-flatpak.md) | Stop publishing the Flatpak | Packaging history; archived | Releases ship only the Arch package and the AppImage; the Flatpak manifests, scripts and workflow are removed. |
| [0034](0034-postgres-metadata-visibility-for-restricted-roles.md) | Metadata visibility for restricted PostgreSQL roles | Accepted | Show only objects the role can reach, by one privilege-aware rule in SQL across the sidebar, completion, ER diagram, compare, MCP and statistics tools. |
| [0035](0035-schema-compare-opt-in.md) | Same-engine schema compare ships opt-in | Accepted | Keep the compare code; it emits a script and never applies it. Amended: row-level data compare added, and schema compare is visible without an environment variable. |
| [0036](archive/0036-experimental-frontends-may-read-a-disposable-sqlite-fixture.md) | Experimental frontends may read a disposable SQLite fixture | Superseded by 0052; archived | An experiment may read one SQLite file it creates itself, read-only, with no user path, credentials or network. |
| [0037](archive/0037-results-crate-split.md) | Split the pure result logic into `bookie-results` | Superseded by 0061; archived | First split of pure result logic into a `core`-only crate. |
| [0038](0038-audit-sql-hash-key.md) | Key the audit journal's SQL hash | Accepted (2026-11-18) | Use a per-install key and HMAC-SHA-256 for `sql_hash`, so a leaked journal cannot be matched against candidate statements. |
| [0039](archive/0039-gpui-source-for-experiments.md) | GPUI source for the experimental frontends | Superseded by 0061; archived | Exact `gpui-pre` / `gpui-kit` pair for early GPUI experiments. |
| [0033](archive/0033-frozen-result-grid-columns.md) | Frozen leading columns in the result grid | Historical GTK grid spike; archived | GTK4 has no frozen columns; the options are two synced column views, a custom list-view grid, or not freezing, with a spike to decide. |
| [0040](archive/0040-multi-session-window-workspace.md) | Multi-session windows keep a headless workspace model | Superseded by 0061; archived | First multi-session window model in app-services. |
| [0041](archive/0041-frontends-render-services-decide.md) | Frontends render; app-services decides | Superseded by 0061; archived | UI-free crates own behaviour; frontends hold view state. |
| [0042](archive/0042-dbx-visual-reference-for-gpui.md) | dbx is the visual reference for the GPUI experiment | Superseded by 0063; archived | Historical starting point for GPUI tokens; current authority is [DESIGN.md](../../DESIGN.md). |
| [0043](archive/0043-gpui-frontend-may-read-real-data-through-app-services.md) | The GPUI frontend may read real data through app-services | Superseded by 0052; archived | Lift ADR 0028 and 0036 for reads only, through app-services and PolicyGuard, with typed values, Secret Service credentials and audit; writes and shipping need later decisions. |
| [0044](archive/0044-gpui-app-lives-under-apps.md) | The GPUI app lives under apps/ | Superseded by 0052; archived | Move it from experiments/ to apps/gpui as bookie-gpui with the same dependency rule; moving it is not shipping it. |
| [0045](archive/0045-network-checks-crate.md) | TCP checks with history live in a UI-free crate | Superseded by 0064; archived | First `bookie-checks` TCP check and bounded history crate. |
| [0046](archive/0046-pg-sessions-crate.md) | PostgreSQL sessions and locks live in a UI-free crate | Superseded by 0064; archived | First `bookie-pg-sessions` read-only session list. |
| [0047](archive/0047-redis-pubsub-sample.md) | Redis pub/sub is read as a bounded sample | Superseded by 0064; archived | Bounded `sample_pubsub` on the Redis driver. |
| [0048](archive/0048-kafka-browser-crate.md) | Kafka topics are browsed through a UI-free crate on a pure-Rust client | Superseded by 0064; archived | First `bookie-kafka-browser` list/tail crate. |
| [0049](archive/0049-command-event-bridge.md) | Frontends talk to app-services through typed commands and events | Superseded by 0061; archived | Typed `Command` / `Event` bridge with epochs. |
| [0050](archive/0050-avro-container-decode.md) | Avro object container files are decoded with their own schema | Superseded by 0064; archived | First `bookie-avro-container` bounded decode crate; removed unused. |
| [0051](0051-clickhouse-write-commit-token.md) | Writes carry a commit token so an unknown outcome can be resolved | Accepted | Adds a token-returning write to `Connection` (default unsupported), audited through the policy guard and forwarded by agentd; ClickHouse and PostgreSQL implement it. |
| [0052](archive/0052-gpui-is-the-cross-platform-frontend.md) | GPUI is the cross-platform frontend; GTK is maintained in parallel | Superseded by 0058; archived | Initial decision to develop GPUI alongside GTK while GPUI's write and shipping conditions were unmet. |
| [0053](0053-changelog-fragments.md) | Release notes come from changelog fragments | Accepted | One `changelog.d` file per user-facing change replaces the `Release-Note:` trailer; the release is cut locally. |
| [0054](archive/0054-one-visual-language.md) | One visual language for both apps | Superseded by 0063; archived | Dual-toolkit visual programme; replaced by the GPUI design system. |
| [0055](0055-postgresql-routine-debugging-scope.md) | Scope PostgreSQL routine debugging before implementation | Proposed | Limit the first debugger slice to policy-governed PL/pgSQL routines on explicitly provisioned development connections. |
| [0056](0056-audited-reconciliation-of-unknown-write-outcomes.md) | Audited reconciliation of unknown write outcomes | Accepted | A human operator records committed, rolled back or still unknown with a reason as an appended, hash-chained record; the original Unknown stays and nothing clears it implicitly. |
| [0057](0057-interactive-transactions-are-tab-owned-sessions.md) | Interactive transactions are tab-owned sessions in both frontends | Accepted | One shared session state machine; a transaction belongs to one query tab; buttons and typed BEGIN/COMMIT/ROLLBACK take the same guarded path (GPUI primary per [0058](0058-gpui-primary-gtk-historical.md); Latest package still consumes the model). |
| [0058](0058-gpui-primary-gtk-historical.md) | GPUI is the primary frontend; GTK is historical | Accepted | New frontend work targets GPUI; GTK gets security, data-integrity and release-blocking fixes; installed accessibility, packaging and acceptance gate the supported GPUI artifact cutover. |
| [0059](0059-gpui-030-cutover.md) | 0.3.0 GPUI release cutover | Accepted | Tags, Linux and macOS GPUI packages, GTK tree retirement and acceptance criteria; the maintainer removed `apps/linux/` on 2026-12-05 (amendment in the ADR) and release builds ship both Linux (`x86_64`) and macOS (`arm64`) packages directly. |
| [0060](0060-erase-gtk-from-live-docs.md) | Erase GTK from live documentation | Accepted; amended | Live docs describe GPUI only; the GTK documentation archive was deleted with the GTK frontend. |
| [0061](0061-unified-workspace-and-gpui-architecture.md) | Unified workspace and GPUI architecture | Accepted; amended | One Cargo workspace, headless multi-session model, services-decide boundary, live spool path and typed command/event traffic for GPUI. |
| [0062](0062-cross-platform-credential-store.md) | Cross-platform credential store | Accepted | OS `CredentialStore` in `bookie-storage` (Linux Secret Service + macOS Keychain) with unified paths and fail-closed absent vs failed. |
| [0063](0063-gpui-design-system.md) | GPUI design system | Accepted; amended | [DESIGN.md](../../DESIGN.md) is the sole visual authority; ui-design holds process; GPUI adapts `gpui-component`. |
| [0064](0064-auxiliary-tools.md) | Auxiliary tools | Accepted | Ownership of checks, sessions, samples, Kafka/Avro helpers, dump, `bookie-agentd`, `bookie-audit` and askpass in supported bundles. |
| [0065](0065-governed-non-sql-import.md) | Govern non-SQL imports as typed writes | Proposed | Policy, audit, value and partial-write contracts for Redis and MongoDB imports. |
| [0066](0066-tls-fingerprint-compatibility.md) | Preserve legacy TLS fingerprint settings and refuse them | Proposed | Keep serialized compatibility data; reject configured pins because BookiE does not verify them. |
| [0067](0067-gpui-window-decomposition-by-tab.md) | GPUI window decomposition by tab | Accepted | The tab is the seam toward the 0061 workspace model, in one fixed order; `DataTable` stays; `TextInput` and the surface stack are recorded exceptions to 0063. |

Three records use "snapshot" for different things: ADR 0011 a read-only snapshot session, ADR 0014 the read snapshot a full export holds, and ADR 0015 a saved copy of a database.

Decisions 0007–0009 extract established product and compatibility rules. Accepted means the architecture choice is recorded; implementation and acceptance remain separate from the decision itself.

The five 0.3.0 consolidation records are [0059](0059-gpui-030-cutover.md) (Accepted cutover decision and [#4328](https://github.com/cozyGarage/BookiE/pull/4328) cutover checklist), [0061](0061-unified-workspace-and-gpui-architecture.md), [0062](0062-cross-platform-credential-store.md), [0063](0063-gpui-design-system.md) and [0064](0064-auxiliary-tools.md). [ADR 0060](0060-erase-gtk-from-live-docs.md) covers live-doc erase only and is not one of those five.

## Adding a decision

1. Use the next number.
2. Copy the format above into a lowercase dash-separated filename.
3. Keep the document focused on one decision.
4. Add it to the index in the same change.
5. Submit it through the normal review process.
6. Record every rejected alternative with its reason under **Alternatives considered**. A dated review that declines something is not a decision record until it is here.
7. A limitation entry never overrides an accepted ADR. If shipped behaviour differs from an ADR, fix the behaviour or record a new ADR that supersedes it.
8. After acceptance, edit an ADR only to clarify its wording. Keep progress in the project tracker and run-specific measurements or acceptance evidence in private verification records, not in an ADR.
