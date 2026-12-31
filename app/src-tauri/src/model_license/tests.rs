use super::*;

#[test]
fn license_command_role_is_main_only() {
    let policy = mon_contracts::command_policy("get_model_license_review").unwrap();
    assert!(policy.permits("main"));
    for role in [
        "recorder",
        "recorder-info",
        "recording-confirmation",
        "other",
    ] {
        assert!(!policy.permits(role));
    }
}

#[test]
fn license_target_rejects_unrecognized_or_mixed_fields() {
    for invalid in [
        serde_json::json!({"recipeHash":"a".repeat(64),"terms":"injected"}),
        serde_json::json!({"recipeHash":"a".repeat(64),"packageId":"injected","expectedReviewHash":"b".repeat(64)}),
    ] {
        assert!(serde_json::from_value::<LicenseTarget>(invalid).is_err());
    }
}
