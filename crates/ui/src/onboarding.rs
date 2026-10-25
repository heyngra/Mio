#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Layout,
    Wifi,
}

pub const ONBOARDED: &str = "onboarded";
pub const STEP: &str = "onboarding_step";

pub fn start_step(onboarded: bool, saved: Option<&str>) -> Option<Step> {
    if onboarded {
        return None;
    }
    Some(match saved {
        Some("wifi") => Step::Wifi,
        _ => Step::Layout,
    })
}

pub fn next(step: Step, wifi_needed: bool) -> Option<Step> {
    match step {
        Step::Layout if wifi_needed => Some(Step::Wifi),
        Step::Layout | Step::Wifi => None,
    }
}

pub fn saved_name(step: Step) -> &'static str {
    match step {
        Step::Layout => "layout",
        Step::Wifi => "wifi",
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
        assert_eq!(next(Step::Layout, false), None);
        assert_eq!(next(Step::Wifi, true), None);
        assert_eq!(saved_name(Step::Wifi), "wifi");
    }
}
