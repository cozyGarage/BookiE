# Storage

BookiE uses XDG files for local state, SQLite for query history, a JSONL audit journal, and the desktop keyring for credentials. Paths and schemas use `bookie` / `com.bookie.linux`; state from the former `tablepro` names is copied forward on first start. The code is split between `bookie-storage` and focused application services. Credential contracts live in the [secret-storage](../specs/secret-storage/spec.md) capability spec: today that is Linux Secret Service through `oo7`; a macOS Keychain backend is not in tree yet. The GPUI app additionally stores fonts, theme and window geometry under `$XDG_CONFIG_HOME/bookie-gpui/` (ignores `BOOKIE_PROFILE`); those files are not a credential store.

## Legacy `tablepro` state

On start, `bookie` and `bookie-agentd` copy `tablepro` and `tablepro-devel` under `$XDG_CONFIG_HOME`, `$XDG_DATA_HOME` and `$XDG_STATE_HOME` to `bookie` and `bookie-devel`. The copy is staged then renamed, skips symlinks and does nothing when the new directory exists. The legacy directory is never modified, so a package rollback finds its data intact. A credential missing under the `com.bookie.linux.Password` keyring schema (or `com.bookie.linux.Devel.Password` in a development build) is copied from the matching `com.tablepro.linux.Password` / `com.tablepro.linux.Devel.Password` schema on first read. Connection bundles exported by earlier builds still import. GSettings values stored only under the old schema path are not copied; `preferences.json` carries the rest. Flatpak data under `~/.var/app/com.tablepro.linux` must be moved by hand. Decision: [ADR 0027](decisions/0027-complete-bookie-rename.md).

## Locations

```mermaid
graph TD
    subgraph XDG_CONFIG ["$XDG_CONFIG_HOME/bookie/ (or bookie-devel)"]
        Conn["connections.json<br/>(No Credentials)"]
        Prefs["preferences.json<br/>+ GSettings"]
        History["history.db<br/>(SQLite + FTS5)"]
        Favs["favorites.json"]
        Policy["policy.toml"]
        Tokens["mcp-tokens.json<br/>(Hashes only)"]
        KnownHosts["known_hosts<br/>(SSH keys)"]
    end

    subgraph XDG_DATA ["$XDG_DATA_HOME/bookie/"]
        Audit["audit.jsonl<br/>(Hash-chained journal)"]
    end

    subgraph SECRETS ["Secret Service (Desktop Keyring)"]
        DBPass["DB Passwords"]
        SSHPass["SSH Secrets"]
        MCPToken["MCP Token Plaintext"]
    end

    Conn -.->|Resolved at runtime via UUID| DBPass
    Conn -.->|Resolved at runtime| SSHPass
```

