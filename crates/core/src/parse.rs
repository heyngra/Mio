#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EpisodeNumber {
    pub number: u32,
    pub last: Option<u32>,
    pub version: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Episode,
    Special(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedName {
    pub title: String,
    pub season: Option<u32>,
    pub episode: Option<EpisodeNumber>,
    pub group: Option<String>,
    pub resolution: Option<String>,
    pub year: Option<u32>,
    pub kind: Kind,
}

pub fn parse_filename(file_name: &str) -> ParsedName {
    todo!("{file_name}")
}
