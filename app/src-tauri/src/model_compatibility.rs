//! Desktop IPC for explicit local smoke trials, which run in `mon-processing`.
pub(crate) mod commands;

#[cfg(test)]
// Windows の試験だけが使う。macOS の試験では参照しない。
#[cfg_attr(not(windows), allow(unused_imports))]
pub(crate) use mon_models::compatibility::CheckState;
pub(crate) use mon_models::compatibility::CheckSummary;
pub(crate) use mon_processing::model_compatibility::check;
