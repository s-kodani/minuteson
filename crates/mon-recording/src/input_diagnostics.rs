//! Desktop installs the recording log sink. Without it, diagnosis stays silent.
use std::sync::OnceLock;

static INPUT_EVENT: OnceLock<fn(&str, &str, &str)> = OnceLock::new();

pub fn install(input_event: fn(&str, &str, &str)) {
    let _ = INPUT_EVENT.set(input_event);
}

pub fn input_event(owner: &str, kind: &str, message: &str) {
    if let Some(report) = INPUT_EVENT.get() {
        report(owner, kind, message);
    }
}
