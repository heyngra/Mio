use std::sync::mpsc;

use mio_store::MemoryStore;

use super::*;

fn query(key: &str) -> Query {
    Query {
        key: key.into(),
        title: "Show".into(),
        season: 1,
        year: None,
        files: 12,
        max_episode: Some(12),
        signals: true,
    }
}

fn worker(store: Arc<dyn Store>) -> (Worker, mpsc::Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let gate = Arc::new(Gate::default());
    gate.fail(0);
    let deliver: Deliver = Arc::new(move |e| {
        let _ = tx.lock().unwrap().send(e);
    });
    (
        Worker::new(
            store,
            deliver,
            gate,
            Arc::default(),
            http::agent(),
            mpsc::channel().0,
        ),
        rx,
    )
}

#[test]
fn offline_lookups_answer_from_the_cache_and_say_the_rest_must_wait() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let show = Show {
        id: 7,
        romaji: "Show".into(),
        fetched_at: now(),
        episodes_at: now(),
        ..Show::default()
    };
    save(&*store, &show_blob(7), &show);
    save(
        &*store,
        &found_blob("show#1"),
        &Found {
            id: Some(7),
            at: now(),
            fallback: false,
            ..Found::default()
        },
    );
    save(
        &*store,
        &found_blob("nothing#1"),
        &Found {
            id: None,
            at: now(),
            fallback: false,
            ..Found::default()
        },
    );
    let (mut worker, events) = worker(store);
    worker.resolve(vec![query("show#1"), query("nothing#1"), query("new#1")]);
    match events.try_recv().unwrap() {
        Event::Matched(list) => {
            assert_eq!(list.len(), 2);
            assert_eq!(list[0].0, "show#1");
            assert_eq!(list[0].1.as_ref().unwrap().id, 7);
            assert_eq!(list[1], ("nothing#1".to_string(), None));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(events.try_recv().unwrap(), Event::Offline));
    assert!(events.try_recv().is_err());
}

#[test]
fn kitsu_fills_gaps_and_replaces_descriptions_of_other_episodes() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let (mut worker, _events) = worker(store);
    let info = |image: &str, synopsis: &str| EpisodeInfo {
        title: "Part".into(),
        image: image.into(),
        synopsis: synopsis.into(),
        ..EpisodeInfo::default()
    };
    let mut found = episodes::Episodes::default();
    found.list = BTreeMap::from([
        (1, info("https://tvdb/1", "Yotsugi watches Tsukihi.")),
        (2, info("", "")),
        (3, info("https://tvdb/3", "Nadeko doesn't go to school.")),
        (4, info("https://tvdb/4", "Shinobu meets her first minion.")),
    ]);
    found.kitsu = BTreeMap::from([
        (
            1,
            info("https://kitsu/1", "Yotsugi keeps an eye on Tsukihi."),
        ),
        (2, info("https://kitsu/2", "Nadeko doesn`t go to school!")),
        (3, info("https://kitsu/3", "Koyomi visits the hospital.")),
        (4, info("", "Koyomi goes to Heaven.")),
        (5, info("https://kitsu/5", "Not an episode here.")),
    ]);
    let show = Show {
        id: 7,
        ..Show::default()
    };
    let Ok(show) = worker.merge_episodes(show, Ok(found), now()) else {
        panic!("the merge stopped");
    };
    let episode = |n| show.episode(n).unwrap();
    assert_eq!(episode(1).image, "https://tvdb/1");
    assert_eq!(episode(1).synopsis, "Yotsugi watches Tsukihi.");
    assert_eq!(episode(2).image, "https://kitsu/2");
    assert_eq!(episode(2).synopsis, "Nadeko doesn`t go to school!");
    assert_eq!(episode(3).image, "https://tvdb/3");
    assert_eq!(episode(3).synopsis, "Koyomi visits the hospital.");
    assert_eq!(episode(4).synopsis, "Shinobu meets her first minion.");
    assert!(show.episode(5).is_none());
    assert!(show.kitsu_checked);
    assert!(!episodes_stale(&show, now()));
}

fn zoku_owarimonogatari() -> Show {
    Show {
        id: 100815,
        id_mal: Some(36999),
        format: "TV".into(),
        status: "FINISHED".into(),
        episodes: Some(6),
        ..Show::default()
    }
}

