//! SHA-256 hex encoding and validation shared across desktop and native crates.
use sha2::{Digest, Sha256};

pub fn sha256_hex(data: impl AsRef<[u8]>) -> String {
    bytes_hex(Sha256::digest(data).as_ref())
}

pub fn sha256_output_hex(output: impl AsRef<[u8]>) -> String {
    bytes_hex(output.as_ref())
}

/// Whether this is a SHA-256 digest encoded as 64 lowercase ASCII hex digits.
pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn bytes_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
