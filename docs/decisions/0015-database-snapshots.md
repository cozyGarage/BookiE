# 0015: Database snapshots and restore

- **Status**: Accepted
- **Date**: 2026-10-08
- **Implementation**: PostgreSQL has a template-copy driver session, capability declaration and preflight, plus a bounded local catalog and durable operation-intent store. `ReadSessionStore` exposes guarded list/create/restore/delete operations; PostgreSQL restore stages and verifies the target, keeps the replaced database as a safety copy, and refreshes the service catalog after reconnect. GPUI exposes the PostgreSQL lifecycle and a recovery review that reconciles only outcomes confirmed by durable intent and exact server inventory. A failed saved PostgreSQL profile can open a recovery-only connection to a maintenance database when the configured target is unavailable. The connection retains the original target identity, is read-only, does not create a normal session or catalog, and cannot retry or repair database work. Ambiguous dispatched states remain pending and require manual review. #547 remains open for native acceptance, SQL Server support, and SQLite/DuckDB file copies. PostgreSQL logical backup and restore exist separately under [ADR 0019](0019-database-tooling-without-sidecars.md); they do not provide this snapshot lifecycle.

## Context

Analysts want to try changes on real data and go back if the result is wrong, without writing SQL or managing dump files. The managed lifecycle is implemented for PostgreSQL in GPUI: users can take, list, restore and delete named snapshots. PostgreSQL logical backup and restore are available separately through `pg_dump` and `pg_restore` (ADR 0019), but that file-based workflow does not provide a managed snapshot inventory or one-click rollback. Row exports and connection bundles do not provide this lifecycle either. Each engine offers a different native mechanism, and most need privileges an analyst account may lack. The broader issue remains open until the other planned engines and acceptance work are complete.

## Decision

The feature is a per-connection **Snapshots** panel: take a snapshot, list snapshots, restore one, and delete one. GPUI currently provides this workflow for PostgreSQL. Other engines remain unavailable until their own implementation and contract tests pass. The user never types SQL.

1. **Capability per engine.** `DatabaseDriver::snapshot_support()` in `core` reports `Unsupported`, `TemplateCopy`, `NativeSnapshot` or `FileCopy`. PostgreSQL declares `TemplateCopy`; other drivers remain unsupported. The GPUI panel is offered only for a driver that declares snapshot support, and a preflight check explains missing privileges or other blockers.

   - PostgreSQL, `TemplateCopy`: create the snapshot with `CREATE DATABASE <name> TEMPLATE <db>` from the maintenance database. PostgreSQL requires no other session to be connected to the source, so BookiE releases its own pool first and refuses when other sessions remain. A database-scoped advisory lock serializes snapshot creation and restore safety-copy creation across BookiE clients; both recheck the five-object limit against server inventory while holding it.
   - **PostgreSQL metadata is part of the snapshot contract.** `CREATE DATABASE ... TEMPLATE` does not copy the database owner, database-level ACLs or database settings. A snapshot therefore needs a versioned, durable metadata record for the source owner, database-level grants (including grant options), `ALTER DATABASE ... SET` settings and `ALTER ROLE ... IN DATABASE ... SET` settings. Object-level grants and database contents are part of the template copy. Restore preflights every referenced role and the authority to reapply this metadata, then restores it to the replacement database before reconnecting. If the record is missing, invalid or cannot be applied, restore must stop before replacing the live database. The record must remain discoverable after an app restart and must not overwrite user-owned comments or objects.
   - SQL Server, `NativeSnapshot`: use `CREATE DATABASE … AS SNAPSHOT OF` with one sparse file per data file, then restore with `RESTORE DATABASE … FROM DATABASE_SNAPSHOT`. This is limited to supported editions, and restore requires that no other snapshot of the database exists.
   - SQLite and DuckDB, `FileCopy`: make a consistent copy of the database file; SQLite uses `VACUUM INTO`.
   - MySQL, ClickHouse, MongoDB and Redis: unsupported until a tested design exists.
2. **Names are generated.** The driver generates and validates names using a source-derived slug, a stable database-identity digest, an object-kind code, a UTC timestamp and a short operation ID. A user label is stored separately and never enters SQL.
3. **Restore keeps a safety copy.** PostgreSQL restore renames the current database aside, creates it again from the snapshot, reconnects, and drops the aside copy only after the user confirms. SQL Server restore is a native operation and is preceded by a confirm dialog naming what will be replaced.
4. **Guarded and audited.** Each snapshot, restore and delete runs as one administrative operation through `PolicyGuard`: refused on read-only connections and for agent principals, approval required where the environment's rules ask for it, an ADR 0010 intent written before and an outcome after, with no database names, paths or secrets in events. Recovery review is a separate audited read operation, refused for agents, allowed on read-only profiles, and requires no approval. It updates local records only when the durable phase and server inventory confirm the outcome. Ambiguous operations remain pending. Long operations carry an `OperationControl` (ADR 0005).
5. **Bounded.** A per-database snapshot limit of 5, a size estimate shown before taking a snapshot, and no automatic retention: deleting is explicit.

## Rationale

Engine-native mechanisms are the intended way to keep named server-side snapshots and restore them quickly. Generated names, one guarded operation per action and a safety copy on restore keep a destructive feature usable by people who do not read SQL.

## Consequences

- Privileges: `CREATEDB` on PostgreSQL, `CREATE DATABASE` and edition support on SQL Server. Accounts without them see why the panel is unavailable.
- A PostgreSQL snapshot or restore briefly disconnects BookiE from the source database and fails while other clients are connected.
- PostgreSQL restore preserves the database owner, database-level ACLs (including grant options), database-scoped settings and role-in-database settings captured when the snapshot was taken. Restoring requires the referenced roles to still exist and the restore principal to have authority to reapply them; missing roles or insufficient privilege cause a refusal before the live database is replaced. Cluster-wide role membership is not part of a database snapshot.
- Snapshots use server disk space; SQL Server snapshot files grow as the source changes.
- Each engine needs Docker contract tests that change data after a snapshot, restore, and compare the native rows with the snapshot state, plus refusal tests for read-only connections, missing privileges and other sessions. PostgreSQL tests also change owner, database grants, database-scoped settings and role-in-database settings after taking a snapshot, then verify restore returns the captured metadata; a missing referenced role or invalid metadata record must refuse before changing the live database.

## Alternatives considered

- Portable logical dumps such as `pg_dump`: they create archive files and require client tools. [ADR 0019](0019-database-tooling-without-sidecars.md) implements PostgreSQL backup and restore with optional user-installed tools; that file-based workflow does not provide the managed snapshot lifecycle described here.
- Row exports as snapshots: not a database state (no schema objects, sequences or constraints) and subject to the ADR 0014 snapshot rule.
- Transactions or savepoints: only last as long as one session and cannot cover DDL on MySQL; useful for one experiment, not a saved state.
