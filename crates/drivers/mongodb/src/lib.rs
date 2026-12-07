use std::collections::{BTreeMap, BinaryHeap};
use std::time::Duration;

mod codec;
mod error;
mod shell;
mod update;

use async_trait::async_trait;
use codec::{
    bson_to_value, columns_from_docs, columns_from_types, document_to_row_into, merge_page_types, observe_bson_type,
    serde_json_to_document,
};
use error::{map_mongo_connect_error, map_mongo_error};
use futures::TryStreamExt;
use mongodb::bson::{Document, doc};
use mongodb::options::{ClientOptions, Tls, TlsOptions};
use mongodb::{Client, Database};
use secrecy::ExposeSecret;
use shell::{
    AggregateQuery, FindQuery, parse_aggregate_shell, parse_delete_many, parse_drop_table_sql, parse_find_shell,
    parse_insert_one,
};
use update::{parse_browse_page_select, parse_keyed_delete, parse_keyed_update, parse_keyed_value_select};

use bookie_core::{
    CATALOG_OBJECT_LIMIT, CatalogListing, ColumnInfo, ConnectOptions, Connection, DataModel, DatabaseDriver,
    DriverError, DriverValueInputCapabilities, ExecResult, MAX_QUERY_RESULT_BYTES, MAX_QUERY_RESULT_CELLS,
    MAX_QUERY_ROWS, OperationControl, QueryResult, QueryResultBudget, QueryRows, TableInfo, Value, run_controlled,
};

pub struct MongodbDriver;

/// Validate text using BSON Decimal128's range and return its exact canonical text.
/// The app uses this when Rust's narrower `Decimal` parser cannot represent an edit.
pub fn canonical_decimal128_text(text: &str) -> Result<String, DriverError> {
    text.parse::<mongodb::bson::Decimal128>()
        .map(|value| value.to_string())
        .map_err(|error| DriverError::Unsupported(format!("invalid MongoDB Decimal128 value: {error}")))
}

pub fn relaxed_extended_json_for_display(value: &serde_json::Value) -> Option<serde_json::Value> {
    codec::relaxed_extended_json_for_display(value)
}

#[async_trait]
impl DatabaseDriver for MongodbDriver {
    fn value_input_capabilities(&self) -> DriverValueInputCapabilities {
        DriverValueInputCapabilities {
            typed_integer_widths: true,
            canonical_decimal_input: Some(|text| canonical_decimal128_text(text).ok()),
            millisecond_date_precision: true,
            ..DriverValueInputCapabilities::default()
        }
    }

    fn supports_database_listing(&self) -> bool {
        true
    }

    fn id(&self) -> &'static str {
        "mongodb"
    }

    fn display_name(&self) -> &'static str {
        "MongoDB"
    }

    fn data_model(&self) -> DataModel {
        DataModel::Document
    }

    fn default_port(&self) -> u16 {
        27017
    }

    fn default_database(&self) -> &'static str {
        "test"
    }

    fn default_username(&self) -> &'static str {
        ""
    }

    async fn connect(&self, opts: ConnectOptions) -> Result<Box<dyn Connection>, DriverError> {
        opts.tls.reject_unsupported_fingerprint()?;
        let verifies_cert = opts.tls.mode.verifies_cert();
        let client_opts = build_client_options(&opts).await?;
        let client = Client::with_options(client_opts).map_err(|err| map_mongo_connect_error(err, verifies_cert))?;
        let database_name = if opts.database.is_empty() {
            "test".into()
        } else {
            opts.database
        };
        client
            .database("admin")
            .run_command(doc! { "ping": 1 })
            .await
            .map_err(|err| map_mongo_connect_error(err, verifies_cert))?;
        Ok(Box::new(MongodbConnection { client, database_name }))
    }
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const METADATA_SAMPLE_SIZE: i64 = 128;
const METADATA_SAMPLE_BATCH_SIZE: u32 = 16;
const METADATA_SAMPLE_MAX_FIELDS: usize = 4096;
const METADATA_SAMPLE_MAX_FIELD_NAME_BYTES: usize = 1024 * 1024;

