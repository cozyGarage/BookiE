use crate::services::preferences::PreferencesStore;

pub use bookie_app_services::operation_control::{bounded, bounded_with};

pub const MAX_QUERY_TIMEOUT_SECS: u32 = 86_400;

pub fn longer_timeout_secs(current_secs: u32) -> Option<u32> {
    if current_secs == 0 {
        return None;
    }
    let longer = current_secs.saturating_mul(4).min(MAX_QUERY_TIMEOUT_SECS);
    (longer > current_secs).then_some(longer)
}

pub fn configured_timeout_secs(preferences: &PreferencesStore) -> u32 {
    preferences.load().query_timeout_secs
}

pub fn timeout_for(
    preferences: &PreferencesStore,
    database: &crate::services::database_service::DatabaseService,
    connection: Option<uuid::Uuid>,
) -> u32 {
    let own = connection
        .and_then(|id| database.metadata(id))
        .and_then(|metadata| metadata.query_timeout_secs);
    bookie_app_services::operation_control::effective_timeout(own, configured_timeout_secs(preferences))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_longer_timeout_is_four_times_the_one_exceeded_up_to_the_ceiling() {
        assert_eq!(longer_timeout_secs(60), Some(240));
        assert_eq!(longer_timeout_secs(1), Some(4));
        assert_eq!(longer_timeout_secs(30_000), Some(MAX_QUERY_TIMEOUT_SECS));
        assert_eq!(
            longer_timeout_secs(u32::MAX),
            None,
            "past the ceiling there is nothing longer to offer"
        );
        assert_eq!(longer_timeout_secs(MAX_QUERY_TIMEOUT_SECS), None);
        assert_eq!(longer_timeout_secs(0), None, "no timeout means nothing timed out");
    }
}
