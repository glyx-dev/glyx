//! `glyx keys`: the keys that sign an app's own updates.
//!
//! An app that updates itself (the `updater` capability) is trusted by the key its updates are signed with. Glyx's own key signs Glyx's
//! releases, not yours, so the app lists the public keys it trusts in its config (`updater.publicKeys`) and the author signs each release
//! with the matching private key:
//!
//!   glyx keys new                          make a key pair; prints the public key and the config to paste
//!   glyx keys sign dist/app.exe --key k    write dist/app.exe.sig next to the file
//!   glyx keys sign bundle.js --key-env KEY the same, reading the private key from an environment variable (a CI secret)
//!   glyx keys verify app.exe --public ...  check a file the way an installed app does
//!   glyx keys public --key k               print the public key of a private key file
//!
//! The private key is 32 raw bytes, the same file `glyx caps keygen` makes. Keep it out of the repository. Make two keys and keep the second
//! offline: list both in `updater.publicKeys`, and a lost or leaked first key can be replaced by an update signed with the second.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use ed25519_dalek::SigningKey;

/// A new key pair: the private key as 32 raw bytes, and the public key.
pub(crate) fn generate() -> ([u8; 32], [u8; 32]) {
    use rand_core::OsRng;
    let key = SigningKey::generate(&mut OsRng);
    (key.to_bytes(), key.verifying_key().to_bytes())
}

/// The public key belonging to a private key.
pub(crate) fn public_of(secret: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(secret).verifying_key().to_bytes()
}

/// The private key from a file of 32 raw bytes, or from an environment variable holding it as base64 or hex (what a CI secret holds).
/// Exactly one source must be given.
pub(crate) fn read_secret(file: Option<&Path>, env_name: Option<&str>, env: &dyn Fn(&str) -> Option<String>) -> Result<[u8; 32]> {
    match (file, env_name) {
        (Some(_), Some(_)) => bail!("give the key as --key <file> or --key-env <VARIABLE>, not both"),
        (None, None) => bail!("give the private key with --key <file> or --key-env <VARIABLE>"),
        (Some(path), None) => {
            let bytes = std::fs::read(path).with_context(|| format!("cannot read the private key {}", path.display()))?;
            bytes.as_slice().try_into().map_err(|_| {
                anyhow::anyhow!("the private key must be exactly 32 raw bytes (that file has {}): use the file `glyx keys new` wrote", bytes.len())
            })
        }
        (None, Some(name)) => {
            let text = env(name).with_context(|| format!("the environment variable {name} is not set"))?;
            // The same readable forms as a public key: base64 or hex of the 32 bytes (the parser does not care which half it is).
            glyx_verify::parse_public_key(text.trim())
                .map_err(|e| anyhow::anyhow!("{name} does not hold a 32-byte key as base64 or hex: {e}"))
        }
    }
}

/// The config an app pastes in: the public keys it trusts for its own updates.
pub(crate) fn config_snippet(id: &str, public: &[u8; 32]) -> String {
    format!(
        "updater: {{\n    // ... owner, repo, binName as before ...\n    publicKeys: [{{ id: {id:?}, key: {:?} }}],\n  }}",
        glyx_verify::encode_public_key(public)
    )
}

/// Sign the contents of `file` and write the 64-byte signature to `<file>.sig`; answers that path.
pub(crate) fn sign_file(file: &Path, secret: &[u8; 32]) -> Result<PathBuf> {
    let bytes = std::fs::read(file).with_context(|| format!("cannot read {}", file.display()))?;
    let sig = glyx_verify::sign_ed25519(secret, &bytes);
    let mut name = file.as_os_str().to_owned();
    name.push(".sig");
    let sig_path = PathBuf::from(name);
    std::fs::write(&sig_path, sig).with_context(|| format!("cannot write {}", sig_path.display()))?;
    Ok(sig_path)
}

/// Whether `sig` is a valid signature of `file` by `public`.
pub(crate) fn verify_file(file: &Path, sig: &Path, public: &[u8; 32]) -> Result<()> {
    let bytes = std::fs::read(file).with_context(|| format!("cannot read {}", file.display()))?;
    let sig = std::fs::read(sig).with_context(|| format!("cannot read {}", sig.display()))?;
    glyx_verify::verify_ed25519(public, &bytes, &sig).map_err(|e| anyhow::anyhow!("{e}"))
}

/// Write a private key file that nobody else can read, and never over a file that is already there (a key overwritten is an app that can
/// no longer sign its updates).
fn write_private_key(out: &Path, secret: &[u8; 32]) -> Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(out).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            anyhow::anyhow!("{} already exists: not overwriting a key (choose another --out, or delete it if you are sure)", out.display())
        } else {
            anyhow::anyhow!("cannot write {}: {e}", out.display())
        }
    })?;
    file.write_all(secret)?;
    Ok(())
}

pub fn cmd_keys_new(out: &Path, id: &str) -> Result<()> {
    let (secret, public) = generate();
    write_private_key(out, &secret)?;
    println!("Private key written to: {}", out.display());
    println!("  Keep it out of the repository. Store it as a secret in your CI, and make a copy somewhere safe: an app whose");
    println!("  key is lost cannot be updated with a new one unless it also trusts a second key.");
    println!();
    println!("Public key (base64): {}", glyx_verify::encode_public_key(&public));
    println!();
    println!("Add it to glyx.config, so the app trusts updates signed with it:");
    println!();
    println!("  {}", config_snippet(id, &public));
    println!();
    println!("Tip: run this twice and list both keys. Keep the second private key offline; if the first is ever lost or leaked,");
    println!("an update signed with the second can replace it.");
    println!();
    println!("Sign each release with:  glyx keys sign <file> --key {}", out.display());
    Ok(())
}