fn empty_anizip() -> episodes::Episodes {
    let mut found = episodes::Episodes::default();
    found.mappings =
        serde_json::from_str(r#"{"mal_id":36999,"kitsu_id":42279,"anilist_id":100815}"#).unwrap();
    found
}

#[test]
fn jikan_titles_fill_a_show_ani_zip_and_kitsu_know_nothing_about() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let (mut worker, events) = worker(store.clone());
    let now = now();
    let Ok(show) = worker.merge_episodes(zoku_owarimonogatari(), Ok(empty_anizip()), now) else {
        panic!("the merge stopped");
    };
    assert!(show.episode_info.is_empty());
    assert!(jikan_owed(&show, now));
    assert!(!episodes_due(&show, now));
    assert!(episodes_stale(&show, now));
    let titles = (1..=7).map(|n| {
        let mark = crate::jikan::Mark {
            title: Some(format!("Koyomi Reverse, Part {n}")),
            synopsis: None,
            filler: n == 3,
            recap: false,
        };
        (n, mark)
    });
    let show = worker.take_jikan_details(show, Ok(titles.collect()), now);
    assert_eq!(show.episode_info.len(), 6);
    assert_eq!(show.episode(1).unwrap().title, "Koyomi Reverse, Part 1");
    assert_eq!(show.episode(6).unwrap().title, "Koyomi Reverse, Part 6");
    assert!(show.episode(3).unwrap().filler && !show.episode(2).unwrap().filler);
    assert!(!episodes_stale(&show, now));
    assert!(matches!(events.try_recv().unwrap(), Event::Updated(s) if s.episode_info.len() == 6));
    let saved: Show = load(&*store, &show_blob(100815)).unwrap();
    assert_eq!(saved.episode_info, show.episode_info);
    assert!(!episodes_stale(&saved, now + TITLES_RETRY * 2));
}

#[test]
fn jikan_fills_cached_synopsis_gaps_and_keeps_provider_precedence() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let (mut worker, events) = worker(store);
    let now = now();
    let mut show: Show = serde_json::from_value(serde_json::json!({
        "id": 100815, "id_mal": 36999, "format": "TV", "status": "FINISHED",
        "episodes": 3, "episodes_at": now, "fillers_at": now - TITLES_RETRY,
        "jikan_checked": true, "jikan_tried": now,
        "episode_info": {
            "1": {"title": "Part One", "synopsis": "From ani.zip."},
            "2": {"title": "Part Two"},
            "3": {"title": "Part Three"}
        }
    }))
    .unwrap();
    assert!(episodes_stale(&show, now));
    assert_eq!(jikan_from_page(&show), 1);
    let marks = (1..=4)
        .map(|n| {
            let mark = crate::jikan::Mark {
                synopsis: Some(format!("Jikan synopsis {n}.")),
                ..Default::default()
            };
            (n, mark)
        })
        .collect();
    show = worker.take_jikan_details(show, Ok(marks), now);
    assert_eq!(show.episode(1).unwrap().synopsis, "From ani.zip.");
    assert_eq!(show.episode(2).unwrap().synopsis, "Jikan synopsis 2.");
    assert!(show.episode(4).is_none());
    assert!(matches!(events.try_recv().unwrap(), Event::Updated(s)
        if s.episode(2).unwrap().synopsis == "Jikan synopsis 2."));

    let mut found = empty_anizip();
    found.list = BTreeMap::from([(2, EpisodeInfo::default()), (3, EpisodeInfo::default())]);
    found.kitsu = BTreeMap::from([(
        3,
        EpisodeInfo {
            synopsis: "From Kitsu.".into(),
            ..Default::default()
        },
    )]);
    let show = worker
        .merge_episodes(show, Ok(found), now + 1)
        .ok()
        .unwrap();
    assert_eq!(show.episode(2).unwrap().synopsis, "Jikan synopsis 2.");
    assert_eq!(show.episode(3).unwrap().synopsis, "From Kitsu.");
}

