//! Desktop connection to the native startup coordinator.
pub(crate) use mon_startup::bootstrap::*;

// The restored-audio reconfirmation tests drive the application's
// `DataController`. Their module path matches the startup crate's.
#[cfg(all(test, target_os = "macos"))]
mod placement {
    mod activation {
        mod tests {
            mod native_history;
        }
    }
}
