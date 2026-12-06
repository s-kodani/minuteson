//! Shared native contracts. Callers retain OS-owned handles and process leases;
//! these policies never grant access from an untrusted path or saved receipt.
pub mod archive;
pub mod durability;
pub mod file_verification;
pub mod fs;
mod hash;
pub mod identity;
pub mod process;
pub mod publication;
pub mod root_lease;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod transport;
#[cfg(windows)]
pub mod windows_files;
#[cfg(windows)]
pub mod windows_io;
#[cfg(windows)]
pub mod windows_job;
