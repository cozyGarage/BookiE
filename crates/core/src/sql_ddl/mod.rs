//! DDL string builders for CREATE / ALTER / DROP TABLE, CREATE / DROP
//! INDEX, ADD / DROP FOREIGN KEY across MySQL + Postgres + SQLite.
//!
//! Pure SQL-string construction; no async, no I/O. Mirrors the
//! parameterised-by-`driver_id` style of `sql_dialect.rs`. All
//! identifier quoting goes through `sql_dialect::quote_ident`; type
//! names interpolate raw because they're a syntax category, not a
//! string-literal category — the worst case is a driver syntax error,
//! never injection.
//!
//! Statement ordering for a multi-op materialize() is handled by the
//! caller (the StructureChangeTracker). Each builder produces one
//! statement at a time; the caller composes them.

mod catalog;
mod column;
mod diff;
mod index_fk;
mod review;
mod sequence;
mod table;
mod types;

#[cfg(test)]
mod alter_type_using_tests;
#[cfg(test)]
mod catalog_tests;
#[cfg(test)]
mod clause_tests;
#[cfg(test)]
mod collation_tests;
#[cfg(test)]
mod comment_tests;
#[cfg(test)]
mod default_collation_tests;
#[cfg(test)]
mod default_tests;
#[cfg(test)]
mod diff_replacement_tests;
#[cfg(test)]
mod rename_order_tests;
#[cfg(test)]
mod review_tests;
#[cfg(test)]
mod sequence_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod truncate_tests;

pub use catalog::{
    build_create_database, build_create_schema, build_drop_database, build_drop_schema, protects_database,
    protects_schema, supports_create_database, supports_create_schema, supports_drop_database, supports_drop_schema,
};
pub use column::{build_add_column, build_alter_column, build_drop_column, build_rename_column, build_reorder_column};
pub use diff::{TableState, diff_to_ops, materialize_ops};
pub use index_fk::{
    build_add_foreign_key, build_create_index, build_drop_constraint, build_drop_foreign_key, build_drop_index,
};
pub use review::{DestructiveChange, review_changes};
pub use sequence::build_restart_sequence;
pub use table::{
    CreateTableOptions, build_create_table, build_create_table_with_default_collation,
    build_create_table_with_table_comment, build_drop_table, build_rename_table, build_table_comment,
    build_truncate_table, mysql_table_comment_option, supports_table_comment,
};
pub use types::{
    BuildDdlError, ColumnCommentCapability, CommentPlacement, DraftColumn, StructureOp, column_comment_capability,
    column_comment_placement, identifiers_fold_case, supported_fk_actions,
};
