use std::collections::HashMap;
use std::io::Read;

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

pub const MIN: usize = 16 << 10;
pub const MAX: usize = 256 << 10;
const MASK: u64 = (1 << 16) - 1;
const RECORD: usize = 4 + 32;
const READ: usize = 1 << 20;

const fn gear() -> [u64; 256] {
    let mut table = [0u64; 256];
    let mut state: u64 = 0x6d69_6f5f_6368_756e;
    let mut i = 0;
    while i < 256 {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        table[i] = z ^ (z >> 31);
        i += 1;
    }
    table
}

const GEAR: [u64; 256] = gear();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunk {
    pub len: u32,
    pub sha256: [u8; 32],
}

fn cut(data: &[u8]) -> usize {
    if data.len() <= MIN {
        return data.len();
    }
    let end = data.len().min(MAX);
    let mut hash = 0u64;
    for (i, byte) in data.iter().enumerate().take(end).skip(MIN) {
        hash = (hash << 1).wrapping_add(GEAR[*byte as usize]);
        if hash & MASK == 0 {
            return i + 1;
        }
    }
    end
}

fn chunk_of(data: &[u8]) -> Chunk {
    Chunk {
        len: data.len() as u32,
        sha256: Sha256::digest(data).into(),
    }
}

pub fn split(mut reader: impl Read, limit: u64, each: &mut dyn FnMut(u64, Chunk)) -> Result<u64> {
    let mut buf: Vec<u8> = Vec::with_capacity(READ + MAX);
    let mut offset = 0u64;
    let mut left = limit;
    let mut ended = false;
    loop {
        while !ended && buf.len() < MAX {
            let want = (READ as u64).min(left) as usize;
            if want == 0 {
                ended = true;
                break;
            }
            let start = buf.len();
            buf.resize(start + want, 0);
            let n = reader
                .read(&mut buf[start..])
                .context("cannot read the image")?;
            buf.truncate(start + n);
            left -= n as u64;
            if n == 0 {
                ended = true;
            }
        }
        if buf.is_empty() {
            return Ok(offset);
        }
        let mut at = 0;
        while buf.len() - at >= MAX || (ended && at < buf.len()) {
            let n = cut(&buf[at..]);
            each(offset, chunk_of(&buf[at..at + n]));
            offset += n as u64;
            at += n;
        }
        buf.drain(..at);
    }
}

pub fn list(reader: impl Read) -> Result<Vec<Chunk>> {
    let mut out = Vec::new();
    split(reader, u64::MAX, &mut |_, chunk| out.push(chunk))?;
    Ok(out)
}

pub fn index(reader: impl Read, limit: u64) -> Result<HashMap<[u8; 32], (u64, u32)>> {
    let mut out = HashMap::new();
    split(reader, limit, &mut |offset, chunk| {
        out.entry(chunk.sha256).or_insert((offset, chunk.len));
    })?;
    Ok(out)
}

pub fn encode(chunks: &[Chunk]) -> Vec<u8> {
    let mut out = Vec::with_capacity(chunks.len() * RECORD);
    for chunk in chunks {
        out.extend_from_slice(&chunk.len.to_le_bytes());
        out.extend_from_slice(&chunk.sha256);
    }
    out
}

pub fn decode(bytes: &[u8]) -> Result<Vec<Chunk>> {
    if !bytes.len().is_multiple_of(RECORD) {
        bail!("the chunk list is cut short");
    }
    bytes
        .as_chunks::<RECORD>()
        .0
        .iter()
        .map(|r| {
            let len = u32::from_le_bytes(r[..4].try_into().expect("4 bytes"));
            if len == 0 || len as usize > MAX {
                bail!("the chunk list has a chunk of {len} bytes");
            }
            Ok(Chunk {
                len,
                sha256: r[4..].try_into().expect("32 bytes"),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(len: usize, seed: u64) -> Vec<u8> {
        let mut state = seed;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect()
    }

    #[test]
    fn chunks_cover_the_image_and_round_trip() {
        let data = noise(3 << 20, 1);
        let chunks = list(&data[..]).unwrap();
        assert_eq!(
            chunks.iter().map(|c| c.len as usize).sum::<usize>(),
            data.len()
        );
        assert!(chunks.iter().all(|c| c.len as usize <= MAX));
        assert!(chunks.len() > 10);
        assert_eq!(decode(&encode(&chunks)).unwrap(), chunks);
        assert!(decode(&encode(&chunks)[..35]).is_err());
    }

    #[test]
    fn an_insertion_moves_only_the_chunks_around_it() {
        let old = noise(4 << 20, 2);
        let mut new = old.clone();
        new.splice(1_500_000..1_500_000, noise(1234, 3));
        let have = index(&old[..], u64::MAX).unwrap();
        let chunks = list(&new[..]).unwrap();
        let missing: usize = chunks
            .iter()
            .filter(|c| !have.contains_key(&c.sha256))
            .map(|c| c.len as usize)
            .sum();
        assert!(missing < 3 * MAX, "{missing} bytes missing");
    }

    #[test]
    fn the_index_stops_at_the_limit() {
        let data = noise(1 << 20, 4);
        let all = index(&data[..], u64::MAX).unwrap();
        let half = index(&data[..], 1 << 19).unwrap();
        assert!(half.len() < all.len());
        assert!(
            half.values()
                .all(|(at, len)| at + u64::from(*len) <= 1 << 19)
        );
    }
}
