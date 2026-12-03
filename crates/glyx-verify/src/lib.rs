//! glyx-verify — Ed25519 signature verification for Glyx trust chain.
//!
//! Two embedded public keys anchor Glyx's own trust:
//!
//! - [`CAP_PUBKEY`]    — verifies capability DLL signatures (`.sig` sidecars)
//! - [`UPDATE_PUBKEY`] — verifies app update binaries and JS bundle manifests, **for an app that declares no keys of its own**
//!
//! An app that ships its own updates declares its own public keys (`updater.publicKeys` in its config) and signs with its own private
//! key: see [`set_app_update_keys`] and [`verify_update`]. Glyx's key then plays no part in that app's updates.
//!
//! Private keys are stored only in CI secrets and never committed to the repo.
//! See `RELEASING.md` for the signing workflow.

use std::path::Path;

use ed25519_dalek::{Signature, VerifyingKey, Verifier};
use thiserror::Error;

// ── Embedded public keys ──────────────────────────────────────────────────────

// OpenSSL DER-encodes Ed25519 pubkeys as SubjectPublicKeyInfo (44 bytes).
// The actual 32-byte key material is the last 32 bytes of that structure.
// We strip the 12-byte ASN.1 header at compile time via a const fn so callers
// get a plain [u8; 32] with no runtime allocation or parsing.

const fn strip_spki_header(der: &[u8]) -> [u8; 32] {
    assert!(der.len() == 44, "expected 44-byte Ed25519 DER public key");
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = der[12 + i];
        i += 1;
    }
    out
}

/// Ed25519 public key for verifying **capability DLL** signatures.
///
/// Each `glyx_cap_*.dll` ships alongside a `.sig` file produced by CI using
/// the corresponding private key (`CAP_SIGNING_KEY` secret).
pub const CAP_PUBKEY: [u8; 32] =
    strip_spki_header(include_bytes!("../keys/cap.pub"));

/// Ed25519 public key for verifying **app update** binaries and JS manifests.
///
/// Used by the auto-updater to verify release binaries and signed
/// `{version, sha256}` manifests before applying any update.
pub const UPDATE_PUBKEY: [u8; 32] =
    strip_spki_header(include_bytes!("../keys/update.pub"));

// ── An app's own update keys ──────────────────────────────────────────────────

/// A public key an app trusts for its own updates, with the name it was given in the config (`main`, `backup`): the name is for log
/// lines and has no part in verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppKey {
    pub id:  String,
    pub key: [u8; 32],
}

static APP_UPDATE_KEYS: std::sync::OnceLock<Vec<AppKey>> = std::sync::OnceLock::new();

/// Set the keys this process trusts for **app updates**, once, at startup, from the app's config (read by Rust, never by JavaScript: no
/// binding exists that calls this, so a script in the app cannot add a key). The first call wins and later ones change nothing, so a key
/// cannot be swapped after the first update was checked. An empty list sets nothing. Answers whether this call set them.
///
/// With keys set, an update must be signed by one of them: Glyx's own [`UPDATE_PUBKEY`] is no longer accepted for this app. Two keys
/// (an offline backup next to the one CI signs with) let a key be replaced by an update signed with the other.
pub fn set_app_update_keys(keys: Vec<AppKey>) -> bool {
    if keys.is_empty() {
        return false;
    }
    APP_UPDATE_KEYS.set(keys).is_ok()
}

/// The keys set by [`set_app_update_keys`], or `None` when the app declared none (updates are then checked against [`UPDATE_PUBKEY`]).
pub fn app_update_keys() -> Option<&'static [AppKey]> {
    APP_UPDATE_KEYS.get().map(Vec::as_slice)
}

/// Which keys decide an update, for the log: the app's own, by name, or Glyx's built-in one.
pub fn update_trust_description() -> String {
    match app_update_keys() {
        Some(keys) => format!("the app's own update key{} ({})", if keys.len() == 1 { "" } else { "s" }, keys.iter().map(|k| k.id.as_str()).collect::<Vec<_>>().join(", ")),
        None => "Glyx's built-in update key (the app declares no updater.publicKeys)".to_string(),
    }
}

