use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use librqbit::limits::LimitsConfig;
use librqbit::spawn_utils::BlockingSpawner;
use librqbit::{
    AddTorrent, AddTorrentOptions, CreateTorrentOptions, ListenerOptions, Session, SessionOptions,
    create_torrent,
};

const INDEX: &str = include_str!("../../extensions/tests/fixtures/repo/index.json");
const SOURCES: [(&str, &str); 4] = [
    (
        "abstract.js",
        include_str!("../../extensions/tests/fixtures/repo/sources/abstract.js"),
    ),
    (
        "nyaalike.js",
        include_str!("../../extensions/tests/fixtures/repo/sources/nyaalike.js"),
    ),
    (
        "hayase.js",
        include_str!("../../extensions/tests/fixtures/repo/sources/hayase.js"),
    ),
    (
        "broken.js",
        include_str!("../../extensions/tests/fixtures/repo/sources/broken.js"),
    ),
];

struct Release {
    name: String,
    hash: String,
    size: u64,
}

struct Args {
    dir: PathBuf,
    port: u16,
    seed_port: u16,
    peer_host: String,
    rate_kbps: Option<u32>,
    torrents: Option<PathBuf>,
}

fn args() -> Result<Args> {
    let mut args = std::env::args().skip(1);
    let mut parsed = Args {
        dir: PathBuf::new(),
        port: 8790,
        seed_port: 8791,
        peer_host: "127.0.0.1".into(),
        rate_kbps: None,
        torrents: None,
    };
    while let Some(arg) = args.next() {
        let mut value = || args.next().context("a value is missing");
        match arg.as_str() {
            "--port" => parsed.port = value()?.parse()?,
            "--seed-port" => parsed.seed_port = value()?.parse()?,
            "--peer-host" => parsed.peer_host = value()?,
            "--rate-kbps" => parsed.rate_kbps = Some(value()?.parse()?),
            "--torrents" => parsed.torrents = Some(PathBuf::from(value()?)),
            _ if parsed.dir.as_os_str().is_empty() => parsed.dir = PathBuf::from(arg),
            other => bail!("unknown argument {other}"),
        }
    }
    if parsed.dir.as_os_str().is_empty() {
        bail!(
            "usage: swarm DIR [--port 8790] [--seed-port 8791] [--peer-host 127.0.0.1] [--rate-kbps N] [--torrents OUT]"
        );
    }
    Ok(parsed)
}

fn size_of(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| {
            let path = e.path();
            if path.is_dir() {
                size_of(&path)
            } else {
                e.metadata().map_or(0, |m| m.len())
            }
        })
        .sum()
}

fn release_name(dir: &Path) -> Option<String> {
    std::fs::read_dir(dir).ok()?.flatten().find_map(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        name.strip_suffix(".mkv")
            .or_else(|| name.strip_suffix(".mp4"))
            .map(str::to_owned)
    })
}

async fn seed(session: &Arc<Session>, dir: &Path, tracker: &str) -> Result<(String, Vec<u8>)> {
    let torrent = create_torrent(
        dir,
        CreateTorrentOptions {
            piece_length: Some(1 << 20),
            trackers: vec![tracker.to_owned()],
            ..Default::default()
        },
        &BlockingSpawner::new(1),
    )
    .await?;
    let bytes = torrent.as_bytes()?.to_vec();
    let handle = session
        .add_torrent(
            AddTorrent::from_bytes(bytes),
            Some(AddTorrentOptions {
                output_folder: Some(dir.to_str().context("a UTF-8 path")?.to_owned()),
                overwrite: true,
                ..Default::default()
            }),
        )
        .await?
        .into_handle()
        .context("no handle")?;
    handle.wait_until_completed().await?;
    Ok((handle.info_hash().as_string(), torrent.as_bytes()?.to_vec()))
}

