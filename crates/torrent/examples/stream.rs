use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use librqbit::AddTorrent;
use mio_torrent::engine::{Config, Core as Engine};

#[tokio::main]
async fn main() -> Result<()> {
    let mut cfg = Config::default();
    let mut mpv: Option<String> = None;
    let mut source: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut mb = |what: &str| -> Result<u64> {
            Ok(args
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .with_context(|| format!("{what} needs a number"))?
                << 20)
        };
        match a.as_str() {
            "--budget-mb" => cfg.budget_bytes = mb("--budget-mb")?,
            "--keep-behind-mb" => cfg.keep_behind_bytes = mb("--keep-behind-mb")?,
            "--no-dht" => cfg.dht = false,
            "--mpv" => mpv = Some(args.next().context("--mpv needs a path")?),
            _ if source.is_none() => source = Some(a),
            _ => bail!("unexpected argument {a}"),
        }
    }
    let source = source.context("pass a magnet link, .torrent file or URL")?;
    let file = std::path::Path::new(&source)
        .is_file()
        .then(|| std::fs::read(&source))
        .transpose()?;
    let add = || match &file {
        Some(bytes) => AddTorrent::from_bytes(bytes.clone()),
        None => AddTorrent::from_url(source.clone()),
    };

    println!(
        "RAM budget: {} MiB, keep-behind: {} MiB",
        cfg.budget_bytes >> 20,
        cfg.keep_behind_bytes >> 20
    );
    let engine = Engine::new(cfg).await?;
    let stream = engine.start(add).await?;
    println!(
        "streaming {} ({} MiB)\n{}",
        stream.file_name,
        stream.file_len >> 20,
        stream.url
    );

    let mut player = mpv
        .map(|bin| Command::new(bin).arg(&stream.url).spawn())
        .transpose()?;
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        if let Some(p) = &mut player
            && p.try_wait()?.is_some()
        {
            break;
        }
        let stats = stream.torrent.stats();
        println!(
            "readers {:<14} | RAM {:>5} MiB (peak {} MiB) | evicted {} pieces | {}",
            format!(
                "{:?}",
                stream
                    .playhead
                    .reader_offsets()
                    .iter()
                    .map(|o| o >> 20)
                    .collect::<Vec<_>>()
            ),
            stream.store.used_bytes() >> 20,
            stream.store.peak_bytes() >> 20,
            stream.stats.evictions.load(Ordering::Relaxed),
            stats
                .live
                .as_ref()
                .map_or("not live".into(), |l| format!("down {}", l.download_speed)),
        );
    }
    Ok(())
}
