//! Desktop connection to the native startup coordinator.
pub(crate) use mon_startup::bootstrap::*;

#[cfg(test)]
pub(crate) mod movement {
    pub(crate) use mon_startup::bootstrap::movement::*;
    mod tests;
}

#[cfg(all(test, target_os = "macos"))]
mod recovery {
    mod tests;
}

#[cfg(all(test, target_os = "macos"))]
mod placement {
    mod history {
        mod tests;
    }
    mod activation {
        mod tests {
            mod native_history;
        }
    }
}
