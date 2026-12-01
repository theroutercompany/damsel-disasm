//! Identity of the bytes a source was analyzed from.
//!
//! A source row keeps this in `content_hash`, so a reader can tell
//! whether the file beside a project is still the file the project was
//! made from. The forms in use:
//!
//! - `sha256:<64 lowercase hex digits>`: SHA-256 of the analyzed bytes
//!   (an ELF file; the analyzed slice of a Mach-O file). Any SHA-256
//!   tool gives the same digits for a thin file.
//! - `dyld_cache:<cache uuid>#<image index>`: an image projected from a
//!   dyld shared cache.
//!
//! A source without one (a store made before this was recorded) is
//! "unknown", not "changed".

use sha2::{Digest, Sha256};

/// Prefix of a byte-content identity.
pub const SHA256_PREFIX: &str = "sha256:";

/// `sha256:<hex>` of `bytes`.
pub fn content_identity(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(SHA256_PREFIX.len() + 64);
    out.push_str(SHA256_PREFIX);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_published_sha256_test_vectors() {
        assert_eq!(
            content_identity(b""),
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            content_identity(b"abc"),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
