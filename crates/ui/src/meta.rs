#[derive(Debug, Clone, PartialEq)]
pub struct ShowMeta {
    pub score: String,
    pub format: &'static str,
    pub season: String,
    pub studio: &'static str,
    pub genres: Vec<&'static str>,
    pub synopsis: String,
}

const STUDIOS: [&str; 8] = [
    "MADHOUSE", "MAPPA", "WIT STUDIO", "Bones", "Kyoto Animation", "A-1 Pictures", "Ufotable", "CloverWorks",
];
const GENRES: [&str; 10] = [
    "Adventure", "Drama", "Fantasy", "Slice of life", "Romance", "Comedy", "Mystery", "Sci-fi", "Action",
    "Supernatural",
];
const SEASONS: [&str; 4] = ["Winter", "Spring", "Summer", "Fall"];
const FORMATS: [&str; 3] = ["TV", "TV", "Movie"];

pub fn of(title: &str) -> ShowMeta {
    let h = hash(title);
    let score = 7.8 + (h % 16) as f64 / 10.0;
    let studio = STUDIOS[(h >> 4) as usize % STUDIOS.len()];
    let format = FORMATS[(h >> 8) as usize % FORMATS.len()];
    let season = format!("{} {}", SEASONS[(h >> 12) as usize % SEASONS.len()], 2018 + (h >> 16) % 7);
    let first = GENRES[(h >> 3) as usize % GENRES.len()];
    let second = GENRES[(h >> 9) as usize % GENRES.len()];
    let third = GENRES[(h >> 15) as usize % GENRES.len()];
    let mut genres = vec![first];
    for g in [second, third] {
        if !genres.contains(&g) {
            genres.push(g);
        }
    }
    ShowMeta {
        score: format!("{score:.1}"),
        format,
        season,
        studio,
        genres,
        synopsis: format!(
            "The story of {title}, told at its own pace. A small cast, a long road and the quiet moments in between, \
             until the last episode settles what the first one started."
        ),
    }
}

fn hash(text: &str) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for b in text.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_title_always_gets_the_same_meta() {
        assert_eq!(of("Frieren"), of("Frieren"));
        assert_ne!(of("Frieren").studio, of("Bocchi the Rock").studio);
    }

    #[test]
    fn genres_never_repeat() {
        for title in ["a", "b", "c", "Frieren", "Bocchi"] {
            let meta = of(title);
            let mut seen = meta.genres.clone();
            seen.sort_unstable();
            seen.dedup();
            assert_eq!(seen.len(), meta.genres.len());
            assert!(meta.genres.len() >= 2);
        }
    }

    #[test]
    fn scores_stay_in_range() {
        for title in ["a", "b", "Frieren", "x y z", ""] {
            let score: f64 = of(title).score.parse().unwrap();
            assert!((7.8..=9.3).contains(&score));
        }
    }
}