#[test]
fn a_silent_jikan_keeps_what_ani_zip_and_kitsu_gave_and_is_asked_again_later() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let (mut worker, events) = worker(store.clone());
    let now = now();
    let mut found = empty_anizip();
    found.list = BTreeMap::from([(
        1,
        EpisodeInfo {
            synopsis: "Koyomi meets himself.".into(),
            image: "https://tvdb/1".into(),
            ..EpisodeInfo::default()
        },
    )]);
    found.kitsu = BTreeMap::from([(
        2,
        EpisodeInfo {
            title: "Koyomi Reverse Sono Ni".into(),
            ..EpisodeInfo::default()
        },
    )]);
    let Ok(show) = worker.merge_episodes(zoku_owarimonogatari(), Ok(found), now) else {
        panic!("the merge stopped");
    };
    assert_eq!(show.episode(2).unwrap().title, "Koyomi Reverse Sono Ni");
    let show = worker.take_jikan_details(show, Err(anyhow::anyhow!("Jikan did not answer")), now);
    assert!(events.try_recv().is_err());
    let saved: Show = load(&*store, &show_blob(100815)).unwrap();
    assert_eq!(saved.episode(1).unwrap().synopsis, "Koyomi meets himself.");
    assert_eq!(saved.episode(1).unwrap().image, "https://tvdb/1");
    assert!(!saved.jikan_details_checked);
    assert!(!episodes_stale(&show, now + 60));
    assert!(episodes_stale(&saved, now + TITLES_RETRY));
    assert!(!episodes_due(&saved, now + TITLES_RETRY));
}

#[test]
fn a_fully_cached_library_needs_no_network() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let show = Show {
        id: 7,
        fetched_at: now(),
        episodes_at: now(),
        full: true,
        ..Show::default()
    };
    save(&*store, &show_blob(7), &show);
    save(
        &*store,
        &found_blob("show#1"),
        &Found {
            id: Some(7),
            at: now(),
            fallback: false,
            ..Found::default()
        },
    );
    let (mut worker, events) = worker(store);
    worker.resolve(vec![query("show#1")]);
    assert!(matches!(events.try_recv().unwrap(), Event::Matched(_)));
    assert!(events.try_recv().is_err());
}

#[test]
fn only_the_newest_page_and_schedule_are_answered() {
    let browse = |token| Ask::Browse {
        token,
        filter: Filter::default(),
        page: 1,
    };
    let week = |token| Ask::Schedule {
        token,
        from: 0,
        to: 1,
    };
    let asks = vec![
        browse(1),
        week(2),
        Ask::Show(5),
        browse(3),
        Ask::Show(5),
        week(4),
        Ask::Show(6),
    ];
    assert_eq!(
        latest(asks),
        vec![Ask::Show(6), Ask::Show(5), browse(3), week(4)]
    );
}

#[test]
fn a_page_whose_screen_was_left_is_not_asked_again() {
    let browse = |token| Ask::Browse {
        token,
        filter: Filter::default(),
        page: 1,
    };
    let week = |token| Ask::Schedule {
        token,
        from: 0,
        to: 1,
    };
    let now = Instant::now();
    let mut owed = vec![
        (now, browse(3)),
        (now, browse(4)),
        (now, week(6)),
        (now, Ask::Show(5)),
    ];
    drop_cancelled(&mut owed, &HashSet::from([3, 6]));
    let left: Vec<Ask> = owed.into_iter().map(|(_, ask)| ask).collect();
    assert_eq!(left, vec![browse(4), Ask::Show(5)]);
}

#[test]
fn the_cancelled_tokens_do_not_grow_past_64() {
    let mut cancelled = HashSet::new();
    for token in 1..=200 {
        remember_cancelled(&mut cancelled, token);
    }
    assert_eq!(cancelled.len(), 64);
    assert!(cancelled.contains(&200) && cancelled.contains(&137));
    assert!(!cancelled.contains(&136));
}

#[test]
fn offline_schedules_come_from_the_cache() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let airing = Airing {
        episode: 3,
        at: 100,
        show: Show::default(),
    };
    save(
        &*store,
        &week_blob(50),
        &Week {
            at: 0,
            airings: vec![airing.clone()],
        },
    );
    let (mut worker, events) = worker(store);
    worker.ask(Ask::Schedule {
        token: 9,
        from: 50,
        to: 60,
    });
    assert!(matches!(events.try_recv().unwrap(), Event::Offline));
    match events.try_recv().unwrap() {
        Event::Schedule {
            token,
            airings,
            stale,
            ..
        } => {
            assert_eq!((token, stale), (9, true));
            assert_eq!(airings, vec![airing]);
        }
        other => panic!("{other:?}"),
    }
    worker.ask(Ask::Browse {
        token: 10,
        filter: Filter::default(),
        page: 1,
    });
    assert!(matches!(events.try_recv().unwrap(), Event::Offline));
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::Failed { token: 10, .. }
    ));
}

