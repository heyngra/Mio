#![allow(dead_code)]
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use librqbit::spawn_utils::BlockingSpawner;
use librqbit::{
    AddTorrent, AddTorrentOptions, CreateTorrentOptions, ListenerOptions, Session, SessionOptions,
    create_torrent,
};
use tokio::time::timeout;

pub const MIB: u64 = 1 << 20;
pub const FILE_LEN: u64 = 48 * MIB;
pub const SMALL_LEN: u64 = 24 * MIB;
pub const PIECE_LEN: u32 = 256 * 1024;
pub const BUDGET: u64 = 16 * MIB;
pub const KEEP_BEHIND: u64 = 4 * MIB;
pub const BLOCK: u32 = 16 * 1024;

pub fn byte_at(i: u64) -> u8 {
    let x = i.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (x >> 56) as u8 ^ (i >> 12) as u8
}

pub struct Fixture {
    pub dir: PathBuf,
    pub _seeder: Arc<Session>,
    pub seeder_addr: SocketAddr,
    pub torrent_bytes: Vec<u8>,
    pub len: u64,
}
impl Fixture {
    pub async fn new(name: &str) -> Result<Self> {
        Self::with_files(name, &[("episode.mkv", FILE_LEN)]).await
    }

    pub async fn sized(name: &str, len: u64) -> Result<Self> {
        Self::with_files(name, &[("episode.mkv", len)]).await
    }

    pub async fn batch(name: &str, count: u64) -> Result<Self> {
        let files: Vec<(String, u64)> = (1..=count)
            .map(|n| {
                (
                    format!("Test Show/[Fixture] Test Show - {n:02} (1080p).mkv"),
                    (2 + n) * MIB,
                )
            })
            .collect();
        let files: Vec<(&str, u64)> = files.iter().map(|(p, l)| (p.as_str(), *l)).collect();
        Self::with_files(name, &files).await
    }

    pub async fn with_files(name: &str, files: &[(&str, u64)]) -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("mio-spike-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        for (path, len) in files {
            let target = dir.join(path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let data: Vec<u8> = (0..*len).map(byte_at).collect();
            std::fs::write(target, data)?;
        }
        let torrent = create_torrent(
            &dir,
            CreateTorrentOptions {
                piece_length: Some(PIECE_LEN),
                ..Default::default()
            },
            &BlockingSpawner::new(1),
        )
        .await?;
        let torrent_bytes = torrent.as_bytes()?.to_vec();

        let seeder = Session::new_with_opts(
            dir.clone(),
            SessionOptions {
                dht: None,
                persistence: None,
                disable_trackers: true,
                disable_local_service_discovery: true,
                listen: Some(ListenerOptions {
                    listen_addr: (Ipv4Addr::LOCALHOST, 0).into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await?;
        timeout(
            Duration::from_secs(60),
            seeder
                .add_torrent(
                    AddTorrent::from_bytes(torrent_bytes.clone()),
                    Some(AddTorrentOptions {
                        output_folder: Some(path_str(&dir)?),
                        overwrite: true,
                        ..Default::default()
                    }),
                )
                .await?
                .into_handle()
                .context("no handle")?
                .wait_until_completed(),
        )
        .await
        .context("seeder did not finish checking the file")??;
        let seeder_addr = seeder.listen_addr().context("seeder is not listening")?;
        Ok(Self {
            dir,
            _seeder: seeder,
            seeder_addr,
            torrent_bytes,
            len: files.iter().map(|(_, len)| len).sum(),
        })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn path_str(path: &Path) -> Result<String> {
    Ok(path.to_str().context("utf8 path")?.to_owned())
}

pub fn sized_all(rt: &tokio::runtime::Runtime, specs: &[(&str, u64)]) -> Vec<Fixture> {
    let builds: Vec<_> = specs
        .iter()
        .map(|(name, len)| {
            let (name, len) = (name.to_string(), *len);
            rt.spawn(async move { Fixture::sized(&name, len).await })
        })
        .collect();
    builds
        .into_iter()
        .map(|build| rt.block_on(build).unwrap().unwrap())
        .collect()
}
