use sha2::{Digest, Sha256};
use std::io::Read;

pub fn random_hex(num_bytes: usize) -> std::io::Result<String> {
    let mut buf = vec![0u8; num_bytes];
    let mut f = std::fs::File::open("/dev/urandom")?;
    f.read_exact(&mut buf)?;
    Ok(hex_encode(&buf))
}

pub fn sha256_hex(input: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input);
    hex_encode(&hasher.finalize())
}

/// Key-stretched salted hash for local operator passphrase verification.
pub fn derive_password_hash(password: &str, salt_hex: &str) -> String {
    let mut state = Vec::from(salt_hex.as_bytes());
    state.push(b':');
    state.extend_from_slice(password.as_bytes());
    let mut digest = Sha256::digest(&state);

    for round in 0u32..40_000 {
        let mut h = Sha256::new();
        h.update(digest);
        h.update(salt_hex.as_bytes());
        h.update(round.to_le_bytes());
        digest = h.finalize();
    }
    hex_encode(&digest)
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.as_bytes().iter().zip(b.as_bytes().iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(LUT[(b >> 4) as usize] as char);
        out.push(LUT[(b & 0x0f) as usize] as char);
    }
    out
}