fn json_text(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn search_json(releases: &[Release], peer: &str) -> String {
    let rows: Vec<String> = releases
        .iter()
        .map(|r| {
            let magnet = format!("magnet:?xt=urn:btih:{}&dn=Fixture&x.pe={peer}", r.hash);
            format!(
                "{{\"name\":{},\"hash\":{},\"magnet\":{},\"seeders\":40,\"leechers\":2,\"size\":{},\"date\":\"2024-10-05T12:00:00.000Z\",\"trusted\":true}}",
                json_text(&r.name),
                json_text(&r.hash),
                json_text(&magnet),
                r.size
            )
        })
        .collect();
    format!("[{}]", rows.join(","))
}

fn write_torrent(dir: Option<&Path>, name: &str, bytes: &[u8]) -> Result<()> {
    let Some(dir) = dir else { return Ok(()) };
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join(format!("{name}.torrent")), bytes)?;
    Ok(())
}

fn answer(mut sock: TcpStream, base: &str, search: &str, peers: &[u8]) -> Result<()> {
    let mut line = String::new();
    BufReader::new(sock.try_clone()?).read_line(&mut line)?;
    let path = line.split_whitespace().nth(1).unwrap_or("/");
    let path = path.split('?').next().unwrap_or(path);
    let (status, body) = match path {
        "/repo/index.json" => ("200 OK", INDEX.replace("{{BASE}}", base).into_bytes()),
        "/api/search" => ("200 OK", search.as_bytes().to_vec()),
        "/announce" => ("200 OK", peers.to_vec()),
        _ => match path
            .strip_prefix("/repo/sources/")
            .and_then(|f| SOURCES.iter().find(|(n, _)| *n == f))
        {
            Some((_, code)) => ("200 OK", code.as_bytes().to_vec()),
            None => ("404 Not Found", Vec::new()),
        },
    };
    println!("{status}  {path}");
    write!(
        sock,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    sock.write_all(&body)?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = args()?;
    let session = Session::new_with_opts(
        args.dir.clone(),
        SessionOptions {
            dht: None,
            persistence: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            listen: Some(ListenerOptions {
                listen_addr: SocketAddr::from((Ipv4Addr::UNSPECIFIED, args.seed_port)),
                ..Default::default()
            }),
            ratelimits: LimitsConfig {
                upload_bps: args.rate_kbps.and_then(|k| NonZeroU32::new(k * 1000)),
                download_bps: None,
            },
            ..Default::default()
        },
    )
    .await?;
    let tracker = format!("http://{}:{}/announce", args.peer_host, args.port);
    let peer_ip: Ipv4Addr = args.peer_host.parse().unwrap_or(Ipv4Addr::LOCALHOST);
    let mut peers = b"d8:intervali60e5:peers6:".to_vec();
    peers.extend(peer_ip.octets());
    peers.extend(args.seed_port.to_be_bytes());
    peers.push(b'e');
    let mut episodes: Vec<PathBuf> = std::fs::read_dir(&args.dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    episodes.sort();
    let mut releases = Vec::new();
    for dir in &episodes {
        let Some(name) = release_name(dir) else {
            continue;
        };
        let (hash, file) = seed(&session, dir, &tracker).await?;
        println!("seeding {name}  {hash}");
        write_torrent(args.torrents.as_deref(), &name, &file)?;
        releases.push(Release {
            name,
            hash,
            size: size_of(dir),
        });
    }
    if let Some(first) = releases.first() {
        let name = format!(
            "{} Batch",
            first
                .name
                .replacen(" - 01 ", &format!(" (01-{:02}) ", releases.len()), 1)
        );
        let (hash, file) = seed(&session, &args.dir, &tracker).await?;
        println!("seeding {name}  {hash}");
        write_torrent(args.torrents.as_deref(), &name, &file)?;
        releases.push(Release {
            name,
            hash,
            size: size_of(&args.dir),
        });
    }
    let peer = format!("{}:{}", args.peer_host, args.seed_port);
    let base = format!("http://{}:{}", args.peer_host, args.port);
    let search = search_json(&releases, &peer);
    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, args.port))?;
    println!("\nrepository: {base}/repo/index.json\n");
    for sock in listener.incoming().flatten() {
        if let Err(e) = answer(sock, &base, &search, &peers) {
            eprintln!("{e:#}");
        }
    }
    Ok(())
}
