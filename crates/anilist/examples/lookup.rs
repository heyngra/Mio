use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::Duration;

use mio_anilist::{Ask, Event, Filter, Service, queries};
use mio_core::library::build_library;
use mio_core::media::FileEntry;
use mio_store::{MemoryStore, Store};
use mio_util::time::unix_now as now;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(flag) = args.first().filter(|a| a.starts_with("--")) {
        return ask(flag, args.get(1).cloned().unwrap_or_default());
    }
    let files = args.into_iter().map(|name| FileEntry {
        path: PathBuf::from(name),
        size: 1,
        modified: 0,
    });
    let library = build_library(files);
    let queries: Vec<_> = library.series.iter().flat_map(queries).collect();
    for q in &queries {
        println!(
            "query {:?} season {} ({} files)",
            q.title, q.season, q.files
        );
    }
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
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
            Event::Parts { parts, .. } => {
                for (key, list) in parts.into_iter().filter(|(_, l)| !l.is_empty()) {
                    println!("{key} parts {list:?}");
                }
            }
            Event::Offline => println!("offline"),
            _ => {}
        }
    }
}

fn ask(flag: &str, value: String) {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let (tx, rx) = channel();
    let tx = std::sync::Mutex::new(tx);
    let service = Service::start(store, move |e| {
        let _ = tx.lock().unwrap().send(e);
    });
    let asks: Vec<Ask> = match flag {
        "--details" => value
            .split(',')
            .filter_map(|id| id.trim().parse().ok())
            .map(Ask::Details)
            .collect(),
        _ => vec![one_ask(flag, value)],
    };
    for ask in asks {
        service.ask(ask);
    }
    print_answers(&rx);
}

fn one_ask(flag: &str, value: String) -> Ask {
    match flag {
        "--search" => Ask::Browse {
            token: 1,
            filter: Filter {
                search: value,
                ..Filter::default()
            },
            page: 1,
        },
        "--schedule" => Ask::Schedule {
            token: 1,
            from: now(),
            to: now() + 86_400,
        },
        "--shelves" => Ask::Shelves {
            token: 1,
            key: "lookup".into(),
            filters: vec![
                Filter {
                    sort: Some("TRENDING_DESC".into()),
                    ..Filter::default()
                },
                Filter {
                    genre: Some(value),
                    sort: Some("SCORE_DESC".into()),
                    ..Filter::default()
                },
            ],
        },
        _ => Ask::Show(value.parse().unwrap_or(154587)),
    }
}

fn print_answers(rx: &std::sync::mpsc::Receiver<Event>) {
    while let Ok(event) = rx.recv_timeout(Duration::from_secs(30)) {
        match event {
            Event::Browsed { shows, more, .. } => {
                for s in shows {
                    println!(
                        "{} ({}, {} {})",
                        s.title(),
                        s.id,
                        s.format_label(),
                        s.season_label()
                    );
                }
                println!("more: {more}");
                return;
            }
            Event::Shelves { lists, .. } => {
                for (i, list) in lists.iter().enumerate() {
                    let titles: Vec<String> = list
                        .iter()
                        .take(5)
                        .map(|s| format!("{} ({:?} members)", s.title(), s.popularity))
                        .collect();
                    println!("shelf {i}: {} shows: {}", list.len(), titles.join(", "));
                }
                return;
            }
            Event::Schedule { airings, done, .. } => {
                if done {
                    for a in airings {
                        println!("{} E{} at {}", a.show.title(), a.episode, a.at);
                    }
                    return;
                }
            }
            Event::Updated(s) => {
                println!(
                    "{}: next {:?} at {:?}",
                    s.title(),
                    s.next_episode,
                    s.next_airing
                );
                for r in &s.related {
                    println!("  {} {} ({})", r.relation, r.show.title(), r.show.id);
                }
                for c in &s.characters {
                    println!("  {} ({}) voiced by {}", c.name, c.role, c.voice);
                }
                if s.episodes_at > 0 {
                    return;
                }
            }
            other => println!("{other:?}"),
        }
    }
}
