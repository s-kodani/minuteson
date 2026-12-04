use super::{require_main, Query};
use mon_processing::internal_logs::Filter;

#[test]
fn internal_logs_query_validates_boundaries_and_window_access() {
    assert!(require_main("main").is_ok());
    for window in ["recorder", "recorder-info", "recording-confirmation", ""] {
        assert!(require_main(window).is_err());
    }
    assert!(Query {
        before: Some(3),
        after: Some(1),
        ..Default::default()
    }
    .validate()
    .is_err());
    assert!(Query {
        limit: Some(201),
        ..Default::default()
    }
    .validate()
    .is_err());
    assert!(Query {
        filter: Filter {
            from: Some(5),
            to: Some(4),
            ..Default::default()
        },
        ..Default::default()
    }
    .validate()
    .is_err());
    assert!(serde_json::from_str::<Query>(r#"{"path":"/etc/passwd"}"#).is_err());
}
