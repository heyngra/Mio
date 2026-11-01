use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mio_anilist::{Ask, Event, Service, Show};
use mio_extensions::{Extensions, Options, Prefs, SearchRequest, Status, build_query};
use mio_store::{SqliteStore, Store};

struct Args {
    repository: String,
    anilist: i64,
    episode: u32,
    resolution: String,
    movie: bool,
    batch: bool,
}

fn parse_args() -> Result<Args, String> {
    let usage =
        "usage: ext-test <repo URL> <anilist id> <episode> [--resolution 1080] [--movie] [--batch]";
    let mut positional = Vec::new();
    let (mut resolution, mut movie, mut batch) = ("1080".to_string(), false, false);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--resolution" => resolution = args.next().ok_or(usage)?,
            "--movie" => movie = true,
            "--batch" => batch = true,
            _ if arg.starts_with("--") => return Err(format!("unknown option {arg}\n{usage}")),
            _ => positional.push(arg),
        }
    }
    let [repository, anilist, episode] =
        <[String; 3]>::try_from(positional).map_err(|_| usage.to_string())?;
    Ok(Args {
        repository,
        anilist: anilist.parse().map_err(|_| usage.to_string())?,
        episode: episode.parse().map_err(|_| usage.to_string())?,
        resolution,
        movie,
        batch,
    })
}

fn fetch_show(store: Arc<dyn Store>, id: i64) -> Result<Arc<Show>, String> {
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let service = Service::start(store, move |event| {
        let _ = tx.lock().unwrap().send(event);
    });
    service.ask(Ask::Show(id));
    let started = Instant::now();
    let mut latest: Option<Arc<Show>> = None;
    while started.elapsed() < Duration::from_secs(60) {
        match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(Event::Updated(show)) if show.id == id => {
                let complete = show.episodes_at > 0;
                latest = Some(show);
                if complete {
                    break;
                }
            }
            Ok(Event::Offline) => return Err("offline: AniList cannot be reached".into()),
            Ok(Event::Failed { .. }) => return Err("AniList could not answer".into()),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    latest.ok_or_else(|| format!("AniList has nothing for {id}"))
}

fn clip(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn size(bytes: u64) -> String {
    match bytes {
        0 => "?".into(),
        b if b >= 1 << 30 => format!("{:.1} GiB", b as f64 / (1u64 << 30) as f64),
        b => format!("{} MiB", b >> 20),
    }
}

fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let store: Arc<dyn Store> =
        Arc::new(SqliteStore::open_in_memory().expect("an in-memory store"));
    let ext = Extensions::start(store.clone(), Options::default());

    println!("loading {} ...", args.repository);
    let (tx, rx) = channel();
    ext.add_repository(&args.repository, move |r| drop(tx.send(r)));
    let sources = match rx.recv() {
        Ok(Ok(sources)) => sources,
        Ok(Err(e)) => {
            eprintln!("the repository did not load: {e}");
            std::process::exit(1);
        }
        Err(_) => std::process::exit(1),
    };
    for s in &sources {
        let status = match &s.status {
            Status::Ready => "ready".to_string(),
            Status::Unsupported => format!("unsupported type '{}'", s.kind),
            Status::Loading => "loading".to_string(),
            Status::Failed(e) => format!("failed: {e}"),
        };
        println!(
            "  {:<28} {:<16} v{:<8} {status}",
            s.id,
            clip(&s.name, 16),
            s.version
        );
    }
    for s in sources.iter().filter(|s| s.status == Status::Ready) {
        let (tx, rx) = channel();
        ext.validate(&s.id, move |r| drop(tx.send(r)));
        match rx.recv() {
            Ok(Ok(ok)) => println!(
                "  validate {:<24} {}",
                s.id,
                if ok { "ok" } else { "returned false" }
            ),
            Ok(Err(e)) => println!("  validate {:<24} failed: {e}", s.id),
            Err(_) => {}
        }
    }

    let show = match fetch_show(store, args.anilist) {
        Ok(show) => show,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let query = build_query(&show, Some(args.episode), &args.resolution);
    println!(
        "\n{} (AniList {}, {}) episode {}  anidb {:?}/{:?} tvdb {:?}/{:?}  {} titles",
        show.title(),
        show.id,
        show.format_label(),
        args.episode,
        query.anidb_aid,
        query.anidb_eid,
        query.tvdb_aid,
        query.tvdb_eid,
        query.titles.len()
    );

    let (tx, rx) = channel();
    let started = Instant::now();
    ext.search(
        SearchRequest {
            query: Some(query),
            movie: args.movie,
            batch: args.batch,
            prefs: Prefs {
                resolution: args.resolution.clone(),
                ..Prefs::default()
            },
        },
        move |outcome| drop(tx.send(outcome)),
    );
    let outcome = rx.recv().expect("the search answers");
    println!(
        "{} releases from {} sources in {:.1} s\n",
        outcome.releases.len(),
        outcome.answered.len(),
        started.elapsed().as_secs_f32()
    );

    for (i, r) in outcome.releases.iter().enumerate() {
        println!(
            "{:>3} {}{} {:<14} {:>9} {:>5} seeders  {}  [{}]{}",
            i + 1,
            if r.best { "BEST " } else { "     " },
            if r.hard_to_decode { "!" } else { " " },
            clip(&r.sources.join(","), 14),
            size(r.size),
            r.seeders,
            clip(&r.title, 70),
            r.tags.join(", "),
            r.group
                .as_deref()
                .map(|g| format!(" group={g}"))
                .unwrap_or_default(),
        );
        println!(
            "      {:?} {}p {} {}",
            r.accuracy,
            r.resolution
                .map(|p| p.to_string())
                .unwrap_or_else(|| "?".into()),
            r.kind.as_deref().unwrap_or(""),
            clip(&r.link, 60)
        );
    }
    if !outcome.failures.is_empty() {
        println!();
    }
    for f in &outcome.failures {
        println!("FAILED {} ({}): {}", f.name, f.source, f.message);
    }
}
