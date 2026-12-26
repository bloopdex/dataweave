//! Secrets at rest and tokens. Connection passwords are encrypted with XChaCha20-Poly1305 under a 256-bit key
//! (the key file in the data directory, or WEFTCHECK_SECRET_KEY); account passwords are Argon2id hashes; session
//! tokens are stored only as BLAKE3 hashes.

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use std::path::Path;

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("the operating system's random number generator is unavailable");
    b
}

/// A 256-bit random token, hex encoded.
pub fn token() -> String {
    weftcheck_core::adapter::hex(&random_bytes::<32>())
}

/// What the database stores for a token: its BLAKE3 hash.
pub fn token_hash(token: &str) -> Vec<u8> {
    blake3::hash(token.as_bytes()).as_bytes().to_vec()
}

/// Constant-time comparison of two strings (via their hashes; blake3::Hash's `==` is constant-time).
pub fn same(a: &str, b: &str) -> bool {
    blake3::hash(a.as_bytes()) == blake3::hash(b.as_bytes())
}

pub fn hash_password(pw: &str) -> String {
    let salt = SaltString::encode_b64(&random_bytes::<16>()).expect("16 bytes is a valid salt");
    // Argon2::default() is Argon2id v19, m = 19 MiB, t = 2, p = 1 (the OWASP minimum).
    Argon2::default()
        .hash_password(pw.as_bytes(), &salt)
        .expect("argon2 accepts any password up to 4 GiB")
        .to_string()
}

pub fn verify_password(pw: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
}

/// The hash checked when a username does not exist, so that answer takes as long as a wrong password.
pub fn dummy_hash() -> &'static str {
    static H: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    H.get_or_init(|| hash_password("weftcheck-dummy-password"))
}

/// The account password rules.
pub fn password_policy(username: &str, pw: &str) -> Result<(), &'static str> {
    let n = pw.chars().count();
    if n < 12 {
        return Err("the password must have at least 12 characters");
    }
    if n > 256 {
        return Err("the password must have at most 256 characters");
    }
    if pw.eq_ignore_ascii_case(username) {
        return Err("the password must not be the username");
    }
    Ok(())
}

pub struct Vault {
    cipher: XChaCha20Poly1305,
}

impl Vault {
    /// The key from WEFTCHECK_SECRET_KEY (64 hex digits), else `<data>/secret.key`, created on first start.
    pub fn open(data_dir: &Path) -> Result<Vault, String> {
        let key: [u8; 32] = if let Ok(hex) = std::env::var("WEFTCHECK_SECRET_KEY") {
            weftcheck_core::adapter::parse_key_hex(hex.trim())
                .map_err(|_| "WEFTCHECK_SECRET_KEY must be 64 hexadecimal digits".to_string())?
        } else {
            let path = data_dir.join("secret.key");
            match std::fs::read(&path) {
                Ok(b) => b
                    .try_into()
                    .map_err(|_| format!("{} must hold exactly 32 bytes", path.display()))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let k = random_bytes::<32>();
                    write_private(&path, &k).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
                    k
                }
                Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
            }
        };
        Ok(Vault {
            cipher: XChaCha20Poly1305::new((&key).into()),
        })
    }

    /// nonce (24 bytes) ‖ ciphertext. `aad` binds the value to its row, so a value moved to another row fails.
    pub fn seal(&self, plain: &str, aad: &str) -> Vec<u8> {
        let nonce = random_bytes::<24>();
        let mut out = nonce.to_vec();
        out.extend(
            self.cipher
                .encrypt(
                    XNonce::from_slice(&nonce),
                    Payload {
                        msg: plain.as_bytes(),
                        aad: aad.as_bytes(),
                    },
                )
                .expect("encryption does not fail for in-memory buffers"),
        );
        out
    }

    pub fn open_sealed(&self, sealed: &[u8], aad: &str) -> Result<String, String> {
        if sealed.len() < 24 {
            return Err("stored secret is truncated".into());
        }
        let (nonce, ct) = sealed.split_at(24);
        let plain = self
            .cipher
            .decrypt(
                XNonce::from_slice(nonce),
                Payload {
                    msg: ct,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| {
                "stored secret cannot be decrypted: the secret key changed or the data was altered".to_string()
            })?;
        String::from_utf8(plain).map_err(|_| "stored secret is not UTF-8".into())
    }
}

/// Creates a file readable only by its owner (on Unix; on Windows it inherits the directory's ACL).
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)?.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_hash_and_verify() {
        let h = hash_password("correct horse battery");
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_password("correct horse battery", &h));
        assert!(!verify_password("correct horse batterY", &h));
        assert!(!verify_password("x", "not a hash"));
        assert!(password_policy("admin", "short").is_err());
        assert!(password_policy("administrator", "Administrator").is_err());
        assert!(password_policy("admin", "a long enough one").is_ok());
    }

    #[test]
    fn sealed_values_are_bound_to_their_row() {
        let dir = tempfile::tempdir().unwrap();
        let v = Vault::open(dir.path()).unwrap();
        let s = v.seal("pw", "connection:1");
        assert!(!s.windows(2).any(|w| w == b"pw"));
        assert_eq!(v.open_sealed(&s, "connection:1").unwrap(), "pw");
        assert!(v.open_sealed(&s, "connection:2").is_err());
        // The key persists: a second open decrypts.
        assert_eq!(
            Vault::open(dir.path())
                .unwrap()
                .open_sealed(&s, "connection:1")
                .unwrap(),
            "pw"
        );
        assert!(same("a", "a") && !same("a", "b"));
        assert_ne!(token(), token());
    }
}
