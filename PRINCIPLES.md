# Engineering principles

The standing principles. An explicit edit to this file is the only way to change them.

- **Security first.** Validate input at system boundaries. Deny unsafe operations by default. Every consumer database handle is a `PolicyGuard`.
- **No account gate.** Every shipped feature works without an account, license, subscription, paid tier or remote entitlement check.
- **Native cross-platform client.** BookiE ships with GPUI on Linux and macOS ([ADR 0058](docs/decisions/0058-gpui-primary-gtk-historical.md); cutover [ADR 0059](docs/decisions/0059-gpui-030-cutover.md); live docs: [ADR 0060](docs/decisions/0060-erase-gtk-from-live-docs.md)).
- **Static drivers.** Engine support is a workspace crate registered at compile time, not a plugin ABI.
- **One home per fact.** Write a rule or a number once. Link to it. If a restatement must exist, declare it.
- **Decisions before construction.** Accepted ADRs bind work in their scope. Supersede a record; do not edit it into a different decision.
- **Test the contract.** Assert observable outcomes and stored values with independent expectations. Each pass proves only its named scope ([testing](docs/testing.md), [validation playbook](docs/validation-playbook.md)).
- **Enforce architecture boundaries.** Keep production dependencies within the documented direction ([architecture](ARCHITECTURE.md)); the [crate-boundary check](scripts/check-crate-boundaries.py) verifies the workspace graph, while runtime policy behavior needs tests ([ADR 0016](docs/decisions/0016-governed-consumer-seam.md)).
- **Persist credentials safely.** Database and SSH credentials use the platform keyring (Linux Secret Service and macOS Keychain; [ADR 0062](docs/decisions/0062-cross-platform-credential-store.md)). GUI-issued MCP token plaintext is returned once and keyring storage is attempted; headless `bookie-agentd` token issuance emits plaintext once to stdout or an explicitly selected owner-only file. Do not put secrets in connection JSON, command-line arguments, traces, errors or audit fields.
- **Fix the cause.** Reproduce or trace a defect before changing code. Every testable behaviour change needs a regression test in the lowest tier that can show it.
- **Protect resource bounds.** Performance fixes preserve tested limits on retention, ownership and work. Use reproducible measurements for latency and process memory; passing functional tests does not establish either.
- **Required checks must pass.** Do not bypass a required check to land other work.

Operational rules and commands live in [AGENTS.md](AGENTS.md).
