//! Fixed native-engine inputs shared by persistence and runtime adapters.

/// An enum and the list of all its variants, so that a variant that is added is
/// in the list without a second edit.
macro_rules! listed {
    ($(#[$meta:meta])* $name:ident { $($variant:ident),+ $(,)? }) => {
        $(#[$meta])*
        pub enum $name {
            $($variant),+
        }
        impl $name {
            pub const ALL: [Self; [$(stringify!($variant)),+].len()] = [$(Self::$variant),+];
        }
    };
}

pub mod asr;
pub mod diarization;
pub mod embedding;
pub mod llama;
pub mod resident;
pub mod sherpa;
pub mod vad;
pub mod whisper_whole;
