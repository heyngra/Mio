const FORMATS: [(&str, &str); 7] = [
    ("TV", "TV"),
    ("TV_SHORT", "TV Short"),
    ("MOVIE", "Movie"),
    ("SPECIAL", "Special"),
    ("OVA", "OVA"),
    ("ONA", "ONA"),
    ("MUSIC", "Music"),
];

pub fn known_label(format: &str) -> Option<&'static str> {
    FORMATS.iter().find(|(f, _)| *f == format).map(|(_, l)| *l)
}

pub fn label(format: &str) -> &str {
    known_label(format).unwrap_or(format)
}

pub fn from_label(label: &str) -> &str {
    FORMATS
        .iter()
        .find(|(_, l)| *l == label)
        .map_or(label, |(f, _)| f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_formats_map_both_ways() {
        assert_eq!(label("TV_SHORT"), "TV Short");
        assert_eq!(label("FANCY"), "FANCY");
        assert_eq!(known_label("FANCY"), None);
        assert_eq!(from_label("Movie"), "MOVIE");
        assert_eq!(from_label("ONA"), "ONA");
        assert_eq!(from_label("Other"), "Other");
    }
}
