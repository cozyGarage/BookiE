#[cfg(test)]
extern crate self as bookie_core;
#[cfg(test)]
#[path = "../tests/support/parser_contract.rs"]
mod parser_contract;

mod activity;
pub mod atomic_file;
mod catalog;
mod commit;
mod connection;
mod database_snapshot;
mod driver;
mod error;
pub mod export;
pub mod filter;
pub mod import;
mod join_skeleton;
mod messagepack;
pub mod mongo_shell;
mod numeric_input;
mod object_write_capability;
mod operation;
mod pagination;
mod params;
mod pg_health;
mod protobuf_wire;
mod query;
mod query_rows;
pub mod redis_command;
mod registry;
mod routine;
mod server_message;
mod session;
pub mod sql_credentials;
pub mod sql_ddl;
pub mod sql_diagnostics;
pub mod sql_dialect;
pub mod sql_format;
pub mod sql_lex;
pub mod sql_literal;
pub mod sql_syntax;
mod sqlite_any_csv;
pub mod text_file;
mod tls;
mod transaction;
pub mod user_path;
mod value_search;
mod view_editability;

pub use activity::{ActivityQuery, ActivityUnsupported, activity_kinds, activity_sql, parse_session_id};
pub use catalog::{CATALOG_OBJECT_LIMIT, CatalogListing, CatalogObject, CatalogObjectKind};
pub use commit::{CommitResolution, CommitToken};
pub use connection::{
    AttachedDatabase, AuthMode, CollationInfo, ConnectOptions, Connection, MAX_COLLATIONS, SchemaTableMetadataVisitor,
    SocketOrigin, Transport, uri_host,
};
pub use database_snapshot::{
    DatabaseSnapshotDispatch, DatabaseSnapshotIdentity, DatabaseSnapshotInfo, DatabaseSnapshotMetadata,
    DatabaseSnapshotObjectKind, DatabaseSnapshotOperation, DatabaseSnapshotPreflight, DatabaseSnapshotSession,
    MAX_MANAGED_SNAPSHOTS_PER_DATABASE,
};
pub use driver::{
    ConnectionFormDefaults, DataModel, DatabaseDriver, DatabaseSnapshotSupport, DriverCapabilities, DriverMaturity,
    DriverValueInputCapabilities, EnumInputStyle, ImportUpsertStyle, connection_form_defaults,
    initial_connection_form_defaults,
};
pub use error::DriverError;
pub use filter::{
    BuildFilterError, Combinator, FilterOp, FilterRule, FilterSet, FilterValue, FilterValueKind, build_filter_where,
    cell_filter_rule, equality_rule, filter_value_kind,
};
pub use join_skeleton::{JoinSkeletonError, MAX_JOINS, join_skeleton};
pub use messagepack::{MAX_PAYLOAD_BYTES as MAX_MESSAGEPACK_BYTES, MessagePackError, decode_messagepack};
pub use numeric_input::{
    FloatInputError, is_numeric_input, parse_float_input, single_precision_as_f64, sqlite_affinity_decimal,
    sqlite_declared_type_has_numeric_affinity,
};
pub use object_write_capability::{ObjectWriteCapabilities, WriteCapability};
pub use operation::{
    CANCELLATION_DISPATCH_TIMEOUT, CANCELLATION_GRACE, CONTROL_SETUP_TIMEOUT, Interruption, OperationControl,
    check_pre_dispatch, run_cancellable_setup, run_controlled, run_controlled_setup, run_server_cancellable,
    run_server_cancellable_preserving_transaction_rollback,
};
pub use pagination::{
    KEYSET_OFFSET_THRESHOLD, KeysetError, keyset_before_where_clause, keyset_order_by, keyset_order_by_before,
    keyset_where_clause,
};
pub use params::{NamedParameters, ParameterKind, extract_named_parameters, parse_parameter_value};
pub use pg_health::{HEALTH_ROW_LIMIT, HealthReport, hidden_schemas_param};
pub use protobuf_wire::{MAX_PAYLOAD_BYTES as MAX_PROTOBUF_BYTES, ProtobufWireError, decode_protobuf_wire};
pub use query::{
    ColumnInfo, ExecResult, ForeignKeyInfo, InboundForeignKeyInfo, IndexInfo, MAX_QUERY_CURSOR_PAGE_ROWS,
    MAX_QUERY_RESULT_BYTES, MAX_QUERY_RESULT_CELLS, MAX_QUERY_ROWS, MAX_TABLE_SIZES, QualifiedTypeName, QueryCursorId,
    QueryCursorPage, QueryResult, QueryResultBatch, QueryResultBudget, TableInfo, TableSize, TransactionExecResult,
    Value, ValueSortKind, estimated_row_size, parse_partial, partial_value,
};
pub use query_rows::{QueryRowSet, QueryRows};
pub use registry::DriverRegistry;
pub use routine::{
    ROUTINE_DEFINITION_LIMIT_BYTES, RoutineDefinition, RoutineLookup, RoutineRef, cap_definition, cap_definition_marked,
};
pub use server_message::{
    MAX_SERVER_MESSAGE_CODE_BYTES, MAX_SERVER_MESSAGE_TEXT_BYTES, MAX_SERVER_MESSAGES, MAX_SERVER_MESSAGES_TOTAL_BYTES,
    MessageSeverity, ServerMessage, ServerMessages,
};
pub use session::{Session, SessionCommitOutcome};
pub use tls::{Environment, TlsConfig, TlsMode, error_chain_text, looks_like_tls_failure};
pub use transaction::Transaction;
pub use value_search::{SearchClause, SearchMode, search_clause};
pub use view_editability::ViewEditability;
