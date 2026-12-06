# Secret storage

**Spec tier:** buildable **Serves:** `Local DBA`, `MCP operator` **Specification:** draft **Success metric:** Keyring failure is never treated as a missing password; BookiE does not serialize connection credentials into JSON or copy password/passphrase-named fields forward when rewriting a connection file.

## Purpose

Distinguish "no item stored" from "keyring unavailable, locked or cancelled", and keep credentials out of application JSON. Shared XDG layout, history and bundle crypto stay in the [storage guide](../../docs/storage.md). GUI and headless consumers share this crate. Frontend direction is [ADR 0058](../../docs/decisions/0058-gpui-primary-gtk-historical.md).

## Scope

- Linux Secret Service and macOS Keychain access (`store_*` / `load_*` / `delete_*` in `crates/storage/src/secrets.rs`).
- Item schema and attributes (`secret_schema` in `crates/storage/src/paths.rs`).
- Typed `KeyringFailure` (`crates/storage/src/error.rs`).
- Transport refusing assembly on keyring failure (`secret_error` in `crates/transport/src/lib.rs`).
- The typed `SavedConnection` serializer omits credentials, and connection-file rewrites filter password/passphrase-named unknown fields.
- GUI and `bookie-agentd` MCP token plaintext handling.

## Out of scope

- What SQL may run after connect ([governed-sql](../governed-sql/spec.md)).
- SSH host-key trust ([ssh-transport](../ssh-transport/spec.md)).
- XDG paths, query history, audit journal, preferences and bundle crypto ([storage guide](../../docs/storage.md)).
- GPUI appearance/font files under `$XDG_CONFIG_HOME/bookie-gpui/` via `gpui_config_path` (not a credential store).
- Runtime scratch helpers (`runtime_dir`, `mcp_socket_path`) from [ADR 0062](../../docs/decisions/0062-cross-platform-credential-store.md). [ADR 0004](../../docs/decisions/archive/0004-libsecret-secret-storage.md) is historical.

## Platform reality

Linux uses Secret Service through `oo7`. macOS uses the system Keychain through Security.framework. Both are selected behind the storage `CredentialStore` interface and use profile schema strings `com.bookie.linux.Password` / `com.bookie.linux.Devel.Password`. The macOS backend requires native installed Keychain and audit-key recovery acceptance before platform support under [ADR 0058](../../docs/decisions/0058-gpui-primary-gtk-historical.md) and [ADR 0059](../../docs/decisions/0059-gpui-030-cutover.md).

## Core concepts

```mermaid
flowchart TD
    Request[Request Credential for Connection] --> QueryKeyring[Query platform keyring]
    QueryKeyring --> EvalOutcome{Keyring Result}
    EvalOutcome -->|Item Found| ReturnSecret[Return secrecy::SecretString]
    EvalOutcome -->|No Item Found| ReturnNone[Return Ok None: No Stored Password]
    EvalOutcome -->|Keyring Locked| ReturnLocked[Error: KeyringLocked]
    EvalOutcome -->|Unlock Cancelled| ReturnCancelled[Error: UnlockCancelled]
    EvalOutcome -->|Service Unavailable| ReturnUnavail[Error: KeyringUnavailable]

    ReturnLocked --> FailClosed[Transport Refuses Connection Assembly]
    ReturnCancelled --> FailClosed
    ReturnUnavail --> FailClosed
```

- **Absent vs failed.** `Ok(None)` means no matching item. `Err(StorageError::Keyring(_))` means the service could not be used.
- **Profile identity.** Development builds use `com.bookie.linux.Devel.Password`; release builds use `com.bookie.linux.Password`.

## Data contracts

`KeyringFailure` (`crates/storage/src/error.rs`):

```text
Unavailable
Locked
UnlockCancelled
Other(String)
```

Connection-scoped kind attributes (`crates/storage/src/secrets.rs`):

| Kind attribute | API |
|---|---|
| `db_password` | `store_password` / `load_password` / `delete_password` |
| `ssh_password` | `store_ssh_password` / `load_ssh_password` / `delete_ssh_password` |
| `ssh_passphrase` | `store_ssh_passphrase` / `load_ssh_passphrase` / `delete_ssh_passphrase` |
| `mcp_token` | `store_mcp_token` / `load_mcp_token` / `delete_mcp_token` |
| `audit_sql_hash_key` | Internal audit hashing key helpers |

