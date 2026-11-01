use crate::loader::normalize_spec;

const GENERIC: [&str; 5] = ["index.json", "raw", "branch", "main", "HEAD"];

pub fn address(link: &str) -> String {
    let spec = normalize_spec(link);
    let text = if let Some(rest) = spec.strip_prefix("gh:") {
        format!("github.com/{rest}")
    } else if let Some(rest) = spec.strip_prefix("npm:") {
        format!("npmjs.com/package/{rest}")
    } else {
        spec.strip_prefix("https://")
            .or_else(|| spec.strip_prefix("http://"))
            .unwrap_or(&spec)
            .to_string()
    };
    let text = text
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .trim_end_matches('/');
    let text = text.strip_suffix("/index.json").unwrap_or(text);
    text.to_string()
}

pub fn name(link: &str) -> String {
    let address = address(link);
    let mut parts = address.split('/');
    let host = parts.next().unwrap_or_default();
    parts
        .rev()
        .map(|p| p.split('@').next().unwrap_or_default())
        .find(|p| !p.is_empty() && !GENERIC.contains(p))
        .unwrap_or(host)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_addresses_of_the_common_links() {
        let hayase =
            "https://codeberg.org/Nicothekiller/Hayase-Extensions/raw/branch/main/index.json";
        assert_eq!(name(hayase), "Hayase-Extensions");
        assert_eq!(
            address(hayase),
            "codeberg.org/Nicothekiller/Hayase-Extensions/raw/branch/main"
        );

        let raw = "https://raw.githubusercontent.com/u/shiru-extensions/HEAD/index.json";
        assert_eq!(name(raw), "shiru-extensions");
        assert_eq!(
            address(raw),
            "raw.githubusercontent.com/u/shiru-extensions/HEAD"
        );

        assert_eq!(name("gh:u/r"), "r");
        assert_eq!(address("gh:u/r"), "github.com/u/r");
        assert_eq!(name("gh:u/r@dev/sub/index.json"), "sub");
        assert_eq!(name("npm:pkg"), "pkg");
        assert_eq!(address("npm:pkg"), "npmjs.com/package/pkg");
    }

    #[test]
    fn a_link_without_a_path_is_named_after_its_host() {
        assert_eq!(name("https://host.example/index.json"), "host.example");
        assert_eq!(address("https://host.example/index.json"), "host.example");
        assert_eq!(
            address("http://127.0.0.1:8080/repo/index.json/"),
            "127.0.0.1:8080/repo"
        );
    }
}
