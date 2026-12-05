# 0066: Preserve legacy TLS fingerprint settings and refuse them

- **Status**: Proposed
- **Date**: 2026-12-05

## Context

`TlsConfig` has a serialized `pinned_fingerprint` field, but no driver verifies a certificate fingerprint. Treating a configured pin as accepted would imply a security check that does not happen. Removing the field would discard older saved connection and bundle data when it is loaded and saved again. Merged [#4632](https://github.com/cozyGarage/BookiE/pull/4632) rejects configured pins through direct driver connections and through the shared transport before it opens an SSH tunnel. The open [#1365](https://github.com/cozyGarage/BookiE/issues/1365) asks for a durable decision.

## Decision

Propose retaining the compatibility field and refusing it until pin verification has its own accepted design.

- Keep `pinned_fingerprint` in serialized connection data for compatibility.
- Refuse every configured pin at each driver entry point and at the shared transport boundary before network or tunnel side effects. Do not ignore the value or describe a connection as pinned.
- Keep the existing TLS mode behavior. Certificate-chain and hostname checks remain controlled by `VerifyCA` and `VerifyFull`.
- Fingerprint verification is unsupported. Adding it requires a separate accepted decision for the supported drivers, fingerprint format, certificate rotation, and its interaction with normal TLS verification.

## Consequences

- A saved connection or imported bundle with a configured fingerprint remains intact but cannot connect until the user removes that setting.
- A future implementation can read the legacy field without losing its value, but must add direct-driver and transport regressions before accepting it.

## Alternatives considered

- **Remove the field now.** Rejected because loading and resaving a legacy connection could silently discard a security setting.
- **Ignore the field.** Rejected because a user could believe the pin was checked when it was not.
- **Implement pin verification now.** Rejected because the supported fingerprint format, rotation behavior, and verification order have not been designed or tested.