Per-hop SSH secrets add `hop-id` and `credential-revision`:

| Kind attribute | API |
|---|---|
| `ssh_hop_password` | `store_ssh_hop_password` / `load_ssh_hop_password` / `delete_ssh_hop_password` |
| `ssh_hop_passphrase` | `store_ssh_hop_passphrase` / `load_ssh_hop_passphrase` / `delete_ssh_hop_passphrase` |

Loaded values are `secrecy::SecretString`.

## Interface contracts

### Store / load / delete

Linux implementation: `crates/storage/src/secret_service.rs`. macOS implementation: `crates/storage/src/macos_keychain.rs`.

1. **Store** opens with `Keyring::new()`. A non-classified open failure becomes `KeyringFailure::Unavailable` (`open_error` also collapses `Other` to `Unavailable`).
2. **Load / delete** open with `open_without_creating_a_keyring` (D-Bus default collection, or `Keyring::new` when `/.flatpak-info` is present). When no collection is present, load returns `Ok(None)` rather than inventing a keyring.
3. Address items with `xdg:schema`, `connection-id` and `kind` (plus hop fields when scoped).
4. Return `Ok(None)` when search finds no item.
5. On Linux map D-Bus `Dismissed` → `UnlockCancelled`, `IsLocked` → `Locked`, missing-service markers → `Unavailable`. On macOS only the item-not-found status becomes `None`; other failures remain typed errors.

### Transport assembly

`secret_error` maps `StorageError::Keyring(failure)` to `TransportError::Keyring(failure)` and does not continue as if the password were absent.

An absent item (`Ok(None)`) is not a keyring failure. `connect_options_for` then uses an empty `SecretString` for the database password; this path does not prompt for one.

| Endpoint | Status | errorCode | Message / condition |
|----------|--------|-----------|---------------------|
| `load_*` | n/a | none | No matching item, or load open finds no collection → `Ok(None)`. |
| `store_*` | n/a | `Keyring(Unavailable)` | No OS keyring (Secret Service on Linux, Keychain on macOS), or unclassified open failure on `Keyring::new`. |
| `load_*` / `store_*` | n/a | `Keyring(Unavailable)` | Missing-service markers during item ops (load may also surface `Ok(None)` when the collection probe finds nothing). |
| `load_*` / `store_*` | n/a | `Keyring(Locked)` | Collection locked. |
| `load_*` / `store_*` | n/a | `Keyring(UnlockCancelled)` | Unlock prompt dismissed. |
| saved connect | n/a | `TransportError::Keyring` | Keyring failure while assembling a saved connection. |

## Algorithms & rules

1. Choose schema from `secret_schema()` so devel and release keyrings do not collide.
2. Address items by attributes, never by embedding the secret in `connections.json`.
3. On load: missing item → `None`; service error → typed `KeyringFailure`.
4. On transport: propagate keyring failure. Callers may offer an explicit prompt as recovery, not a file fallback.
5. On Linux first read, a missing BookiE schema item may be copied forward from the matching legacy `com.tablepro.linux.*` schema ([ADR 0027](../../docs/decisions/0027-complete-bookie-rename.md)); that copy is read-path migration only.

## Requirements

- The desktop application MUST store database passwords, SSH passwords, SSH key passphrases and per-hop SSH secrets through the platform keyring, not in connection JSON. GUI-issued MCP token plaintext is returned once and keyring storage is attempted; issuance succeeds if this best-effort save fails. `TokenStore` persists only the token hash.
- `bookie-agentd` MUST persist only the MCP token hash in its token registry and MUST emit newly issued plaintext once to stdout or an explicitly selected owner-only token file.
- An absent item MUST return `Ok(None)`.
- Unavailable, locked or cancelled keyring access MUST return `StorageError::Keyring` with the matching `KeyringFailure`.
- Saved connection assembly MUST propagate keyring failure and MUST NOT treat it as a missing password.
- Development and release builds MUST use distinct secret schemas when `BOOKIE_PROFILE=development` is compiled in.

