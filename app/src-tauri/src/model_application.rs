//! Desktop IPC for applying a trialled model. The preview and apply checks are
//! in `mon-storage`.
pub(crate) mod commands;

pub(crate) use mon_storage::storage::model_application::{apply, preview_with_vad};
