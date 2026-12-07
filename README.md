<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/banner-dark.svg">
    <img alt="BookiE: a native desktop database client for Linux &amp; macOS" src="docs/brand/banner-light.svg" width="100%">
  </picture>
</p>

BookiE is a free, open-source, cross-platform desktop database client for Linux and macOS, built with Rust and GPUI ([ADR 0058](docs/decisions/0058-gpui-primary-gtk-historical.md); [ADR 0059](docs/decisions/0059-gpui-030-cutover.md)). Browse tables, write SQL, investigate results, and review changes in a hardware-accelerated native workspace (`Vulkan` on Linux, `Metal` on macOS).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/browse-dark.png">
    <img alt="BookiE browsing the forum.sqlite users table, with column types, a primary key marker, and boolean checkboxes" src="docs/images/browse-light.png" width="100%">
  </picture>
</p>

<p align="center">
  <img src="docs/brand/badges/badge-gpui.svg" alt="Native Desktop: GPUI Linux &amp; macOS">
  <img src="docs/brand/badges/badge-policy.svg" alt="PolicyGuard Safety">
  <img src="docs/brand/badges/badge-keyring.svg" alt="OS Keyring: Secret Service &amp; Keychain">
  <img src="docs/brand/badges/badge-mcp.svg" alt="Model Context Protocol">
</p>

## Supported engines

<p align="center">
  <img src="docs/brand/badges/postgres.svg" alt="PostgreSQL">
  <img src="docs/brand/badges/mysql.svg" alt="MySQL">
  <img src="docs/brand/badges/mariadb.svg" alt="MariaDB">
  <img src="docs/brand/badges/sqlite.svg" alt="SQLite">
  <img src="docs/brand/badges/mssql.svg" alt="SQL Server">
  <img src="docs/brand/badges/clickhouse.svg" alt="ClickHouse">
  <img src="docs/brand/badges/duckdb.svg" alt="DuckDB">
  <img src="docs/brand/badges/redis.svg" alt="Redis">
  <img src="docs/brand/badges/mongodb.svg" alt="MongoDB">
  <img src="docs/brand/badges/cassandra.svg" alt="Cassandra / ScyllaDB">
  <img src="docs/brand/badges/oracle.svg" alt="Oracle Database">
</p>

## At a glance

