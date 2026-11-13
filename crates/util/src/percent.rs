fn escape(value: &str, keep: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || keep.contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

pub fn encode(value: &str) -> String {
    escape(value, b"-._~")
}

pub fn encode_path(value: &str) -> String {
    escape(value, b"-._~/")
}

pub fn decode(value: &str) -> String {
    let b = value.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok());
        match (b[i], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_unreserved_only_and_paths_keep_slashes() {
        assert_eq!(encode("a b/c&d~"), "a%20b%2Fc%26d~");
        assert_eq!(
            encode_path("/tmp/a b&c#d%e/\u{17c}"),
            "/tmp/a%20b%26c%23d%25e/%C5%BC"
        );
    }

    #[test]
    fn decode_round_trips_and_tolerates_bad_escapes() {
        let path = "/tmp/a b&c#d%e/\u{17c}";
        assert_eq!(decode(&encode_path(path)), path);
        assert_eq!(decode("%2Fx%zz%"), "/x%zz%");
    }
}