#[test]
fn a_refusal_of_one_source_asks_the_other() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let (mut worker, _events) = worker(store);
    let refused = |_: &mut Worker| -> anyhow::Result<i32> { Err(anyhow::anyhow!("HTTP 503")) };
    let offline = |_: &mut Worker| -> anyhow::Result<i32> {
        Err(anyhow::anyhow!("no route").context(http::Offline))
    };
    assert!(matches!(
        worker.either(offline, |_| -> anyhow::Result<i32> {
            panic!("offline is not a refusal")
        }),
        Err(Stop::Offline)
    ));
    assert!(!worker.gate.anilist_resting());
    assert!(matches!(worker.either(refused, |_| Ok(2)), Ok(2)));
    assert!(worker.gate.anilist_resting());
    assert!(matches!(worker.either(|_| Ok(1), |_| Ok(2)), Ok(2)));
    assert!(matches!(worker.either(|_| Ok(1), refused), Ok(1)));
    assert!(!worker.gate.anilist_resting());
    assert!(matches!(
        worker.either(offline, offline),
        Err(Stop::Offline)
    ));
    assert!(matches!(
        worker.either(refused, offline),
        Err(Stop::Failed(_))
    ));
}

#[test]
fn a_match_made_while_anilist_was_away_is_checked_again() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let show = Show {
        id: -7,
        full: true,
        fetched_at: now(),
        episodes_at: now(),
        ..Show::default()
    };
    save(&*store, &show_blob(-7), &show);
    save(
        &*store,
        &found_blob("show#1"),
        &Found {
            id: Some(-7),
            at: now(),
            fallback: true,
            ..Found::default()
        },
    );
    let (mut worker, events) = worker(store);
    worker.resolve(vec![query("show#1")]);
    match events.try_recv().unwrap() {
        Event::Matched(list) => assert_eq!(list[0].1.as_ref().unwrap().id, -7),
        other => panic!("{other:?}"),
    }
    assert!(matches!(events.try_recv().unwrap(), Event::Offline));
}

#[test]
fn a_miss_made_while_anilist_was_away_is_not_kept() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    save(
        &*store,
        &found_blob("new#1"),
        &Found {
            id: None,
            at: now(),
            fallback: true,
            ..Found::default()
        },
    );
    let (mut worker, events) = worker(store);
    worker.resolve(vec![query("new#1")]);
    assert!(matches!(events.try_recv().unwrap(), Event::Offline));
    assert!(events.try_recv().is_err());
}

#[test]
fn a_show_from_jikan_is_stale_at_once() {
    let now = now();
    let show = Show {
        id: 7,
        full: true,
        fetched_at: now,
        episodes_at: now,
        fallback: true,
        ..Show::default()
    };
    assert!(stale(&show, now));
    assert!(!stale(
        &Show {
            fallback: false,
            ..show
        },
        now
    ));
}

#[test]
fn offline_art_comes_from_the_cache_only() {
    let store = MemoryStore::new();
    let gate = Gate::default();
    gate.fail(0);
    let mut http = Http::new(http::agent());
    let deliver: Deliver = Arc::new(|_| panic!("nothing to tell while offline"));
    assert!(matches!(
        fetch_art(
            &store,
            &mut http,
            &gate,
            &deliver,
            "https://x/a.jpg",
            ArtKind::Cover
        ),
        ArtTry::Wait(_)
    ));
    let image = image::RgbImage::from_pixel(4, 6, image::Rgb([1, 2, 3]));
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    store
        .set_blob(&art_blob("https://x/a.jpg", ArtKind::Cover), &png)
        .unwrap();
    let ArtTry::Got {
        picture,
        stored: false,
    } = fetch_art(
        &store,
        &mut http,
        &gate,
        &deliver,
        "https://x/a.jpg",
        ArtKind::Cover,
    )
    else {
        panic!("the cached picture");
    };
    assert_eq!((picture.width, picture.height), (4, 6));
}

#[test]
fn art_on_a_local_address_is_missing_and_never_fetched() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let deliver: Deliver = Arc::new(|_| {});
    let mut http = Http::new(http::art_agent());
    assert!(matches!(
        fetch_art(
            &MemoryStore::new(),
            &mut http,
            &Gate::default(),
            &deliver,
            &format!("http://127.0.0.1:{port}/icon.png"),
            ArtKind::Icon
        ),
        ArtTry::Missing
    ));
    listener.set_nonblocking(true).unwrap();
    assert!(listener.accept().is_err());
}

