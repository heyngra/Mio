use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::Duration;

use animeos_anilist::{Event, Service, queries};
use animeos_core::library::build_library;
use animeos_core::media::FileEntry;
use animeos_store::{SqliteStore, Store};

fn main() {
    let files = std::env::args().skip(1).map(|name| FileEntry {
        path: PathBuf::from(name),
        size: 1,
    });
    let library = build_library(files);
    let queries: Vec<_> = library.series.iter().flat_map(queries).collect();
    for q in &queries {
        println!("query {:?} season {} ({} files)", q.title, q.season, q.files);
    }
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
    let (tx, rx) = channel();
    let tx = std::sync::Mutex::new(tx);
    let service = Service::start(store, move |e| {
        let _ = tx.lock().unwrap().send(e);
    });
    service.resolve(queries.clone());
    let mut left = queries.len();
    while let Ok(event) = rx.recv_timeout(Duration::from_secs(if left == 0 { 10 } else { 60 })) {
        match event {
            Event::Matched(list) => {
                for (key, show) in list {
                    left = left.saturating_sub(1);
                    match show {
                        Some(s) => println!(
                            "{key} -> {} ({}, {}, {} eps, {} episode details) {}",
                            s.title(),
                            s.id,
                            s.format_label(),
                            s.episodes.unwrap_or(0),
                            s.episode_info.len(),
                            s.cover
                        ),
                        None => println!("{key} -> no match"),
                    }
                }
            }
            Event::Updated(s) => {
                let first = s.episode_info.values().next();
                println!(
                    "updated {}: {} episodes, first {:?}",
                    s.title(),
                    s.episode_info.len(),
                    first.map(|e| &e.title)
                );
            }
            Event::Offline => println!("offline"),
            Event::Art { .. } => {}
        }
    }
}
