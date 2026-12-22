//! SSH algorithms that are no longer considered safe, and the servers the user allowed them for
//! (see docs/adr/0033-outdated-ssh-algorithms-are-asked-about.md).
//!
//! Komando doesn't offer them on its own. A server that knows nothing else, as the firmware of
//! older switches, UPS cards and controllers does, fails the negotiation, and then the user is
//! asked, once per server.
//!
//! The servers allowed are kept beside `known_hosts`, one per line, in the format and with the
//! writer of the trusted RDP certificates (`desktop::trust`).

use std::path::{Path, PathBuf};

use russh::keys::{Algorithm, EcdsaCurve, HashAlg};

use crate::desktop::trust;

pub const FILE: &str = "outdated_ssh_servers";
/// What stands where `desktop::trust` keeps a fingerprint.
const ALLOWED: &str = "allowed";

/// Diffie-Hellman with SHA-1: group 14, a group the server picks, and last group 1, which is
/// only 1024 bits long but all some of the oldest firmware has.
const KEX: &[russh::kex::Name] = &[russh::kex::DH_G14_SHA1, russh::kex::DH_GEX_SHA1, russh::kex::DH_G1_SHA1];
/// CBC mode, which leaks through how a server answers tampered packets.
const CIPHERS: &[russh::cipher::Name] = &[russh::cipher::AES_256_CBC, russh::cipher::AES_192_CBC, russh::cipher::AES_128_CBC];
const MACS: &[russh::mac::Name] = &[russh::mac::HMAC_SHA1_ETM, russh::mac::HMAC_SHA1];
/// Host keys that sign with SHA-1 (`ssh-rsa`).
const HOST_KEYS: &[Algorithm] = &[Algorithm::Rsa { hash: None }];

/// The key exchanges to offer, best first: russh's defaults, then what network gear such as
/// Cisco switches offers instead (NIST-curve ECDH). The server picks the first of ours it also
/// has, and the exchange hash protects the choice from tampering.
const MODERN_KEX: &[russh::kex::Name] = {
    use russh::kex::*;
    &[
        MLKEM768X25519_SHA256,
        CURVE25519,
        CURVE25519_PRE_RFC_8731,
        DH_GEX_SHA256,
        DH_G18_SHA512,
        DH_G17_SHA512,
        DH_G16_SHA512,
        DH_G15_SHA512,
        DH_G14_SHA256,
        ECDH_SHA2_NISTP256,
        ECDH_SHA2_NISTP384,
        ECDH_SHA2_NISTP521,
    ]
};

/// The MACs to offer, best first. Only used with a cipher that isn't AEAD (CTR or CBC).
const MODERN_MACS: &[russh::mac::Name] = {
    use russh::mac::*;
    &[HMAC_SHA512_ETM, HMAC_SHA256_ETM, HMAC_SHA512, HMAC_SHA256]
};

const MODERN_HOST_KEYS: &[Algorithm] = &[
    Algorithm::Ed25519,
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 },
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP384 },
    Algorithm::Ecdsa { curve: EcdsaCurve::NistP521 },
    Algorithm::Rsa { hash: Some(HashAlg::Sha512) },
    Algorithm::Rsa { hash: Some(HashAlg::Sha256) },
];

/// `modern`, then `outdated` when that is allowed.
fn with<T: Clone>(modern: &[T], outdated: &[T], allowed: bool) -> Vec<T> {
    modern.iter().chain(outdated.iter().filter(|_| allowed)).cloned().collect()
}

pub(super) fn kex(allowed: bool) -> Vec<russh::kex::Name> {
    let mut names = with(MODERN_KEX, KEX, allowed);
    // Not key exchanges but signals to the server, which come last.
    names.extend([russh::kex::EXTENSION_SUPPORT_AS_CLIENT, russh::kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT]);
    names
}

pub(super) fn macs(allowed: bool) -> Vec<russh::mac::Name> {
    with(MODERN_MACS, MACS, allowed)
}

/// The ciphers to offer, best first. russh puts ChaCha20-Poly1305 first, as OpenSSH does; with
/// AES instructions in the CPU (every PC that runs Windows 11 has them), AES-GCM decrypts
/// several times faster and is just as safe, so it goes first there. The server still picks
/// ChaCha20 if it doesn't offer AES-GCM.
pub(super) fn ciphers(allowed: bool) -> Vec<russh::cipher::Name> {
    use russh::cipher::{AES_128_CTR, AES_128_GCM, AES_192_CTR, AES_256_CTR, AES_256_GCM, CHACHA20_POLY1305};
    #[cfg(target_arch = "x86_64")]
    let aes = std::arch::is_x86_feature_detected!("aes") && std::arch::is_x86_feature_detected!("pclmulqdq");
    #[cfg(not(target_arch = "x86_64"))]
    let aes = false;
    let aead = if aes { [AES_256_GCM, AES_128_GCM, CHACHA20_POLY1305] } else { [CHACHA20_POLY1305, AES_256_GCM, AES_128_GCM] };
    let modern = [aead.as_slice(), &[AES_256_CTR, AES_192_CTR, AES_128_CTR]].concat();
    with(&modern, CIPHERS, allowed)
}

/// The host keys to ask for, best first, with the types in `known` ahead of the others: a
/// server that got a second key since is then still recognized by the one trusted.
pub(super) fn host_keys(allowed: bool, known: &[Algorithm]) -> Vec<Algorithm> {
    let mut keys = with(MODERN_HOST_KEYS, HOST_KEYS, allowed);
    // A stable sort: each part keeps its order.
    keys.sort_by_key(|key| !known.iter().any(|known| same_type(known, key)));
    keys
}

