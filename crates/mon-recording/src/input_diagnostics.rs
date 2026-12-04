//! Desktop installs the recording log sink. Without it, diagnosis stays silent.
use std::sync::OnceLock;

static READ_RESULT: OnceLock<fn(&str, Option<&str>, Option<&str>, Option<&str>)> = OnceLock::new();
static INPUT_EVENT: OnceLock<fn(&str, &str, &str)> = OnceLock::new();

pub fn install(
    read_result: fn(&str, Option<&str>, Option<&str>, Option<&str>),
    input_event: fn(&str, &str, &str),
) {
    let _ = READ_RESULT.set(read_result);
    let _ = INPUT_EVENT.set(input_event);
}

pub fn read_result(stage: &str, owner: Option<&str>, meeting: Option<&str>, error: Option<&str>) {
    if let Some(report) = READ_RESULT.get() {
        report(stage, owner, meeting, error);
    }
}

pub fn input_event(owner: &str, kind: &str, message: &str) {
    if let Some(report) = INPUT_EVENT.get() {
        report(owner, kind, message);
    }
}