pub fn cmd_keys_public(key: &Path) -> Result<()> {
    let secret = read_secret(Some(key), None, &|n| std::env::var(n).ok())?;
    println!("{}", glyx_verify::encode_public_key(&public_of(&secret)));
    Ok(())
}

pub fn cmd_keys_sign(file: &Path, key: Option<&Path>, key_env: Option<&str>) -> Result<()> {
    let secret = read_secret(key, key_env, &|n| std::env::var(n).ok())?;
    let sig = sign_file(file, &secret)?;
    println!("Signed: {}", sig.display());
    println!("  public key: {}", glyx_verify::encode_public_key(&public_of(&secret)));
    Ok(())
}

pub fn cmd_keys_verify(file: &Path, sig: Option<&Path>, public: &str) -> Result<()> {
    let public = glyx_verify::parse_public_key(public).map_err(|e| anyhow::anyhow!("--public: {e}"))?;
    let sig_path = match sig {
        Some(p) => p.to_path_buf(),
        None => {
            let mut name = file.as_os_str().to_owned();
            name.push(".sig");
            PathBuf::from(name)
        }
    };
    verify_file(file, &sig_path, &public)?;
    println!("OK: {} is signed by that key.", file.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("glyx-keys-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_signature_made_with_a_key_verifies_with_its_public_key_only() {
        let dir = temp_dir("sign");
        let file = dir.join("app.bin");
        std::fs::write(&file, b"release 1.2.3").unwrap();
        let (secret, public) = generate();
        let sig = sign_file(&file, &secret).unwrap();
        assert_eq!(sig, dir.join("app.bin.sig"));
        assert_eq!(std::fs::read(&sig).unwrap().len(), 64);
        assert!(verify_file(&file, &sig, &public).is_ok());
        let (_, other) = generate();
        assert!(verify_file(&file, &sig, &other).is_err(), "another key does not verify it");
        std::fs::write(&file, b"release 1.2.4").unwrap();
        assert!(verify_file(&file, &sig, &public).is_err(), "a changed file does not verify");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn the_public_key_is_derived_from_the_private_one_and_matches_what_the_app_will_parse() {
        let (secret, public) = generate();
        assert_eq!(public_of(&secret), public);
        let snippet = config_snippet("main", &public);
        assert!(snippet.contains("publicKeys"));
        // What is in the snippet is what the runtime's parser reads back.
        let key = snippet.split("key: \"").nth(1).unwrap().split('"').next().unwrap();
        assert_eq!(glyx_verify::parse_public_key(key).unwrap(), public);
    }

    #[test]
    fn a_key_file_must_be_32_bytes_and_the_message_says_what_to_use() {
        let dir = temp_dir("badkey");
        let file = dir.join("k.bin");
        std::fs::write(&file, [1u8; 31]).unwrap();
        let err = read_secret(Some(&file), None, &|_| None).unwrap_err().to_string();
        assert!(err.contains("32 raw bytes") && err.contains("31"), "{err}");
        assert!(read_secret(Some(&dir.join("missing")), None, &|_| None).is_err());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn the_key_can_come_from_an_environment_variable_as_base64_or_hex() {
        let (secret, _) = generate();
        let b64 = glyx_verify::encode_public_key(&secret); // the same 32-byte encoding, whatever the half
        let hex: String = secret.iter().map(|b| format!("{b:02x}")).collect();
        for text in [b64.clone(), format!("  {b64}\n"), hex] {
            let got = read_secret(None, Some("K"), &|n| (n == "K").then(|| text.clone())).unwrap();
            assert_eq!(got, secret);
        }
        assert!(read_secret(None, Some("K"), &|_| None).unwrap_err().to_string().contains("not set"));
        assert!(read_secret(None, Some("K"), &|_| Some("zzz".into())).unwrap_err().to_string().contains("32-byte key"));
    }

    #[test]
    fn exactly_one_source_for_the_key() {
        let f = Path::new("k.bin");
        assert!(read_secret(Some(f), Some("K"), &|_| None).unwrap_err().to_string().contains("not both"));
        assert!(read_secret(None, None, &|_| None).unwrap_err().to_string().contains("--key"));
    }

    #[test]
    fn a_new_key_is_never_written_over_an_existing_file() {
        let dir = temp_dir("overwrite");
        let out = dir.join("key.bin");
        let (secret, _) = generate();
        write_private_key(&out, &secret).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), secret);
        let (second, _) = generate();
        let err = write_private_key(&out, &second).unwrap_err().to_string();
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(std::fs::read(&out).unwrap(), secret, "the first key is untouched");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn verify_reads_the_sidecar_next_to_the_file_by_default_and_checks_the_key_text() {
        let dir = temp_dir("verify");
        let file = dir.join("bundle.js");
        std::fs::write(&file, b"1+1").unwrap();
        let (secret, public) = generate();
        sign_file(&file, &secret).unwrap();
        let text = glyx_verify::encode_public_key(&public);
        assert!(cmd_keys_verify(&file, None, &text).is_ok());
        let (_, other) = generate();
        assert!(cmd_keys_verify(&file, None, &glyx_verify::encode_public_key(&other)).is_err());
        assert!(cmd_keys_verify(&file, None, "nonsense!!").unwrap_err().to_string().contains("--public"));
        std::fs::remove_dir_all(dir).ok();
    }
}