async fn build_client_options(opts: &ConnectOptions) -> Result<ClientOptions, DriverError> {
    let host = uri_host(&opts.host)?;
    let scheme = "mongodb";
    let password = opts.password.expose_secret();
    let auth = secrecy::SecretString::from(if !opts.username.is_empty() {
        format!("{}:{}@", encode_uri(&opts.username), encode_uri(password))
    } else {
        String::new()
    });
    let db_path = if opts.database.is_empty() {
        String::new()
    } else {
        format!("/{}", encode_uri(&opts.database))
    };
    let auth_source = match opts.auth_source.as_deref().filter(|source| !source.is_empty()) {
        Some(source) if db_path.is_empty() => format!("/?authSource={}", encode_uri(source)),
        Some(source) => format!("?authSource={}", encode_uri(source)),
        None => String::new(),
    };
    let uri = secrecy::SecretString::from(format!(
        "{scheme}://{}{host}:{}{db_path}{auth_source}",
        auth.expose_secret(),
        opts.port
    ));
    let mut client_opts = ClientOptions::parse(uri.expose_secret())
        .await
        .map_err(map_mongo_error)?;
    client_opts.app_name = Some("BookiE".into());
    client_opts.tls = Some(tls_for(&opts.tls, opts.service_address().0));
    client_opts.connect_timeout = Some(CONNECT_TIMEOUT);
    client_opts.server_selection_timeout = Some(CONNECT_TIMEOUT);
    // Every saved connection names exactly one host. Without this, SDAM
    // topology discovery can pick up a replica set member's advertised
    // hostname and try to redial it directly, bypassing the SSH tunnel
    // or reaching a host the client can't resolve.
    client_opts.direct_connection = Some(true);
    Ok(client_opts)
}

fn uri_host(host: &str) -> Result<String, DriverError> {
    bookie_core::uri_host(host).ok_or_else(|| DriverError::Unsupported("invalid MongoDB host".into()))
}

