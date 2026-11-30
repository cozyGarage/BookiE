use std::sync::Arc;

use bookie_app_services::database_service::{ConnectionIdentity, DatabaseService};
use bookie_core::Connection;
use bookie_policy::{PolicyGuard, Principal};
use uuid::Uuid;

pub use bookie_app_services::catalog::{Catalog, list_objects_excluding, list_tables_excluding, list_views_excluding};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogOrigin {
    pub id: Uuid,
    pub identity: ConnectionIdentity,
}

impl CatalogOrigin {
    pub fn capture(id: Option<Uuid>, database: &DatabaseService) -> Option<Self> {
        let id = id?;
        Some(Self {
            id,
            identity: database.identity(id)?,
        })
    }
    pub fn owns_window(&self, id: Option<Uuid>, database: &DatabaseService) -> bool {
        self.matches(id, database.identity(self.id).as_ref())
    }
    pub fn matches(&self, id: Option<Uuid>, identity: Option<&ConnectionIdentity>) -> bool {
        id == Some(self.id) && identity == Some(&self.identity)
    }
    pub fn connection(&self, database: &DatabaseService) -> Option<Arc<dyn Connection>> {
        let (connection, identity) = database.get_with_identity(self.id)?;
        (identity == self.identity).then_some(connection)
    }

    pub fn guard(&self, database: &DatabaseService) -> Option<Arc<PolicyGuard>> {
        let (guard, identity) = database.guard_with_identity(self.id, Principal::human_gui())?;
        (identity == self.identity).then_some(guard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> (Arc<dyn Connection>, ConnectionIdentity) {
        use bookie_core::DatabaseDriver;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let options = bookie_core::ConnectOptions {
            database: ":memory:".into(),
            ..Default::default()
        };
        let connection: Arc<dyn Connection> =
            Arc::from(runtime.block_on(drivers_sqlite::SqliteDriver.connect(options)).unwrap());
        let identity = ConnectionIdentity::from_connection(&connection);
        (connection, identity)
    }

    #[test]
    fn a_result_from_an_older_session_of_the_same_connection_is_rejected() {
        let id = Uuid::new_v4();
        let (_old, old_identity) = session();
        let (_new, new_identity) = session();
        let origin = CatalogOrigin {
            id,
            identity: old_identity.clone(),
        };
        assert!(origin.matches(Some(id), Some(&old_identity)));
        assert!(
            !origin.matches(Some(id), Some(&new_identity)),
            "a database switch reuses the id"
        );
        assert!(!origin.matches(Some(Uuid::new_v4()), Some(&old_identity)));
        assert!(!origin.matches(None, None));
    }

    #[tokio::test]
    async fn an_old_origin_cannot_access_a_reopened_connection() {
        use bookie_app_services::database_service::{ConnectionMetadata, ReconnectParams};
        use bookie_core::{ConnectOptions, DatabaseDriver, Environment};

        let service = DatabaseService::new();
        let id = Uuid::new_v4();
        let mut old_origin = None;
        for attempt in 0..2 {
            let driver: Arc<dyn DatabaseDriver> = Arc::new(drivers_sqlite::SqliteDriver);
            let opts = ConnectOptions {
                database: ":memory:".into(),
                ..Default::default()
            };
            let connection = driver.connect(opts.clone()).await.unwrap();
            let metadata = ConnectionMetadata {
                id,
                name: "test".into(),
                driver_id: "sqlite".into(),
                environment: Environment::Local,
                read_only: false,
                server_version: None,
                query_timeout_secs: None,
            };
            let params = ReconnectParams {
                driver,
                opts,
                ssh: None,
                environment: bookie_transport::SshEnvironment::builtin(bookie_ssh::UnknownHostKey::Learn),
            };
            assert!(service.activate(id, metadata, connection, None, false, params));
            if attempt == 0 {
                let old = CatalogOrigin::capture(Some(id), &service).unwrap();
                assert!(old.connection(&service).is_some());
                assert!(old.guard(&service).is_some());
                service.close(id);
                assert!(old.connection(&service).is_none());
                assert!(old.guard(&service).is_none());
                old_origin = Some(old);
            } else {
                let current = CatalogOrigin::capture(Some(id), &service).unwrap();
                assert!(current.guard(&service).is_some());
                let old = old_origin.as_ref().unwrap();
                assert!(old.connection(&service).is_none());
                assert!(old.guard(&service).is_none());
                assert!(!old.owns_window(Some(id), &service));
                service.close(id);
            }
        }
    }
}
