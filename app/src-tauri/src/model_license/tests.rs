use super::*;

#[test]
fn license_command_role_is_main_only() {
    assert!(crate::command_roles::permits(
        "get_model_license_review",
        "main"
    ));
    for role in [
        "recorder",
        "recorder-info",
        "recording-confirmation",
        "other",
    ] {
        assert!(!crate::command_roles::permits(
            "get_model_license_review",
            role
        ));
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