fn encode_uri(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Map the shared TLS modes onto what the rustls-backed MongoDB driver can
/// express. It has no CA-only mode, so `VerifyCa` verifies the hostname too,
/// which is stricter than requested and never weaker.
///
/// `service_host` is the database's own hostname, which is what the
/// certificate was issued for. The dial address can instead be an SSH
/// tunnel's `127.0.0.1`, so the verifier is pinned to `service_host` rather
/// than left to derive a name from the dial address.
fn tls_for(config: &bookie_core::TlsConfig, service_host: &str) -> Tls {
    use bookie_core::TlsMode;
    if config.mode == TlsMode::Disabled {
        return Tls::Disabled;
    }
    let mut options = TlsOptions::default();
    if let Some(path) = &config.root_cert {
        options.ca_file_path = Some(path.clone());
    }
    if !config.mode.verifies_cert() {
        options.allow_invalid_certificates = Some(true);
    }
    options.verify_hostname = Some(service_host.to_string());
    Tls::Enabled(options)
}

struct MongodbConnection {
    client: Client,
    database_name: String,
}

fn bounded_document_rows(docs: &[Document], columns: &[ColumnInfo]) -> (QueryRows, bool) {
    let mut rows = QueryRows::with_capacity(docs.len().min(1024), 0);
    let mut decoded = Vec::with_capacity(columns.len());
    let mut budget = QueryResultBudget::default();
    for doc in docs {
        decoded.clear();
        document_to_row_into(doc, columns, &mut decoded);
        if !budget.admit(&decoded) {
            return (rows, true);
        }
        rows.push_row(&mut decoded);
    }
    (rows, false)
}

async fn observe_sample<S>(mut sample: S) -> Result<BTreeMap<String, String>, DriverError>
where
    S: futures::Stream<Item = Result<Document, mongodb::error::Error>> + Unpin,
{
    let mut types = BTreeMap::new();
    let mut field_name_bytes = 0;
    while let Some(doc) = sample.try_next().await.map_err(map_mongo_error)? {
        for (key, value) in &doc {
            observe_sample_field(&mut types, &mut field_name_bytes, key, value)?;
        }
    }
    Ok(types)
}

fn observe_sample_field(
    types: &mut BTreeMap<String, String>,
    field_name_bytes: &mut usize,
    key: &str,
    value: &mongodb::bson::Bson,
) -> Result<(), DriverError> {
    if !types.contains_key(key) {
        let next_field_name_bytes = field_name_bytes.saturating_add(key.len());
        if types.len() >= METADATA_SAMPLE_MAX_FIELDS || next_field_name_bytes > METADATA_SAMPLE_MAX_FIELD_NAME_BYTES {
            return Err(DriverError::Unsupported(format!(
                "MongoDB metadata sample exceeds the {}-field or {}-byte field-name limit",
                METADATA_SAMPLE_MAX_FIELDS, METADATA_SAMPLE_MAX_FIELD_NAME_BYTES
            )));
        }
        *field_name_bytes = next_field_name_bytes;
    }
    observe_bson_type(types, key, value);
    Ok(())
}

fn prepare_text_documents(
    collection: &str,
    documents: &[Vec<bookie_core::import::DocumentField<'_>>],
) -> Result<Vec<Document>, DriverError> {
    bookie_core::import::validate_document_batch(collection, documents)
        .map_err(|error| DriverError::Unsupported(error.to_string()))?;
    Ok(documents
        .iter()
        .map(|fields| {
            fields
                .iter()
                .map(|field| {
                    let value = field.value.map_or(mongodb::bson::Bson::Null, |value| {
                        mongodb::bson::Bson::String(value.to_owned())
                    });
                    (field.name.to_owned(), value)
                })
                .collect()
        })
        .collect())
}

fn map_document_import_error(error: mongodb::error::Error, row_count: usize) -> DriverError {
    let index = match &*error.kind {
        mongodb::error::ErrorKind::InsertMany(failure) if failure.write_concern_error.is_none() => failure
            .write_errors
            .as_deref()
            .filter(|errors| errors.len() == 1)
            .map(|errors| errors[0].index),
        _ => None,
    };
    let Some(index) = index.filter(|index| *index < row_count) else {
        return DriverError::OperationOutcomeUnknown {
            source: Box::new(DriverError::Internal("document import failed after dispatch".into())),
        };
    };
    let error = DriverError::query("MongoDB rejected a document during import");
    if index == 0 {
        error
    } else {
        DriverError::PartiallyApplied {
            statement_index: index,
            source: Box::new(error),
        }
    }
}

impl MongodbConnection {
    fn db(&self) -> Database {
        self.client.database(&self.database_name)
    }

    async fn database_names(&self) -> Result<Vec<String>, DriverError> {
        self.client.list_database_names().await.map_err(map_mongo_error)
    }

    async fn columns_and_page(
        &self,
        table: &str,
        page: Option<(u64, u64)>,
        known_columns: Option<&[ColumnInfo]>,
    ) -> Result<(Vec<ColumnInfo>, Vec<Document>, bool), DriverError> {
        let coll = self.db().collection::<Document>(table);
        let mut page_docs = Vec::new();
        let mut truncated = false;
        if let Some((offset, limit)) = page.filter(|(_, limit)| *limit > 0) {
            let limit = i64::try_from(limit)
                .map_err(|_| DriverError::Unsupported("MongoDB page size exceeds the server range".into()))?;
            let cursor = coll
                .find(doc! {})
                .sort(doc! { "_id": 1 })
                .skip(offset)
                .limit(limit)
                .await
                .map_err(map_mongo_error)?;
            (page_docs, truncated) = collect_bounded(cursor).await?;
        }
        let mut columns = match known_columns {
            Some(columns) => columns.to_vec(),
            None => {
                let cursor = coll
                    .find(doc! {})
                    .sort(doc! { "_id": 1 })
                    .limit(METADATA_SAMPLE_SIZE)
                    .batch_size(METADATA_SAMPLE_BATCH_SIZE)
                    .await
                    .map_err(map_mongo_error)?;
                let mut types = observe_sample(cursor).await?;
                types.entry("_id".into()).or_insert_with(|| "ObjectId".into());
                columns_from_types(types)
            }
        };
        merge_page_types(&mut columns, &page_docs);
        Ok((columns, page_docs, truncated))
    }
}

async fn collect_bounded(mut cursor: mongodb::Cursor<Document>) -> Result<(Vec<Document>, bool), DriverError> {
    let mut docs = Vec::new();
    let mut source_bytes = 0usize;
    let mut source_cells = 0usize;
    while let Some(doc) = cursor.try_next().await.map_err(map_mongo_error)? {
        let size = mongodb::bson::to_vec(&doc)
            .map_err(|_| DriverError::Internal("failed to size BSON result".into()))?
            .len();
        let cells = source_cells.saturating_add(doc.len());
        if docs.len() >= MAX_QUERY_ROWS
            || source_bytes.saturating_add(size) > MAX_QUERY_RESULT_BYTES
            || cells > MAX_QUERY_RESULT_CELLS
        {
            return Ok((docs, true));
        }
        source_bytes += size;
        source_cells = cells;
        docs.push(doc);
    }
    Ok((docs, false))
}

fn query_result_for_docs(columns: Vec<ColumnInfo>, docs: &[Document], truncated: bool) -> QueryResult {
    let (rows, row_truncated) = bounded_document_rows(docs, &columns);
    QueryResult {
        columns,
        rows,
        truncated: truncated || row_truncated,
    }
}

async fn bounded_collection_names<S>(
    mut cursor: S,
    database: &str,
    limit: usize,
) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError>
where
    S: futures::TryStream<Ok = Document, Error = mongodb::error::Error> + Unpin,
{
    let mut names = BinaryHeap::new();
    let mut truncated = false;
    while let Some(document) = cursor.try_next().await.map_err(map_mongo_error)? {
        let name = document
            .get_str("name")
            .map_err(|_| DriverError::Internal("missing collection name".into()))?;
        if names.len() < limit {
            names.push(name.to_owned());
        } else {
            truncated = true;
            if names.peek().is_some_and(|largest: &String| name < largest.as_str()) {
                names.pop();
                names.push(name.to_owned());
            }
        }
    }
    Ok(bookie_core::CatalogListing {
        items: names
            .into_sorted_vec()
            .into_iter()
            .map(|name| TableInfo {
                schema: Some(database.to_owned()),
                name,
            })
            .collect(),
        truncated,
    })
}

fn bounded_database_names(mut names: Vec<String>, limit: usize) -> CatalogListing<String> {
    names.retain(|name| !matches!(name.as_str(), "admin" | "local" | "config"));
    let truncated = names.len() > limit;
    if truncated {
        names.select_nth_unstable(limit);
        names.truncate(limit);
    }
    names.sort_unstable();
    CatalogListing {
        items: names,
        truncated,
    }
}

#[async_trait]
impl Connection for MongodbConnection {
    async fn list_databases(&self) -> Result<Vec<String>, DriverError> {
        let mut names = self.database_names().await?;
        names.retain(|name| !matches!(name.as_str(), "admin" | "local" | "config"));
        names.sort_unstable();
        Ok(names)
    }

    async fn list_databases_bounded_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<CatalogListing<String>, DriverError> {
        let names = run_controlled(async { self.database_names().await }, control).await?;
        Ok(bounded_database_names(names, CATALOG_OBJECT_LIMIT))
    }

    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        let names = self.db().list_collection_names().await.map_err(map_mongo_error)?;
        let mut tables: Vec<TableInfo> = names
            .into_iter()
            .map(|name| TableInfo {
                schema: Some(self.database_name.clone()),
                name,
            })
            .collect();
        tables.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(tables)
    }

    async fn list_tables_bounded_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        self.list_tables_excluding_bounded_controlled(&[], control).await
    }

    async fn list_tables_for_schema_bounded_controlled(
        &self,
        schema: &str,
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        if schema != self.database_name.as_str() {
            return Ok(bookie_core::CatalogListing {
                items: Vec::new(),
                truncated: false,
            });
        }
        self.list_tables_bounded_controlled(control).await
    }

    async fn list_tables_excluding_bounded_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        if schemas.iter().any(|schema| schema == &self.database_name) {
            return Ok(bookie_core::CatalogListing {
                items: Vec::new(),
                truncated: false,
            });
        }
        run_controlled(
            async {
                let cursor = self
                    .db()
                    .run_cursor_command(doc! { "listCollections": 1, "nameOnly": true, "cursor": { "batchSize": 128 } })
                    .await
                    .map_err(map_mongo_error)?;
                bounded_collection_names(cursor, &self.database_name, bookie_core::CATALOG_OBJECT_LIMIT).await
            },
            control,
        )
        .await
    }

    async fn fetch_columns(&self, _schema: Option<&str>, table: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        self.columns_and_page(table, None, None)
            .await
            .map(|(columns, _, _)| columns)
    }

    async fn fetch_rows(
        &self,
        _schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
    ) -> Result<QueryResult, DriverError> {
        let (columns, docs, truncated) = self.columns_and_page(table, Some((offset, limit)), None).await?;
        Ok(query_result_for_docs(columns, &docs, truncated))
    }

    async fn fetch_rows_with_columns(
        &self,
        _schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
        columns: &[ColumnInfo],
    ) -> Result<QueryResult, DriverError> {
        let (columns, docs, truncated) = self
            .columns_and_page(table, Some((offset, limit)), Some(columns))
            .await?;
        Ok(query_result_for_docs(columns, &docs, truncated))
    }

    async fn fetch_rows_with_columns_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
        columns: &[ColumnInfo],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        run_controlled(
            self.fetch_rows_with_columns(schema, table, offset, limit, columns),
            control,
        )
        .await
    }

    async fn query(&self, sql: &str) -> Result<QueryResult, DriverError> {
        let trimmed = sql.trim();
        if let Some(parsed) = parse_find_shell(trimmed) {
            return self.run_find(parsed).await;
        }
        if let Some(parsed) = parse_aggregate_shell(trimmed) {
            return self.run_aggregate(parsed).await;
        }
        if trimmed.starts_with('{') {
            let filter: Document = mongodb::bson::from_slice(trimmed.as_bytes())
                .or_else(|_| serde_json_to_document(trimmed))
                .map_err(|e| DriverError::Query {
                    message: format!("invalid MongoDB filter JSON: {e}"),
                    sqlstate: None,
                    position: None,
                    hint: None,
                })?;
            let mut collections = self.list_tables().await?.into_iter();
            let (Some(only), None) = (collections.next(), collections.next()) else {
                return Err(DriverError::Query {
                    message: "a bare JSON filter needs a database with exactly one collection; write db.<collection>.find({...})"
                        .into(),
                    sqlstate: None,
                    position: None,
                    hint: None,
                });
            };
            let coll_name = only.name;
            return self
                .run_find(FindQuery {
                    collection: coll_name,
                    filter,
                    skip: 0,
                    limit: MAX_QUERY_ROWS as i64,
                    sort: Document::new(),
                })
                .await;
        }
        Err(DriverError::Unsupported(format!(
            "MongoDB driver accepts db.collection.find(...) / aggregate(...) or JSON filter; got: {trimmed}"
        )))
    }

    async fn query_params(&self, sql: &str, params: &[Value]) -> Result<QueryResult, DriverError> {
        if let Some(page) = parse_browse_page_select(sql, params, &self.database_name)? {
            let filter = match page.key {
                Some(key) => {
                    let cursor = doc! { "$expr": { "$gt": ["$_id", { "$literal": key }] } };
                    if page.filter.is_empty() {
                        cursor
                    } else {
                        doc! { "$and": [page.filter, cursor] }
                    }
                }
                None => page.filter,
            };
            return self
                .run_find(FindQuery {
                    collection: page.collection,
                    filter,
                    skip: page.offset,
                    limit: page.limit,
                    sort: page.sort,
                })
                .await;
        }
        if params.is_empty() {
            return self.query(sql).await;
        }
        let Some(query) = parse_keyed_value_select(sql, params, &self.database_name)? else {
            return Err(DriverError::Unsupported(
                "MongoDB bound reads support a single selected value by _id".into(),
            ));
        };
        self.run_keyed_value_select(query).await
    }

    async fn insert_text_documents_controlled(
        &self,
        collection: &str,
        documents: &[Vec<bookie_core::import::DocumentField<'_>>],
        control: &OperationControl,
    ) -> Result<u64, DriverError> {
        bookie_core::check_pre_dispatch(control)?;
        let prepared = prepare_text_documents(collection, documents)?;
        let inserted = run_controlled(
            async {
                self.db()
                    .collection::<Document>(collection)
                    .insert_many(prepared)
                    .await
                    .map_err(|error| map_document_import_error(error, documents.len()))
            },
            control,
        )
        .await?;
        Ok(inserted.inserted_ids.len() as u64)
    }

    async fn execute(&self, sql: &str) -> Result<ExecResult, DriverError> {
        let trimmed = sql.trim();
        if let Some((coll, doc)) = parse_insert_one(trimmed) {
            self.db()
                .collection::<Document>(&coll)
                .insert_one(doc)
                .await
                .map_err(map_mongo_error)?;
            return Ok(ExecResult { rows_affected: 1 });
        }
        if let Some((coll, filter)) = parse_delete_many(trimmed) {
            let result = self
                .db()
                .collection::<Document>(&coll)
                .delete_many(filter)
                .await
                .map_err(map_mongo_error)?;
            return Ok(ExecResult {
                rows_affected: result.deleted_count,
            });
        }
        if let Some(coll) = parse_drop_table_sql(trimmed) {
            self.db()
                .collection::<Document>(&coll)
                .drop()
                .await
                .map_err(map_mongo_error)?;
            return Ok(ExecResult { rows_affected: 0 });
        }
        Err(DriverError::Unsupported(
            "MongoDB execute supports insertOne/deleteMany shell forms and DROP TABLE only in this MVP".into(),
        ))
    }

    async fn execute_params(&self, sql: &str, params: &[Value]) -> Result<ExecResult, DriverError> {
        if let Some(update) = parse_keyed_update(sql, params, &self.database_name)? {
            let result = self
                .db()
                .collection::<Document>(&update.collection)
                .update_one(update.filter, doc! { "$set": update.set })
                .await
                .map_err(map_mongo_error)?;
            return Ok(ExecResult {
                rows_affected: result.matched_count,
            });
        }
        if let Some(delete) = parse_keyed_delete(sql, params, &self.database_name)? {
            let result = self
                .db()
                .collection::<Document>(&delete.collection)
                .delete_one(delete.filter)
                .await
                .map_err(map_mongo_error)?;
            return Ok(ExecResult {
                rows_affected: result.deleted_count,
            });
        }
        if params.is_empty() {
            return self.execute(sql).await;
        }
        Err(DriverError::Unsupported(
            "MongoDB execute_params does not support bound parameters".into(),
        ))
    }

    async fn execute_in_transaction(&self, statements: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        let mut affected = Vec::with_capacity(statements.len());
        for (idx, (sql, params)) in statements.iter().enumerate() {
            match self.execute_params(sql, params).await {
                Ok(res) => affected.push(res.rows_affected),
                Err(e) => {
                    return Err(DriverError::non_atomic_batch_failure(idx, e));
                }
            }
        }
        Ok(affected)
    }

    async fn ping(&self) -> Result<(), DriverError> {
        self.client
            .database("admin")
            .run_command(doc! { "ping": 1 })
            .await
            .map_err(map_mongo_error)?;
        Ok(())
    }

    async fn server_version(&self) -> Result<Option<String>, DriverError> {
        let reply = self
            .client
            .database("admin")
            .run_command(doc! { "buildInfo": 1 })
            .await
            .map_err(map_mongo_error)?;
        let version = reply.get_str("version").ok().map(|v| format!("MongoDB {v}"));
        Ok(version)
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

impl MongodbConnection {
    async fn run_keyed_value_select(&self, query: update::KeyedValueSelect) -> Result<QueryResult, DriverError> {
        let mut cursor = self
            .db()
            .collection::<Document>(&query.collection)
            .find(doc! { "_id": query.key })
            .projection(doc! { &query.column: 1 })
            .limit(2)
            .await
            .map_err(map_mongo_error)?;
        let mut docs = Vec::new();
        while docs.len() < 2 {
            let Some(document) = cursor.try_next().await.map_err(map_mongo_error)? else {
                break;
            };
            docs.push(document);
        }
        let data_type = docs
            .first()
            .and_then(|document| document.get(&query.column))
            .map(codec::bson_type_name)
            .unwrap_or_else(|| "unknown".into());
        let columns = vec![ColumnInfo {
            name: query.column.clone(),
            data_type,
            nullable: true,
            primary_key: false,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: None,
            enum_type: None,
            domain_type: None,
        }];
        let rows = docs
            .iter()
            .map(|document| {
                let value = document.get(&query.column).ok_or_else(|| DriverError::Query {
                    message: "MongoDB value field is missing".into(),
                    sqlstate: None,
                    position: None,
                    hint: None,
                })?;
                Ok(vec![bson_to_value(value)])
            })
            .collect::<Result<Vec<_>, DriverError>>()?;
        Ok(QueryResult {
            columns,
            rows: rows.into(),
            truncated: docs.len() > 1,
        })
    }

    async fn run_find(&self, q: FindQuery) -> Result<QueryResult, DriverError> {
        let (mut columns, _, _) = self.columns_and_page(&q.collection, None, None).await?;
        let coll = self.db().collection::<Document>(&q.collection);
        let mut find = coll.find(q.filter).skip(q.skip).limit(q.limit);
        if !q.sort.is_empty() {
            find = find.sort(q.sort);
        }
        let cursor = find.await.map_err(map_mongo_error)?;
        let (docs, truncated) = collect_bounded(cursor).await?;
        merge_page_types(&mut columns, &docs);
        let (rows, row_truncated) = bounded_document_rows(&docs, &columns);
        Ok(QueryResult {
            columns,
            rows,
            truncated: truncated || row_truncated,
        })
    }

    async fn run_aggregate(&self, q: AggregateQuery) -> Result<QueryResult, DriverError> {
        let coll = self.db().collection::<Document>(&q.collection);
        let cursor = coll.aggregate(q.pipeline).await.map_err(map_mongo_error)?;
        let (docs, truncated) = collect_bounded(cursor).await?;
        let columns = columns_from_docs(&docs);
        let (rows, row_truncated) = bounded_document_rows(&docs, &columns);
        Ok(QueryResult {
            columns,
            rows,
            truncated: truncated || row_truncated,
        })
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
