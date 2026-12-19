//! Image references. The runner runs an image only by digest, because a tag can move to other content.

use crate::error::RequestError;
use hypertrial_contracts::Digest;
use std::fmt;

const MAX_REFERENCE_BYTES: usize = 512;
const MAX_REPOSITORY_BYTES: usize = 255;
const DIGEST_RULE: &str = "a digest is sha256: followed by 64 lowercase hexadecimal digits";

/// An image the runner may run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageRef {
    /// A repository pinned to a manifest digest, written `repository@sha256:<hex>`.
    Pinned {
        /// The repository, with no tag, such as `docker.io/library/python`.
        repository: String,
        /// The manifest digest.
        digest: Digest,
    },
    /// A local image ID, written `sha256:<hex>`: the digest of the image configuration. A locally built image has no
    /// repository digest until it is pushed, so its ID is its pin.
    Id(Digest),
}

impl ImageRef {
    /// Parses a reference. A name with a tag, or a name with neither tag nor digest, is refused.
    pub fn parse(text: &str) -> Result<Self, RequestError> {
        let invalid = |reason: &'static str| RequestError::ImageInvalid {
            image: text.to_owned(),
            reason,
        };
        if text.len() > MAX_REFERENCE_BYTES {
            return Err(invalid("the reference is too long"));
        }
        if let Some((repository, digest)) = text.rsplit_once('@') {
            let digest = parse_digest(digest).ok_or_else(|| invalid(DIGEST_RULE))?;
            check_repository(repository).map_err(invalid)?;
            return Ok(Self::Pinned {
                repository: repository.to_owned(),
                digest,
            });
        }
        if text.starts_with("sha256:") {
            return parse_digest(text)
                .map(Self::Id)
                .ok_or_else(|| invalid(DIGEST_RULE));
        }
        Err(RequestError::ImageNotPinned {
            image: text.to_owned(),
        })
    }
}

impl fmt::Display for ImageRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pinned { repository, digest } => write!(f, "{repository}@sha256:{digest}"),
            Self::Id(digest) => write!(f, "sha256:{digest}"),
        }
    }
}

/// The digest of a `sha256:<64 lowercase hex>` string.
fn parse_digest(text: &str) -> Option<Digest> {
    text.strip_prefix("sha256:")
        .and_then(|hex| Digest::from_hex(hex).ok())
}

/// Refuses a repository name that a reference cannot carry, or that has a tag in it.
fn check_repository(repository: &str) -> Result<(), &'static str> {
    if repository.is_empty() || repository.len() > MAX_REPOSITORY_BYTES {
        return Err("the repository name is empty or too long");
    }
    let plain = repository
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/' | b':'));
    if !plain {
        return Err("the repository name has characters a reference cannot carry");
    }
    if repository
        .split('/')
        .any(|part| part.is_empty() || part.starts_with('-'))
    {
        return Err("the repository name has an empty path part or a part starting with '-'");
    }
    if repository
        .rsplit('/')
        .next()
        .is_some_and(|last| last.contains(':'))
    {
        return Err("a tag is not part of a pinned reference; give the digest alone");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn accepts_a_repository_pinned_by_digest() {
        let text = format!("docker.io/library/python@sha256:{HEX}");
        let image = ImageRef::parse(&text).expect("pinned reference parses");
        assert!(
            matches!(image, ImageRef::Pinned { ref repository, .. } if repository == "docker.io/library/python")
        );
        assert_eq!(image.to_string(), text);
    }

    #[test]
    fn accepts_a_registry_port_when_the_digest_pins_the_name() {
        let text = format!("localhost:5000/team/tool@sha256:{HEX}");
        assert!(ImageRef::parse(&text).is_ok());
    }

    #[test]
    fn accepts_a_bare_image_id() {
        let text = format!("sha256:{HEX}");
        let image = ImageRef::parse(&text).expect("image ID parses");
        assert!(matches!(image, ImageRef::Id(_)));
        assert_eq!(image.to_string(), text);
    }

    #[test]
    fn refuses_a_tag_without_a_digest() {
        assert!(matches!(
            ImageRef::parse("python:3.14-slim"),
            Err(RequestError::ImageNotPinned { .. })
        ));
        assert!(matches!(
            ImageRef::parse("python"),
            Err(RequestError::ImageNotPinned { .. })
        ));
        assert!(matches!(
            ImageRef::parse(""),
            Err(RequestError::ImageNotPinned { .. })
        ));
    }

    #[test]
    fn refuses_a_tag_alongside_a_digest() {
        let text = format!("python:3.14@sha256:{HEX}");
        assert!(matches!(
            ImageRef::parse(&text),
            Err(RequestError::ImageInvalid { .. })
        ));
    }

    #[test]
    fn refuses_malformed_digests() {
        for digest in [
            HEX.to_uppercase(),
            HEX[..63].to_owned(),
            format!("{HEX}0"),
            format!("sha512:{HEX}"),
            format!("{HEX}g"),
        ] {
            let text = format!("python@sha256:{digest}");
            assert!(
                matches!(
                    ImageRef::parse(&text),
                    Err(RequestError::ImageInvalid { .. })
                ),
                "{text} should be refused"
            );
        }
        assert!(matches!(
            ImageRef::parse(&format!("sha256:{}", &HEX[..10])),
            Err(RequestError::ImageInvalid { .. })
        ));
    }

    #[test]
    fn refuses_names_that_could_be_read_as_options_or_injected() {
        for text in [
            format!("-python@sha256:{HEX}"),
            format!("python/-x@sha256:{HEX}"),
            format!("python//x@sha256:{HEX}"),
            format!("/python@sha256:{HEX}"),
            format!("py thon@sha256:{HEX}"),
            format!("py'thon@sha256:{HEX}"),
            format!("@sha256:{HEX}"),
            format!("a@b@sha256:{HEX}"),
        ] {
            assert!(
                matches!(
                    ImageRef::parse(&text),
                    Err(RequestError::ImageInvalid { .. })
                ),
                "{text:?} should be refused"
            );
        }
    }

    #[test]
    fn refuses_an_overlong_reference() {
        let text = format!("{}@sha256:{HEX}", "a".repeat(MAX_REFERENCE_BYTES));
        assert!(matches!(
            ImageRef::parse(&text),
            Err(RequestError::ImageInvalid { .. })
        ));
    }
}
