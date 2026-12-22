use super::*;

pub(crate) fn trim_cache(store: &dyn Store) {
    for (prefix, limit) in CACHE_LIMITS {
        match store.trim_blobs(prefix, limit) {
            Ok(0) => {}
            Ok(freed) => eprintln!("mio: dropped {} KB of old {prefix} cache", freed >> 10),
            Err(e) => eprintln!("mio: cannot trim the {prefix} cache: {e:#}"),
        }
    }
    let freed = store.trim_shared(SHARED_LIMIT);
    if freed > 0 {
        eprintln!("mio: dropped {} KB of the shared cache", freed >> 10);
    }
}

pub(crate) const SHARED_LIMIT: u64 = 64 << 20;
pub(crate) const SHARED_FOUND: &str = "q";
pub(crate) const SHARED_PAGE: &str = "b";
pub(crate) const SHARED_ART: &str = "a";

#[derive(Serialize, Deserialize)]
pub(crate) struct Bundle {
    pub(crate) found: Found,
    pub(crate) shows: Vec<Show>,
}

pub(crate) fn borrow_found(store: &dyn Store, key: &str) -> Option<Found> {
    let bytes = store.shared(SHARED_FOUND, key)?;
    let mut bundle: Bundle = serde_json::from_slice(&bytes).ok()?;
    let wanted: Vec<i64> = bundle
        .found
        .id
        .into_iter()
        .chain(bundle.found.parts.iter().map(|(_, id)| *id))
        .collect();
    if wanted
        .iter()
        .any(|id| !bundle.shows.iter().any(|s| s.id == *id))
    {
        return None;
    }
    let at = now();
    for show in &mut bundle.shows {
        if load::<Show>(store, &show_blob(show.id)).is_none() {
            show.fetched_at = show.fetched_at.min(at);
            save(store, &show_blob(show.id), show);
        }
    }
    save(store, &found_blob(key), &bundle.found);
    Some(bundle.found)
}

pub(crate) fn share_found(store: &dyn Store, keys: &[String]) {
    for key in keys {
        let Some(found) = load::<Found>(store, &found_blob(key)).filter(|f| !f.fallback) else {
            continue;
        };
        let ids: Vec<i64> = found
            .id
            .into_iter()
            .chain(found.parts.iter().map(|(_, id)| *id))
            .collect();
        let shows: Vec<Show> = ids
            .iter()
            .filter_map(|id| load::<Show>(store, &show_blob(*id)))
            .collect();
        if shows.len() != ids.len() {
            continue;
        }
        if let Ok(bytes) = serde_json::to_vec(&Bundle { found, shows }) {
            store.share(SHARED_FOUND, key, &bytes);
        }
    }
}

pub(crate) fn art_query(url: &str, kind: ArtKind) -> String {
    format!("{}:{url}", kind as u8)
}

pub(crate) const MATCHER: u32 = 1;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Found {
    pub(crate) id: Option<i64>,
    pub(crate) at: i64,
    #[serde(default)]
    pub(crate) fallback: bool,
    #[serde(default)]
    pub(crate) parts: Vec<(u32, i64)>,
    #[serde(default)]
    pub(crate) matcher: u32,
}

pub(crate) fn overflows(query: &Query, show: &Show) -> bool {
    let count = if show.is_movie() {
        Some(1)
    } else {
        show.episodes
    };
    matches!((query.max_episode, count), (Some(max), Some(count)) if max > count)
}

pub(crate) fn found_blob(key: &str) -> String {
    format!("al-q-{:016x}", fnv64(key))
}

