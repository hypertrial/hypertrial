//! SHA-256 digests of canonical record bytes.

use crate::primitives::{InvalidValue, invalid};
use serde::{Serialize, Serializer};
use sha2::{Digest as _, Sha256};
use std::fmt;

/// A SHA-256 digest. It displays and serializes as 64 lowercase hexadecimal digits.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest([u8; 32]);

impl Digest {
    /// The SHA-256 digest of `bytes`.
    pub fn of_bytes(bytes: &[u8]) -> Self {
        let output = Sha256::digest(bytes);
        let mut digest = [0_u8; 32];
        digest.copy_from_slice(&output);
        Self(digest)
    }

    /// Parses 64 lowercase hexadecimal digits. Any other text is refused.
    pub fn from_hex(text: &str) -> Result<Self, InvalidValue> {
        let valid = text.len() == 64
            && text
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !valid {
            return Err(invalid("a digest is 64 lowercase hexadecimal digits"));
        }
        let mut digest = [0_u8; 32];
        let (pairs, _) = text.as_bytes().as_chunks::<2>();
        for (slot, pair) in digest.iter_mut().zip(pairs) {
            *slot = (nibble(pair[0]) << 4) | nibble(pair[1]);
        }
        Ok(Self(digest))
    }

    /// The 32 raw digest bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// Maps a validated lowercase hex digit to its value.
fn nibble(digit: u8) -> u8 {
    match digit {
        b'0'..=b'9' => digit - b'0',
        _ => digit - b'a' + 10,
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest({self})")
    }
}

impl Serialize for Digest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_published_sha256_vectors() {
        assert_eq!(
            Digest::of_bytes(b"").to_string(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            Digest::of_bytes(b"abc").to_string(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn hex_round_trips_and_only_accepts_lowercase() {
        let digest = Digest::of_bytes(b"abc");
        assert_eq!(Digest::from_hex(&digest.to_string()), Ok(digest));
        assert!(Digest::from_hex(&digest.to_string().to_uppercase()).is_err());
        assert!(Digest::from_hex(&digest.to_string()[..63]).is_err());
        assert!(Digest::from_hex(&format!("{}g", &digest.to_string()[..63])).is_err());
    }
}
