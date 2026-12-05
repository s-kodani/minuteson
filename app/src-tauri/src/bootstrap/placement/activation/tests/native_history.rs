//! The restored-audio reconfirmation tests drive the application's
//! `DataController`. Their owned moved fixture is shared with the startup tests
//! in `mon-startup`, which hold the rest of this module.
use crate::storage::deletion::audio;
use crate::{bootstrap::Bootstrap, storage::Storage};
use mon_startup::bootstrap::native_fixture::NativeFixture;
use std::{
    os::unix::fs::{symlink, DirBuilderExt},
    path::PathBuf,
};
use uuid::Uuid;

mod repeated {
    pub(super) use mon_startup::bootstrap::native_fixture::select_current;
}
mod restored_audio_reconfirmation;
