use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mio_store::Store;
use mio_util::hash::fnv64;
use serde::{Deserialize, Serialize};

use crate::api::Filter;
use crate::model::Show;
use crate::cache::SHARED_PAGE;
use crate::load;

const SEARCH_TTL: i64 = 80 * 60;
const CATALOG_TTL: i64 = 3 * 3600;
const EMPTY_TTL: i64 = 2 * 60;
const BORROWED_TTL: i64 = 5 * 60;
const RESTING_STALE: i64 = 86_400;
const KEPT_IN_MEMORY: usize = 48;

#[derive(Debug, Clone)]
pub struct Page {
    pub shows: Vec<Arc<Show>>,
    pub more: bool,
    pub at: i64,
    ttl: i64,
}

impl Page {
    pub fn fresh(&self, now: i64) -> bool {
        now - self.at < self.ttl
    }

    pub fn recent(&self, now: i64) -> bool {
        now - self.at < RESTING_STALE
    }
}

#[derive(Serialize)]
struct Saving<'a> {
    filter: &'a Filter,
    page: u32,
    at: i64,
    more: bool,
    shows: Vec<&'a Show>,
}

#[derive(Deserialize)]
struct Saved {
    filter: Filter,
    page: u32,
    at: i64,
    more: bool,
    shows: Vec<Show>,
}

struct Key {
    filter: Filter,
    page: u32,
    text: String,
}

impl Key {
    fn new(filter: &Filter, page: u32) -> Self {
        let filter = Filter {
            search: filter
                .search
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase(),
            ..filter.clone()
        };
        let page = page.max(1);
        let text = serde_json::to_string(&(&filter, page)).unwrap_or_default();
        Self { filter, page, text }
    }

    fn blob(&self) -> String {
        format!("al-b-{:016x}", fnv64(&self.text))
    }

    fn ttl(&self, empty: bool, borrowed: bool) -> i64 {
        let base = if empty {
            EMPTY_TTL
        } else if self.filter.search.is_empty() {
            CATALOG_TTL
        } else {
            SEARCH_TTL
        };
        let base = if borrowed {
            base.min(BORROWED_TTL)
        } else {
            base
        };
        base + base / 4 * (fnv64(&self.text) % 97) as i64 / 96
    }
}

#[derive(Default)]
pub struct Pages(Mutex<Memory>);

#[derive(Default)]
struct Memory {
    pages: HashMap<String, (Page, u64)>,
    uses: u64,
}

impl Memory {
    fn touch(&mut self, key: &str) -> Option<Page> {
        self.uses += 1;
        let uses = self.uses;
        self.pages.get_mut(key).map(|(page, used)| {
            *used = uses;
            page.clone()
        })
    }

    fn keep(&mut self, key: String, page: Page) {
        self.uses += 1;
        self.pages.insert(key, (page, self.uses));
        while self.pages.len() > KEPT_IN_MEMORY {
            let Some(oldest) = self
                .pages
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.pages.remove(&oldest);
        }
    }
}