pub(crate) fn show_blob(id: i64) -> String {
    format!("al-s-{id}")
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Week {
    pub(crate) at: i64,
    pub(crate) airings: Vec<Airing>,
}

pub(crate) const SHELVES_TTL: i64 = 3 * 3600;
pub const SHELF_LEN: u32 = 20;
const GENRE_SHELF_LEN: u32 = 30;

pub(crate) fn shelf_len(filter: &Filter) -> u32 {
    if filter.genre.is_some() {
        GENRE_SHELF_LEN
    } else {
        SHELF_LEN
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Shelves {
    pub(crate) at: i64,
    pub(crate) filters: Vec<Filter>,
    pub(crate) lists: Vec<Vec<Show>>,
}

pub(crate) fn shelves_blob(key: &str) -> String {
    format!("al-h-{key}")
}

pub(crate) const RECOMMENDED_TTL: i64 = 7 * 86_400;

#[derive(Serialize, Deserialize)]
pub(crate) struct Recommended {
    pub(crate) at: i64,
    pub(crate) shows: Vec<Show>,
}

pub(crate) fn recommended_blob(id: i64) -> String {
    format!("al-r-{id}")
}

pub(crate) fn week_blob(from: i64) -> String {
    format!("al-w-{from}")
}

pub(crate) fn art_blob(url: &str, kind: ArtKind) -> String {
    format!("al-a{}-{:016x}", kind as u8, fnv64(url))
}

pub(crate) fn ttl(show: &Show) -> i64 {
    let base = if show.airing() {
        AIRING_TTL
    } else {
        FINISHED_TTL
    };
    base + base / 4 * (show.id.unsigned_abs() % 97) as i64 / 96
}

pub(crate) fn aired_since(show: &Show, at: i64, grace: i64, now: i64) -> bool {
    show.next_airing
        .is_some_and(|next| now >= next + grace && at < next + grace)
}

pub(crate) fn stale(show: &Show, now: i64) -> bool {
    show.fallback
        || !show.full
        || now - show.fetched_at > ttl(show)
        || aired_since(show, show.fetched_at, AIRED_GRACE, now)
}

pub(crate) fn episodes_stale(show: &Show, now: i64) -> bool {
    episodes_due(show, now) || jikan_owed(show, now)
}

pub(crate) fn episodes_due(show: &Show, now: i64) -> bool {
    show.episodes_at == 0
        || now - show.episodes_at > ttl(show)
        || (!show.kitsu_checked && !episodes::lacking(&show.episode_info).is_empty())
        || (!show.stills_checked && episodes::tvdb_out_of_order(&show.episode_info))
        || (!show.fanart_checked && !show.mappings.is_empty())
        || aired_since(show, show.episodes_at, EPISODES_GRACE, now)
}

pub(crate) fn jikan_from_page(show: &Show) -> u32 {
    if show.fillers_at == 0 || !show.jikan_details_checked {
        return 1;
    }
    show.episode_info.keys().max().map_or(1, |last| {
        last.saturating_sub(1) / crate::jikan::EPISODES_PER_PAGE + 1
    })
}

pub(crate) fn jikan_owed(show: &Show, now: i64) -> bool {
    let incomplete = |e: &EpisodeInfo| e.title.is_empty() || e.synopsis.is_empty();
    let missing = match show.known_episodes() {
        Some(count) => (1..=count).any(|n| show.episode(n).is_none_or(incomplete)),
        None => show.episode_info.values().any(incomplete),
    };
    (missing && !show.jikan_details_checked || fillers_owed(show, now))
        && !show.is_movie()
        && show.mal_id().is_some()
        && now - show.jikan_tried >= TITLES_RETRY
}

fn fillers_owed(show: &Show, now: i64) -> bool {
    let series = matches!(show.format.as_str(), "TV" | "TV_SHORT" | "ONA")
        && show.known_episodes().is_none_or(|n| n > 1);
    series
        && (show.fillers_at == 0
            || (show.status == "RELEASING" && now - show.fillers_at >= FILLERS_AGAIN))
}

pub(crate) fn fill_marks(
    episodes: &mut BTreeMap<u32, EpisodeInfo>,
    marks: &BTreeMap<u32, crate::jikan::Mark>,
    count: Option<u32>,
) {
    let room = room(episodes, count);
    for (number, mark) in marks {
        let marked = mark.filler || mark.recap;
        if !episodes.contains_key(number) && !(marked && room(*number)) {
            continue;
        }
        let info = episodes.entry(*number).or_default();
        info.filler = mark.filler;
        info.recap = mark.recap;
    }
}

fn room(episodes: &BTreeMap<u32, EpisodeInfo>, count: Option<u32>) -> impl Fn(u32) -> bool + use<> {
    let open = episodes.is_empty();
    move |number| count.map_or(open, |count| number <= count)
}

pub(crate) fn fill_jikan_text(
    episodes: &mut BTreeMap<u32, EpisodeInfo>,
    marks: BTreeMap<u32, crate::jikan::Mark>,
    count: Option<u32>,
) {
    let room = room(episodes, count);
    for (number, mark) in marks {
        if mark.title.is_none() && mark.synopsis.is_none() {
            continue;
        }
        if !episodes.contains_key(&number) && !room(number) {
            continue;
        }
        let info = episodes.entry(number).or_default();
        if info.title.is_empty()
            && let Some(title) = mark.title
        {
            info.title = title;
        }
        if info.synopsis.is_empty()
            && let Some(synopsis) = mark.synopsis
        {
            info.synopsis = synopsis;
        }
    }
}

pub(crate) fn fill_from_kitsu(
    episodes: &mut BTreeMap<u32, EpisodeInfo>,
    kitsu: BTreeMap<u32, EpisodeInfo>,
    count: Option<u32>,
) {
    let room = room(episodes, count);
    let owners: HashMap<String, u32> = kitsu
        .iter()
        .filter(|(_, k)| !k.synopsis.is_empty())
        .map(|(n, k)| (episodes::synopsis_key(&k.synopsis), *n))
        .collect();
    for (number, found) in kitsu {
        let Some(info) = episodes.get_mut(&number) else {
            if room(number) {
                episodes.insert(number, found);
            }
            continue;
        };
        if info.title.is_empty() {
            info.title = found.title;
        }
        if info.image.is_empty() {
            info.image = found.image;
        }
        let borrowed = owners
            .get(&episodes::synopsis_key(&info.synopsis))
            .is_some_and(|owner| *owner != number);
        if !found.synopsis.is_empty() && (info.synopsis.is_empty() || borrowed) {
            info.synopsis = found.synopsis;
        }
    }
}

pub(crate) fn carry_over(show: &mut Show, old: Show) {
    if show.banner.is_empty() {
        show.banner = old.banner;
    }
    if show.cover.is_empty() {
        show.cover = old.cover;
    }
    for (number, info) in old.episode_info {
        show.episode_info.insert(number, info);
    }
    show.episodes_at = old.episodes_at;
    show.kitsu_checked = old.kitsu_checked;
    show.stills_checked = old.stills_checked;
    show.fanart = old.fanart;
    show.fanart_checked = old.fanart_checked;
    show.jikan_details_checked = old.jikan_details_checked;
    show.jikan_tried = old.jikan_tried;
    show.fillers_at = old.fillers_at;
    if show.mappings.is_empty() {
        show.mappings = old.mappings;
    }
}
