//! Desktop IPC for explicit local smoke trials, which run in `mon-processing`.
pub(crate) mod commands;

#[cfg(test)]
pub(crate) use mon_models::compatibility::CheckState;
pub(crate) use mon_models::compatibility::CheckSummary;
pub(crate) use mon_processing::model_compatibility::check;
