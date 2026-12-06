# BookiE product overview

## Purpose

BookiE is an independent, cross-platform native database client for Linux and macOS built with GPUI for local database work. It provides saved connections, optional SSH transport, database browsing, SQL editing, and guarded access for both the desktop application and the local `bookie-agentd` MCP process.

Every shipped feature works without an account, license key, subscription, paid tier, or remote entitlement check. Database and SSH credentials use the OS keyring (Linux Secret Service and macOS Keychain). Database operations from the GUI, MCP, and agent process use the same policy and audit boundary. BookiE is an independent project with its own architecture and governance.

```mermaid
flowchart TD
    subgraph CorePillars ["BookiE Core Product Pillars"]
        P1["Cross-Platform Native Desktop<br/>GPUI on Linux (Vulkan) & macOS (Metal)"]
        P2["PolicyGuard Governance<br/>Local safety rules & audit journal"]
        P3["Zero Accounts / Free<br/>No subscriptions · No remote gates · AGPL-3.0"]
        P4["Type & Value Fidelity<br/>Lossless integers · Exact decimals · Keyset seeks"]
        P5["Independent Project<br/>Own architecture · Own roadmap"]
    end
```

## Product constraints

- GPUI (`apps/gpui`) is BookiE's desktop frontend ([ADR 0058](docs/decisions/0058-gpui-primary-gtk-historical.md); cutover [ADR 0059](docs/decisions/0059-gpui-030-cutover.md); [ADR 0060](docs/decisions/0060-erase-gtk-from-live-docs.md)). Release artifact status and platform gates stay documented in [platforms](docs/platforms.md).
- Database drivers are linked at build time and implement shared Rust contracts.
- Self-contained desktop client with no external telemetry or remote entitlement checks.
- The GUI and MCP consumers do not receive raw driver connections.
- SQL parameters are bound, identifiers are dialect-quoted, and untrusted input is validated at the boundary.
- Unsupported values and uncertain operation outcomes remain explicit; the client does not silently turn them into NULL or success.
- The application does not include a hosted service, account system, browser UI, or runtime driver plugin host.

## Users and workflows

The [personas](docs/personas.md) describe the main usage contexts. The common workflow is to open a saved connection, browse or query a database, inspect exact returned values, and make changes through the application's policy and audit path. An MCP client can use `bookie-agentd` with token scopes and a connection allowlist; these controls complement rather than replace SQL policy.

## Capability and delivery status

The [architecture](ARCHITECTURE.md) describes crate boundaries and data flow. [Project #3](https://github.com/users/cozyGarage/projects/3) owns selected work; [known limitations](docs/known-limitations.md) describes user-visible restrictions. This overview states product constraints only.

## Product outcomes

- A local user can connect and run a governed query without creating an account.
- Every database handle issued to a GUI, MCP, or agent consumer is policy-guarded.
- Operations retain explicit outcomes. Required audit records are written when policy requires them; Local or Dev policy can allow a human write after audit-intent failure, in which case that write may not be recorded.
- Supported database values follow each consumer format’s documented type contract. SQL NULL, empty values and unsupported values are kept distinct where the format can represent them; text-based exports use documented markers when they cannot.
