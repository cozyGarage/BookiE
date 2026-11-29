# Architecture

**BookiE** is an independent native database client. GPUI (`apps/gpui`) is the primary frontend for new work and the 0.3.0 path. [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) is the last GTK release. The GTK app (`apps/linux/app`) is historical maintenance only until the GPUI supported-release cutover in [ADR 0058](docs/decisions/0058-gpui-primary-gtk-historical.md). Frontends (the GPUI and GTK desktop apps and the headless MCP daemon) share one governed path: resolve credentials → open a tunnel if needed → wrap the driver in `PolicyGuard` → classify and evaluate → approve when required → write required audit intent → execute → mask eligible returned results → write terminal audit → return bounded results. There is no browser UI, no runtime driver plugin ABI, and no remote entitlement gate.

The product repository is [`cozyGarage/BookiE`](https://github.com/cozyGarage/BookiE). BookiE is a fully autonomous project with its own architecture, development lifecycle, and product roadmap.

### Product and system identifiers

BookiE is completely decoupled from any external projects and operates independently. After [ADR 0027](docs/decisions/0027-complete-bookie-rename.md), current system and storage identifiers are `bookie` / `com.bookie.linux`:
- **Crate & binary names**: Workspace crates use `bookie-*`. Cargo binaries are `bookie-app`, `bookie-agentd`, `bookie-askpass`, `bookie-audit` and, in the separate `apps/gpui` workspace, `bookie-gpui`.
- **Packaging names**: Meson and distro packages install `bookie`, `bookie-agentd` and `bookie-askpass`. The GPUI preview tarball contains `bookie-gpui`.
- **Application ID & D-Bus**: `com.bookie.linux`. Both frontends use this app id.
- **XDG storage paths**: `$XDG_CONFIG_HOME/bookie/` and `$XDG_DATA_HOME/bookie/`. GPUI also keeps settings under `$XDG_CONFIG_HOME/bookie-gpui/` ([persistence](#persistence)).
- **Secret Service schema**: `com.bookie.linux.Password`

Legacy `tablepro` paths and keyring entries are copied forward on first start and left in place for rollback; do not reintroduce them as current identifiers.

![BookiE architecture overview: the desktop app and the headless MCP host reach every database through one PolicyGuard, then routing and static drivers](docs/images/architecture-overview.svg)

DuckDB is a built-in driver. The diagrams below give the detail.

## Repository layout

| Path | Holds |
| --- | --- |
| `crates/` | GTK-free workspace crates: `core`, `policy`, `storage`, `ssh`, `transport`, `results`, `app-services`, `dump`, `mcp`, `agentd`, `audit`, `registry`, `checks`, `pg-sessions`, `kafka-browser`, `avro-container` and `drivers/*`. None depends on GTK. |
| `apps/linux/` | The historical GTK application (`app/`) that last shipped as [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12), and what only it needs: `data/`, `po/`, `flatpak/`, `packaging/`. |
| `apps/gpui/` | The primary GPUI frontend and 0.3.0 path ([ADR 0058](docs/decisions/0058-gpui-primary-gtk-historical.md)). A separate Cargo workspace with its own `Cargo.lock`, built through `scripts/gpui-cargo.sh`. Tagged releases add an unsupported Linux x86_64 preview tarball. |
| `tests/` | Cross-crate test crates (`release/`, `driver-tls/`), fixtures and shared test data (`data/`). Unit tests stay beside their code; per-crate integration tests stay in `crates/<name>/tests`. |
| `scripts/`, `ci/`, `vendor/`, `docs/` | Tooling, CI helpers, vendored patches and documentation. |
| root | `Cargo.toml` workspace, toolchain and lint config, `meson.build`, this file, `AGENTS.md`, `README.md`. |
| `baselines/` | Ratchet ceilings for comment lines, function size, file size, panic sites, and the coverage floor. |

Keep GTK-only presentation and state in `apps/linux/app/src/services`. It owns the GTK import queue, remembered CSV mappings, grid highlights, image previews, editor bookmarks and recent-tab navigation. Both frontends use the shared crates for typed values, governed database operations and common persistence. GTK installs its gettext translator during startup. Shared messages and GPUI use the source strings when no translator is installed.

This page is the one-page map. Accepted [ADRs](docs/decisions/README.md) constrain behaviour; [AGENTS.md](./AGENTS.md) owns contributor rules; [Project #3](https://github.com/users/cozyGarage/projects/3) and the [0.3.0 milestone](https://github.com/cozyGarage/BookiE/milestone/6) own sequencing. Capability behaviour extracted from code lives under [`specs/`](specs/README.md).

| If you want to… | Read |
|---|---|
| See crates and dependency direction | [Containers](#containers-crates), [Import DAG](#import-dag) |
| Know where a change belongs | [Where new code goes](#where-new-code-goes) |
| Follow one SQL / tool call | [Governed request pipeline](#governed-request-pipeline) |
| Understand MCP vs policy vs allowlists | [Authority boundaries](#authority-boundaries) |
| Open a tunnel or verify TLS through SSH | [Transport and service identity](#transport-and-service-identity) |
| Add an engine | [Driver contract](#driver-contract), [adding drivers](docs/adding-drivers.md) |
| Find on-disk state | [Persistence](#persistence), [storage](docs/storage.md) |
| Change UI / async ownership | [UI and async ownership](#ui-and-async-ownership) |
| See what is intentionally out of scope | [Deliberate limits](#deliberate-limits) |

## How it runs

| Mode | Process | Notes |
|---|---|---|
| Desktop (GTK, historical) | `bookie` (`bookie-app`) | Last shipped as [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12). GTK on the GLib main context; DB work on Tokio via Relm4 commands |
| Desktop (GPUI, primary) | `bookie-gpui` (`apps/gpui`) | Primary frontend for new work and the 0.3.0 path ([ADR 0058](docs/decisions/0058-gpui-primary-gtk-historical.md)). Tagged releases include an unsupported Linux x86_64 preview tarball. On macOS, CI only compiles it and runs headless tests |
| Headless MCP | `bookie-agentd` (`bookie-agentd`) | Same static drivers and `PolicyGuard` path; no GUI |
| Audit reconciliation | `bookie-audit` (`crates/audit`) | Local command for unknown write outcomes ([ADR 0056](docs/decisions/0056-audited-reconciliation-of-unknown-write-outcomes.md)). A Cargo binary; Meson does not install it |
| SSH askpass helper | `bookie-askpass` (`bookie-ssh`) | Started by system OpenSSH; asks the running BookiE process for a secret over a private socket ([connections](docs/connections.md)) |
| Development profile | Any binary built with `BOOKIE_PROFILE=development` | Uses `bookie-devel` XDG paths and a separate keyring schema. GPUI's settings and window files under `$XDG_CONFIG_HOME/bookie-gpui/` ignore the profile |
| Validation | Scripts under `scripts/` | Local checks and required CI checks ([playbook](docs/validation-playbook.md#ci-tiers)) |

The native library floor in [ADR 0021](docs/decisions/archive/0021-toolkit-floor.md) (GTK 4.24, libadwaita 1.10, GtkSourceView 5.22) applies to the GTK app only; see [platforms](docs/platforms.md). GPUI needs Vulkan graphics on Linux and Metal on macOS.

## System context

One actor: the person at their desktop or an MCP client they run. BookiE stays on their machine. Outbound traffic is only to databases and SSH bastions they configure. There is no BookiE cloud account.

```mermaid
flowchart LR
    user["Local user<br/>DBA / developer"]
    mcpClient["MCP client<br/>agent / IDE"]
    bookie["bookie<br/>GTK (historical)"]
    gpui["bookie-gpui<br/>GPUI (primary)"]
    agentd["bookie-agentd<br/>MCP host"]
    keyring["Secret Service / Keyring"]
    bastion["SSH bastion"]
    db["Database engines"]

    user --> bookie
    user --> gpui
    mcpClient --> agentd
    bookie --> keyring
    gpui --> keyring
    agentd --> keyring
    bookie --> bastion
    gpui --> bastion
    agentd --> bastion
    bookie --> db
    gpui --> db
    agentd --> db
    bastion --> db
```

All three composition roots (GTK, GPUI and `bookie-agentd`) register the same static drivers through `default_registry()` and must obtain a `PolicyGuard` before any consumer sees a live database handle.

## Containers (crates)

Production dependencies point downward. `bookie-core` is the contract layer and depends on no other workspace crate. UI code reaches engines only through the driver registry; in production, only `bookie-driver-registry` and the composition roots depend on driver crates. `app` and `agentd` also list some driver crates directly: for tests, for the SQL Server `kerberos` feature and, in `app`, for a MongoDB display helper. The graph omits those edges. Crate tests also use selected drivers to verify real engine behavior. `bookie-avro-container` has no workspace dependencies and no dependents yet, so the graph omits it.

```mermaid
flowchart TB
    subgraph roots["Composition roots"]
        app["bookie-app<br/>bookie (GTK, historical)"]
        gpui["bookie-gpui<br/>apps/gpui (GPUI, primary)"]
        agentd["bookie-agentd<br/>bookie-agentd (MCP)"]
    end

    subgraph cli["Local command"]
        audit["bookie-audit<br/>unknown-outcome reconciliation"]
    end

    subgraph surfaces["Surfaces"]
        mcp["bookie-mcp<br/>scopes, allowlists, tools"]
    end

    subgraph app_logic["UI-agnostic application logic"]
        app_services["bookie-app-services<br/>state and service logic"]
        results["bookie-results<br/>pure result logic, diff & spool"]
        checks["bookie-checks<br/>TCP reachability history"]
        pg_sessions["bookie-pg-sessions<br/>activity session types"]
        kafka["bookie-kafka-browser<br/>read-only Kafka topics"]
    end

    subgraph governance["Governance"]
        policy["bookie-policy<br/>PolicyGuard, classify, rules,<br/>approval, mask, audit types"]
    end

    subgraph route["Route"]
        transport["bookie-transport"]
        ssh["bookie-ssh"]
        storage["bookie-storage<br/>connections, keyring, history, journal"]
    end

    subgraph tooling["Vendor client tooling"]
        dump["bookie-dump<br/>supervised PostgreSQL dump/restore"]
    end

    subgraph contracts["Contracts"]
        core["bookie-core<br/>DatabaseDriver, Connection,<br/>Value, OperationControl"]
    end

    subgraph drivers["Drivers & Registry"]
        registry["bookie-driver-registry<br/>static drivers, LISTEN and pub/sub sampling"]
        drv["10 static drivers:<br/>postgres · mysql · sqlite · mssql<br/>clickhouse · redis · mongodb · duckdb<br/>cassandra · oracle"]
    end

    app --> mcp
    agentd --> mcp
    app --> app_services
    app --> core
    app --> policy
    app --> storage
    app --> ssh
    app --> results
    gpui --> app_services
    gpui --> registry
    gpui --> core
    gpui --> results
    audit --> app_services
    app_services --> results
    app_services --> checks
    app_services --> pg_sessions
    app_services --> kafka
    app_services --> storage
    app_services --> core
    app_services --> policy
    app_services --> transport
    app_services --> ssh
    app_services --> dump
    app_services --> mcp
    results --> core
    pg_sessions --> core
    app --> transport
    agentd --> core
    agentd --> policy
    agentd --> storage
    agentd --> ssh
    agentd --> transport
    mcp --> policy
    mcp --> storage
    mcp --> core
    transport --> storage
    transport --> ssh
    transport --> policy
    transport --> core
    policy --> core
    dump --> core
    storage --> policy
    storage --> core
    registry --> drv
    registry --> core
    drv --> core
    app --> registry
    agentd --> registry
```

| Crate | Role |
|---|---|
| `bookie-app` | Historical GTK composition root. Cargo binary `bookie-app`; installed as `bookie`. |
| `bookie-gpui` | Primary GPUI composition root (`apps/gpui`, separate Cargo workspace). Cargo binary `bookie-gpui`. Depends on `core`, `results`, `app-services` and `driver-registry` only. |
| `bookie-agentd` | Headless MCP composition root. Cargo binary `bookie-agentd`; installed as `bookie-agentd`. |
| `bookie-audit` | Local, non-MCP command that lists unknown write outcomes in the audit journal and records a person's decision on one ([ADR 0056](docs/decisions/0056-audited-reconciliation-of-unknown-write-outcomes.md)). It is the only route for a global (all-connection) block when no GUI is running. Depends on `app-services`; starts no server. |
| `bookie-core` | Domain types, driver traits, values, filters, transactions and the `DriverRegistry` type. No workspace dependency. Drivers are registered in `bookie-driver-registry`. |
| `bookie-policy` | Classify, rules, approval, masking, blast radius, audit types, `PolicyGuard`. Production dependency: `core`. |
| `bookie-results` | Pure result logic: compare, filter, find, predicate, scan, result page, grid cursor, highlight and text match, sidebar tree, stream page budget, index and window, stream result spool, UUID display and exact values. Depends only on `core` ([ADR 0037](docs/decisions/0037-results-crate-split.md)). |
| `bookie-app-services` | UI-free application state and service logic used by both frontends and `bookie-audit`. Depends on `core`, `results`, `checks`, `pg-sessions`, `kafka-browser`, `dump`, `mcp`, `policy`, `ssh`, `storage` and `transport`. |
| `bookie-storage` | Saved connections, Secret Service, query history, audit journal. |
| `bookie-ssh` | Built-in `russh` tunnels and optional system OpenSSH backend. |
| `bookie-transport` | Saved-connection → dial options, SSH chain, tunnel, TLS service identity. |
| `bookie-dump` | GTK-free vendor-tool supervision, private password files and PostgreSQL dump/restore requests. Application services run backup and restore through `PolicyGuard::run_administrative`. Depends on `core`; [ADR 0019](docs/decisions/0019-database-tooling-without-sidecars.md) governs the feature. |
| `bookie-mcp` | MCP auth, scopes, connection allowlists, rate limits, tools. Never exposes a raw driver connection. |
| `bookie-driver-*` | One static crate per engine. |
| `bookie-driver-registry` | Registers every static driver in one `default_registry()` for the three composition roots (`app`, `agentd`, `apps/gpui`). Also re-exports the PostgreSQL LISTEN and Redis pub/sub sampling helpers. |
| `bookie-checks` | TCP reachability checks and their rolling result history; re-exported by `app-services`, through which `apps/gpui` uses it. |
| `bookie-pg-sessions` | The PostgreSQL session list query and its row type; re-exported by `app-services`, through which `apps/gpui` uses it. |
| `bookie-kafka-browser` | Read-only Kafka topic listing and bounded record tail through `rskafka`; re-exported by `app-services`, through which `apps/gpui` uses it. |
| `bookie-avro-container` | Bounded Avro object container decoding for [ADR 0050](docs/decisions/0050-avro-container-decode.md). No crate depends on it yet. |
| `bookie-driver-tls-tests` / `bookie-release-tests` | Test-only fixtures. |

`crates/drivers/shared/` holds shared test helpers and is not a workspace member. Domain and driver crates never import GTK or Relm4.

## Trait boundaries

These traits are the seams that keep engines and UI replaceable. Behaviour details live in the specs and ADRs; this page only names the contracts.

| Trait / type | Crate | Job |
|---|---|---|
| `DatabaseDriver` | `core` | Connect and advertise engine capabilities. |
| `Connection` | `core` | Query, execute, schema, transactions, controlled cancel and optional forward-only query cursors. |
| `OperationControl` | `core` | Cancellation token + optional deadline that reach the driver. |
| `PolicyGuard` | `policy` | Only consumer-facing `Connection`. Classify → decide → approve when required → write required intent → execute → mask eligible returned results → audit terminal outcome. |
| `ApprovalSink` / `AuditSink` | `policy` | Pluggable approval UI and durable journal writes. |
| `ConnectionProvider` | `mcp` | Must return a policy-gated handle; no raw driver escape hatch. |
| `ConnectionFaultSink` | `policy` | Optional: app/agentd learn the connection is unusable after panic/desync. |

Adding an engine means implementing `DatabaseDriver` + `Connection` behind those traits, not teaching the UI a new driver id ([ADR 0001](docs/decisions/0001-no-plugin-system.md)).

The optional cursor path is governed by `PolicyGuard`: it accepts one read statement in a read-only session snapshot, masks and audits each fetched page under the same operation, and closes the cursor on terminal outcomes. PostgreSQL is the only driver that supports it today. The GTK SQL editor uses this path for supported single-statement PostgreSQL `SELECT`s and retains pages within a 64 MiB estimated-row budget, except that the newest page remains when it alone exceeds the budget. The cache budget applies per streamed result. A process-local encrypted spool makes fetched pages revisitable after eviction, with a shared 1 GiB quota and 4,096 pages per result ([ADR 0025](docs/decisions/0025-transient-result-page-spool.md)). Pinned results and overlapping snapshots can retain additional pages. Other engines and unsupported query shapes use materialized results and their existing caps ([ADR 0011](docs/decisions/0011-paged-query-results.md)). GPUI does not use the query cursor path or its page spool. Its table loads and query results are materialized and capped at 100,000 rows (`ROW_CAP` in `apps/gpui/src/live.rs`).

## Governed request pipeline

One path for both frontends, MCP tools and `bookie-agentd`:

![The request path: resolve, route, connect, guard, execute, record](docs/images/request-path.svg)

The sequence in detail:

```mermaid
sequenceDiagram
    participant U as Consumer<br/>UI / MCP / agentd
    participant S as storage
    participant T as transport
    participant D as driver Connection
    participant G as PolicyGuard
    participant A as audit journal

    U->>S: Resolve saved connection + secrets
    S-->>U: Dial inputs (secrecy-wrapped)
    U->>T: Assemble route (SSH?, TLS identity)
    T->>D: Connect (static crate)
    D-->>U: Boxed Connection
    U->>G: Wrap as PolicyGuard
    U->>G: Statement / tool call
    G->>G: classify → rules → approval?
    alt Denied or audit-intent fail
        G->>A: terminal denied / fail-closed
        G-->>U: PolicyDenied
    else Allowed
        G->>A: audit intent
        G->>D: execute (OperationControl)
        D-->>G: result / error
        G->>G: mask eligible returned result
        G->>A: terminal succeeded / failed / cancelled / timed_out
        G-->>U: bounded result
    end
    Note over U: Apply only if generation / request id still matches
```

| Stage | Owner | Invariant |
|---|---|---|
| Resolve | `storage` | Saved database and SSH secrets stay in Secret Service / `secrecy` until their driver or SSH boundary. MCP token delivery follows its issuance path in [storage](docs/storage.md). |
| Assemble route | `transport` | Dial endpoint and TLS service identity are separate fields. |
| Guard | `policy` | No raw driver handle leaves MCP or agentd. |
| Statement | `policy` | Preview, transaction, retry and batch use the same checks as direct execution. |
| Audit | `storage` journal | Denied, failed, cancelled and timed-out work still get a terminal outcome. Audit failure never opens a path around policy. |
| Apply result | consumer | Late async outcomes must not replace a newer generation. |

## Import DAG

Nothing points back up. Cycles are forbidden. Composition roots sit at the top; `core` is the leaf.

```text
bookie-app        ──► app-services, results, mcp, policy, storage, transport, ssh, registry, drivers, core
bookie-gpui       ──► app-services, results, registry, core   (separate Cargo workspace)
bookie-agentd     ──► mcp, policy, storage, transport, ssh, registry, drivers (mssql, sqlite), core
bookie-audit      ──► app-services

bookie-release-tests    ──► policy, storage, transport, ssh, driver-postgres, core; mcp (dev only)
bookie-driver-tls-tests ──► transport, ssh, core; drivers (dev only)

bookie-app-services ──► results, checks, pg-sessions, kafka-browser, dump, mcp, policy, storage, transport, ssh, core
bookie-driver-registry ──► drivers, core
bookie-results    ──► core
bookie-pg-sessions ──► core
bookie-checks, bookie-kafka-browser, bookie-avro-container ──► (no workspace crate)

bookie-mcp        ──► policy, storage, core
bookie-transport  ──► storage, ssh, policy, core
bookie-storage    ──► policy (audit types), core
bookie-policy     ──► core
bookie-dump       ──► core
bookie-ssh        ──► (leaf for tunnels; saved SSH config types live in storage)
bookie-driver-*   ──► core
bookie-core       ──► (no workspace crate)
```

`scripts/check-crate-boundaries.py` enforces these edges for every root-workspace crate except the GTK app, refuses any dependency on the GTK app or, outside it, on GTK crates, and limits `apps/gpui` to `core`, `results`, `app-services` and `driver-registry`.

Rules that keep this sound:

1. **Three production composition roots.** `app`, `agentd` and `apps/gpui` register drivers and assemble services. Domain crates do not construct GTK or GPUI widgets or start Relm4. Test crates may assemble drivers to exercise their contracts against real engines.
2. **One governance seam.** Every live database handle a consumer sees is a `PolicyGuard`. Token scopes and connection allowlists never replace it.
3. **Static drivers.** Engines are linked at build time and registered in code. There is no plugin discovery ABI ([ADR 0001](docs/decisions/0001-no-plugin-system.md)).
4. **Trust at the edges.** MCP input, saved connection files, imported files, environment variables and database metadata are untrusted input.

## Where new code goes

| You are changing | Put it here |
|---|---|
| New UI feature, design change or frontend architecture | `apps/gpui` ([ADR 0058](docs/decisions/0058-gpui-primary-gtk-historical.md)) |
| GTK security, data-integrity or release-blocking fix | `apps/linux/app` (main context only for widgets). No new features; GTK-only issues use the `gtk-historical` label |
| Application state or service logic shared by frontends | `crates/app-services` (no GTK, GLib, Relm4 or GPUI dependency) |
| Pure result logic (paging, find, filter, compare, spool) | `crates/results` |
| Headless MCP process wiring | `crates/agentd` |
| Local audit reconciliation command | `crates/audit` |
| MCP tool, token scope, allowlist or rate limit | `crates/mcp` (must still return a `PolicyGuard`) |
| Classify, approve, mask, blast radius, audit types | `crates/policy` |
| Saved connections, keyring, history, audit journal | `crates/storage` |
| Dial options, SSH chain, TLS service identity | `crates/transport` / `crates/ssh` |
| Shared value, result, driver or cancel contracts | `crates/core` |
| A database engine | New `crates/drivers/<engine>` + the registry (`crates/registry`) used by every composition root ([adding drivers](docs/adding-drivers.md)) |
| Architecture or behaviour rule | An [ADR](docs/decisions/README.md); do not invent a parallel rule in a board |
| Current capability description extracted from code | [`specs/`](specs/README.md) (draft until reviewed; ADRs and AGENTS rank above it) |
| Open work and owner | GitHub Issues, [Project #3](https://github.com/users/cozyGarage/projects/3) and the [0.3.0 milestone](https://github.com/cozyGarage/BookiE/milestone/6) |

Helpers stay in the crate that owns the behaviour. Do not grow a cross-crate “utils” layer to avoid a decision about ownership.

## Boundary checklist

- Dependencies point toward `core`. No cycles. Drivers and domain crates never import GTK or Relm4.
- Consumers never hold a raw driver `Connection`; only a `PolicyGuard`.
- Saved database and SSH secrets stay in Secret Service / `secrecy` until their driver or SSH boundary. MCP tokens follow their issuance path in [storage](docs/storage.md). Secrets never go in connection JSON, argv, traces or audit fields.
- Dial target and TLS verify hostname are separate fields under SSH ([transport](#transport-and-service-identity)).
- Late async results apply only when the generation or request id still matches.
- Preview, transaction, retry and batch paths use the same policy checks as direct execution.

## Authority boundaries

Three MCP checks answer different questions. None replaces another:

| Boundary | Answers | Owner |
|---|---|---|
| MCP token scopes | Who may call which tools? | `bookie-mcp` |
| Connection allowlists | Which saved connections may that token use? | `bookie-mcp` |
| `PolicyGuard` | What SQL may run, how is it masked, and what is audited? | `bookie-policy` |

```mermaid
flowchart LR
    token[MCP token] --> scopes{scopes?}
    scopes -->|no| deny1[deny]
    scopes -->|yes| allowlist{connection<br/>allowlisted?}
    allowlist -->|no| deny2[deny]
    allowlist -->|yes| guard[PolicyGuard]
    guard --> sql{SQL decision}
    sql -->|deny| auditD[audit denied]
    sql -->|allow| exec[execute → mask eligible result → audit]
```

MCP may ask policy whether a statement needs write capability for a scope check; it does not evaluate rules or write audit records itself. A missing token, scope, allowlist entry or policy decision denies access.

| Concern | Behaviour |
|---|---|
| Audit durability | Intent before driver execution; terminal outcome after. Fail-closed on required audit write failures. |
| Driver panic | Guard catches unwind: reads → `Internal`, writes → `OperationOutcomeUnknown`. Payload withheld from errors, audit fields and the guard's `tracing` event (operation + message length only). Unwinding strategy: [ADR 0006](docs/decisions/0006-driver-panic-containment.md). |
| Fault sink | Optional `ConnectionFaultSink`. `app` wakes the connection monitor; `agentd` marks the session unusable for replacement; `mcp` installs no sink. Fault path skips ping. |

## State ownership

| State | Owner |
|---|---|
| Saved connections + Secret Service refs | `bookie-storage` |
| Live tunnel / dial target + TLS identity | `bookie-transport` / `bookie-ssh` |
| Policy decision + audit terminal outcome | `bookie-policy` + audit journal |
| MCP token hash, scopes, allowlist | `bookie-mcp` |
| GTK widgets / Relm4 component state | `bookie-app` (main context only) |
| Tab UUID, dirty rows, result generation | `bookie-app` tab controllers |
| GPUI view state, staged edits and work generations | `GridView` in `apps/gpui/src/main.rs` |
| Query result rows | `bookie-core::QueryRows` stores cells contiguously with row offsets; the GTK `RowStore` refers to source rows by index and creates row objects on demand |
| Driver protocol connection | Inner `Connection` behind `PolicyGuard` |

## Transport and service identity

`ConnectOptions` separates **where bytes are dialed** from **which hostname TLS must verify**.

| Mode | Dial target | TLS service identity |
|---|---|---|
| Direct | Saved host:port | Saved host |
| SSH + non-verifying | Local loopback TCP forward | Usually unused for cert checks |
| SSH + Verify CA/Full | Unix socket in a private directory when the driver reports a forwarded socket name; otherwise TCP | Saved database hostname (not `127.0.0.1`) |

```mermaid
flowchart LR
    saved["saved host:port"] -->|identity| tls["TLS verify<br/>hostname / CA"]
    saved -->|SSH forward| local["local socket or<br/>127.0.0.1:ephemeral"]
    local -->|dial| driver["driver"]
```

PostgreSQL uses the socket form so the certificate is checked against the real database hostname while traffic crosses the bastion. Unsupported combinations fail closed. See [connections.md](docs/connections.md) and the current [Project #3 issues](https://github.com/users/cozyGarage/projects/3).

## Driver contract

Each engine exports a type implementing `bookie_core::DatabaseDriver`. Connect returns a boxed `Connection` covering query execution, parameters, schema inspection, transactions, server activity and controlled cancellation where supported.

| Engine | Library | Notes |
|---|---|---|
| PostgreSQL | SQLx | Cancel sends a protocol CancelRequest through `PgCancelToken`; release fixture |
| MySQL / MariaDB | SQLx | Cancel runs `KILL QUERY` from a separate cancellation pool; driver + TLS fixtures |
| SQLite | SQLx | Local and GTK tests |
| SQL Server | Tiberius | Driver + TLS fixtures; cancel sends a TDS Attention through `cancel_query` and keeps the connection usable; Kerberos optional |
| ClickHouse | `clickhouse` | Driver + TLS fixtures |
| Redis | `redis` | Experimental; one host and port. Sentinel and Cluster are unsupported. |
| MongoDB | `mongodb` | Experimental |
| DuckDB | DuckDB | Built in |
| Cassandra / ScyllaDB | `scylla` | Experimental, read-only; plain TCP only |
| Oracle Database | `oracledb` | Experimental, read-only; plain TCP only |

`rust_decimal` is the shared decimal carrier; exact support is recorded per type/consumer under [ADR 0007](docs/decisions/0007-type-and-value-preservation.md). Session trust: [ADR 0008](docs/decisions/0008-connection-and-session-ownership.md). Durable identity: [ADR 0009](docs/decisions/archive/0009-persistence-and-identity-compatibility.md). Registration: [adding drivers](docs/adding-drivers.md).

## UI and async ownership

Both frontends follow the same rule: database work runs off the UI thread, and a late reply applies only while its generation still matches.

In GPUI, `GridView` starts background work through `begin_background` in `apps/gpui/src/main.rs`. The work runs on GPUI's background executor; live sessions run their database calls on a per-session Tokio runtime (`apps/gpui/src/live.rs`). Each kind of work (load, query, scan, count, chart) has a `Ticket` with a generation counter and a cancellation token. Starting new work of that kind increments the generation and cancels the old token. The reply is applied on the foreground thread only if the ticket's generation still matches.

The diagrams and table below describe the GTK app (historical).

### GTK (historical)

```mermaid
sequenceDiagram
    autonumber
    box rgba(31, 79, 72, 0.15) GLib Main Context (GTK Thread)
        participant UI as GTK4 / Libadwaita Widgets
        participant Comp as Relm4 Component Model
    end
    box rgba(14, 36, 33, 0.25) Tokio Async Runtime (Threadpool)
        participant Cmd as Relm4 Async Command
        participant Guard as PolicyGuard
        participant Driver as Database Driver
    end

    UI->>Comp: User Action (e.g. Run Query, Seek Page)
    Comp->>Cmd: Spawn Command with Generation ID & CancellationToken
    Note over Comp,Cmd: GTK thread remains non-blocking & responsive
    Cmd->>Guard: Execute Statement
    Guard->>Driver: Run Query on Tokio Worker Pool
    Driver-->>Guard: Raw Stream / Paged Rows
    Guard-->>Cmd: Masked Result Set
    Cmd->>Comp: Component Message (Result, Generation ID)
    alt Generation ID Matches Current View
        Comp->>UI: Update RowStore (gio::ListModel) / GtkColumnView
    else Generation Stale (User switched tab / cancelled)
        Comp->>Comp: Drop Result (Prevents UI Desynchronization)
    end
```

### Result streaming and memory spooling

This diagram applies to the GTK SQL editor. GPUI materializes results instead ([trait boundaries](#trait-boundaries)).

```mermaid
flowchart TD
    subgraph Engine ["PostgreSQL Driver"]
        Cursor["Server-Side Cursor (SELECT)"]
    end

    subgraph MemoryBudget ["64 MiB In-Memory Budget"]
        PageNew["Newest Retained Page"]
        PageRecent["Recent Pages"]
    end

    subgraph DiskSpool ["Transient Result Spool (1 GiB quota)"]
        Spool["Process-Local Encrypted Spool<br/>(Up to 4,096 evicted pages)"]
    end

    subgraph UIView ["GTK ColumnView Grid"]
        Store["RowStore (gio::ListModel)"]
        Pager["Result Pager Controls<br/>(Previous / Next Retained Page)"]
    end

    Cursor -->|Stream Pages| MemoryBudget
    MemoryBudget -->|Over 64 MiB Budget| Spool
    Pager -->|Navigate Back| Spool
    Spool -->|Restore Page| UIView
    MemoryBudget --> UIView
```

| Rule | Detail |
|---|---|
| Threading | GTK objects stay on the GLib main context. DB and blocking work run on Tokio via Relm4 commands; results return as component messages. |
| Command scope | Component-scoped commands for tab/component lifetime. Detached Relm4 tasks only for independent persistence/cleanup. |
| Tabs | `AdwTabView` workspaces; Relm4 controllers keyed by tab UUID. Session membership, tab↔connection maps and open-sessions restore live in `bookie-app-services::window_sessions` ([ADR 0040](docs/decisions/0040-multi-session-window-workspace.md)); each live connection is a distinct `PolicyGuard`. |
| Browse grid | Bounded pages in `RowStore` (`gio::ListModel`); weakly cached `RowObject`s. |
| SQL editor results | Supported single-statement PostgreSQL `SELECT`s stream guarded cursor pages within a 64 MiB estimated-row budget; a newest page larger than the budget remains. Pins and overlapping snapshots may retain more. Other engines and query shapes use capped materialization; these estimates are not a process-memory ceiling ([ADR 0011](docs/decisions/0011-paged-query-results.md)). |
| Identity | Sidebar refresh tokens hold a weak session reference. Tab results keep their tab UUID across connection switches. |

## Persistence

Config and history live under `$XDG_CONFIG_HOME/bookie/` (or `bookie-devel` in development builds). The audit journal is under `$XDG_DATA_HOME/bookie/`. Passwords and SSH secrets stay in Secret Service through `oo7`. Schema: `com.bookie.linux.Password` (`com.bookie.linux.Devel.Password` in development builds).

GPUI shares saved connections, history, the audit journal and keyring entries with the GTK app. It also writes its own files:

- `$XDG_CONFIG_HOME/bookie-gpui/settings.json` (fonts and theme) and `window.json` (window geometry). These paths ignore `BOOKIE_PROFILE`.
- `gpui-keymap.json` and `diagram-layouts/<id>.json` under the BookiE config directory (`bookie` or `bookie-devel`).

Details: [storage.md](docs/storage.md), [ADR 0009](docs/decisions/archive/0009-persistence-and-identity-compatibility.md).

## Build and validation

Workspace Clippy and unit checks include the DuckDB driver like every other crate. Required checks and local commands are listed in [AGENTS.md](./AGENTS.md) and the [validation playbook](docs/validation-playbook.md#ci-tiers).

## Deliberate limits

| Limit | Why |
|---|---|
| Last GTK ship is 0.2.12; 0.3.0 is GPUI | [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) is the last GTK release (GitHub Latest). GPUI is the primary frontend for new work and the 0.3.0 path; tagged releases ship it as an unsupported Linux x86_64 preview until it passes the [ADR 0058](docs/decisions/0058-gpui-primary-gtk-historical.md) gate on each platform. UI-free crates serve GPUI, the historical GTK tree, the headless daemon and tests. |
| Static drivers | Compile-time registration; no plugin ABI. |
| No embedded browser | Native widgets only (GTK and GPUI). |
| No in-process user scripting | Reduces attack surface beside SQL policy. |
| Redis topology | Single endpoint; unsupported topologies and release status are in [known limitations](docs/known-limitations.md#editing-and-connections). |
| Packaging | Latest GitHub release [`linux-v0.2.12`](https://github.com/cozyGarage/BookiE/releases/tag/linux-v0.2.12) provides the last GTK Arch package and GTK AppImage; the release workflow can also attach the unsupported GPUI Linux preview tarball. 0.2.4 also has Debian and Flatpak (ADRs 0031 and 0032). Native package requirements, OpenSSL sonames and AppImage toolkit notes are in [platforms](docs/platforms.md). |

## How to read this architecture map

The workspace graph shows allowed dependency direction. The trait table identifies the runtime seams. The request sequence shows how a database operation crosses storage, transport, driver, policy and audit. The ownership tables and deliberate limits make it clear where new code belongs and which behavior is intentionally unsupported. These are documentation techniques; they do not expand the product scope in [PRODUCT.md](./PRODUCT.md) or the contributor rules in [AGENTS.md](./AGENTS.md).

## Deep-dives

| Topic | Document |
|---|---|
| Governed SQL / PolicyGuard | [ADR 0016](docs/decisions/0016-governed-consumer-seam.md), [specs/governed-sql](specs/governed-sql/spec.md) |
| SSH host-key trust | [specs/ssh-transport](specs/ssh-transport/spec.md) |
| Type and value preservation | [ADR 0007](docs/decisions/0007-type-and-value-preservation.md) |
| Connection and session ownership | [ADR 0008](docs/decisions/0008-connection-and-session-ownership.md) |
| Persistence and identity | [ADR 0009](docs/decisions/archive/0009-persistence-and-identity-compatibility.md), [storage.md](docs/storage.md) |
| Paged query results | [ADR 0011](docs/decisions/0011-paged-query-results.md) |
| Adding a driver | [adding-drivers.md](docs/adding-drivers.md) |
| Connections and TLS | [connections.md](docs/connections.md) |
| State management | [state-management.md](docs/archive/gtk/state-management.md) |
| Error handling | [error-handling.md](docs/error-handling.md) |
| Code conventions | [code-conventions.md](docs/code-conventions.md) |
