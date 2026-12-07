#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_core::{ConnectOptions, Connection, DatabaseDriver};
use drivers_duckdb::DuckdbDriver;

async fn native_connection() -> Box<dyn Connection> {
    DuckdbDriver
        .connect(ConnectOptions {
            database: ":memory:".into(),
            ..Default::default()
        })
        .await
        .unwrap()
}

#[path = "support/oversized_cell.rs"]
mod oversized_cell;
