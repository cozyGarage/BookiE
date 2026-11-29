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
| [0002](archive/0002-rust-gtk4-libadwaita.md) | Rust, GTK4, and libadwaita | Historical GTK stack; archived (superseded for frontend direction by 0058; floor by 0021) | Native Linux UI with a virtualized data grid. |
| [0003](archive/0003-relm4-architecture.md) | Relm4 for application architecture | Historical GTK Relm4 architecture; archived | Typed component state and async message flow. |
| [0004](0004-libsecret-secret-storage.md) | Secret Service through oo7 | Accepted | Credentials stay in the desktop keyring. |
| [0005](0005-server-side-cancellation.md) | Cancellation must reach the database | Accepted | Drivers report cancellation only when the engine confirms it; unsupported or unconfirmed operations remain unknown. |
| [0006](0006-driver-panic-containment.md) | A driver panic is contained, not trusted away | Accepted | The guard converts a panic to a typed failure; the GUI wakes its monitor, and agentd retires its cached session for replacement on the next acquisition. |
| [0007](0007-type-and-value-preservation.md) | Native type and value preservation | Accepted | One outcome, conversion and proof standard across every driver and consumer. |
| [0008](0008-connection-and-session-ownership.md) | Connection/session ownership and trust | Accepted | Distinct live identities, no pool/replay/security fallback, and scoped uncertainty with durable audit obligations. |
| [0009](archive/0009-persistence-and-identity-compatibility.md) | Durable identity and recoverable state | Superseded by 0027 for identifiers; archived | Stable identifiers, compatible adapters, recoverable migrations and distinct persistence writer contracts. |
| [0010](0010-administrative-action-audit.md) | Audit confirmed bundle administration | Accepted | Bundle import/export use durable, paired aggregate audit records and fail closed before side effects. |
| [0011](0011-paged-query-results.md) | Page large editor results through a cursor | Accepted | PostgreSQL editor SELECTs stream with a 64 MiB per-cache window and shared 256 MiB estimated page budget on the Latest package path; GPUI materializes within its row cap ([0058](0058-gpui-primary-gtk-historical.md)). |
| [0012](archive/0012-sidebar-object-tree.md) | Show database objects in a collapsible sidebar tree | Historical GTK sidebar tree; archived | A `GtkListView` virtualizes rows over a `GtkTreeListModel`; schema and object groups remain collapsible. |
| [0013](0013-multiple-query-result-sets.md) | Preserve every result set from a query | Accepted | Ordered result batches keep SQL Server's later sets under one shared budget; the editor uses a result-set dropdown, MCP preserves sets, and GUI export handles one set |
| [0014](0014-full-table-export-snapshot.md) | Full table exports use one read snapshot | Accepted | Paged exports must read one guarded database snapshot or refuse before publishing a file |
| [0015](0015-database-snapshots.md) | Database snapshots and restore | Accepted | Per-engine native snapshots behind a capability flag, generated names, one guarded and audited operation per action, a safety copy on restore |
| [0016](0016-governed-consumer-seam.md) | PolicyGuard is the only consumer connection | Accepted | Composition roots wrap consumer connections in `PolicyGuard`; the `Arc<dyn Connection>` interface does not encode that invariant as a distinct type |
| [0017](0017-mcp-sdk-behind-the-governed-seam.md) | Official Rust MCP SDK behind the governed seam | Accepted | Target: replace the hand-written protocol and transport layer while keeping tokens, allowlists, approval and audit in BookiE's code. |
| [0018](0018-headless-app-services-crate.md) | Headless application-services crate | Accepted | GTK-free services have moved into `bookie-app-services`; remaining `apps/linux/app/src/services/` modules are shell-owned adapters and composition. |
| [0019](0019-database-tooling-without-sidecars.md) | Database tooling without sidecars | Accepted | DuckDB for file conversion, `refinery` behind `PolicyGuard` for migrations, supervised vendor dump tools for backup; no sidecar binaries |
| [0021](archive/0021-toolkit-floor.md) | Support only the newest GTK toolkit | Historical GTK toolkit floor; archived (Debian target ended by 0031) | GTK 4.24, libadwaita 1.10 and GtkSourceView 5.22 at startup, build, package and CI; older distributions are unsupported |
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
| [0037](0037-results-crate-split.md) | Split the pure result logic into `bookie-results` | Accepted | Move compare, filter, find, predicate, scan, spool, exact values and the sidebar tree into a crate that depends only on `core`; app-services re-exports them. |
| [0038](0038-audit-sql-hash-key.md) | Key the audit journal's SQL hash | Accepted (2026-11-18) | Use a per-install key and HMAC-SHA-256 for `sql_hash`, so a leaked journal cannot be matched against candidate statements. |
| [0039](0039-gpui-source-for-experiments.md) | GPUI source for the experimental frontends | Accepted | Pin `gpui-pre` and `gpui-kit` as an exact pair instead of crates.io `gpui 0.2.2`; the spike port passes all 77 tests. |
| [0033](archive/0033-frozen-result-grid-columns.md) | Frozen leading columns in the result grid | Historical GTK grid spike; archived | GTK4 has no frozen columns; the options are two synced column views, a custom list-view grid, or not freezing, with a spike to decide. |
| [0040](0040-multi-session-window-workspace.md) | Multi-session windows keep a headless workspace model | Accepted | A window may hold several PolicyGuard-backed sessions; tab↔connection maps and restore live in app-services (GPUI primary per [0058](0058-gpui-primary-gtk-historical.md); Latest package still consumes the model). |
| [0041](0041-frontends-render-services-decide.md) | Frontends render; app-services decides | Accepted | Result paging, find, filter, edit tracking and driver capabilities live in UI-free crates; frontends hold view state only (GPUI primary per [0058](0058-gpui-primary-gtk-historical.md)). |
| [0042](0042-dbx-visual-reference-for-gpui.md) | dbx is the visual reference for the GPUI experiment | Accepted; point 3 superseded by 0054 | Historical starting point for GPUI tokens and density; current authority is [DESIGN.md](../../DESIGN.md). |
| [0043](archive/0043-gpui-frontend-may-read-real-data-through-app-services.md) | The GPUI frontend may read real data through app-services | Superseded by 0052; archived | Lift ADR 0028 and 0036 for reads only, through app-services and PolicyGuard, with typed values, Secret Service credentials and audit; writes and shipping need later decisions. |
| [0044](archive/0044-gpui-app-lives-under-apps.md) | The GPUI app lives under apps/ | Superseded by 0052; archived | Move it from experiments/ to apps/gpui as bookie-gpui with the same dependency rule; moving it is not shipping it. |
| [0045](0045-network-checks-crate.md) | TCP checks with history live in a UI-free crate | Accepted | `bookie-checks` holds `check_tcp` and a bounded `History` with a summary; HTTP checks, scheduling and persistence follow separately. |
| [0046](0046-pg-sessions-crate.md) | PostgreSQL sessions and locks live in a UI-free crate | Accepted | `bookie-pg-sessions` lists sessions with waits and blocking pids and ranks blockers; reads only, terminating a backend is a separate decision. |
| [0047](0047-redis-pubsub-sample.md) | Redis pub/sub is read as a bounded sample | Accepted (2026-11-18) | `sample_pubsub` subscribes by pattern and returns after N messages or a time window; a continuous monitor, streams and LISTEN/NOTIFY are separate. |
| [0048](0048-kafka-browser-crate.md) | Kafka topics are browsed through a UI-free crate on a pure-Rust client | Accepted | `bookie-kafka-browser` lists topics with offsets and tails a partition over `rskafka`; reads only, and not wired to a saved connection until audit and credentials are decided. |
| [0049](0049-command-event-bridge.md) | Frontends talk to app-services through typed commands and events | Accepted | Typed `Command` and `Event` enums carry an epoch so a frontend applies only current answers; reads only in phase 1; every command still goes through `PolicyGuard` (bridge adoption is frontend-local; Latest package kept `request_ticket` at decision time). |
| [0050](0050-avro-container-decode.md) | Avro object container files are decoded with their own schema | Accepted | `bookie-avro-container` decodes a container file (schema in its header) to at most 1000 JSON records; raw datums need a schema source and are out of scope. |
| [0051](0051-clickhouse-write-commit-token.md) | Writes carry a commit token so an unknown outcome can be resolved | Accepted | Adds a token-returning write to `Connection` (default unsupported), audited through the policy guard and forwarded by agentd; ClickHouse and PostgreSQL implement it. |
| [0052](archive/0052-gpui-is-the-cross-platform-frontend.md) | GPUI is the cross-platform frontend; GTK is maintained in parallel | Superseded by 0058; archived | Initial decision to develop GPUI alongside GTK while GPUI's write and shipping conditions were unmet. |
| [0053](0053-changelog-fragments.md) | Release notes come from changelog fragments | Accepted | One `changelog.d` file per user-facing change replaces the `Release-Note:` trailer; the release is cut locally. |
| [0054](0054-one-visual-language.md) | One visual language for both apps | Accepted (2026-11-18) | One BookiE visual language ([DESIGN.md](../../DESIGN.md) sole authority); shared parts at the third copy |
| [0055](0055-postgresql-routine-debugging-scope.md) | Scope PostgreSQL routine debugging before implementation | Proposed | Limit the first debugger slice to policy-governed PL/pgSQL routines on explicitly provisioned development connections. |
| [0056](0056-audited-reconciliation-of-unknown-write-outcomes.md) | Audited reconciliation of unknown write outcomes | Accepted | A human operator records committed, rolled back or still unknown with a reason as an appended, hash-chained record; the original Unknown stays and nothing clears it implicitly. |
| [0057](0057-interactive-transactions-are-tab-owned-sessions.md) | Interactive transactions are tab-owned sessions in both frontends | Accepted | One shared session state machine; a transaction belongs to one query tab; buttons and typed BEGIN/COMMIT/ROLLBACK take the same guarded path (GPUI primary per [0058](0058-gpui-primary-gtk-historical.md); Latest package still consumes the model). |
| [0058](0058-gpui-primary-gtk-historical.md) | GPUI is the primary frontend; GTK is historical | Accepted | New frontend work targets GPUI; GTK gets security, data-integrity and release-blocking fixes; installed accessibility, packaging and acceptance gate the supported GPUI artifact cutover. |
| [0059](0059-gpui-030-cutover.md) | Retire GTK in the GPUI 0.3 cutover | Proposed | Consolidate GPUI parity and GTK retirement, with validation focused on the installed GPUI candidate. |
| [0060](0060-erase-gtk-from-live-docs.md) | Erase GTK from live documentation | Accepted | Live docs target GPUI; GTK prose lives under `docs/archive/gtk/` until code cutover; do not re-add GTK as current or historical filler on live pages. |

