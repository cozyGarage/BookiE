pub use drivers_postgres::{
    NotificationSample, check_notification_request, follow_notifications, sample_notifications,
};
pub use drivers_redis::{
    MAX_SAMPLE_MESSAGES, PubSubMessage, PubSubSample, check_request as validate_pubsub_request, follow_pubsub,
    sample_pubsub,
};
use std::sync::Arc;

use bookie_core::DriverRegistry;

pub fn default_registry() -> DriverRegistry {
    let mut registry = DriverRegistry::new();
    registry.register(Arc::new(drivers_cassandra::CassandraDriver));
    registry.register(Arc::new(drivers_clickhouse::ClickhouseDriver));
    registry.register(Arc::new(drivers_duckdb::DuckdbDriver));
    registry.register(Arc::new(drivers_mongodb::MongodbDriver));
    registry.register(Arc::new(drivers_mssql::MssqlDriver));
    registry.register(Arc::new(drivers_mysql::MysqlDriver));
    registry.register(Arc::new(drivers_oracle::OracleDriver));
    registry.register(Arc::new(drivers_postgres::PgDriver));
    registry.register(Arc::new(drivers_redis::RedisDriver));
    registry.register(Arc::new(drivers_sqlite::SqliteDriver));
    registry
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn every_driver_refuses_a_configured_tls_fingerprint() {
        let registry = default_registry();
        for id in [
            "cassandra",
            "clickhouse",
            "duckdb",
            "mongodb",
            "mssql",
            "mysql",
            "oracle",
            "postgres",
            "redis",
            "sqlite",
        ] {
            let driver = registry.get(id).unwrap_or_else(|| panic!("{id} is not registered"));
            let mut options = bookie_core::ConnectOptions::default();
            options.tls.pinned_fingerprint = Some("00".into());
            let result = driver.connect(options).await;
            assert!(
                matches!(result, Err(bookie_core::DriverError::Tls(_))),
                "{id} did not reject the pin"
            );
        }
    }

    #[test]
    fn every_shipped_engine_is_registered_under_its_own_id() {
        let registry = default_registry();
        for id in [
            "cassandra",
            "clickhouse",
            "duckdb",
            "mongodb",
            "mssql",
            "mysql",
            "oracle",
            "postgres",
            "redis",
            "sqlite",
        ] {
            let driver = registry.get(id).unwrap_or_else(|| panic!("{id} is not registered"));
            assert_eq!(driver.id(), id);
        }
    }

    #[test]
    fn interactive_transaction_capability_matches_the_session_drivers() {
        let registry = default_registry();
        for (id, expected) in [
            ("cassandra", false),
            ("clickhouse", false),
            ("duckdb", false),
            ("mongodb", false),
            ("mssql", true),
            ("mysql", true),
            ("oracle", false),
            ("postgres", true),
            ("redis", false),
            ("sqlite", true),
        ] {
            let driver = registry.get(id).unwrap_or_else(|| panic!("{id} is not registered"));
            assert_eq!(
                driver.capabilities().supports_interactive_transactions,
                expected,
                "{id}"
            );
        }
    }
}
