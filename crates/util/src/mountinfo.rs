use std::fs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub point: String,
    pub fstype: String,
    pub source: String,
}

pub fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let octal = |b: u8| (b'0'..=b'7').contains(&b);
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..=i + 3].iter().all(|&b| octal(b))
        {
            let value = (bytes[i + 1] - b'0') as u32 * 64
                + (bytes[i + 2] - b'0') as u32 * 8
                + (bytes[i + 3] - b'0') as u32;
            out.push(value as u8);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_line(line: &str) -> Option<(&str, &str, &str)> {
    let mut fields = line.split_whitespace();
    let point = fields.nth(4)?;
    let mut rest = fields.skip(1);
    while rest.next()? != "-" {}
    let fstype = rest.next()?;
    let source = rest.next().unwrap_or("");
    Some((point, fstype, source))
}

pub fn parse(text: &str) -> Vec<Mount> {
    text.lines()
        .filter_map(|line| {
            let (point, fstype, source) = parse_line(line)?;
            Some(Mount {
                point: unescape(point),
                fstype: fstype.to_string(),
                source: unescape(source),
            })
        })
        .collect()
}

pub fn read() -> Vec<Mount> {
    fs::read_to_string("/proc/self/mountinfo")
        .map(|text| parse(&text))
        .unwrap_or_default()
}

pub fn find_source(point: &str) -> Option<String> {
    let text = fs::read_to_string("/proc/self/mountinfo").ok()?;
    text.lines().find_map(|line| {
        let (p, _, source) = parse_line(line)?;
        (unescape(p) == point).then(|| unescape(source))
    })
}

pub fn source_of<'a>(mounts: &'a [Mount], point: &str) -> Option<&'a str> {
    mounts
        .iter()
        .find(|m| m.point == point)
        .map(|m| m.source.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = "\
22 28 0:21 / /proc rw,nosuid,nodev,noexec,relatime shared:13 - proc proc rw
91 29 8:3 / /run/mio/stick rw,nosuid,nodev,noexec,noatime shared:40 - ext4 /dev/sda3 rw,errors=remount-ro
92 29 8:4 / /mnt/with\\040space rw - ext4 /dev/disk/by-label/My\\040Disk rw
bogus line
";

    #[test]
    fn unescapes_octal() {
        assert_eq!(unescape("a\\040b\\011c"), "a b\tc");
        assert_eq!(unescape("a\\134b"), "a\\b");
        assert_eq!(unescape("tail\\04"), "tail\\04");
        assert_eq!(unescape("\\\\"), "\\\\");
    }

    #[test]
    fn parses_lines_and_skips_bad_ones() {
        let mounts = parse(INFO);
        assert_eq!(mounts.len(), 3);
        assert_eq!(mounts[1].point, "/run/mio/stick");
        assert_eq!(mounts[1].fstype, "ext4");
        assert_eq!(mounts[1].source, "/dev/sda3");
        assert_eq!(mounts[2].point, "/mnt/with space");
    }

    #[test]
    fn finds_the_device_of_a_mount() {
        let mounts = parse(INFO);
        assert_eq!(source_of(&mounts, "/run/mio/stick"), Some("/dev/sda3"));
        assert_eq!(
            source_of(&mounts, "/mnt/with space"),
            Some("/dev/disk/by-label/My Disk")
        );
        assert_eq!(source_of(&mounts, "/nowhere"), None);
    }

    #[test]
    fn utf8_survives_the_escapes() {
        assert_eq!(unescape("/mnt/\\343\\202\\242"), "/mnt/ア");
    }
}
