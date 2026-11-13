use crate::hex::to_hex;

pub fn random_bytes(n: usize) -> Result<Vec<u8>, String> {
    let mut b = vec![0u8; n];
    getrandom::fill(&mut b).map_err(|e| format!("no randomness: {e}"))?;
    Ok(b)
}

pub fn random_hex(n: usize) -> Result<String, String> {
    Ok(to_hex(&random_bytes(n)?))
}

pub fn six_digit_code() -> Result<String, String> {
    let b = random_bytes(4)?;
    Ok(format!(
        "{:06}",
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]) % 1_000_000
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_has_two_digits_per_byte() {
        assert_eq!(random_hex(8).unwrap().len(), 16);
    }

    #[test]
    fn codes_are_six_digits() {
        for _ in 0..50 {
            let c = six_digit_code().unwrap();
            assert_eq!(c.len(), 6);
            assert!(c.bytes().all(|b| b.is_ascii_digit()));
        }
    }
}
