use std::{borrow::Cow, collections::BinaryHeap};

use crate::{bson::rawdoc, options::ClientOptions, Client};
use futures_util::future::BoxFuture;
use serde::Deserialize;

use crate::{
    bson::{doc, raw::RawArray, RawDocumentBuf},
    bson_compat::{cstr, CStr},
    cmap::{Command, RawCommandResponse, StreamDescription},
    db::options::ListDatabasesOptions,
    error::{Error, ErrorKind, Result},
    operation::{Base, BaseOperation, OperationImpl, Retryability, Wrapped, WrappedOperation},
    selection_criteria::{ReadPreference, SelectionCriteria},
};

use super::{append_options_to_raw_document, ResponseContext};

#[derive(Debug)]
pub(crate) struct ListDatabases {
    client: Client,
    name_only: bool,
    options: Option<ListDatabasesOptions>,
}

impl ListDatabases {
    pub fn new(client: Client, name_only: bool, options: Option<ListDatabasesOptions>) -> Self {
        ListDatabases {
            client,
            name_only,
            options,
        }
    }
}

impl BaseOperation for ListDatabases {
    type O = Vec<RawDocumentBuf>;

    const NAME: &'static CStr = cstr!("listDatabases");

    fn build(&mut self, _description: &StreamDescription) -> Result<Command> {
        let mut body = rawdoc! {
            Self::NAME: 1,
            "nameOnly": self.name_only
        };

        append_options_to_raw_document(&mut body, self.options.as_ref())?;

        Ok(Command::from_operation(self, body))
    }

    fn handle_response<'a>(
        &'a self,
        response: &'a RawCommandResponse,
        _context: ResponseContext<'a>,
    ) -> Result<Self::O> {
        let response: Response = response.body()?;
        Ok(response.databases)
    }

    fn selection_criteria(&self) -> super::Feature<&SelectionCriteria> {
        super::Feature::Set(&SelectionCriteria::ReadPreference(ReadPreference::Primary))
    }

    fn retryability(&self, options: &ClientOptions) -> Retryability {
        Retryability::read(options)
    }

    fn target(&self) -> super::OperationTarget {
        super::OperationTarget::admin(&self.client)
    }

    #[cfg(feature = "opentelemetry")]
    type Otel = crate::otel::Witness<Self>;
}

impl OperationImpl for ListDatabases {
    type Kind = Base;
}

#[cfg(feature = "opentelemetry")]
impl crate::otel::OtelInfoDefaults for ListDatabases {}

#[derive(Debug, Deserialize)]
pub(crate) struct Response {
    databases: Vec<RawDocumentBuf>,
}

#[derive(Deserialize)]
struct BorrowedResponse<'a> {
    #[serde(borrow)]
    databases: &'a RawArray,
}

pub(crate) struct SortedDatabasePrefix {
    pub(crate) operation: ListDatabases,
    pub(crate) limit: usize,
    pub(crate) include: fn(&str) -> bool,
}

impl OperationImpl for SortedDatabasePrefix {
    type Kind = Wrapped;
}

impl WrappedOperation for SortedDatabasePrefix {
    type Wrapped = ListDatabases;
    type O = (Vec<String>, bool);

    fn wrapped(&self) -> &ListDatabases {
        &self.operation
    }

    fn wrapped_mut(&mut self) -> &mut ListDatabases {
        &mut self.operation
    }

    fn handle_response<'a>(
        &'a self,
        response: Cow<'a, RawCommandResponse>,
        _context: ResponseContext<'a>,
    ) -> BoxFuture<'a, Result<Self::O>> {
        Box::pin(async move {
            let body: BorrowedResponse<'_> = response.body()?;
            sorted_prefix(body.databases, self.limit, self.include)
        })
    }

    #[cfg(feature = "opentelemetry")]
    type Otel = crate::otel::Witness<Self>;
}

fn invalid_catalog() -> Error {
    ErrorKind::InvalidResponse {
        message: "Expected a databases array containing string names".into(),
    }
    .into()
}

fn sorted_prefix(databases: &RawArray, limit: usize, include: fn(&str) -> bool) -> Result<(Vec<String>, bool)> {
    let mut names = BinaryHeap::new();
    let mut truncated = false;
    for entry in databases {
        let entry = entry.map_err(|_| invalid_catalog())?;
        let document = entry.as_document().ok_or_else(invalid_catalog)?;
        let name = document.get_str("name").map_err(|_| invalid_catalog())?;
        if !include(name) {
            continue;
        }
        if names.len() < limit {
            names.push(name);
        } else {
            truncated = true;
            if let Some(mut largest) = names.peek_mut() {
                if name < *largest {
                    *largest = name;
                }
            }
        }
    }
    Ok((
        names.into_sorted_vec().into_iter().map(str::to_owned).collect(),
        truncated,
    ))
}