| Data | Format | Default path |
|---|---|---|
| Saved connections | Versioned JSON | `$XDG_CONFIG_HOME/bookie/connections.json` |
| Preferences | GSettings with JSON rollback mirror | `com.bookie.linux` and `$XDG_CONFIG_HOME/bookie/preferences.json` |
| Window state | GSettings geometry with JSON rollback mirror | `com.bookie.linux` and `$XDG_CONFIG_HOME/bookie/window.json` |
| Open sessions (multi-window restore keys) | JSON | `$XDG_CONFIG_HOME/bookie/open-sessions.json` |
| Workspace tabs | JSON | `$XDG_CONFIG_HOME/bookie/workspace_state.json` |
| Column widths | JSON | `$XDG_CONFIG_HOME/bookie/column_widths.json` |
| Table filters | JSON | `$XDG_CONFIG_HOME/bookie/filter_settings.json` |
| Hidden columns, column order | JSON | `$XDG_CONFIG_HOME/bookie/hidden_columns.json`, `$XDG_CONFIG_HOME/bookie/column_order.json` |
| Named filter presets | JSON | `$XDG_CONFIG_HOME/bookie/named_filter_presets.json` |
| CSV import column mappings | JSON | `$XDG_CONFIG_HOME/bookie/csv_import_mappings.json` |
| Connection organization (nested groups, tags, favorite flag) | JSON, beside `connections.json` | `$XDG_CONFIG_HOME/bookie/connection-organization.json` |
| Query favorites | Versioned JSON | `$XDG_CONFIG_HOME/bookie/favorites.json` |
| Query history | SQLite with FTS5 | `$XDG_CONFIG_HOME/bookie/history.db` |
| Policy | TOML | `$XDG_CONFIG_HOME/bookie/policy.toml` |
| Audit journal | Hash-chained JSONL | `$XDG_DATA_HOME/bookie/audit.jsonl` |
| MCP token registry (token hashes, scope, connection allowlist and optional tool allowlist; no secrets) | JSON | `$XDG_CONFIG_HOME/bookie/mcp-tokens.json` |
| Built-in SSH known hosts | OpenSSH `known_hosts` format | `$XDG_CONFIG_HOME/bookie/known_hosts` |
| Database passwords, SSH passwords, SSH key passphrases | Secret Service through `oo7` (Linux); see [secret-storage](../specs/secret-storage/spec.md) | Desktop keyring |
| GUI-issued MCP token plaintext | Returned once; storage is attempted through Secret Service | Desktop keyring, when the save succeeds |
| `bookie-agentd` MCP token plaintext | Printed once to stdout, or written to the explicitly selected token file with owner-only permissions | Issuance output; the token registry stores only its hash |

If `XDG_CONFIG_HOME` is unset, config storage falls back to `~/.config/bookie/`. If `XDG_DATA_HOME` is unset, the audit journal falls back to `~/.local/share/bookie/`. A development build uses `bookie-devel` in place of `bookie` for every path above that goes through the storage crate, the policy file included. The MCP token registry and the built-in SSH `known_hosts` file are the exceptions: their code builds the path itself and always uses `bookie`, so a development build shares them with an installed release.

The current history database is under XDG config because that is what `query_history::db_path()` implements. Do not document or migrate it to XDG data without a code change and a tested migration.

## Saved connections

`bookie-storage` exposes `load_connections`, `save_connections`, `delete_connection`, and `touch_last_opened`. The file has a top-level version and a connection array. Loading rejects unsupported versions.

Connection records contain host, port, database, username, TLS mode, read-only state, authentication mode, environment, optional SSH configuration, and optional last-opened time. Passwords and SSH secrets are not part of the JSON record.

`save_connections` writes a temporary file beside `connections.json` and renames it over the destination. The application JSON services use the same write-then-rename shape with per-process temporary names. These writes do not claim crash durability beyond what the current code provides.

## Preferences and UI state

Shared application services own workspace records and column-width storage. The GTK app owns its preferences, window geometry, and remembered table filters. These stores read from the XDG config directory and have different error handling for unreadable state. Preferences and window geometry use GSettings when its schema is installed; the development build has a separate `com.bookie.linux.Devel` schema. The last connection id remains in `window.json`. On first use, legacy `preferences.json` and `window.json` are copied to private `*.before-gsettings.json` files before migration. Every later save also writes the JSON files, so an older package can read current values after rollback. Preferences validate migration writes by reading them back, refuse future migration versions, and block edits when a legacy source is malformed. A failed JSON mirror write rolls back the preferences update. Cargo compiles the same schema used by packages for source-tree runs. If the schema is unavailable, the JSON files remain the source of both settings. To restore the original pre-migration values, copy `preferences.before-gsettings.json` over `preferences.json` after closing BookiE, then restart the newer package; it imports the restored JSON values. For window state, use the matching `window.before-gsettings.json` backup and reset `window-migrated`.

Window state stores size, maximize flag, and the last connection id. Closing a window keeps that id so the next launch can reopen the same connection. An explicit disconnect or deleting that saved connection clears it. Geometry writes do not drop the last connection id.