/// Verify `sig` over `msg` against the keys that decide updates for this app: any one of its own keys, or [`UPDATE_PUBKEY`] when it has
/// none. Fails closed: no key matching is an error, whatever else is true.
pub fn verify_update(msg: &[u8], sig: &[u8]) -> Result<(), VerifyError> {
    verify_update_with(app_update_keys(), msg, sig)
}

/// [`verify_update`] for an explicit key list (`None` means Glyx's built-in key); the logic of the function above, testable.
pub fn verify_update_with(keys: Option<&[AppKey]>, msg: &[u8], sig: &[u8]) -> Result<(), VerifyError> {
    match keys {
        None => verify_ed25519(&UPDATE_PUBKEY, msg, sig),
        Some(keys) => {
            // A malformed signature is the same failure for every key, so say that one instead of "invalid".
            if sig.len() != 64 {
                return Err(VerifyError::BadSignatureLength(sig.len()));
            }
            for k in keys {
                if verify_ed25519(&k.key, msg, sig).is_ok() {
                    return Ok(());
                }
            }
            Err(VerifyError::Invalid)
        }
    }
}

/// Read `path` and its `.sig` sidecar and verify with [`verify_update`]; returns the verified bytes (one read, so nothing can change between
/// the check and the use), like [`verify_signed_file_bytes`].
pub fn verify_update_file_bytes(path: &Path, sig_path: &Path) -> Result<Vec<u8>, VerifyError> {
    let msg = std::fs::read(path).map_err(|e| VerifyError::Io { path: path.display().to_string(), source: e })?;
    let sig = std::fs::read(sig_path).map_err(|e| VerifyError::Io { path: sig_path.display().to_string(), source: e })?;
    verify_update(&msg, &sig)?;
    Ok(msg)
}

/// A public key as people write it: 64 hex digits, or base64 of the 32 raw bytes, or base64 of the 44-byte SubjectPublicKeyInfo that
/// `openssl pkey -pubout -outform DER` makes, or the PEM of that (`-----BEGIN PUBLIC KEY-----`). Whitespace is ignored.
pub fn parse_public_key(text: &str) -> Result<[u8; 32], String> {
    use base64::Engine;
    let body: String = if text.contains("-----BEGIN") {
        text.lines().filter(|l| !l.starts_with("-----")).collect::<Vec<_>>().join("")
    } else {
        text.to_string()
    };
    let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return Err("the public key is empty".to_string());
    }
    // Hex: exactly 64 digits (a base64 key of 43 or 44 characters is never mistaken for it).
    if compact.len() == 64 && compact.chars().all(|c| c.is_ascii_hexdigit()) {
        let mut out = [0u8; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&compact[2 * i..2 * i + 2], 16).map_err(|e| e.to_string())?;
        }
        return Ok(out);
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&compact)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&compact))
        .map_err(|_| "the public key is not hex or base64".to_string())?;
    match bytes.len() {
        32 => Ok(bytes.try_into().expect("length checked")),
        // SubjectPublicKeyInfo: a fixed 12-byte header, then the key. Check the header, so a DER of some other key type is refused.
        44 if bytes[..12] == [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00] => {
            Ok(bytes[12..].try_into().expect("length checked"))
        }
        44 => Err("that is a DER public key, but not an Ed25519 one".to_string()),
        n => Err(format!("an Ed25519 public key is 32 bytes (or 44 as DER); this one decodes to {n}")),
    }
}

/// The public key as base64 of its 32 raw bytes, the form `glyx keys new` prints and `updater.publicKeys` takes.
pub fn encode_public_key(key: &[u8; 32]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(key)
}

// ── Error type ────────────────────────────────────────────────────────────────