#[test]
fn an_opened_show_outranks_the_same_show_wanted_in_the_background() {
    let browse = Ask::Browse {
        token: 1,
        filter: Filter::default(),
        page: 1,
    };
    let asks = vec![
        Ask::Details(3),
        Ask::Show(4),
        Ask::Details(4),
        browse.clone(),
    ];
    assert_eq!(latest(asks), vec![Ask::Show(4), browse, Ask::Details(3)]);
    assert_eq!(
        latest(vec![Ask::Show(4), Ask::Details(4)]),
        vec![Ask::Show(4)]
    );
    assert_eq!(show_ids(&[Ask::Show(4), Ask::Details(3)]), vec![4, 3]);
}

#[test]
fn known_shows_answer_from_the_cache_and_only_stale_ones_go_out() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let fresh = Show {
        id: 7,
        full: true,
        fetched_at: now(),
        episodes_at: now(),
        ..Show::default()
    };
    save(&*store, &show_blob(7), &fresh);
    let (mut worker, events) = worker(store.clone());
    worker.shows(&[7], Priority::Page);
    assert!(matches!(events.try_recv().unwrap(), Event::Updated(s) if s.id == 7));
    assert!(events.try_recv().is_err());
    save(
        &*store,
        &show_blob(8),
        &Show {
            id: 8,
            fetched_at: 1,
            ..fresh.clone()
        },
    );
    worker.shows(&[7, 8, 9], Priority::Visible);
    let updated: Vec<i64> = std::iter::from_fn(|| events.try_recv().ok())
        .map(|e| match e {
            Event::Updated(s) => s.id,
            Event::Offline => 0,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(updated, vec![7, 8, 0]);
}

#[test]
fn cached_shelves_that_cannot_be_refreshed_still_report_the_failure() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    save(
        &*store,
        &shelves_blob("home"),
        &Shelves {
            at: 0,
            filters: vec![Filter::default()],
            lists: vec![vec![Show::default()]],
        },
    );
    let (mut worker, events) = worker(store);
    worker.ask(Ask::Shelves {
        token: 4,
        key: "home".into(),
        filters: vec![Filter::default()],
    });
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::Shelves { fresh: false, .. }
    ));
    assert!(matches!(events.try_recv().unwrap(), Event::Offline));
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::Failed { token: 4, .. }
    ));
    assert!(!worker.failed);
}

#[test]
fn a_show_is_stale_once_its_next_episode_has_aired() {
    let now = 1_000_000;
    let show = Show {
        id: 7,
        full: true,
        status: "RELEASING".into(),
        fetched_at: now - 3600,
        episodes_at: now - 3600,
        next_airing: Some(now - 1800),
        ..Show::default()
    };
    assert!(stale(&show, now));
    assert!(!episodes_stale(&show, now));
    assert!(episodes_stale(&show, now + EPISODES_GRACE));
    let refreshed = Show {
        fetched_at: now,
        ..show.clone()
    };
    assert!(!stale(&refreshed, now + 60));
    let later = Show {
        next_airing: Some(now + 3600),
        ..show
    };
    assert!(!stale(&later, now));
}

#[test]
fn refreshes_spread_over_a_quarter_of_the_lifetime() {
    let airing = |id| Show {
        id,
        status: "RELEASING".into(),
        ..Show::default()
    };
    let spread: HashSet<i64> = (1..200).map(|id| ttl(&airing(id))).collect();
    assert!(spread.len() > 50);
    assert!(
        spread
            .iter()
            .all(|t| (AIRING_TTL..=AIRING_TTL * 5 / 4).contains(t))
    );
}

#[test]
fn the_newest_screen_of_art_loads_first() {
    let queue = ArtQueue::default();
    queue.ask("old-1".into(), ArtKind::Cover);
    queue.ask("old-2".into(), ArtKind::Cover);
    std::thread::sleep(ART_BURST * 2);
    queue.ask("new-1".into(), ArtKind::Cover);
    queue.ask("new-2".into(), ArtKind::Cover);
    let order: Vec<String> = (0..4).map(|_| queue.next().unwrap().url).collect();
    assert_eq!(order, ["new-1", "new-2", "old-1", "old-2"]);
}

