//! Fixed Windows runtime resources. The catalog and the fetch are in `mon-model-download`.
pub(crate) use mon_model_download::windows_runtime::{catalog, validate_recipe};
pub(crate) use mon_processing::diarization::known::windows_embedding as embedding;
pub(crate) use mon_processing::local_engine::resident::windows_runtime_resources as resources;
