#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Layout,
    Wifi,
    Theme,
}

pub const ONBOARDED: &str = "onboarded";
pub const STEP: &str = "onboarding_step";

pub fn start_step(onboarded: bool, saved: Option<&str>) -> Option<Step> {
    if onboarded {
        return None;
    }
    Some(match saved {
        Some("wifi") => Step::Wifi,
        Some("theme") => Step::Theme,
        _ => Step::Layout,
    })
}

pub fn steps(wifi_needed: bool) -> Vec<Step> {
    let mut steps = vec![Step::Layout];
    if wifi_needed {
        steps.push(Step::Wifi);
    }
    steps.push(Step::Theme);
    steps
}

pub fn next(step: Step, wifi_needed: bool) -> Option<Step> {
    match step {
        Step::Layout if wifi_needed => Some(Step::Wifi),
        Step::Layout | Step::Wifi => Some(Step::Theme),
        Step::Theme => None,
    }
}

pub fn previous(step: Step, wifi_needed: bool) -> Option<Step> {
    match step {
        Step::Layout => None,
        Step::Wifi => Some(Step::Layout),
        Step::Theme if wifi_needed => Some(Step::Wifi),
        Step::Theme => Some(Step::Layout),
    }
}

pub fn label(step: Step) -> &'static str {
    match step {
        Step::Layout => "Keyboard",
        Step::Wifi => "Wi-Fi",
        Step::Theme => "Theme",
    }
}

pub fn saved_name(step: Step) -> &'static str {
    match step {
        Step::Layout => "layout",
        Step::Wifi => "wifi",
        Step::Theme => "theme",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_machine_starts_with_the_layout() {
        assert_eq!(start_step(false, None), Some(Step::Layout));
        assert_eq!(start_step(false, Some("garbage")), Some(Step::Layout));
    }

    #[test]
    fn a_restart_resumes_where_it_stopped() {
        assert_eq!(start_step(false, Some("wifi")), Some(Step::Wifi));
    }

    #[test]
    fn a_finished_machine_skips_it() {
        assert_eq!(start_step(true, None), None);
        assert_eq!(start_step(true, Some("wifi")), None);
    }

    #[test]
    fn wifi_is_asked_for_only_when_needed() {
        assert_eq!(next(Step::Layout, true), Some(Step::Wifi));
        assert_eq!(next(Step::Layout, false), Some(Step::Theme));
        assert_eq!(next(Step::Wifi, true), Some(Step::Theme));
        assert_eq!(next(Step::Theme, true), None);
        assert_eq!(saved_name(Step::Wifi), "wifi");
        assert_eq!(steps(true), [Step::Layout, Step::Wifi, Step::Theme]);
        assert_eq!(steps(false), [Step::Layout, Step::Theme]);
    }

    #[test]
    fn back_undoes_next() {
        assert_eq!(previous(Step::Layout, true), None);
        assert_eq!(previous(Step::Wifi, true), Some(Step::Layout));
        assert_eq!(previous(Step::Theme, true), Some(Step::Wifi));
        assert_eq!(previous(Step::Theme, false), Some(Step::Layout));
        assert_eq!(label(Step::Wifi), "Wi-Fi");
    }

    #[test]
    fn a_restart_can_resume_at_the_theme() {
        assert_eq!(start_step(false, Some("theme")), Some(Step::Theme));
    }
}