#[test]
fn going_offline_is_told_once() {
    let gate = Gate::default();
    assert_eq!(gate.fail(0), Some(true));
    assert_eq!(gate.fail(0), Some(false));
    assert!(gate.offline());
    gate.clear();
    assert!(!gate.offline());
    assert_eq!(gate.fail(1), Some(true));
}

#[test]
fn work_put_off_while_offline_runs_once_the_network_is_back() {
    let gate = Gate::default();
    let mut generation = gate.generation();
    let time = Instant::now();
    let later = time + OFFLINE_BACKOFF;
    let mut owed = vec![(later, 1), (later, 2)];
    wake_owed(&mut owed, &gate, &mut generation, time);
    assert!(owed.iter().all(|(at, _)| *at == later));
    gate.clear();
    wake_owed(&mut owed, &gate, &mut generation, time);
    assert!(owed.iter().all(|(at, _)| *at == time));
}

#[test]
fn an_opened_show_is_answered_on_the_page_thread() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let cached = Show {
        id: 9,
        full: true,
        fetched_at: now(),
        episodes_at: now(),
        ..Show::default()
    };
    save(&*store, &show_blob(9), &cached);
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let service = Service::start(store, move |e| {
        let _ = tx.lock().unwrap().send(e);
    });
    let _ = service.pages.send(Some(9));
    let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(got, Event::Updated(show) if show.id == 9));
}

#[test]
fn a_cached_page_needs_no_network_and_an_expired_one_stands_in_while_offline() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let (mut worker, events) = worker(store.clone());
    let filter = Filter {
        search: "frieren".into(),
        ..Filter::default()
    };
    let found = vec![Arc::new(Show {
        id: 7,
        ..Show::default()
    })];
    let browse = |token| Ask::Browse {
        token,
        filter: filter.clone(),
        page: 1,
    };
    worker
        .browsed
        .put(&*store, &filter, 1, &found, true, now(), false);
    worker.ask(browse(1));
    match events.try_recv().unwrap() {
        Event::Browsed {
            token: 1,
            stale: false,
            shows,
            more: true,
            ..
        } => assert_eq!(shows[0].id, 7),
        other => panic!("{other:?}"),
    }
    assert!(events.try_recv().is_err());
    worker
        .browsed
        .put(&*store, &filter, 1, &found, true, now() - 3 * 86_400, false);
    worker.ask(browse(2));
    assert!(matches!(events.try_recv().unwrap(), Event::Offline));
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::Browsed {
            token: 2,
            stale: true,
            ..
        }
    ));
    assert!(events.try_recv().is_err());
    assert!(!worker.failed);
}

#[test]
fn a_page_still_in_memory_is_answered_without_waiting_in_the_queue() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let service = Service::start(store.clone(), move |e| {
        let _ = tx.lock().unwrap().send(e);
    });
    let filter = Filter {
        search: "frieren".into(),
        ..Filter::default()
    };
    assert!(!service.browse_cached(&filter, 1));
    service
        .browsed
        .put(&*store, &filter, 1, &[], false, now(), false);
    assert!(service.browse_cached(&filter, 1));
    service.ask(Ask::Browse {
        token: 5,
        filter,
        page: 1,
    });
    assert!(matches!(
        rx.try_recv().unwrap(),
        Event::Browsed { token: 5, .. }
    ));
}

#[test]
fn paced_browsing_marks_an_expired_page_stale() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let (mut worker, events) = worker(store.clone());
    let filter = Filter::default();
    worker
        .browsed
        .put(&*store, &filter, 1, &[], false, now() - 600, false);
    worker.gate.anilist_refused(None);
    worker.ask(Ask::Browse {
        token: 7,
        filter,
        page: 1,
    });
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::Browsed {
            token: 7,
            stale: true,
            ..
        }
    ));
    assert!(events.try_recv().is_err());
}

#[test]
fn clearing_a_metadata_session_retires_old_writes() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let service = Service::start(store.clone(), |_| {});
    let old = service.cache.clone();
    old.set_blob("al-b-old-page", b"old").unwrap();
    store.set_blob("unrelated", b"keep").unwrap();

    service.retire_cache();
    clear_cache(store.as_ref()).unwrap();
    old.set_blob("al-b-old-worker", b"late").unwrap();

    assert!(store.blob("al-b-old-page").unwrap().is_none());
    assert!(store.blob("al-b-old-worker").unwrap().is_none());
    assert_eq!(
        store.blob("unrelated").unwrap().as_deref(),
        Some(b"keep".as_slice())
    );
}