impl Pages {
    fn lock(&self) -> MutexGuard<'_, Memory> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn peek(&self, filter: &Filter, page: u32, now: i64) -> Option<Page> {
        let key = Key::new(filter, page);
        self.lock().touch(&key.text).filter(|p| p.fresh(now))
    }

    pub fn get(&self, store: &dyn Store, filter: &Filter, page: u32) -> Option<Page> {
        let key = Key::new(filter, page);
        if let Some(hit) = self.lock().touch(&key.text) {
            return Some(hit);
        }
        let mine = |s: &Saved| s.filter == key.filter && s.page == key.page;
        let saved = match load::<Saved>(store, &key.blob()).filter(mine) {
            Some(saved) => saved,
            None => {
                let bytes = store.shared(SHARED_PAGE, &key.text)?;
                let saved = serde_json::from_slice::<Saved>(&bytes).ok().filter(mine)?;
                let _ = store.set_blob(&key.blob(), &bytes);
                saved
            }
        };
        let page = Page {
            ttl: key.ttl(saved.shows.is_empty(), false),
            shows: saved.shows.into_iter().map(Arc::new).collect(),
            more: saved.more,
            at: saved.at,
        };
        self.lock().keep(key.text, page.clone());
        Some(page)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn put(
        &self,
        store: &dyn Store,
        filter: &Filter,
        page: u32,
        shows: &[Arc<Show>],
        more: bool,
        at: i64,
        borrowed: bool,
    ) {
        let key = Key::new(filter, page);
        if !borrowed {
            let saving = Saving {
                filter: &key.filter,
                page: key.page,
                at,
                more,
                shows: shows.iter().map(|s| &**s).collect(),
            };
            match serde_json::to_vec(&saving) {
                Ok(bytes) => {
                    if let Err(e) = store.set_blob(&key.blob(), &bytes) {
                        eprintln!("mio: cannot cache a browse page: {e:#}");
                    }
                    store.share(SHARED_PAGE, &key.text, &bytes);
                }
                Err(e) => eprintln!("mio: cannot save a browse page: {e}"),
            }
        }
        let ttl = key.ttl(shows.is_empty(), borrowed);
        self.lock().keep(
            key.text,
            Page {
                shows: shows.to_vec(),
                more,
                at,
                ttl,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use mio_store::MemoryStore;

    use crate::save;

    use super::*;

    fn search(text: &str) -> Filter {
        Filter {
            search: text.into(),
            ..Filter::default()
        }
    }

    fn shows(ids: &[i64]) -> Vec<Arc<Show>> {
        ids.iter()
            .map(|&id| {
                Arc::new(Show {
                    id,
                    ..Show::default()
                })
            })
            .collect()
    }

    #[test]
    fn the_same_search_typed_differently_finds_the_same_page() {
        let store = MemoryStore::new();
        let pages = Pages::default();
        pages.put(
            &store,
            &search("Sousou no  Frieren"),
            1,
            &shows(&[1]),
            true,
            100,
            false,
        );
        let hit = pages.peek(&search(" sousou NO frieren "), 1, 100).unwrap();
        assert_eq!((hit.shows[0].id, hit.more), (1, true));
        assert!(pages.peek(&search("sousou no frieren"), 2, 100).is_none());
        assert_eq!(
            Key::new(&search("a"), 0).text,
            Key::new(&search("a"), 1).text
        );
    }

    #[test]
    fn pages_live_as_long_as_their_kind_and_empty_ones_briefly() {
        let at = 1_000_000;
        let ttl = |filter: &Filter, empty| Key::new(filter, 1).ttl(empty, false);
        let found = ttl(&search("frieren"), false);
        assert!((SEARCH_TTL..=SEARCH_TTL * 5 / 4).contains(&found));
        assert!(ttl(&Filter::default(), false) >= CATALOG_TTL);
        assert!(ttl(&search("zzzz"), true) <= EMPTY_TTL * 5 / 4);
        let store = MemoryStore::new();
        let pages = Pages::default();
        pages.put(&store, &search("zzzz"), 1, &[], false, at, false);
        assert!(pages.peek(&search("zzzz"), 1, at + 60).is_some());
        assert!(pages.peek(&search("zzzz"), 1, at + EMPTY_TTL * 2).is_none());
        assert!(pages.get(&store, &search("zzzz"), 1).is_some());
    }

    #[test]
    fn pages_survive_a_restart_but_borrowed_ones_do_not() {
        let store = MemoryStore::new();
        Pages::default().put(
            &store,
            &search("frieren"),
            1,
            &shows(&[1, 2]),
            false,
            100,
            false,
        );
        Pages::default().put(&store, &search("jikan"), 1, &shows(&[-3]), false, 100, true);
        let after = Pages::default();
        let page = after.get(&store, &search("Frieren"), 1).unwrap();
        assert_eq!(page.shows.len(), 2);
        assert!(after.peek(&search("frieren"), 1, 101).is_some());
        assert!(after.get(&store, &search("jikan"), 1).is_none());
    }

    #[test]
    fn a_page_saved_under_another_filter_is_not_taken() {
        let store = MemoryStore::new();
        let key = Key::new(&search("frieren"), 1);
        save(
            &store,
            &key.blob(),
            &Saving {
                filter: &search("other"),
                page: 1,
                at: 0,
                more: false,
                shows: Vec::new(),
            },
        );
        assert!(
            Pages::default()
                .get(&store, &search("frieren"), 1)
                .is_none()
        );
    }

    #[test]
    fn memory_keeps_the_most_recently_used_pages() {
        let store = MemoryStore::new();
        let pages = Pages::default();
        for n in 0..KEPT_IN_MEMORY {
            pages.put(&store, &search(&format!("q{n}")), 1, &[], false, 100, true);
        }
        assert!(pages.peek(&search("q0"), 1, 100).is_some());
        pages.put(&store, &search("new"), 1, &[], false, 100, true);
        assert!(pages.peek(&search("q0"), 1, 100).is_some());
        assert!(pages.peek(&search("q1"), 1, 100).is_none());
        assert_eq!(pages.lock().pages.len(), KEPT_IN_MEMORY);
    }
}
