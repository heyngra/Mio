use ring::signature::{ED25519, UnparsedPublicKey};

pub const SUMS: &str = "SHA256SUMS";
pub const SUMS_SIG: &str = "SHA256SUMS.sig";

const KEYS: [&str; 2] = [
    include_str!("../../crates/update/keys/ci-release.hex"),
    include_str!("../../crates/update/keys/backup-release.hex"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trust {
    Verified([u8; 32]),
    Listed([u8; 32]),
    Legacy(Option<[u8; 32]>),
    Unknown,
    Bad,
    Unavailable(String),
}

impl Trust {
    pub fn expected(&self) -> Option<[u8; 32]> {
        match self {
            Self::Verified(h) | Self::Listed(h) => Some(*h),
            Self::Legacy(h) => *h,
            Self::Unknown | Self::Bad | Self::Unavailable(_) => None,
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Bad => {
                Some("The image signature is missing, invalid, or does not cover this image.")
            }
            Self::Unavailable(error) => Some(error),
            _ => None,
        }
    }

    pub fn verified(&self) -> bool {
        matches!(self, Self::Verified(_))
    }
}

pub fn check(sums: Option<&[u8]>, sig: Option<&[u8]>, name: &str) -> Trust {
    let Some(sums) = sums else {
        return Trust::Unknown;
    };
    let signed = match sig {
        Some(sig) if !signed_by_any(sums, sig, &keys()) => return Trust::Bad,
        Some(_) => true,
        None => false,
    };
    match listed(sums, name) {
        Some(hash) if signed => Trust::Verified(hash),
        Some(hash) => Trust::Listed(hash),
        None => Trust::Unknown,
    }
}

fn keys() -> Vec<Vec<u8>> {
    KEYS.iter()
        .filter_map(|hex| mio_util::hex::from_hex(hex.trim()))
        .filter(|key| key.len() == 32)
        .collect()
}

fn signed_by_any(body: &[u8], sig: &[u8], keys: &[Vec<u8>]) -> bool {
    keys.iter().any(|key| {
        UnparsedPublicKey::new(&ED25519, key)
            .verify(body, sig)
            .is_ok()
    })
}

fn listed(sums: &[u8], name: &str) -> Option<[u8; 32]> {
    let text = std::str::from_utf8(sums).ok()?;
    text.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        let file = file.trim_start().trim_start_matches('*').trim_end();
        if file != name {
            return None;
        }
        mio_util::hex::from_hex(hash)?.try_into().ok()
    })
}

#[cfg(test)]
mod tests {
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    use super::*;

    const HASH: &str = "8f434346648f6b96df89dda901c5176b10a6d83961dd3c1ac88b59b2dc327aa4";

    fn sums() -> Vec<u8> {
        format!("{HASH}  mio-0.4.0.img.xz\n0000000000000000000000000000000000000000000000000000000000000000  manifest.json\n").into_bytes()
    }

    #[test]
    fn listed_finds_the_file() {
        let want: [u8; 32] = mio_util::hex::from_hex(HASH).unwrap().try_into().unwrap();
        assert_eq!(listed(&sums(), "mio-0.4.0.img.xz"), Some(want));
        assert_eq!(listed(&sums(), "mio-0.4.0.img"), None);
        assert_eq!(
            check(Some(&sums()), None, "mio-0.4.0.img.xz"),
            Trust::Listed(want)
        );
        assert_eq!(check(None, None, "x"), Trust::Unknown);
    }

    #[test]
    fn a_foreign_signature_is_bad() {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let sig = pair.sign(&sums());
        assert_eq!(
            check(Some(&sums()), Some(sig.as_ref()), "mio-0.4.0.img.xz"),
            Trust::Bad
        );
        let key = pair.public_key().as_ref().to_vec();
        assert!(signed_by_any(
            &sums(),
            sig.as_ref(),
            std::slice::from_ref(&key)
        ));
        let mut changed = sums();
        changed[0] = b'0';
        assert!(!signed_by_any(&changed, sig.as_ref(), &[key]));
    }

    #[test]
    fn the_release_keys_are_embedded() {
        assert!(!keys().is_empty());
    }
}
