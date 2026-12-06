//! Manual placement is not runtime compatibility or AI readiness. All copying
//! is explicit, create-new-only, bound to a reviewed byte set and durable intent.
pub(crate) mod commands;
#[cfg(all(test, windows))]
pub(crate) use mon_models::placement::files::fs;
pub(crate) use mon_models::placement::CatalogEntry;
