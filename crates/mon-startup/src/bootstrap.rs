//! Validates the registered meeting root and database before opening SQLite.
use mon_storage::storage::Storage;

#[derive(Debug)]
pub enum StartupStorageError {
    Configuration(String),
    MeetingDatabase(String),
    PendingSalvage,
    Other(String),
}

impl StartupStorageError {
    pub fn salvage_available(&self) -> bool {
        matches!(self, Self::Configuration(_) | Self::MeetingDatabase(_))
    }

    pub fn from_database(error: Box<dyn std::error::Error>) -> Self {
        if Storage::is_salvage_blocker(error.as_ref()) {
            Self::MeetingDatabase(error.to_string())
        } else {
            Self::Other(error.to_string())
        }
    }

    pub fn without_salvage(self) -> Self {
        Self::Other(self.into())
    }
}

impl From<String> for StartupStorageError {
    fn from(error: String) -> Self {
        Self::Other(error)
    }
}

impl From<&str> for StartupStorageError {
    fn from(error: &str) -> Self {
        Self::Other(error.into())
    }
}

impl From<StartupStorageError> for String {
    fn from(error: StartupStorageError) -> Self {
        match error {
            StartupStorageError::Configuration(message)
            | StartupStorageError::MeetingDatabase(message)
            | StartupStorageError::Other(message) => message,
            StartupStorageError::PendingSalvage => "データ復元モードです。".into(),
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
mod roots;
#[cfg(any(target_os = "macos", windows))]
pub use roots::{local, Root};

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::roots::mount_supported;

    #[test]
    fn bootstrap_mount_policy_rejects_remote_and_read_only_flags_without_claiming_performance() {
        assert!(mount_supported(libc::MNT_LOCAL as u32, b"apfs"));
        assert!(!mount_supported(0, b"apfs"));
        assert!(!mount_supported(
            libc::MNT_LOCAL as u32 | libc::MNT_RDONLY as u32,
            b"apfs"
        ));
        for kind in [b"smbfs".as_slice(), b"nfs", b"exfat", b"hfs", b"unknown"] {
            assert!(!mount_supported(libc::MNT_LOCAL as u32, kind));
        }
    }
}
