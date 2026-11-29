# BookiE product overview

## Purpose

BookiE is an independent native database client focused on Linux first (with cross-platform desktop underway via GPUI) for local database work. It provides saved connections, optional SSH transport, database browsing, SQL editing, and guarded access for both the desktop applications and the local `bookie-agentd` MCP process.

Every shipped feature works without an account, license key, subscription, paid tier, or remote entitlement check. Database and SSH credentials use the system Secret Service. Database operations from the GUI, MCP, and agent process use the same policy and audit boundary. BookiE is an independent project with its own architecture and governance.

```mermaid
flowchart TD
    subgraph CorePillars ["BookiE Core Product Pillars"]
        P1["Linux-First & Modern Desktop<br/>GPUI primary · GTK historical Linux release"]
        P2["PolicyGuard Governance<br/>Local safety rules & audit journal"]
        P3["Zero Accounts / Free<br/>No subscriptions · No remote gates · AGPL-3.0"]
        P4["Type & Value Fidelity<br/>Lossless integers · Exact decimals · Keyset seeks"]
        P5["Independent Project<br/>Own architecture · Own roadmap"]
    end
```

## Product constraints

- GPUI is the primary frontend for new work and the 0.3.0 path. [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) is the last GTK release (GitHub Latest). The GTK4/libadwaita Linux app is historical maintenance only until the GPUI supported-release cutover ([ADR 0058](docs/decisions/0058-gpui-primary-gtk-historical.md)). Tagged releases ship an unsupported GPUI Linux preview ([PRINCIPLES.md](PRINCIPLES.md)).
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
