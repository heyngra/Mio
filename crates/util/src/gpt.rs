pub const SIGNATURE: &[u8; 8] = b"EFI PART";
pub const HEADER_SIZE: usize = 92;
pub const ENTRY_COUNT: usize = 128;
pub const ENTRY_SIZE: usize = 128;
pub const NAME_AT: usize = 56;
pub const NAME_LEN: usize = 72;

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

pub fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
}

pub fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().expect("eight bytes"))
}

pub fn guid_bytes(text: &str) -> [u8; 16] {
    let hex: Vec<u8> = text
        .bytes()
        .filter(|b| *b != b'-')
        .map(|b| (b as char).to_digit(16).expect("hex digit") as u8)
        .collect();
    let mut raw = [0u8; 16];
    for (i, pair) in hex.as_chunks::<2>().0.iter().enumerate() {
        raw[i] = pair[0] << 4 | pair[1];
    }
    raw[..4].reverse();
    raw[4..6].reverse();
    raw[6..8].reverse();
    raw
}

pub fn guid_string(g: &[u8]) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{}",
        u32_at(g, 0),
        u16::from_le_bytes([g[4], g[5]]),
        u16::from_le_bytes([g[6], g[7]]),
        g[8],
        g[9],
        g[10..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

pub struct Header {
    pub size: usize,
    pub my_lba: u64,
    pub alt_lba: u64,
    pub last_usable: u64,
    pub disk_guid: [u8; 16],
    pub entries_lba: u64,
    pub count: usize,
    pub entry_size: usize,
    pub entries_crc: u32,
}

impl Header {
    pub fn parse(sector: &[u8]) -> Result<Self, String> {
        if sector.len() < HEADER_SIZE {
            return Err("the GPT header is too short".into());
        }
        if &sector[..8] != SIGNATURE {
            return Err("there is no GPT header".into());
        }
        let size = u32_at(sector, 12) as usize;
        if !(HEADER_SIZE..=sector.len()).contains(&size) {
            return Err(format!("the GPT header has the odd size {size}"));
        }
        let mut signed = sector[..size].to_vec();
        signed[16..20].fill(0);
        if crc32(&signed) != u32_at(sector, 16) {
            return Err("the GPT header fails its CRC".into());
        }
        let mut disk_guid = [0u8; 16];
        disk_guid.copy_from_slice(&sector[56..72]);
        Ok(Self {
            size,
            my_lba: u64_at(sector, 24),
            alt_lba: u64_at(sector, 32),
            last_usable: u64_at(sector, 48),
            disk_guid,
            entries_lba: u64_at(sector, 72),
            count: u32_at(sector, 80) as usize,
            entry_size: u32_at(sector, 84) as usize,
            entries_crc: u32_at(sector, 88),
        })
    }
}

pub fn sign_header(header: &mut [u8], size: usize) {
    header[16..20].fill(0);
    let crc = crc32(&header[..size]);
    header[16..20].copy_from_slice(&crc.to_le_bytes());
}

pub struct HeaderFields {
    pub guid: [u8; 16],
    pub my_lba: u64,
    pub alt_lba: u64,
    pub first_usable: u64,
    pub last_usable: u64,
    pub entries_lba: u64,
    pub entries_crc: u32,
}

pub fn build_header(sector: usize, f: &HeaderFields) -> Vec<u8> {
    let mut h = vec![0u8; sector];
    h[..8].copy_from_slice(SIGNATURE);
    h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    h[12..16].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
    h[24..32].copy_from_slice(&f.my_lba.to_le_bytes());
    h[32..40].copy_from_slice(&f.alt_lba.to_le_bytes());
    h[40..48].copy_from_slice(&f.first_usable.to_le_bytes());
    h[48..56].copy_from_slice(&f.last_usable.to_le_bytes());
    h[56..72].copy_from_slice(&f.guid);
    h[72..80].copy_from_slice(&f.entries_lba.to_le_bytes());
    h[80..84].copy_from_slice(&(ENTRY_COUNT as u32).to_le_bytes());
    h[84..88].copy_from_slice(&(ENTRY_SIZE as u32).to_le_bytes());
    h[88..92].copy_from_slice(&f.entries_crc.to_le_bytes());
    sign_header(&mut h, HEADER_SIZE);
    h
}

pub fn decode_name(entry: &[u8]) -> String {
    let units: Vec<u16> = entry[NAME_AT..NAME_AT + NAME_LEN]
        .chunks(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

pub fn is_used(entry: &[u8]) -> bool {
    entry[..16].iter().any(|&b| b != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn guid_text_and_bytes_agree_on_the_mixed_endian_layout() {
        let b = guid_bytes("0FC63DAF-8483-4772-8E79-3D69D8477DE4");
        assert_eq!(b[..4], [0xAF, 0x3D, 0xC6, 0x0F]);
        assert_eq!(b[8..], [0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4]);
        assert_eq!(guid_string(&b), "0fc63daf-8483-4772-8e79-3d69d8477de4");
    }

    #[test]
    fn built_headers_parse_back() {
        let h = build_header(
            512,
            &HeaderFields {
                guid: [3; 16],
                my_lba: 1,
                alt_lba: 99,
                first_usable: 34,
                last_usable: 65,
                entries_lba: 2,
                entries_crc: 7,
            },
        );
        let p = Header::parse(&h).unwrap();
        assert_eq!(
            (
                p.my_lba,
                p.alt_lba,
                p.last_usable,
                p.entries_lba,
                p.entries_crc
            ),
            (1, 99, 65, 2, 7)
        );
        assert_eq!(p.disk_guid, [3; 16]);
        let mut bad = h;
        bad[30] ^= 1;
        assert!(Header::parse(&bad).is_err());
    }
}
