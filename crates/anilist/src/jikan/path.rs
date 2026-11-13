use mio_http::percent_encode;

use crate::api::Filter;
use crate::model::Show;

pub(super) fn genre_id(genre: &str) -> Option<u32> {
    Some(match genre {
        "Action" => 1,
        "Adventure" => 2,
        "Comedy" => 4,
        "Mystery" => 7,
        "Drama" => 8,
        "Ecchi" => 9,
        "Fantasy" => 10,
        "Horror" => 14,
        "Mecha" => 18,
        "Music" => 19,
        "Romance" => 22,
        "Sci-Fi" => 24,
        "Sports" => 30,
        "Slice of Life" => 36,
        "Supernatural" => 37,
        "Psychological" => 40,
        "Thriller" => 41,
        "Mahou Shoujo" => 66,
        _ => return None,
    })
}

pub(super) fn browse_path(filter: &Filter, page: u32, per_page: u32) -> String {
    let search = filter.search.trim();
    let sort = filter.sort.as_deref().unwrap_or("POPULARITY_DESC");
    let mut query = vec![
        format!("page={page}"),
        format!("limit={per_page}"),
        "sfw=true".to_string(),
    ];
    if let (Some(season), Some(year), true) = (&filter.season, filter.year, search.is_empty()) {
        if let Some(format) = filter.format.as_deref().and_then(type_param) {
            query.push(format!("filter={format}"));
        }
        return format!(
            "/seasons/{year}/{}?{}",
            season.to_lowercase(),
            query.join("&")
        );
    }
    let plain = search.is_empty()
        && filter.genre.is_none()
        && filter.year.is_none()
        && filter.format.is_none()
        && filter.status.is_none();
    if plain && sort == "TRENDING_DESC" {
        return format!("/top/anime?filter=airing&{}", query.join("&"));
    }
    if search.is_empty() {
        let (order, direction) = match sort {
            "SCORE_DESC" => ("score", "desc"),
            "FAVOURITES_DESC" => ("favorites", "desc"),
            "TITLE_ROMAJI" => ("title", "asc"),
            "START_DATE_DESC" => ("start_date", "desc"),
            _ => ("members", "desc"),
        };
        query.push(format!("order_by={order}&sort={direction}"));
        if sort == "TRENDING_DESC" && filter.year.is_none() && filter.status.is_none() {
            query.push("status=airing".into());
        }
    } else {
        query.push(format!("q={}", percent_encode(search)));
    }
    if let Some(id) = filter.genre.as_deref().and_then(genre_id) {
        query.push(format!("genres={id}"));
    }
    if let Some(year) = filter.year {
        query.push(format!("start_date={year}-01-01&end_date={year}-12-31"));
    }
    if let Some(format) = filter.format.as_deref().and_then(type_param) {
        query.push(format!("type={format}"));
    }
    if let Some(status) = filter.status.as_deref() {
        let status = match status {
            "RELEASING" => "airing",
            "FINISHED" => "complete",
            _ => "upcoming",
        };
        query.push(format!("status={status}"));
    }
    format!("/anime?{}", query.join("&"))
}

pub(super) fn type_param(format: &str) -> Option<&'static str> {
    Some(match format {
        "TV" | "TV_SHORT" => "tv",
        "MOVIE" => "movie",
        "OVA" => "ova",
        "ONA" => "ona",
        "SPECIAL" => "special",
        "MUSIC" => "music",
        _ => return None,
    })
}

pub(super) fn sort_page(shows: &mut [Show], sort: &str) {
    match sort {
        "SCORE_DESC" => shows.sort_by_key(|s| std::cmp::Reverse(s.score)),
        "FAVOURITES_DESC" => shows.sort_by_key(|s| std::cmp::Reverse(s.favourites)),
        "TITLE_ROMAJI" => shows.sort_by_key(|s| s.romaji.to_lowercase()),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_turn_into_jikan_requests() {
        let season = Filter {
            season: Some("FALL".into()),
            year: Some(2026),
            sort: Some("SCORE_DESC".into()),
            ..Filter::default()
        };
        assert_eq!(
            browse_path(&season, 2, 24),
            "/seasons/2026/fall?page=2&limit=24&sfw=true"
        );
        let trending = Filter {
            sort: Some("TRENDING_DESC".into()),
            ..Filter::default()
        };
        assert_eq!(
            browse_path(&trending, 1, 20),
            "/top/anime?filter=airing&page=1&limit=20&sfw=true"
        );
        let romance = Filter {
            genre: Some("Romance".into()),
            sort: Some("TRENDING_DESC".into()),
            ..Filter::default()
        };
        assert_eq!(
            browse_path(&romance, 1, 20),
            "/anime?page=1&limit=20&sfw=true&order_by=members&sort=desc&status=airing&genres=22"
        );
        let search = Filter {
            search: "Frieren 2".into(),
            ..Filter::default()
        };
        assert_eq!(
            browse_path(&search, 1, 24),
            "/anime?page=1&limit=24&sfw=true&q=Frieren%202"
        );
    }
}
