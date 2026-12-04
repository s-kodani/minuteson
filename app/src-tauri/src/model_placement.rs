//! Manual placement is not runtime compatibility or AI readiness. All copying
//! is explicit, create-new-only, bound to a reviewed byte set and durable intent.
pub(crate) mod commands;
pub(crate) use mon_models::placement::files::{fs, DirectoryIdentity};
#[cfg(test)]
pub(crate) use mon_models::placement::ModelFileIdentity;
pub(crate) use mon_models::placement::{CatalogEntry, PlacementReceipt, PlacementRecord};
pub(crate) use mon_storage::model_placement::{place, place_reviewed, place_with_manifest};

#[cfg(all(test, unix))]
mod tests;
