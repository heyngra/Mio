use std::fs;

pub fn value_in<'a>(cmdline: &'a str, key: &str) -> Option<&'a str> {
    cmdline
        .split_whitespace()
        .filter_map(|arg| arg.strip_prefix(key)?.strip_prefix('='))
        .next_back()
}

pub fn value(key: &str) -> Option<String> {
    let text = fs::read_to_string("/proc/cmdline").ok()?;
    value_in(&text, key).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_value_of_a_repeated_key_wins() {
        let line = "ro quiet mio.slot=a mio.trial_wait=30 mio.slot=b\n";
        assert_eq!(value_in(line, "mio.slot"), Some("b"));
        assert_eq!(value_in(line, "mio.trial_wait"), Some("30"));
        assert_eq!(value_in(line, "mio.other"), None);
    }

    #[test]
    fn a_key_needs_an_equals_sign_and_an_exact_name() {
        assert_eq!(value_in("mio.slotx=1 mio.slot", "mio.slot"), None);
        assert_eq!(value_in("mio.slot=", "mio.slot"), Some(""));
    }
}