#[test]
fn a_failure_from_before_the_network_came_back_keeps_the_gate_open() {
    let gate = Gate::default();
    let started = gate.generation();
    gate.clear();
    assert_eq!(gate.fail(started), None);
    assert!(!gate.offline());
}

#[test]
fn the_offline_pause_starts_short_and_grows() {
    let gate = Gate::default();
    let pause = |gate: &Gate| {
        gate.lock().offline.forgive();
        gate.fail(gate.generation());
        gate.reopens()
            .unwrap()
            .saturating_duration_since(Instant::now())
    };
    let first = pause(&gate);
    assert!(first <= OFFLINE_FIRST && first > OFFLINE_FIRST / 2);
    assert!(pause(&gate) > OFFLINE_FIRST);
    for _ in 0..10 {
        pause(&gate);
    }
    assert!(pause(&gate) <= OFFLINE_BACKOFF);
    gate.ok();
    assert!(pause(&gate) <= OFFLINE_FIRST);
}

#[test]
fn a_show_asked_while_offline_is_kept_until_the_gate_reopens() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let (mut worker, rx) = worker(store);
    let reopens = worker.gate.reopens().unwrap();
    worker.shows(&[42], Priority::Page);
    assert_eq!(worker.later, Some(reopens));
    assert!(matches!(rx.try_recv(), Ok(Event::Offline)));
    assert!(
        worker.gate.reopens().unwrap() <= reopens,
        "asking must not push the pause out"
    );
}

fn fresh(id: i64, format: &str, episodes: u32) -> Show {
    Show {
        id,
        format: format.into(),
        episodes: Some(episodes),
        fetched_at: now(),
        episodes_at: now(),
        full: true,
        ..Show::default()
    }
}

fn movies_query() -> Query {
    Query {
        files: 3,
        max_episode: Some(3),
        ..query("kizu#1")
    }
}

#[test]
fn a_cached_match_tells_its_parts_and_their_shows_before_the_match() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    for id in [1, 2, 3] {
        save(&*store, &show_blob(id), &fresh(id, "MOVIE", 1));
    }
    save(
        &*store,
        &found_blob("kizu#1"),
        &Found {
            id: Some(1),
            at: now(),
            parts: vec![(2, 2), (3, 3)],
            matcher: MATCHER,
            ..Found::default()
        },
    );
    let (mut worker, events) = worker(store);
    worker.resolve(vec![movies_query()]);
    match events.try_recv().unwrap() {
        Event::Parts { parts, shows } => {
            assert_eq!(parts, [("kizu#1".to_string(), vec![(2, 2), (3, 3)])]);
            assert_eq!(shows.iter().map(|s| s.id).collect::<Vec<_>>(), [2, 3]);
        }
        other => panic!("{other:?}"),
    }
    assert!(
        matches!(events.try_recv().unwrap(), Event::Matched(list) if list[0].1.as_ref().unwrap().id == 1)
    );
    assert!(events.try_recv().is_err());
}

#[test]
fn a_match_from_the_old_matcher_whose_files_overflow_it_is_looked_up_again() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    save(&*store, &show_blob(4), &fresh(4, "MOVIE", 1));
    let old = |matcher| Found {
        id: Some(4),
        at: now(),
        matcher,
        ..Found::default()
    };
    save(&*store, &found_blob("kizu#1"), &old(0));
    let (mut first, events) = worker(store.clone());
    first.resolve(vec![movies_query()]);
    assert!(matches!(events.try_recv().unwrap(), Event::Matched(_)));
    assert!(matches!(events.try_recv().unwrap(), Event::Offline));

    save(&*store, &found_blob("kizu#1"), &old(MATCHER));
    let (mut again, events) = worker(store);
    again.resolve(vec![movies_query()]);
    assert!(matches!(events.try_recv().unwrap(), Event::Matched(_)));
    assert!(events.try_recv().is_err());
}

#[test]
fn a_match_from_the_old_matcher_that_holds_its_files_is_kept() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    save(&*store, &show_blob(7), &fresh(7, "TV", 12));
    save(
        &*store,
        &found_blob("show#1"),
        &Found {
            id: Some(7),
            at: now(),
            ..Found::default()
        },
    );
    let (mut worker, events) = worker(store);
    worker.resolve(vec![query("show#1")]);
    assert!(matches!(events.try_recv().unwrap(), Event::Matched(_)));
    assert!(events.try_recv().is_err());
}

