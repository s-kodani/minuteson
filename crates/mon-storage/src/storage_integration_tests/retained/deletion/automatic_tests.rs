use super::*;

#[test]
fn automatic_cleanup_never_creates_or_extends_consent() {
    for phase in [
        "review",
        "reconfirmation",
        "database_reconfirmation",
        "restored_unavailable",
        "retained",
        "unexpected",
    ] {
        assert_eq!(action(true, phase, true, true), Action::Preserve);
    }
    for phase in [
        "files",
        "database_files",
        "database",
        "availability",
        "awaiting_ack",
    ] {
        assert_eq!(action(true, phase, true, false), Action::Finish);
        assert_eq!(action(true, phase, false, false), Action::Preserve);
        assert_eq!(action(false, phase, true, true), Action::Preserve);
    }
    assert_eq!(action(true, "not_started", true, true), Action::Keep);
    assert_eq!(action(true, "not_started", true, false), Action::Preserve);
}
