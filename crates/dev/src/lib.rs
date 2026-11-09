pub mod http;
pub mod pin;
pub mod wire;

use sha2::{Digest, Sha256};

pub const PORT: u16 = 7878;
pub const SOCKET: &str = "/run/mio/devd.sock";

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

pub fn sha256_hex(data: &[u8]) -> String {
    to_hex(&Sha256::digest(data))
}

pub fn token_hash(token: &str) -> String {
    sha256_hex(format!("mio-token\n{token}").as_bytes())
}

pub fn pair_code(fingerprint: &str, nonce: &str) -> String {
    let d = Sha256::digest(format!("mio-pair\n{fingerprint}\n{nonce}").as_bytes());
    let n = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) % 1_000_000;
    format!("{n:06}")
}

pub fn log_level(line: &str) -> Option<&'static str> {
    let l = line.to_ascii_lowercase();
    if ["panicked at", "error", "fatal", "segfault", "out of memory"]
        .iter()
        .any(|w| l.contains(w))
    {
        return Some("error");
    }
    if [
        "warn",
        "cannot ",
        "can't ",
        "failed",
        "unable to",
        "timed out",
    ]
    .iter()
    .any(|w| l.contains(w))
    {
        return Some("warn");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_problem_lines() {
        assert_eq!(
            log_level("thread 'main' panicked at src/x.rs:1"),
            Some("error")
        );
        assert_eq!(log_level("mio: cannot cache shows: gone"), Some("warn"));
        assert_eq!(log_level("mio: press at 1,2 on Home"), None);
    }

    #[test]
    fn hex_round_trips() {
        let bytes = [0u8, 1, 0xab, 0xff];
        assert_eq!(to_hex(&bytes), "0001abff");
        assert_eq!(from_hex("0001abff").unwrap(), bytes);
        assert!(from_hex("abc").is_none());
        assert!(from_hex("zz").is_none());
    }

    #[test]
    fn pair_codes_depend_on_both_inputs() {
        let a = pair_code("aa", "01");
        assert_eq!(a.len(), 6);
        assert!(a.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(a, pair_code("aa", "01"));
        assert_ne!(a, pair_code("ab", "01"));
        assert_ne!(a, pair_code("aa", "02"));
    }
}