## Invariants

- BookiE's typed connection serializer MUST NOT emit password or passphrase fields.
- When rewriting `connections.json`, unknown credential values MUST be removed recursively. Match credential suffixes case-insensitively (`password`, `passphrase`, `passwd`, `pwd`, and the explicit `password_hash`, `password_digest`, `password_verifier`, `password_token`, `password_ciphertext` and `password_encrypted` forms). Preserve unrelated metadata such as password policy, required-change flags, password-presence booleans and password-file paths.
- A keyring failure MUST NOT be collapsed into `Ok(None)`.
- Secret values MUST remain in `secrecy` wrappers until the driver or SSH boundary.

## Config & flags

| Flag | Effect |
|------|--------|
| `BOOKIE_PROFILE=development` (compile-time) | `com.bookie.linux.Devel.Password` and `bookie-devel` XDG dir name. |
| OS keyring (Secret Service / Keychain) | Required for persistent credentials on Linux sessions and macOS hosts. |
| Isolated test state | Test helpers may substitute an in-memory directory; they do not implement a second credential file format. |

## Edge cases

- Opening the keyring with an unclassified error is reported as `Unavailable` (`open` in `secrets.rs`).
- Per-hop secrets bind `connection-id`, `hop-id`, `credential-revision` and kind so a revision bump uses a different attribute set.
- Forward-compatible unknown fields are preserved except non-scalar values whose keys end in the credential suffixes above (case-insensitive). Boolean, number and null metadata values remain intact. A pre-existing credential value is removed on the next successful rewrite; simply loading a file does not rewrite it.
- Encrypted connection bundles may carry secrets; plaintext bundles must not. MCP tokens are not exported in bundles ([storage guide](../../docs/storage.md)).
- The audit SQL hash key prefers the keyring (`kind` `audit_sql_hash_key`); on `Unavailable` it falls back to an owner-only file under the XDG data dir. That file is not a credential store for connection passwords.
- GPUI PostgreSQL backup/restore and the default MCP unix socket resolve through `bookie-storage::paths` (`runtime_dir`, `mcp_socket_path`), with an owner-only `TMPDIR` fallback when `XDG_RUNTIME_DIR` is unset.
- Tests may enable `isolated-test-state` for in-memory secrets; the production GPUI binary does not.

## Trust boundaries

- The desktop keyring is trusted local state. BookiE does not implement a second encrypted credential file.
- Connection JSON, preferences, GPUI `bookie-gpui` settings and audit records must never be a credential store.
- Bundle import that remaps a connection id must not assume the old keyring items apply to the new id.

## Cross-capability interactions

### ssh-transport

Transport loads hop and legacy SSH secrets here, then opens the tunnel. Host-key trust is separate.

### governed-sql

GUI-issued MCP token plaintext is returned once and best-effort stored here; issuance still succeeds if keyring storage fails. `bookie-agentd` instead emits plaintext once to stdout or an explicitly selected owner-only file. In both paths `bookie-mcp` authenticates against the stored hash. Policy and audit never log the plaintext.

## Acceptance criteria

- **No JSON credentials.** GIVEN a saved connection file containing legacy or unknown password/passphrase keys WHEN a connection record is rewritten THEN those keys are removed recursively AND unrelated unknown fields remain preserved.
- **Absent vs failed.** GIVEN no matching keyring item WHEN `load_secret_with_attrs` finds none THEN the result is `Ok(None)`.
- **Unavailable / locked / cancelled.** GIVEN those D-Bus errors WHEN `keyring_failure` runs THEN the variants are `Unavailable`, `Locked` and `UnlockCancelled`.
- **Transport fail-closed.** GIVEN `StorageError::Keyring(_)` WHEN `secret_error` runs THEN the result is `TransportError::Keyring`.
- **Hop revision.** GIVEN hop attributes for revision N WHEN compared with revision N+1 THEN the attribute maps differ.
- **Devel schema.** GIVEN `BOOKIE_PROFILE=development` WHEN `secret_schema()` is read THEN it is `com.bookie.linux.Devel.Password`.
