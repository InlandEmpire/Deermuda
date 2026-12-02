//! The launcher's encrypted connection: TLS 1.3 on the HTTP port, with a raw public key (RFC 7250) instead of a
//! certificate. The server makes its own Ed25519 key on first start and keeps it in a file. Deermuda-Client-Launcher
//! remembers the key's fingerprint the first time it connects (and the operator can publish it), so no certificate
//! authority is involved.
//!
//! The game itself can't speak TLS (it always sends plain HTTP to port 80). The launcher's bridge carries the game's
//! requests over this connection instead.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use sha2::{Digest, Sha256};

/// A TLS record starts with this byte (handshake); a plain HTTP request starts with a letter.
pub const HANDSHAKE_BYTE: u8 = 0x16;

pub struct Identity {
    pub config: Arc<rustls::ServerConfig>,
    /// `SHA256:<base64>` of the public key, as the launcher shows it.
    pub fingerprint: String,
}

/// Loads the key from `path`, or makes a new one there if the file doesn't exist (the bool says it was made).
/// An existing file that isn't a valid key is an error, never overwritten.
pub fn load_or_create(path: &Path) -> Result<(Identity, bool), String> {
    let created = !path.exists();
    if created {
        let rng = ring::rand::SystemRandom::new();
        let doc = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "cannot generate a key".to_string())?;
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
        f.write_all(doc.as_ref()).and_then(|_| f.sync_all()).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    let der = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok((identity(der)?, created))
}

/// The TLS setup for a PKCS#8 Ed25519 key.
pub fn identity(pkcs8: Vec<u8>) -> Result<Identity, String> {
    let key = rustls::crypto::ring::sign::any_eddsa_type(&PrivatePkcs8KeyDer::from(pkcs8))
        .map_err(|_| "not an Ed25519 key (PKCS#8); move the file away to make a new one".to_string())?;
    let spki = key.public_key().ok_or("the key has no public key")?.as_ref().to_vec();
    let fingerprint = fingerprint(&spki);
    let certified = rustls::sign::CertifiedKey::new(vec![CertificateDer::from(spki)], key);
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(rustls::server::AlwaysResolvesServerRawPublicKeys::new(Arc::new(certified))));
    Ok(Identity { config: Arc::new(config), fingerprint })
}

/// `SHA256:` and the unpadded standard base64 of the SHA-256 of the public key (SubjectPublicKeyInfo DER), the same
/// form ssh uses. Deermuda-Client-Launcher computes it the same way.
pub fn fingerprint(spki: &[u8]) -> String {
    format!("SHA256:{}", base64(&Sha256::digest(spki)))
}

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_and_fingerprint() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg");
        assert_eq!(base64(b"fo"), "Zm8");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        // the launcher has the same test vector
        assert_eq!(fingerprint(b"deermuda"), "SHA256:6SNiKc+beAwrfYPbzbBCGXZO9yF3ADMO6JwhFy4yTPo");
    }

    #[test]
    fn key_file_is_made_once_and_kept() {
        let dir = std::env::temp_dir().join(format!("deermuda-tls-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("sub").join("deermuda-tls.key");
        let (a, created) = load_or_create(&path).unwrap();
        assert!(created && a.fingerprint.starts_with("SHA256:") && a.fingerprint.len() == 7 + 43);
        let (b, created) = load_or_create(&path).unwrap();
        assert!(!created);
        assert_eq!(a.fingerprint, b.fingerprint, "the same key after a restart");
        std::fs::write(&path, b"not a key").unwrap();
        assert!(load_or_create(&path).is_err(), "a broken key file is an error");
        assert_eq!(std::fs::read(&path).unwrap(), b"not a key", "and is never overwritten");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