#[test]
fn a_match_saved_before_parts_existed_still_loads() {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    store
        .set_blob(
            &found_blob("show#1"),
            br#"{"id":7,"at":5,"fallback":false}"#,
        )
        .unwrap();
    let found = load::<Found>(&*store, &found_blob("show#1")).unwrap();
    assert_eq!((found.id, found.at, found.matcher), (Some(7), 5, 0));
    assert!(found.parts.is_empty());
}

#[test]
fn another_machine_on_the_stick_borrows_a_match_only_for_the_same_query() {
    let root = std::env::temp_dir().join(format!("mio-anilist-shared-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let machine = |name: &str| -> Arc<dyn Store> {
        let store = mio_store::FileStore::open_plain(&root.join(name)).unwrap();
        store.share_with(mio_store::CommonCache::new(&root.join("shared"), &[9; 32]));
        store.set_sharing(true);
        Arc::new(store)
    };
    let (one, two) = (machine("one"), machine("two"));
    let show = Show {
        id: 7,
        romaji: "Show".into(),
        fetched_at: now(),
        episodes_at: now(),
        ..Show::default()
    };
    save(&*one, &show_blob(7), &show);
    save(
        &*one,
        &found_blob("show#1"),
        &Found {
            id: Some(7),
            at: now(),
            matcher: MATCHER,
            ..Found::default()
        },
    );
    share_found(&*one, &["show#1".to_string(), "absent#1".to_string()]);
    one.flush().unwrap();
    let (mut worker, events) = worker(two.clone());
    worker.resolve(vec![query("show#1"), query("other#1")]);
    match events.try_recv().unwrap() {
        Event::Matched(list) => {
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].0, "show#1");
            assert_eq!(list[0].1.as_ref().unwrap().id, 7);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(load::<Show>(&*two, &show_blob(7)).unwrap().romaji, "Show");
    assert!(load::<Found>(&*two, &found_blob("other#1")).is_none());
    let three = machine("three");
    let mine = Show {
        id: 7,
        romaji: "Mine".into(),
        fetched_at: 1,
        ..Show::default()
    };
    save(&*three, &show_blob(7), &mine);
    let (mut third, _events) = self::worker(three.clone());
    third.resolve(vec![query("show#1")]);
    assert_eq!(load::<Show>(&*three, &show_blob(7)).unwrap().romaji, "Mine");
    let four = mio_store::FileStore::open_plain(&root.join("four")).unwrap();
    four.share_with(mio_store::CommonCache::new(&root.join("shared"), &[9; 32]));
    assert!(four.shared(SHARED_FOUND, "show#1").is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_filler_recheck_starts_at_the_page_of_the_newest_episode() {
    let episodes = |last: u32| {
        (1..=last)
            .map(|n| (n, EpisodeInfo::default()))
            .collect::<BTreeMap<_, _>>()
    };
    let mut show = Show {
        episode_info: episodes(1150),
        ..Show::default()
    };
    assert_eq!(jikan_from_page(&show), 1);
    show.fillers_at = 100;
    show.jikan_details_checked = true;
    assert_eq!(jikan_from_page(&show), 12);
    show.episode_info = episodes(100);
    assert_eq!(jikan_from_page(&show), 1);
    show.episode_info = episodes(101);
    assert_eq!(jikan_from_page(&show), 2);
}

#[test]
fn a_cached_show_with_tvdb_episodes_out_of_order_fetches_its_stills_again_once() {
    let now = now();
    let still = |absolute: u32, image: &str| EpisodeInfo {
        absolute_number: Some(absolute),
        image: image.into(),
        synopsis: format!("Episode at {absolute}"),
        ..EpisodeInfo::default()
    };
    let mut show = Show {
        id: 173533,
        status: "FINISHED".into(),
        fetched_at: now,
        episodes_at: now,
        kitsu_checked: true,
        episode_info: BTreeMap::from([
            (11, still(79, "tvdb/79.jpg")),
            (12, still(70, "tvdb/70.jpg")),
            (13, still(71, "tvdb/71.jpg")),
        ]),
        ..Show::default()
    };
    assert!(episodes_due(&show, now));
    show.stills_checked = true;
    assert!(!episodes_due(&show, now));
}
