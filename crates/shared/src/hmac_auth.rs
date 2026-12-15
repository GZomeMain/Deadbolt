use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

/// Generates a 16-character lowercase hex nonce (8 cryptographically random bytes).
pub fn generate_nonce_hex() -> String {
    let mut bytes = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Generates a 32-byte (256-bit) cryptographically random session secret.
pub fn generate_session_secret() -> [u8; 32] {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes
}

/// Computes `HMAC-SHA256(session_secret, nonce + ext_id)` as lowercase hex.
pub fn compute_pong_hmac(secret: &[u8], nonce: &str, ext_id: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key size");
    mac.update(nonce.as_bytes());
    mac.update(ext_id.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// Constant-time verification of a hex-encoded `HMAC-SHA256(session_secret, nonce + ext_id)`.
pub fn verify_pong_hmac(secret: &[u8], nonce: &str, ext_id: &str, provided_hex: &str) -> bool {
    let Ok(provided_bytes) = hex::decode(provided_hex) else {
        return false;
    };
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key size");
    mac.update(nonce.as_bytes());
    mac.update(ext_id.as_bytes());
    mac.verify_slice(&provided_bytes).is_ok()
}

/// Computes `HMAC-SHA256(key, data)` as lowercase hex (used for `state.json` integrity).
pub fn compute_state_hmac(key: &[u8], data: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key size");
    mac.update(data);
    hex::encode(mac.finalize().into_bytes())
}

/// Constant-time verification of `HMAC-SHA256(key, data)`.
pub fn verify_state_hmac(key: &[u8], data: &[u8], expected_hex: &str) -> bool {
    let Ok(expected_bytes) = hex::decode(expected_hex) else {
        return false;
    };
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key size");
    mac.update(data);
    mac.verify_slice(&expected_bytes).is_ok()
}

/// Generates a single-use CSPRNG alphanumeric challenge string for `UnlockMethod::RandomText`.
pub fn generate_random_text_challenge(char_count: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let count = char_count.max(1);
    let mut out = String::with_capacity(count);
    let mut buf = [0u8; 64];
    while out.len() < count {
        rand::rngs::OsRng.fill_bytes(&mut buf);
        for &b in &buf {
            if out.len() >= count {
                break;
            }
            // Rejection sampling to avoid modulo bias (57 * 4 = 228)
            if b < 228 {
                let idx = (b as usize) % ALPHABET.len();
                out.push(ALPHABET[idx] as char);
            }
        }
    }
    out
}

/// Computes `SHA-256(salt_bytes || passcode_utf8)` as lowercase hex.
pub fn hash_passcode(salt_hex: &str, passcode: &str) -> Option<String> {
    let salt = hex::decode(salt_hex.trim()).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(&salt);
    hasher.update(passcode.as_bytes());
    Some(hex::encode(hasher.finalize()))
}

/// Constant-time verification of a salted SHA-256 passcode hash.
pub fn verify_passcode(salt_hex: &str, expected_hash_hex: &str, candidate: &str) -> bool {
    let Some(actual_hex) = hash_passcode(salt_hex, candidate) else {
        return false;
    };
    let Ok(actual) = hex::decode(&actual_hex) else {
        return false;
    };
    let Ok(expected) = hex::decode(expected_hash_hex.trim()) else {
        return false;
    };
    if actual.len() != expected.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in actual.iter().zip(expected.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pong_hmac_roundtrip_and_tamper_rejection() {
        let secret = generate_session_secret();
        let nonce = generate_nonce_hex();
        assert_eq!(nonce.len(), 16);

        let tag = compute_pong_hmac(&secret, &nonce, "deadbolt@deadbolt.invalid");
        assert!(verify_pong_hmac(&secret, &nonce, "deadbolt@deadbolt.invalid", &tag));
        assert!(!verify_pong_hmac(&secret, &nonce, "other@ext", &tag));
        assert!(!verify_pong_hmac(&secret, "0000000000000000", "deadbolt@deadbolt.invalid", &tag));
        assert!(!verify_pong_hmac(&[0u8; 32], &nonce, "deadbolt@deadbolt.invalid", &tag));
    }

    #[test]
    fn shared_test_vector_matches_extension_webcrypto() {
        let secret = hex::decode(
            "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
        )
        .unwrap();
        let nonce = "deadbeefcafebabe";
        let ext_id = "deadbolt@deadbolt.invalid";
        let digest = compute_pong_hmac(&secret, nonce, ext_id);
        assert_eq!(
            digest,
            "f54f5591a7af3d30126088002e934a1667ad2073b9af5ff7b26223f156f26d66"
        );
    }
}