#[derive(Debug, Error)]
pub enum VerifyError {
    #[error("invalid public key bytes: {0}")]
    BadPublicKey(ed25519_dalek::SignatureError),
    #[error("signature is not 64 bytes (got {0})")]
    BadSignatureLength(usize),
    #[error("signature verification failed")]
    Invalid,
    #[error("I/O error reading {path}: {source}")]
    Io { path: String, #[source] source: std::io::Error },
}

// ── Core verify functions ─────────────────────────────────────────────────────

/// Verify an Ed25519 `sig` over `msg` using `pubkey`.
///
/// `pubkey` must be a 32-byte raw Ed25519 public key (not DER/PEM).
/// `sig` must be exactly 64 bytes.
///
/// Returns `Ok(())` on success, `Err(VerifyError)` on any failure.
pub fn verify_ed25519(pubkey: &[u8; 32], msg: &[u8], sig: &[u8]) -> Result<(), VerifyError> {
    let key = VerifyingKey::from_bytes(pubkey)
        .map_err(VerifyError::BadPublicKey)?;

    if sig.len() != 64 {
        return Err(VerifyError::BadSignatureLength(sig.len()));
    }
    let sig_bytes: [u8; 64] = sig.try_into().unwrap();
    let signature = Signature::from_bytes(&sig_bytes);

    key.verify(msg, &signature).map_err(|_| VerifyError::Invalid)
}

/// Read `path` and its `sig_path` sidecar, then verify the file's Ed25519
/// signature using `pubkey`.
///
/// Both files must be readable. The entire file is read into memory for
/// verification — do not use this for very large files (cap DLLs are
/// typically < 10 MB, which is fine).
pub fn verify_signed_file(
    path:     &Path,
    sig_path: &Path,
    pubkey:   &[u8; 32],
) -> Result<(), VerifyError> {
    verify_signed_file_bytes(path, sig_path, pubkey).map(|_| ())
}

/// Like `verify_signed_file` but returns the verified bytes so the caller can
/// use them directly — eliminating the TOCTOU window between verify and re-read.
pub fn verify_signed_file_bytes(
    path:     &Path,
    sig_path: &Path,
    pubkey:   &[u8; 32],
) -> Result<Vec<u8>, VerifyError> {
    let msg = std::fs::read(path).map_err(|e| VerifyError::Io {
        path: path.display().to_string(), source: e,
    })?;
    let sig = std::fs::read(sig_path).map_err(|e| VerifyError::Io {
        path: sig_path.display().to_string(), source: e,
    })?;
    verify_ed25519(pubkey, &msg, &sig)?;
    Ok(msg)
}

// ── Convenience: sign bytes (test/CI use only) ────────────────────────────────

/// Sign `msg` with a raw 32-byte Ed25519 secret key.
///
/// Only available under `#[cfg(test)]` or the `signing` feature so this
/// function cannot be called from production code paths.
#[cfg(any(test, feature = "signing"))]
pub fn sign_ed25519(secret: &[u8; 32], msg: &[u8]) -> [u8; 64] {
    use ed25519_dalek::{SigningKey, Signer};
    let key = SigningKey::from_bytes(secret);
    key.sign(msg).to_bytes()
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    fn random_keypair() -> ([u8; 32], [u8; 32]) {
        // Deterministic "random" for tests — just a fixed seed.
        let secret: [u8; 32] = [
            0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60,
            0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c, 0x44,
            0xda, 0x08, 0x53, 0x99, 0x14, 0x06, 0xb8, 0x96,
            0x85, 0x49, 0x3b, 0x11, 0x82, 0x58, 0x4d, 0xf7,
        ];
        let signing = SigningKey::from_bytes(&secret);
        let pubkey  = signing.verifying_key().to_bytes();
        (secret, pubkey)
    }

    #[test]
    fn roundtrip_sign_verify() {
        let (secret, pubkey) = random_keypair();
        let msg = b"hello glyx-verify";
        let sig = sign_ed25519(&secret, msg);
        assert!(verify_ed25519(&pubkey, msg, &sig).is_ok());
    }

    #[test]
    fn tampered_message_rejected() {
        let (secret, pubkey) = random_keypair();
        let msg = b"original message";
        let sig = sign_ed25519(&secret, msg);
        assert!(verify_ed25519(&pubkey, b"tampered message", &sig).is_err());
    }

    #[test]
    fn tampered_signature_rejected() {
        let (secret, pubkey) = random_keypair();
        let msg = b"message";
        let mut sig = sign_ed25519(&secret, msg);
        sig[0] ^= 0xFF; // flip first byte
        assert!(verify_ed25519(&pubkey, msg, &sig).is_err());
    }

    #[test]
    fn wrong_pubkey_rejected() {
        let (secret, _pubkey) = random_keypair();
        let (_, other_pubkey) = {
            let s: [u8; 32] = [0xAB; 32];
            let k = SigningKey::from_bytes(&s);
            (s, k.verifying_key().to_bytes())
        };
        let msg = b"message";
        let sig = sign_ed25519(&secret, msg);
        assert!(verify_ed25519(&other_pubkey, msg, &sig).is_err());
    }

    #[test]
    fn short_signature_rejected() {
        let (_secret, pubkey) = random_keypair();
        let result = verify_ed25519(&pubkey, b"msg", &[0u8; 32]);
        assert!(matches!(result, Err(VerifyError::BadSignatureLength(32))));
    }

    #[test]
    fn verify_signed_file_roundtrip() {
        let (secret, pubkey) = random_keypair();
        let dir  = std::env::temp_dir();
        let file = dir.join("glyx_verify_test.bin");
        let sig  = dir.join("glyx_verify_test.bin.sig");
        let msg  = b"test file content";
        std::fs::write(&file, msg).unwrap();
        let sig_bytes = sign_ed25519(&secret, msg);
        std::fs::write(&sig, sig_bytes).unwrap();
        assert!(verify_signed_file(&file, &sig, &pubkey).is_ok());
        // Tamper with file.
        std::fs::write(&file, b"tampered").unwrap();
        assert!(verify_signed_file(&file, &sig, &pubkey).is_err());
    }

    #[test]
    fn embedded_pubkeys_are_valid_ed25519_keys() {
        // Ensure the include_bytes! + strip_spki_header produced parseable keys.
        assert!(VerifyingKey::from_bytes(&CAP_PUBKEY).is_ok());
        assert!(VerifyingKey::from_bytes(&UPDATE_PUBKEY).is_ok());
    }

    // R6: forged/missing cap .sig rejection tests.

    #[test]
    fn forged_signature_rejected() {
        let (_secret, pubkey) = random_keypair();
        // A different fixed seed — produces a distinct keypair.
        let bad_secret: [u8; 32] = [
            0x4c, 0xcd, 0x08, 0x9b, 0x28, 0xff, 0x96, 0xda,
            0x9d, 0xb6, 0xc3, 0x46, 0xec, 0x11, 0x40, 0x42,
            0x17, 0x42, 0x19, 0xa8, 0x5a, 0x7e, 0xe9, 0xbb,
            0x23, 0x0b, 0xc3, 0x72, 0x8e, 0x74, 0xda, 0xb3,
        ];
        let bad_sig = sign_ed25519(&bad_secret, b"real content");
        assert!(verify_ed25519(&pubkey, b"real content", &bad_sig).is_err(),
            "signature from a different key must be rejected");
    }

    #[test]
    fn tampered_content_rejected() {
        let (secret, pubkey) = random_keypair();
        let sig = sign_ed25519(&secret, b"original");
        assert!(verify_ed25519(&pubkey, b"tampered", &sig).is_err(),
            "signature must not verify against different content");
    }

    #[test]
    fn missing_sig_file_rejected() {
        let dir  = std::env::temp_dir();
        let file = dir.join("glyx_verify_missing_sig_test.bin");
        let sig  = dir.join("glyx_verify_missing_sig_test.bin.sig");
        std::fs::write(&file, b"content").unwrap();
        let _ = std::fs::remove_file(&sig); // ensure it doesn't exist
        assert!(verify_signed_file(&file, &sig, &CAP_PUBKEY).is_err(),
            "missing signature file must be rejected");
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn zero_sig_rejected() {
        let (_secret, pubkey) = random_keypair();
        assert!(verify_ed25519(&pubkey, b"msg", &[0u8; 64]).is_err(),
            "all-zero signature must be rejected");
    }

    // F5: tampered pending.js must be rejected and same bytes returned on success.

    #[test]
    fn pending_js_tampered_rejected() {
        let (secret, pubkey) = random_keypair();
        let dir     = std::env::temp_dir();
        let js_path = dir.join("glyx_f5_pending.js");
        let sig_path = dir.join("glyx_f5_pending.js.sig");
        let original = b"console.log('update v2');";

        // Write file + valid sig.
        std::fs::write(&js_path, original).unwrap();
        let sig = sign_ed25519(&secret, original);
        std::fs::write(&sig_path, sig).unwrap();

        // Tamper with the file AFTER signing.
        std::fs::write(&js_path, b"console.log('malicious');").unwrap();

        assert!(verify_signed_file_bytes(&js_path, &sig_path, &pubkey).is_err(),
            "tampered pending.js must be rejected");

        // Clean up, restore original, verify bytes are returned.
        std::fs::write(&js_path, original).unwrap();
        let sig2 = sign_ed25519(&secret, original);
        std::fs::write(&sig_path, sig2).unwrap();

        let bytes = verify_signed_file_bytes(&js_path, &sig_path, &pubkey)
            .expect("valid pending.js should succeed");
        assert_eq!(bytes, original, "returned bytes must match the signed content");

        let _ = std::fs::remove_file(&js_path);
        let _ = std::fs::remove_file(&sig_path);
    }
}

#[cfg(test)]
mod app_key_tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    fn key(seed: u8) -> ([u8; 32], AppKey) {
        let secret = [seed; 32];
        let public = SigningKey::from_bytes(&secret).verifying_key().to_bytes();
        (secret, AppKey { id: format!("k{seed}"), key: public })
    }

    #[test]
    fn with_no_app_keys_glyx_s_own_key_decides() {
        // Nothing is signed with the real update key here (its private half is a CI secret), so a signature by any other key fails.
        let (secret, _) = key(1);
        let sig = sign_ed25519(&secret, b"update");
        assert!(matches!(verify_update_with(None, b"update", &sig), Err(VerifyError::Invalid)));
    }

    #[test]
    fn an_update_signed_with_any_one_of_the_app_s_keys_is_accepted() {
        let (s1, k1) = key(1);
        let (s2, k2) = key(2);
        let keys = [k1, k2];
        assert!(verify_update_with(Some(&keys), b"v2", &sign_ed25519(&s1, b"v2")).is_ok());
        assert!(verify_update_with(Some(&keys), b"v2", &sign_ed25519(&s2, b"v2")).is_ok(), "the backup key also works");
    }

    #[test]
    fn a_key_that_is_not_the_app_s_is_refused_and_so_is_a_changed_update() {
        let (s1, k1) = key(1);
        let (s9, _) = key(9);
        let keys = [k1];
        assert!(matches!(verify_update_with(Some(&keys), b"v2", &sign_ed25519(&s9, b"v2")), Err(VerifyError::Invalid)));
        assert!(matches!(verify_update_with(Some(&keys), b"v2-tampered", &sign_ed25519(&s1, b"v2")), Err(VerifyError::Invalid)));
        assert!(matches!(verify_update_with(Some(&keys), b"v2", &[0u8; 10]), Err(VerifyError::BadSignatureLength(10))));
        assert!(matches!(verify_update_with(Some(&[]), b"v2", &sign_ed25519(&s1, b"v2")), Err(VerifyError::Invalid)), "an empty list trusts nothing");
    }

    #[test]
    fn the_app_s_keys_replace_glyx_s_rather_than_add_to_it() {
        // An app with its own key does not accept a signature made with Glyx's: the private half of UPDATE_PUBKEY is not known here, so
        // this shows it the other way: a signature that only the app key made passes, and the built-in key alone is not consulted.
        let (s1, k1) = key(1);
        assert!(verify_update_with(Some(&[k1]), b"x", &sign_ed25519(&s1, b"x")).is_ok());
        assert!(verify_update_with(None, b"x", &sign_ed25519(&s1, b"x")).is_err());
    }

    #[test]
    fn the_first_call_sets_the_keys_and_later_ones_change_nothing() {
        // The registry is process-wide, so this is the only test that touches it.
        assert!(!set_app_update_keys(vec![]), "an empty list sets nothing");
        assert!(app_update_keys().is_none());
        let (_, k1) = key(1);
        let (_, k2) = key(2);
        assert!(set_app_update_keys(vec![k1.clone()]));
        assert!(!set_app_update_keys(vec![k2]), "a second call is ignored");
        assert_eq!(app_update_keys().unwrap(), &[k1][..]);
        assert!(update_trust_description().contains("k1"));
    }

    #[test]
    fn public_keys_are_read_as_hex_base64_der_and_pem() {
        let (_, k) = key(3);
        let raw = k.key;
        let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(parse_public_key(&hex).unwrap(), raw);
        assert_eq!(parse_public_key(&hex.to_uppercase()).unwrap(), raw);
        let b64 = encode_public_key(&raw);
        assert_eq!(parse_public_key(&b64).unwrap(), raw);
        assert_eq!(parse_public_key(&format!("  {b64}\n")).unwrap(), raw);
        // The 44-byte SubjectPublicKeyInfo openssl writes, bare and as PEM.
        let mut der = vec![0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];
        der.extend_from_slice(&raw);
        use base64::Engine;
        let der_b64 = base64::engine::general_purpose::STANDARD.encode(&der);
        assert_eq!(parse_public_key(&der_b64).unwrap(), raw);
        let pem = format!("-----BEGIN PUBLIC KEY-----\n{der_b64}\n-----END PUBLIC KEY-----\n");
        assert_eq!(parse_public_key(&pem).unwrap(), raw);
    }

    #[test]
    fn a_bad_public_key_says_what_is_wrong() {
        assert!(parse_public_key("").unwrap_err().contains("empty"));
        assert!(parse_public_key("not a key!!").unwrap_err().contains("hex or base64"));
        assert!(parse_public_key("AAAA").unwrap_err().contains("decodes to 3"));
        use base64::Engine;
        let other_der = base64::engine::general_purpose::STANDARD.encode([7u8; 44]);
        assert!(parse_public_key(&other_der).unwrap_err().contains("not an Ed25519"));
    }

    #[test]
    fn the_built_in_update_key_parses_back_from_its_own_encoding() {
        assert_eq!(parse_public_key(&encode_public_key(&UPDATE_PUBKEY)).unwrap(), UPDATE_PUBKEY);
    }

    #[test]
    fn a_file_is_verified_with_the_same_rule_and_the_bytes_come_back() {
        let (s1, k1) = key(1);
        let dir = std::env::temp_dir().join(format!("glyx-verify-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pending.js");
        std::fs::write(&file, b"console.log(1)").unwrap();
        let sig = dir.join("pending.js.sig");
        std::fs::write(&sig, sign_ed25519(&s1, b"console.log(1)")).unwrap();
        let msg = std::fs::read(&file).unwrap();
        let sigb = std::fs::read(&sig).unwrap();
        assert!(verify_update_with(Some(&[k1]), &msg, &sigb).is_ok());
        std::fs::remove_dir_all(dir).ok();
    }
}
