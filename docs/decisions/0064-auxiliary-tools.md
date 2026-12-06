# 0064: Auxiliary tools

- **Status**: Accepted (2026-11-29)
- **Date**: 2026-11-29
- **Supersedes**: [0045](archive/0045-network-checks-crate.md), [0046](archive/0046-pg-sessions-crate.md), [0047](archive/0047-redis-pubsub-sample.md), [0048](archive/0048-kafka-browser-crate.md), [0050](archive/0050-avro-container-decode.md)
- **Amended**: 2026-12-06: `bookie-avro-container` was removed because no frontend or headless consumer used it. Avro container decode returns as a dedicated crate under decision 1 when a consumer needs it.
- **Related**: [0019](0019-database-tooling-without-sidecars.md), [0056](0056-audited-reconciliation-of-unknown-write-outcomes.md), [0058](0058-gpui-primary-gtk-historical.md), [0059](0059-gpui-030-cutover.md), [0061](0061-unified-workspace-and-gpui-architecture.md)

## Context

Several small UI-free crates and headless binaries grew beside the main client: TCP checks, PostgreSQL session listing, Redis pub/sub sampling, Kafka browse, Avro container decode, vendor dump supervision, `bookie-agentd`, and `bookie-audit`. Each had its own micro-ADR. 0.3.0 packaging must ship the helpers users need with the GPUI artifact, without turning every DBA panel into a second policy stack or a sidecar binary farm.

## Decision

1. **UI-free tool crates stay UI-free.** Logic for TCP checks (`bookie-checks`), PostgreSQL sessions (`bookie-pg-sessions`), Kafka browse (`bookie-kafka-browser`) and Avro object-container decode (`bookie-avro-container`) lives in dedicated crates with the dependency floors already enforced (`check-crate-boundaries.py`). Frontends and headless consumers render or print results; they do not reimplement the queries or decoders.

2. **Bounds and read-only defaults.**
   - TCP checks return up/down with a bounded in-memory history; HTTP checks, scheduling and durable history need their own change.
   - PostgreSQL sessions read `pg_stat_activity` / blockers only; cancel or terminate is a governed write and a separate decision.
   - Redis pub/sub exposure stays a bounded `sample_pubsub` (pattern count, message count, time window, payload cap). A continuous monitor is out of scope here.
   - Kafka list/tail stays read-only on the pure-Rust client, with payload caps; producing, consumer groups, and wiring to saved connections with SASL/TLS need their own audited decisions before product exposure.
   - Avro container decode stays schema-from-header, record-capped and size-capped; raw datums and registry lookups stay out of scope.

3. **Dump and convert stay without sidecars.** File conversion, migrations and logical backup/restore follow [ADR 0019](0019-database-tooling-without-sidecars.md): DuckDB for conversion, `refinery` behind `PolicyGuard` for migrations, supervised vendor tools for dump/restore. `bookie-dump` owns supervision. No bundled sidecar binaries; passwords never appear on argv.

4. **`bookie-agentd` is a composition root, not a second product.** The headless MCP process uses the same static drivers, `PolicyGuard`, token scopes, connection allowlists and audit path as the GUI. It never sees a raw driver connection. Packaging for a supported GPUI release includes `bookie-agentd` on each platform that ships the daemon.

5. **`bookie-audit` is the local reconciliation command.** Unknown write outcomes resolve only through the human path in [ADR 0056](0056-audited-reconciliation-of-unknown-write-outcomes.md). `bookie-audit` is its own crate and binary, not an MCP tool and not part of `bookie-agentd`. Supported 0.3.0 bundles include it beside the GUI and agent binaries together with `LICENSE.md` and third-party notices.

6. **Askpass stays with SSH.** `bookie-askpass` remains the OpenSSH helper owned by the ssh crate contracts ([ADR 0023](0023-system-openssh-transport-boundaries.md)) and ships with supported packages that use system OpenSSH.

7. **Governed exposure.** A tool that touches a saved connection or runs engine SQL goes through `PolicyGuard` like any other consumer path. Crates that are not yet wired to saved connections must not be presented as product features until audit and credentials are decided.

8. **Fold or wire orphans deliberately.** Tiny crates may merge into a neighbour when the DAG and tests stay clearer that way; orphan crates must be wired to a consumer or removed in the same architecture change that claims them. Pub/sub-style sampling that belongs on a driver moves behind a driver trait rather than a one-off GUI loop.

## Rationale

One ownership map keeps DBA helpers testable without a display, keeps policy at one seam, and makes the supported artifact list explicit (`bookie` / `bookie-gpui`, `bookie-agentd`, `bookie-askpass`, `bookie-audit`, notices). Superseding the micro-ADRs removes five near-duplicate decision formats without changing their behavioural floors.

## Alternatives considered

- **Put every DBA helper inside `apps/gpui`:** rejected; duplicates logic for agentd and blocks display-free tests ([ADR 0061](0061-unified-workspace-and-gpui-architecture.md)).
- **Ship sidecar binaries for dump, Kafka or Avro:** rejected by [ADR 0019](0019-database-tooling-without-sidecars.md) and the static-driver rule ([ADR 0001](0001-no-plugin-system.md)).
- **Expose reconciliation or dump through MCP:** rejected; dump is administrative and non-MCP ([ADR 0019](0019-database-tooling-without-sidecars.md)); reconciliation is human-only ([ADR 0056](0056-audited-reconciliation-of-unknown-write-outcomes.md)).

## Consequences

- GPUI panels for checks, sessions, samples and decoders are adapters over these crates.
- Release packaging and [ADR 0059](0059-gpui-030-cutover.md) must list the helper binaries and notices for each supported platform.
- The superseded micro-ADRs remain under `archive/` as the detailed origin of each crate’s first bounds.
