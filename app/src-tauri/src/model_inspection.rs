//! Desktop commands for model preflight and operation cancellation.
pub(crate) mod commands;

pub(crate) use mon_models::package::Inspector;
#[cfg(all(test, windows))]
pub(crate) use mon_models::package::Source;
#[cfg(test)]
// Windows の試験だけが使う。macOS の試験では参照しない。
#[cfg_attr(not(windows), allow(unused_imports))]
pub(crate) use mon_models::package::{Engine, Target};
