#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_app_services::{
    quick_switcher::{QuickItem, QuickTarget, filter},
    reconnect::is_permanent_failure,
};

#[test]
fn quick_switching_keeps_commands_out_of_the_empty_search() {
    let items = vec![QuickItem {
        target: QuickTarget::Command("open-editor"),
        title: "New SQL tab".into(),
        subtitle: "Command".into(),
    }];
    assert!(filter(&items, "").is_empty());
    assert_eq!(filter(&items, ">sql"), items);
}

#[test]
fn reconnect_classification_preserves_permanent_and_retryable_failures() {
    use bookie_transport::TransportError;
    assert!(is_permanent_failure(&TransportError::Driver(
        bookie_core::DriverError::AuthFailed
    )));
    assert!(!is_permanent_failure(&TransportError::Cancelled));
}