/// Whether two algorithms use the same type of key, whatever an RSA key signs with.
fn same_type(a: &Algorithm, b: &Algorithm) -> bool {
    a == b || matches!((a, b), (Algorithm::Rsa { .. }, Algorithm::Rsa { .. }))
}

/// What the server offers of the outdated algorithms, when a connection failed because it has
/// none of the modern ones. `None` when it failed for another reason or allowing them wouldn't
/// help.
pub(super) fn only_offers(err: &anyhow::Error) -> Option<Vec<String>> {
    let russh::Error::NoCommonAlgo { theirs, .. } = err.downcast_ref::<russh::Error>()? else { return None };
    let ours: Vec<&str> = KEX
        .iter()
        .map(AsRef::as_ref)
        .chain(CIPHERS.iter().map(AsRef::as_ref))
        .chain(MACS.iter().map(AsRef::as_ref))
        .chain(HOST_KEYS.iter().map(Algorithm::as_str))
        .collect();
    let offered: Vec<String> = ours.into_iter().filter(|name| theirs.iter().any(|t| t == name)).map(str::to_string).collect();
    (!offered.is_empty()).then_some(offered)
}

/// The list of allowed servers that belongs to `known_hosts`.
pub(super) fn beside(known_hosts: &Path) -> PathBuf {
    known_hosts.with_file_name(FILE)
}

/// Whether the user allowed outdated algorithms for this server. A list that can't be read
/// allows none: the user is asked again.
pub(super) fn is_allowed(path: &Path, address: &str, port: u16) -> bool {
    match trust::trusted(path, &format!("{address}:{port}")) {
        Ok(entry) => entry.is_some(),
        Err(err) => {
            log::warn!("reading {}: {err}", path.display());
            false
        }
    }
}

pub(super) fn allow(path: &Path, address: &str, port: u16) -> std::io::Result<()> {
    trust::trust(path, &format!("{address}:{port}"), ALLOWED)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names<T: AsRef<str>>(names: &[T]) -> Vec<&str> {
        names.iter().map(AsRef::as_ref).collect()
    }

    #[test]
    fn nothing_outdated_is_offered_unless_allowed() {
        let (kex_on, kex_off) = (kex(true), kex(false));
        assert!(!names(&kex_off).iter().any(|name| name.ends_with("sha1")), "{kex_off:?}");
        assert!(names(&kex_on).contains(&"diffie-hellman-group1-sha1"));
        assert!(!names(&ciphers(false)).iter().any(|name| name.contains("cbc")));
        assert!(names(&ciphers(true)).contains(&"aes128-cbc"));
        assert!(!names(&macs(false)).iter().any(|name| name.contains("sha1")));
        assert!(names(&macs(true)).contains(&"hmac-sha1"));
        assert!(!host_keys(false, &[]).contains(&Algorithm::Rsa { hash: None }));
        assert!(host_keys(true, &[]).contains(&Algorithm::Rsa { hash: None }));
    }

    #[test]
    fn modern_algorithms_come_first_and_the_signals_last() {
        let kex = kex(true);
        let kex = names(&kex);
        let at = |name: &str| kex.iter().position(|k| *k == name).unwrap();
        assert!(at("diffie-hellman-group14-sha256") < at("diffie-hellman-group14-sha1"));
        assert!(at("diffie-hellman-group14-sha1") < at("diffie-hellman-group1-sha1"));
        assert_eq!(kex.last(), Some(&russh::kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT.as_ref()));
        let ciphers = ciphers(true);
        assert_eq!(names(&ciphers).last(), Some(&"aes128-cbc"));
    }

    #[test]
    fn the_type_of_a_trusted_host_key_is_asked_for_first() {
        let keys = host_keys(false, &[Algorithm::Rsa { hash: None }]);
        assert_eq!(keys[..3], [Algorithm::Rsa { hash: Some(HashAlg::Sha512) }, Algorithm::Rsa { hash: Some(HashAlg::Sha256) }, Algorithm::Ed25519]);
    }

    #[test]
    fn only_a_server_that_outdated_algorithms_would_help_counts() {
        let no_common = |theirs: &[&str]| {
            anyhow::Error::from(russh::Error::NoCommonAlgo {
                kind: russh::AlgorithmKind::Kex,
                ours: vec!["curve25519-sha256".into()],
                theirs: theirs.iter().map(|name| name.to_string()).collect(),
            })
        };
        let offered = only_offers(&no_common(&["diffie-hellman-group1-sha1", "diffie-hellman-group14-sha1"]));
        assert_eq!(offered.unwrap(), ["diffie-hellman-group14-sha1", "diffie-hellman-group1-sha1"]);
        assert_eq!(only_offers(&no_common(&["3des-cbc"])), None);
        assert_eq!(only_offers(&anyhow::Error::from(russh::Error::Disconnect)), None);
    }

    #[test]
    fn a_server_is_allowed_by_address_and_port() {
        let dir = std::env::temp_dir().join(format!("komando-outdated-{}", uuid::Uuid::new_v4()));
        let path = beside(&dir.join("known_hosts"));
        assert!(!is_allowed(&path, "10.0.0.5", 22));
        allow(&path, "10.0.0.5", 22).unwrap();
        assert!(is_allowed(&path, "10.0.0.5", 22));
        assert!(!is_allowed(&path, "10.0.0.5", 2222));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