Three records use "snapshot" for different things: ADR 0011 a read-only snapshot session, ADR 0014 the read snapshot a full export holds, and ADR 0015 a saved copy of a database.

Decisions 0007–0009 extract established product and compatibility rules. Accepted means the architecture choice is recorded; implementation and acceptance remain separate from the decision itself.

## Planned 0.3.0 consolidations (not written yet)

The 0.3.0 docs reset plans to fold transitional and micro-crate ADRs into five new records once the architecture work they describe is decided in code. Titles below are placeholders only; do not invent bodies until the content is ready:

1. Unified workspace and GPUI architecture (workspace fold, `GridView` / session model, command bridge successors of 0037–0041 / 0045–0049 where still transitional).
2. Cross-platform credential store (successor scope for 0004 once macOS Keychain and path seams land).
3. GPUI design system (successor scope for 0042 / 0054 after the single visual language is the only active UI path).
4. Auxiliary tools (`bookie-audit`, agentd packaging, dump and checks ownership).
5. 0.3.0 GPUI release cutover (installed accessibility, packaging and acceptance gate that retires the GTK supported release). Numbering for that cutover ADR is reserved on the cutover branch; [ADR 0060](0060-erase-gtk-from-live-docs.md) covers live-doc erase only.

## Adding a decision

1. Use the next number.
2. Copy the format above into a lowercase dash-separated filename.
3. Keep the document focused on one decision.
4. Add it to the index in the same change.
5. Submit it through the normal review process.
6. Record every rejected alternative with its reason under **Alternatives considered**. A dated review that declines something is not a decision record until it is here.
7. A limitation entry never overrides an accepted ADR. If shipped behaviour differs from an ADR, fix the behaviour or record a new ADR that supersedes it.
8. After acceptance, edit an ADR only to clarify its wording. Keep progress in the project tracker and run-specific measurements or acceptance evidence in private verification records, not in an ADR.
