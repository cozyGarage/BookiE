use super::*;

#[derive(Debug)]
pub enum RunMessage {
    Run,
    SessionAction {
        session_id: Uuid,
        commit: bool,
    },
    RunWithParameters {
        sql: String,
        anchor: Option<SourceAnchor>,
        planned: PlannedStatements,
        values: std::collections::HashMap<String, bookie_core::Value>,
    },
    Cancel,
    RunWithLongerTimeout,
    RunAtCursor,
    Explain,
    ShowTemporaryTable {
        schema: Option<String>,
        name: String,
    },
}

#[derive(Debug, Clone)]
pub struct StatementOutcome {
    pub identity: StatementIdentity,
    pub sql_preview: String,
    pub sql: String,
    pub elapsed_ms: u128,
    pub kind: StatementOutcomeKind,
    pub pinned: bool,
    pub detail: super::outcome_detail::OutcomeDetail,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct StatementIdentity {
    pub statement_index: usize,
    pub digest: [u8; 32],
}

#[derive(Debug, Clone)]
pub enum StatementOutcomeKind {
    Rows(Vec<std::sync::Arc<QueryResult>>),
    Streamed(Box<StreamedResult>),
    Error(StatementFailure),
    NotRun,
}

#[derive(Debug)]
pub enum SqlEditorInput {
    CatalogStatementSucceeded {
        origin: crate::services::catalog::CatalogOrigin,
        driver: String,
        sql: String,
    },
    Run(RunMessage),
    LexingRead {
        source: session_lexing::LexingSource,
        sql: String,
        anchor: Option<SourceAnchor>,
        result: Result<Option<bookie_core::sql_syntax::script::LexicalSettings>, String>,
    },
    LexingRefreshed {
        source: session_lexing::LexingSource,
        settings: Option<bookie_core::sql_syntax::script::LexicalSettings>,
    },
    FocusResultGrid,
    FocusEditor,
    TogglePin,
    NavigateError(error_navigation::ErrorTarget),
    Panel(bottom_panel::PanelAction),
    SplitToggled(bool),
    SchemaContextEdited,
    SchemaPrefixStopped {
        generation: u64,
        statement: String,
        message: String,
    },
    ShowOutcomes {
        generation: u64,
        outcomes: Vec<StatementOutcome>,
    },
    Stream(streaming::Input),
    #[cfg(test)]
    InjectStreamForTest {
        page: std::sync::Arc<QueryResult>,
        spool: bookie_app_services::stream_result_spool::StreamResultSpool,
    },
    FilterResults(Box<result_tools::FilterRequest>),
    FilterFinished(Box<result_tools::FilterDone>),
    SetCellsPlanned {
        result: Result<bookie_app_services::set_cells::SetCellsPlan, bookie_app_services::set_cells::SetCellsError>,
        generation: u64,
        run: u64,
    },
    OpenCompare,
    CompareResults(Box<result_compare::CompareRequest>),
    CompareFinished(Box<result_compare::CompareDone>),
    ShowCancelled(u64),
    ShowTimedOut {
        generation: u64,
        secs: u32,
    },
    InsertDroppedSql {
        request: DropRequest,
        text: String,
    },
    DroppedSqlFailed {
        request: DropRequest,
        message: String,
    },
    ReplaceQuery(String),
    Format,
    JumpStatement {
        forward: bool,
    },
    GoToLastEdit,
    ToggleBookmark,
    JumpBookmark {
        forward: bool,
        pane: super::EditorPane,
    },
    ClearBookmarks,
    ToggleLineComment,
    ToggleFold,
    InsertSnippet(String),
    UnfoldAll,
    ShowFind,
    Grid(GridMsg),
    SessionToggled(bool),
    SessionOpened {
        connection_id: Uuid,
        connection_identity: crate::services::database_service::ConnectionIdentity,
        session_id: Uuid,
        result: Result<session_mode::OpenedSession, String>,
    },
    ConnectionIdentityChanged,
    CompletionCatalogChanged(SchemaIndex),
    FetchCompletionColumns(Vec<String>),
    CompletionColumnsFetched {
        identity: crate::services::database_service::ConnectionIdentity,
        request: SchemaRequest,
        columns: Result<Vec<String>, ()>,
    },
    SessionState {
        session_id: Uuid,
        transaction_open: bool,
        usable: bool,
    },
    SessionEnd {
        session_id: Uuid,
        commit: bool,
    },
    SessionCommitFinished {
        session_id: Uuid,
        result: Result<bookie_core::SessionCommitOutcome, String>,
    },
    SessionRollbackFinished {
        session_id: Uuid,
        result: Result<(), String>,
    },
    TemporaryTablesLoaded {
        session_id: Uuid,
        result: Result<Vec<bookie_core::TableInfo>, String>,
    },
    PrepareForTeardown(tokio::sync::oneshot::Sender<Result<(), String>>),
    SessionTeardownFinished(Result<(), String>),
    EditColumnsFetched {
        run: u64,
        source: bookie_app_services::result_editability::SourceTable,
        columns: Result<Vec<bookie_core::ColumnInfo>, ()>,
    },
    ResultPendingCountChanged(usize),
    ResultChangedRows(Vec<crate::services::change_tracker::RowKey>),
    CommitResultEdits,
    DiscardResultEdits,
    PreviewResultEdits,
    ConfirmDiscardAndRun,
    ResultSaveCompleted(Uuid),
    ResultSaveFailed(Uuid, String),
    ResultFlashError(crate::services::change_tracker::StatementSource),
}

#[derive(Debug)]
pub enum SqlEditorOutput {
    CatalogChanged(crate::services::catalog::CatalogOrigin),
    TemporaryTablesChanged(Result<Vec<bookie_core::TableInfo>, String>),
    RunStateChanged(bool),
    QueryChanged(String),
    CopyToClipboard(String),
    ShowRowAsJson(String),
    ShowToast(String),
    ShowAlert {
        title: String,
        body: String,
    },
    DirtyChanged(bool),
    ExecuteTransaction {
        save_id: Uuid,
        statements: Vec<(String, Vec<bookie_core::Value>)>,
        sources: Vec<crate::services::change_tracker::StatementSource>,
    },
    ExportResults {
        result: std::sync::Arc<QueryResult>,
        name: String,
    },
    ExportStreamedResults(bookie_results::stream_export::StreamExportRequest),
}
