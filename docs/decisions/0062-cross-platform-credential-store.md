# 0062: Cross-platform credential store

- **Status**: Accepted (2026-11-29)
- **Date**: 2026-11-29
- **Supersedes**: [0004](archive/0004-libsecret-secret-storage.md)
- **Related**: [0027](0027-complete-bookie-rename.md), [0058](0058-gpui-primary-gtk-historical.md), [0059](0059-gpui-030-cutover.md)

## Context

[ADR 0004](archive/0004-libsecret-secret-storage.md) stored credentials only through the Linux Secret Service D-Bus API via `oo7`. That matches the published Linux packages, but `bookie-storage` still calls `oo7::dbus::Service::new()` unconditionally, so macOS builds cannot use a real Keychain. GPUI already targets Linux and macOS ([ADR 0058](0058-gpui-primary-gtk-historical.md)). Config and runtime paths also diverge (`XDG_RUNTIME_DIR` vs `TMPDIR`, `~/.config/bookie-gpui/`, application id `com.bookie.linux`). 0.3.0 needs one credential and path seam that keeps secrets out of JSON on every supported OS without inventing a second security story.

## Decision

1. **OS `CredentialStore` behind `bookie-storage`.** All durable secrets (database passwords, SSH passwords and key passphrases including per-hop secrets, GUI MCP token plaintext when saved, and the audit SQL-hash key) go through a `CredentialStore` trait owned by `bookie-storage`. Callers never open a platform keyring API directly. Values stay in `secrecy` types until the consumer boundary.

2. **Platform backends.**
   - **Linux:** Secret Service through `oo7`, keeping schema `com.bookie.linux.Password` / `com.bookie.linux.Devel.Password` and the existing attribute kinds (`db_password`, `ssh_password`, `ssh_passphrase`, `ssh_hop_*`, `mcp_token`, audit key helpers). Legacy `tablepro` items remain readable for migration only ([ADR 0027](0027-complete-bookie-rename.md)).
   - **macOS:** System Keychain via Security.framework (or the maintained Rust binding chosen in the implementing pull request after `deny.toml` review). Item identity mirrors the Linux attribute set so a saved connection id and secret kind resolve the same logical secret. No plain credential file and no iCloud sync requirement beyond what the OS Keychain already does for the signed app.

3. **Absent vs failed stays fail-closed.** `Ok(None)` means no matching item. Unavailable, locked, cancelled or otherwise failed keyring access returns a typed `StorageError` / `KeyringFailure`. Transport refuses connection assembly on failure. Callers may offer recovery or an explicit prompt; they must not treat failure as absence or fall back to a plain credential file.

4. **Unified paths under `bookie-storage::paths`.** Config, data, runtime and temporary paths for every composition root resolve through storage helpers. On macOS, runtime scratch that today assumes `XDG_RUNTIME_DIR` (for example dump `PGPASSFILE` material) uses an owner-only directory under `TMPDIR` (or the platform equivalent) when XDG runtime is unset. GPUI appearance settings under `bookie-gpui/` migrate into the same helper family; the application id stays `com.bookie.linux` until a later ADR changes identity.

5. **Headless and GUI issuance unchanged in posture.** GUI-issued MCP token plaintext is returned once and Secret Service / Keychain storage is attempted; issuance still succeeds if that save fails. Headless `bookie-agentd` emits plaintext once to stdout or an explicitly selected owner-only file. The token registry persists only a hash. Never put secrets in connection JSON, argv, traces, errors or audit fields.

6. **Supported-platform gate.** A macOS Keychain backend is required before macOS is listed as a supported credential platform under [ADR 0058](0058-gpui-primary-gtk-historical.md) / [ADR 0059](0059-gpui-030-cutover.md). In-memory `isolated-test-state` remains a test double only; it is not a production store.

## Rationale

One trait keeps Linux behaviour users already depend on while giving macOS a first-class store with the same absent/failed distinctions. Path helpers stop each binary from inventing a second runtime layout. Fail-closed assembly preserves the security invariant that made ADR 0004 acceptable.

## Alternatives considered

- **Keep Linux-only Secret Service and document macOS as unsupported for secrets:** rejected; GPUI’s supported-platform matrix includes macOS.
- **Application-managed encrypted files as the cross-platform store:** rejected; they require a master-key lifecycle the OS keyring already provides.
- **Prompt on every connection as the normal path:** rejected as the default experience; a prompt remains recovery only.
- **Separate credential crates per OS owned by each frontend:** rejected; secrets must stay behind `bookie-storage` for every consumer, including `bookie-agentd`.

## Consequences

- Implementing pull requests add the trait, Linux adapter (thin over today’s `oo7` code), macOS adapter, path helpers and regression tests for absent vs failed on each backend.
- `specs/secret-storage/spec.md` describes the trait and both backends once code lands; until then it may name this ADR as the target.
- Sandboxed or notarized packages must verify keyring entitlements on each supported OS.
- [ADR 0004](archive/0004-libsecret-secret-storage.md) remains the historical Linux-only decision and is superseded by this record.