| | |
|---|---|
| Platform | **Linux** (`x86_64` GPUI preview tarball; Vulkan) and **macOS** (`arm64` unsigned `BookiE.app` candidate `.zip`; Metal). Supported-platform acceptance is tracked in [#4048](https://github.com/cozyGarage/BookiE/issues/4048). |
| Databases | **11 engines (10 drivers)**: **Stable:** PostgreSQL, MySQL, MariaDB, SQLite, SQL Server, ClickHouse, DuckDB, Redis, and MongoDB. **Experimental (read-only):** Cassandra / ScyllaDB and Oracle Database. See the [driver maturity table](docs/adding-drivers.md#driver-maturity). |
| Cost | Free and open source under [AGPL-3.0-or-later](LICENSE). No accounts, subscriptions, license keys, paid tiers, or remote entitlement checks. |
| Credentials | Stored in the OS keyring (Linux Secret Service via `oo7`; macOS Keychain via Security.framework). Plaintext files never hold passwords or passphrases. |
| Safety & Governance | Every operation passes local `PolicyGuard` checks and writes to a local, hash-chained audit journal. Destructive actions require explicit confirmation or terminal code approval (`approve <code>`). |
| Interoperability | Native connection draft import from **DBX** (`dbx.db`), DBeaver, DataGrip, Navicat, RESP.app, and Another Redis Desktop Manager. |
| AI agents | Built-in headless `bookie-agentd` server implementing the Model Context Protocol (MCP) over Unix sockets, HTTP, or stdio, guarded by the same safety policy. |
| Performance | Hardware-accelerated GPUI canvas (`Vulkan` / `Metal`), fast keyset seeks for table browsing, `100,000`-row materialized cap with shared decoded-byte/cell budgets, and encrypted temporary page streaming for eligible PostgreSQL queries. |

## Highlights and capabilities

All capabilities below describe current GPUI desktop (`apps/gpui`) and shared core behavior:

- **Spreadsheet-grade data grid**: Fast keyset pagination, configurable page sizes (`500`–`20,000` rows, append or continuous scroll), and page load timing on the status line. Select columns (`Ctrl+Space`), stage multi-cell values (`Set Cells to Value`), right-aligned numeric data, and sticky row-number gutters. Auto-refresh reloads the open table every 15 seconds.
- **Deep value inspection & editing**: **View Value** shows up to 64 KiB rendered text or 16 KiB hex, with decoded previews for supported MessagePack and schema-less Protobuf payloads. **Copy Value** retains complete values; eligible text and JSON edits accept up to 1 MiB.
- **Governed SQL editor**: `Ctrl+T` opens the Query tab; `Ctrl+Enter` / `Ctrl+Shift+Enter` run the selection, statement at caret, or up to 64 statements in sequence. Autocompletion (`Ctrl+Space`), bound parameters, explicit transactions (`Begin` / `Commit` / `Rollback`), line bookmarks (`Ctrl+F2`), parenthesis matching, and snippet support.
- **Server messages & notices**: Bounded PostgreSQL notices/warnings (`RAISE`), SQL Server `PRINT` messages, and MySQL/MariaDB warnings alongside statement results, plus execution plans and charts. See [delivery limits](docs/known-limitations.md#interface).
- **Bounded streaming & compare**: Eligible single-statement PostgreSQL `SELECT`s stream cursor pages into a process-local encrypted spool (`256 MiB` retained page budget, `1 GiB` spool quota). Compare loaded tables by shared primary key and copy sync SQL scripts.
- **Connections and environment**: Environment badges (`Local`, `Dev`, `Staging`, `Prod`), custom color dots, Quick Start search, screen-sharing privacy mode (`Ctrl+Shift+F12`), and OS keyring credentials.
- **Enterprise SSH tunneling**: Multi-hop SSH bastion chains with up to 8 jump hosts, per-hop keyring secrets, custom local port binding, and strict TLS verification.
- **Multi-file import with upsert**: Import up to 20 CSV, TSV, or Excel `.xlsx` files in one run, with primary-key upsert on supported engines, plus managed PostgreSQL database snapshots (`ADR 0015`).
- **Visual schema diagrams & health reports**: Interactive ER diagrams with foreign-key links, Mermaid/DBML export, guarded table/column/relationship creation, PostgreSQL bloat/health reports, and repeatable-read snapshot exports.

## Install

Download the Linux GPUI preview from the [latest release](https://github.com/cozyGarage/BookiE/releases/latest), or build natively from source on Linux or macOS ([Build and run](#build-and-run)). macOS candidate packaging and platform acceptance status are in [platforms](docs/platforms.md).

## First steps

![BookiE Quickstart Workflow](docs/images/quickstart-flow.svg)

1. Install the [latest release](https://github.com/cozyGarage/BookiE/releases/latest) or build the GPUI app from `main`.
2. Add a connection, choose the database type and fill in the fields.
3. Click **Test**, then **Connect**.
4. Click a table in the sidebar to browse it, or open a SQL editor.

The [user guide](docs/user-guide.md) has the engine list, walkthrough, screenshots and keyboard shortcuts. Current behavior limits are in [known limitations](docs/known-limitations.md).

## Why BookiE?

The name grew out of watching *Peaky Blinders* and thinking about the bookies keeping their ledgers: recording entries, looking them up, and keeping track of changes. There is something familiar in that work for anyone who spends a day with `INSERT`, `SELECT`, `UPDATE`, and `DELETE`.

BookiE is for the people doing that work today. Its purpose is to help you understand your data, maintain your databases, and make deliberate changes with a clear record of what happened.

Open source makes this project possible. BookiE is an independent cross-platform desktop database client, drawing inspiration from the wider open-source database community. Building it is a way to give back through high-performance software, robust safety policy, comprehensive tests, documentation, and shared lessons. Contributions and credit belong alongside the code.

## Status

The documentation describes current source behavior; a merged change may not be in a published package yet. See the [release page](https://github.com/cozyGarage/BookiE/releases) for published artifacts and [current release work](docs/platforms.md#current-release-work) for the next release. [Project #3](https://github.com/users/cozyGarage/projects/3) lists selected work. Use the [driver maturity table](docs/adding-drivers.md#driver-maturity), [platform guide](docs/platforms.md), and [known limitations](docs/known-limitations.md) for current engine support, installation requirements, and behavior limits.

## Supported platforms

BookiE builds exclusively with GPUI (`apps/gpui`) for Linux (`Vulkan`) and macOS (`Metal`) ([ADR 0058](docs/decisions/0058-gpui-primary-gtk-historical.md); cutover [ADR 0059](docs/decisions/0059-gpui-030-cutover.md)). The [platform guide](docs/platforms.md) lists candidate packages, runtime floors, and the per-platform acceptance status; package availability does not establish supported status.

## Architecture

![BookiE architecture overview: the desktop app and the headless MCP host reach every database through one PolicyGuard, then routing and static drivers](docs/images/architecture-overview.svg)

Every database handle that the GPUI desktop app, the MCP tools and `bookie-agentd` receive is a `PolicyGuard`. Token scopes and connection allowlists do not replace it. Drivers are linked at build time. Both the desktop app and headless host use `bookie-app-services` and `bookie-core` for UI-agnostic application state and service logic, with no embedded browser.

[`ARCHITECTURE.md`](ARCHITECTURE.md) has the crate map, the request pipeline, trait boundaries and deliberate limits.

## Development

The product repository is [`cozyGarage/BookiE`](https://github.com/cozyGarage/BookiE), and current development is on the `main` branch. BookiE is built with Rust and GPUI. The root Cargo workspace contains `crates/`, `apps/gpui/` and `tests/` and requires Rust 1.100.

Start with the [documentation map](docs/README.md) and [Project #3](https://github.com/users/cozyGarage/projects/3) for selected work and acceptance criteria.

### Independence and system compatibility identifiers

BookiE is an independent, standalone cross-platform database client with its own autonomous architecture, development lifecycle, and product roadmap.

Installed commands are `bookie`, `bookie-agentd` and `bookie-askpass`. The app ID is `com.bookie.linux` and state lives under `~/.config/bookie/` and `~/.local/share/bookie/`. The GPUI app also keeps its settings and window size in `~/.config/bookie-gpui/`. On first start the app copies state from the legacy `tablepro` locations and keyring entries and leaves the originals in place for rollback ([ADR 0027](docs/decisions/0027-complete-bookie-rename.md)). Cargo packages are `bookie-*`.


## Build requirements

Rust 1.100. GPUI uses the root Cargo workspace and the platform libraries listed in [platforms](docs/platforms.md).

```bash
rustc --version
```

## Build and run

From the repository root, prefer the GPUI app for 0.3.0 work:

```bash
cargo run --locked -p bookie-gpui
```

The wrapper shares Cargo output across linked BookiE worktrees and uses `sccache` for Rust and DuckDB C/C++ compilation when installed. The first build compiles the bundled DuckDB engine; later builds reuse it while its inputs stay unchanged.

GPUI settings in `~/.config/bookie-gpui/` are shared across profiles.

### SQL Server Kerberos

Run `kinit` before connecting and confirm the ticket with `klist`. Select **Windows (Kerberos)** in the SQL Server connection form and enter the server's real DNS hostname. SQL Server requests `MSSQLSvc/<host>:<port>`, including when SSH forwards the socket through localhost.

A FILE credential cache works when `KRB5CCNAME` points to a readable location. Custom SPN overrides and cross-realm setup are not exposed in the connection form.

## Validate

Local cheap checks from the repository root:

```bash
bash scripts/preflight.sh
```

`preflight.sh` covers size and panic guards, formatting, Clippy, unit tests on the shared crate list and the sandbox tier. Deeper layers (Docker drivers, release fixture) are documented in [`docs/validation-playbook.md`](docs/validation-playbook.md) and [`docs/testing.md`](docs/testing.md).

From the repository root:

```bash
./scripts/smoke-postgres.sh          # optional smoke against a local PostgreSQL
./scripts/test-postgres-socket.sh    # disposable Unix-socket fixture
```

For manual connection checks across every network driver, use the local-only [manual connection fixture](tests/manual-connections/README.md).

If native development packages are unavailable, `scripts/dev-env.sh` can use Debian-family package payloads extracted under `.local-deps/root/`.

Pull requests run the required automated checks for the proposed revision. Maintainers confirm acceptance before merging; details are in [AGENTS.md](AGENTS.md) and the [validation playbook](docs/validation-playbook.md#ci-tiers).

## Packaging

See [platforms](docs/platforms.md) for Linux and macOS candidate packages, their runtime requirements, and acceptance status.

## Documentation

Start at [the documentation map](docs/README.md) for audience and ownership. Common entry points:

| Topic | File |
|---|---|
| Product / personas / principles | [PRODUCT.md](PRODUCT.md), [docs/personas.md](docs/personas.md), [PRINCIPLES.md](PRINCIPLES.md) |
| Capability specs (drafts) | [specs/](specs/README.md) |
| Architecture | [ARCHITECTURE.md](ARCHITECTURE.md) |
| User guide (engines, walk-through, shortcuts) | [docs/user-guide.md](docs/user-guide.md) |
| Brand: logo, colours, screenshots | [docs/brand/README.md](docs/brand/README.md) |
| Contributing / agent rules | [CONTRIBUTING.md](CONTRIBUTING.md), [AGENTS.md](AGENTS.md) |
| Contributors | [CONTRIBUTORS.md](CONTRIBUTORS.md) |
| Changelog | [CHANGELOG.md](CHANGELOG.md) |

## Contributors

People who have contributed commits to this repository:

<!-- contributors:start -->
<p align="center">
  <a href="https://github.com/cozyGarage" title="cozyGarage"><img src="https://github.com/cozyGarage.png?size=64" width="64" height="64" alt="cozyGarage"/></a>
  <a href="https://github.com/datlechin" title="datlechin"><img src="https://github.com/datlechin.png?size=64" width="64" height="64" alt="datlechin"/></a>
  <a href="https://github.com/cursoragent" title="cursoragent"><img src="https://github.com/cursoragent.png?size=64" width="64" height="64" alt="cursoragent"/></a>
  <a href="https://github.com/zcyoung2000" title="zcyoung2000"><img src="https://github.com/zcyoung2000.png?size=64" width="64" height="64" alt="zcyoung2000"/></a>
  <a href="https://github.com/J2TeamNNL" title="J2TeamNNL"><img src="https://github.com/J2TeamNNL.png?size=64" width="64" height="64" alt="J2TeamNNL"/></a>
  <a href="https://github.com/ImgBotApp" title="ImgBotApp"><img src="https://github.com/ImgBotApp.png?size=64" width="64" height="64" alt="ImgBotApp"/></a>
  <a href="https://github.com/json-nan" title="json-nan"><img src="https://github.com/json-nan.png?size=64" width="64" height="64" alt="json-nan"/></a>
  <a href="https://github.com/mvanhorn" title="mvanhorn"><img src="https://github.com/mvanhorn.png?size=64" width="64" height="64" alt="mvanhorn"/></a>
  <a href="https://github.com/nexxai" title="nexxai"><img src="https://github.com/nexxai.png?size=64" width="64" height="64" alt="nexxai"/></a>
  <a href="https://github.com/eliottwantz" title="eliottwantz"><img src="https://github.com/eliottwantz.png?size=64" width="64" height="64" alt="eliottwantz"/></a>
  <a href="https://github.com/andiahmads" title="andiahmads"><img src="https://github.com/andiahmads.png?size=64" width="64" height="64" alt="andiahmads"/></a>
  <a href="https://github.com/shouwang0527" title="shouwang0527"><img src="https://github.com/shouwang0527.png?size=64" width="64" height="64" alt="shouwang0527"/></a>
  <a href="https://github.com/stolenzc" title="stolenzc"><img src="https://github.com/stolenzc.png?size=64" width="64" height="64" alt="stolenzc"/></a>
  <a href="https://github.com/Seha16" title="Seha16"><img src="https://github.com/Seha16.png?size=64" width="64" height="64" alt="Seha16"/></a>
  <a href="https://github.com/tonghs" title="tonghs"><img src="https://github.com/tonghs.png?size=64" width="64" height="64" alt="tonghs"/></a>
  <a href="https://github.com/salmonumbrella" title="salmonumbrella"><img src="https://github.com/salmonumbrella.png?size=64" width="64" height="64" alt="salmonumbrella"/></a>
  <a href="https://github.com/overtrue" title="overtrue"><img src="https://github.com/overtrue.png?size=64" width="64" height="64" alt="overtrue"/></a>
  <a href="https://github.com/FaiChou" title="FaiChou"><img src="https://github.com/FaiChou.png?size=64" width="64" height="64" alt="FaiChou"/></a>
  <a href="https://github.com/xantiagoma" title="xantiagoma"><img src="https://github.com/xantiagoma.png?size=64" width="64" height="64" alt="xantiagoma"/></a>
  <a href="https://github.com/sineld" title="sineld"><img src="https://github.com/sineld.png?size=64" width="64" height="64" alt="sineld"/></a>
  <a href="https://github.com/shiqkuangsan" title="shiqkuangsan"><img src="https://github.com/shiqkuangsan.png?size=64" width="64" height="64" alt="shiqkuangsan"/></a>
  <a href="https://github.com/byteoxo" title="byteoxo"><img src="https://github.com/byteoxo.png?size=64" width="64" height="64" alt="byteoxo"/></a>
  <a href="https://github.com/allanmongej" title="allanmongej"><img src="https://github.com/allanmongej.png?size=64" width="64" height="64" alt="allanmongej"/></a>
  <a href="https://github.com/zunda-pixel" title="zunda-pixel"><img src="https://github.com/zunda-pixel.png?size=64" width="64" height="64" alt="zunda-pixel"/></a>
  <a href="https://github.com/xiispace" title="xiispace"><img src="https://github.com/xiispace.png?size=64" width="64" height="64" alt="xiispace"/></a>
  <a href="https://github.com/ppantisawat" title="ppantisawat"><img src="https://github.com/ppantisawat.png?size=64" width="64" height="64" alt="ppantisawat"/></a>
  <a href="https://github.com/hcagricakir" title="hcagricakir"><img src="https://github.com/hcagricakir.png?size=64" width="64" height="64" alt="hcagricakir"/></a>
  <a href="https://github.com/nvti" title="nvti"><img src="https://github.com/nvti.png?size=64" width="64" height="64" alt="nvti"/></a>
  <a href="https://github.com/nguyenthuan155632" title="nguyenthuan155632"><img src="https://github.com/nguyenthuan155632.png?size=64" width="64" height="64" alt="nguyenthuan155632"/></a>
  <a href="https://github.com/LocNguyenHuu" title="LocNguyenHuu"><img src="https://github.com/LocNguyenHuu.png?size=64" width="64" height="64" alt="LocNguyenHuu"/></a>
  <a href="https://github.com/shubhank-saxena" title="shubhank-saxena"><img src="https://github.com/shubhank-saxena.png?size=64" width="64" height="64" alt="shubhank-saxena"/></a>
  <a href="https://github.com/samirmhsnv" title="samirmhsnv"><img src="https://github.com/samirmhsnv.png?size=64" width="64" height="64" alt="samirmhsnv"/></a>
  <a href="https://github.com/antoncazalet" title="antoncazalet"><img src="https://github.com/antoncazalet.png?size=64" width="64" height="64" alt="antoncazalet"/></a>
  <a href="https://github.com/subediparas5" title="subediparas5"><img src="https://github.com/subediparas5.png?size=64" width="64" height="64" alt="subediparas5"/></a>
  <a href="https://github.com/michel" title="michel"><img src="https://github.com/michel.png?size=64" width="64" height="64" alt="michel"/></a>
  <a href="https://github.com/luizvergennes" title="luizvergennes"><img src="https://github.com/luizvergennes.png?size=64" width="64" height="64" alt="luizvergennes"/></a>
  <a href="https://github.com/ilyaliao" title="ilyaliao"><img src="https://github.com/ilyaliao.png?size=64" width="64" height="64" alt="ilyaliao"/></a>
  <a href="https://github.com/I-chat" title="I-chat"><img src="https://github.com/I-chat.png?size=64" width="64" height="64" alt="I-chat"/></a>
  <a href="https://github.com/imhuytq" title="imhuytq"><img src="https://github.com/imhuytq.png?size=64" width="64" height="64" alt="imhuytq"/></a>
  <a href="https://github.com/codex" title="codex"><img src="https://github.com/codex.png?size=64" width="64" height="64" alt="codex"/></a>
  <a href="https://github.com/claude" title="claude"><img src="https://github.com/claude.png?size=64" width="64" height="64" alt="claude"/></a>
  <a href="https://github.com/brunorodmoreira" title="brunorodmoreira"><img src="https://github.com/brunorodmoreira.png?size=64" width="64" height="64" alt="brunorodmoreira"/></a>
</p>

See [CONTRIBUTORS.md](CONTRIBUTORS.md) for the full generated list and how to refresh it.
<!-- contributors:end -->

## Contributing

Read [`CONTRIBUTING.md`](CONTRIBUTING.md) and the rules in [`AGENTS.md`](AGENTS.md). Pull requests for current development target the `main` branch and require all applicable checks before merging.

## Changelog

Published release notes are in [`CHANGELOG.md`](CHANGELOG.md). Unreleased user-facing changes have fragments under [`changelog.d/`](changelog.d/).

## License

BookiE is licensed under the [GNU Affero General Public License v3.0 or later](LICENSE).
