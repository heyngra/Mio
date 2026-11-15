use super::*;

pub(crate) fn trim_cache(store: &dyn Store) {
    for (prefix, limit) in CACHE_LIMITS {
        match store.trim_blobs(prefix, limit) {
            Ok(0) => {}
            Ok(freed) => eprintln!("mio: dropped {} KB of old {prefix} cache", freed >> 10),
            Err(e) => eprintln!("mio: cannot trim the {prefix} cache: {e:#}"),
        }
    }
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
    show.episodes_at == 0
        || now - show.episodes_at > ttl(show)
        || (!show.kitsu_checked && !episodes::lacking(&show.episode_info).is_empty())
        || aired_since(show, show.episodes_at, EPISODES_GRACE, now)
}

pub(crate) fn fill_from_kitsu(
    episodes: &mut BTreeMap<u32, EpisodeInfo>,
    kitsu: BTreeMap<u32, EpisodeInfo>,
) {
    let owners: HashMap<String, u32> = kitsu
        .iter()
        .filter(|(_, k)| !k.synopsis.is_empty())
        .map(|(n, k)| (episodes::synopsis_key(&k.synopsis), *n))
        .collect();
    for (number, found) in kitsu {
        let Some(info) = episodes.get_mut(&number) else {
            continue;
        };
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
    if show.mappings.is_empty() {
        show.mappings = old.mappings;
    }
}