`open-sessions.json` follows the ADR 0040 record: saved connection keys grouped by window, parsed by `bookie-app-services::window_sessions`. Each window rewrites its group when a session opens or closes. At startup the first window reopens, one after another, the saved connections of the group that holds `last_connection_id` from `window.json`, and opens that connection last so that it is in front. Every other group in the record opens in a new window, each reopening its own connections in order. A connection that is no longer saved is skipped, and a window left with nothing to open is not created. A connection appears in one window only: the first group that lists it wins. A window that is closed while others stay open drops its group from the record. Without a usable record (missing, unreadable or a version this build does not know), only `last_connection_id` is restored, which keeps older single-key state readable. When the record does not hold `last_connection_id`, that connection opens alone in the first window and the recorded groups still open in their own windows. Per-connection workspace tab records remain keyed by saved connection id below; ADR 0040 does not rewrite that format.

Workspace state is keyed by connection UUID and limited before it is written. Unknown tab variants deserialize as `Unknown` and are dropped during restore. This lets an older build ignore a newer tab kind without rejecting the whole workspace file. Editor bodies are separate private draft files. Individual file replacements are atomic, but a workspace save is not atomic across all draft files and metadata: a later failure can leave an earlier draft updated ([#1821](https://github.com/cozyGarage/BookiE/issues/1821)). Prefetch currently loads all saved connections, so one unreadable draft can prevent restoring an unrelated requested workspace ([#1822](https://github.com/cozyGarage/BookiE/issues/1822)).

## Query history

`HistoryStore::open()` rejects a database whose `user_version` is newer than the migrations this build supports, before applying migrations; the refusal leaves that database version unchanged. For supported older schemas, migrations use SQLite transactions. Before changing an existing database, the store makes a private SQLite snapshot at `history.before-migrations.db` while holding its storage lock. To roll back the history format, close BookiE, move the upgraded `history.db` and its `-wal`/`-shm` companions aside, then copy `history.before-migrations.db` to `history.db` with mode `0600`. History entries added after the snapshot will not be in the restored file.


`bookie_storage::query_history::HistoryStore` owns a single SQLite pool. `HistoryStore::open()` creates `history.db` when needed, enables WAL mode, applies the schema migrations, and creates an FTS5 virtual table with triggers that follow inserts, deletes, and query text updates.

History records include query text, driver and connection identity, execution time, duration, affected rows, success, cancellation, pin state, and an optional error. Search supports text, connection, outcome, time, and limit filters. Unpinned entries can be pruned by age.

A query larger than 1 MiB is rejected by the history recorder.

History export from the GUI writes through a temporary sibling file and a rename, the same way current-page CSV and JSON export do.

## Policy

The GUI loads `$XDG_CONFIG_HOME/bookie/policy.toml` at startup. A genuinely absent file uses the built-in defaults. A dangling symlink, inaccessible path, unreadable file or invalid policy leaves policy unavailable. The application refuses connection bootstrap and active guarded handles; CSV imports and MCP remain disabled. The connection error gives repair and restart instructions. A valid symlink loads its target normally.

A failed reload preserves the last successfully loaded policy. Repair the file and reopen Preferences to reload it, or restart BookiE. A successful reload restores guarded connection access. MCP disabled at startup requires an application restart to start its server. An explicit empty `mask_patterns` list is treated as the default sensitive-field patterns. `bookie-agentd` requires a readable `--policy` path and does not start without one.

## Audit journal

`AuditJournal::open_default()` opens `$XDG_DATA_HOME/bookie/audit.jsonl`. Initialization creates the parent directory, sets the journal mode to `0600`, verifies the hash chain, recovers safe trailing fragments, and reports unresolved operation IDs.

Each record contains a sequence number, previous hash, current hash, and audit event. Write intents, transaction commit records, administrative actions and reconciliations use the durable append path. Read intents do not require a disk sync and can be lost on a crash. File locks serialize initialization and appends across processes.

The GUI and `bookie-agentd` may hold the journal at the same time. Each live owner holds a shared process lock; startup recovery requires the exclusive lock, so a second process does not record another process's in-flight mutation as `Unknown`. It validates the chain without recovery. New write intents are still refused while an earlier write remains pending. After all owners exit, the next opener recovers any intents left pending by a crash. A query cursor that has delivered its first page is not yet covered: a crash mid-stream leaves its operation pending ([#1719](https://github.com/cozyGarage/BookiE/issues/1719)).

The full chain is verified when the journal opens, by `verify_chain()`, and by `recent(limit)`, which streams the file once and retains only the requested tail. An append verifies only the records written since the same process last verified or appended, starting from the hash it last verified. That still checks records written by another process and repairs a trailing fragment left by a crashed writer. When the file was replaced or became shorter, the append verifies the full chain again. A change to records that this process had already verified is therefore found at the next open or on-demand verification, not at the next append. This keeps normal append work independent of journal age. There is no retention or compaction policy; do not prune audit history as a performance shortcut.

Journal integrity or availability failures fail closed. If the required journal cannot be opened or verified, the GUI disables governed writes and MCP startup, and `bookie-agentd` refuses to start. Unresolved write outcomes are scoped: a connection-scoped outcome blocks governed writes only for that saved connection; a global outcome blocks all governed writes. An unresolved outcome does not by itself prevent the GUI MCP server from starting when its other prerequisites are met, but its guarded writes follow the same scope. `bookie-agentd` refuses startup for a global unresolved write; a connection-scoped unresolved write does not prevent startup.

## Secrets

The secrets module uses `oo7::Keyring`, which talks to the Linux Secret Service API. Items use the schema `com.bookie.linux.Password` and attributes for `connection-id` and `kind`.

The implemented kinds are:

- Database password (`db_password`)
- SSH password (`ssh_password`)
- SSH private-key passphrase (`ssh_passphrase`)
- Per-hop SSH password and passphrase (`ssh_hop_password`, `ssh_hop_passphrase`), addressed with `hop-id` and `credential-revision`
- MCP token secret (`mcp_token`)

Loaded values are returned as `secrecy::SecretString`. An absent item returns `Ok(None)`. Secret Service failures return a typed `StorageError`, distinguishing unavailable, locked and cancelled access; saved transport assembly propagates that failure instead of treating it as a missing password. It does not copy the value into a JSON file. Contracts for absent vs failed, hop revisions and the devel schema live in the [secret-storage](../specs/secret-storage/spec.md) capability spec.

## Change rules

When changing storage behavior:

1. Keep secrets out of JSON and logs.
2. Preserve existing file locations unless the change includes a tested migration.
3. Keep saved connection versions explicit and reject versions the code cannot read.
4. Test missing files, malformed or unsupported data, round trips, and migration behavior.
5. Keep audit failures fail-closed for governed writes. A policy file that cannot be read must not become an empty or silently defaulted policy for MCP.
6. Update this document from the implementation, not from planned APIs.

## Query favorites

`$XDG_CONFIG_HOME/bookie/favorites.json` holds saved queries as `{version, favorites[], folders[]}`, written through a temporary file and a rename. Each query keeps an id, name, statement, optional driver and connection ids, a creation time, and a last-used time. Folder assignment and keywords are optional query fields, so older flat files load as unfiled queries. Saving a name that already exists replaces its statement and keeps its id, folder and keywords. Deleting a folder keeps its queries and keywords and removes only their folder assignment. Folder and query mutations reread the file while holding its lock. Unknown fields are carried forward when records are rewritten. The file is capped at 500 queries and 200 folders; names, statements and keywords are bounded, and invalid folder references are rejected without replacing the file.

## Connection bundles

A connection bundle is a single JSON document a user exports and another machine imports. It is not a storage location: nothing reads or writes it automatically.

```json
{"format": "bookie.connection-bundle", "version": 3, "producer": "...", "exported_at": "...", "payload": {...}}
```

Version 3 is written by current exports. Imports continue to accept versions 1 and 2; version 1 bundles carry only legacy connection-level SSH secrets when encrypted.

`payload.kind` is `plaintext` or `encrypted`, matched by hand rather than through an internally tagged enum, because `#[serde(deny_unknown_fields)]` does not reach through `#[serde(tag = ...)]`.

### What a bundle carries

Exported: `id`, `name`, `driver_id`, `host`, `port`, `socket_dir`, `socket_path`, `database`, `username`, `tls_mode`, `tls_root_cert`, `tls_client_cert`, `tls_client_key`, `read_only`, `auth_mode`, `environment`, `ssh`, plus the group, tags and colour from the organisation sidecar. Certificate and key fields contain file paths, not file contents.

Withheld: `use_tls` (the legacy boolean `tls_mode` replaced, so no bundle can claim `use_tls: true, tls_mode: disabled`), `last_opened_at` (local telemetry), unknown keys carried from a newer version, the contents of TLS certificate and key files and any SSH private key (paths only), and policy `connection_overrides`.

`BUNDLE_INCLUDED_FIELDS` and `BUNDLE_EXCLUDED_FIELDS` must together equal `KNOWN_CONNECTION_FIELDS`. A unit test asserts this, so a new field on `SavedConnection` fails the build until someone classifies it. `connect_timeout_secs` and `query_timeout_secs` are classified as withheld: a bundle does not carry them, and importing a bundle over an existing connection keeps that connection's local timeouts.

### Credentials

A plaintext bundle carries no credentials at all. Only the encryption path populates `secrets`, and the parser rejects a plaintext payload that arrives with a non-empty `secrets` list.

An encrypted version 3 bundle carries the database password, local MySQL socket paths, legacy connection-level SSH credentials where needed, and each versioned SSH hop's password or key passphrase bound to its hop ID and credential revision. Versions 1 and 2 remain importable; version 1 carries only the database password and legacy SSH password or passphrase. No version carries an MCP token: a token is an authorization grant tied to allowlists on the exporting machine, a different trust class from a database credential.

### Encryption

Argon2id derives the key (`memory_kib = 131072`, `iterations = 3`, `parallelism = 1`, 16-byte salt, 32-byte output), because a bundle is offline-attackable and the KDF has to be memory-hard. On import the header parameters are range-checked before any derivation runs: memory 19456..=1048576 KiB, iterations 1..=16, parallelism 1..=4, salt exactly 16 bytes. An unchecked header is a memory bomb.

AES-256-GCM seals the body with a 12-byte random nonce. The header is bound to the ciphertext through the AAD, so an attacker cannot hand back a bundle whose `memory_kib` has been downgraded. The AAD has a fixed byte layout built by a dedicated function rather than re-serialized JSON, because this workspace's `serde_json` runs with `preserve_order` and a rewritten document is not byte-stable.

A wrong passphrase and a tampered file produce one indistinguishable error.

### Importing

`plan_import` is pure and decides one disposition per entry:

| Situation | Disposition |
|---|---|
| The id is not in use locally | `New` — keep the id, so a restored backup lines up with a restored keyring, organisation file, favourites and history |
| The id is in use at the same endpoint | `UpdateInPlace` |
| The id is in use at a different endpoint | `Remapped` — a fresh `Uuid`; the audit journal, history rows and policy overrides already bind that id to another server |
| Two bundle entries share an id | The whole bundle is rejected |
| A local connection the bundle omits | Untouched; import is additive and has no delete path |

An endpoint is `(driver_id, lowercased host, port, socket_dir, database, username, SSH hop chain)`. Name, TLS mode, read-only, environment and auth mode are settings, not identity.

On an in-place update safety never downgrades: `read_only` is the OR of both, `environment` the higher of Local < Dev < Staging < Prod, `tls_mode` the stricter of Disabled < Prefer < Require < VerifyCa < VerifyFull, and `last_opened_at` keeps the local value. A bundle can tighten a local connection and never loosen it.

`apply_import` takes the connection-file lock once and rewrites the file in a single pass, so a plan lands whole rather than as N upserts racing another process.

Exporting and importing a bundle each write an administrative audit event (`connection_bundle_export`, `connection_bundle_import`) to the journal. Use an installed package to verify these events in the audit log.
