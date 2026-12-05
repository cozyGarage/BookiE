//! MCP server surface for BookiE.
//!
//! Token scopes and connection allowlists answer **who** and **which
//! connections**. Every tool call then obtains a connection through a
//! [`ConnectionProvider`] that must return a policy-gated handle, so
//! **what SQL** still goes through `PolicyGuard`. There is no path to a
//! raw driver connection from this crate.

mod auth;
mod bridge;
mod discovery;
mod errors;
mod in_flight;
mod preview_ledger;
mod rate_limit;
mod response_budget;
#[cfg(feature = "rmcp-prototype")]
pub mod rmcp_server;
mod server;
mod tokens;
mod tools;
mod unix_socket;

pub use auth::{McpScope, TokenPermissions, authorize_scopes};
pub use bridge::{ConnectionProvider, McpBridge, McpLimits, TableSchema, WriteMode, WriteOutcome};
pub use errors::{McpToolError, OperationOutcome, TransactionOutcome};
pub use rate_limit::RateLimiter;
pub use server::{McpServerConfig, serve_stdio, serve_streamable_http, serve_streamable_http_until};
pub use tokens::{McpToken, TokenStore, generate_token};
pub use tools::{TOOL_NAMES, dispatch};
pub use unix_socket::{default_socket_path, relay_to_socket, serve_unix_socket_until};
