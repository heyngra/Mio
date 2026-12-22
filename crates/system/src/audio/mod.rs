#[cfg(target_os = "linux")]
mod pw;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Speakers,
    Headphones,
    Headset,
    Hdmi,
    Speaker,
    Other,
}

impl Kind {
    pub fn is_personal(self) -> bool {
        matches!(self, Kind::Headphones | Kind::Headset)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub id: String,
    pub title: String,
    pub sub: String,
    pub kind: Kind,
    pub bluetooth: bool,
    pub codec: Option<String>,
    pub available: bool,
    pub standby: bool,
    pub selected: bool,
    pub volume: f32,
    pub mute: bool,
    pub latency_ms: Option<u32>,
}

pub type OnChange = Box<dyn Fn(Vec<Output>) + Send + 'static>;

pub struct Audio {
    #[cfg(target_os = "linux")]
    inner: pw::Handle,
}

impl Audio {
    #[cfg(target_os = "linux")]
    pub fn start(on_change: OnChange) -> Option<Audio> {
        pw::Handle::start(on_change).map(|inner| Audio { inner })
    }

    #[cfg(not(target_os = "linux"))]
    pub fn start(_on_change: OnChange) -> Option<Audio> {
        None
    }

    pub fn select(&self, id: &str) {
        #[cfg(target_os = "linux")]
        self.inner.send(pw::Cmd::Select(id.to_owned()));
        #[cfg(not(target_os = "linux"))]
        let _ = id;
    }

    pub fn set_volume(&self, id: Option<&str>, volume: f32, mute: bool) {
        #[cfg(target_os = "linux")]
        self.inner.send(pw::Cmd::Volume(
            id.map(str::to_owned),
            volume.clamp(0.0, 1.0),
            mute,
        ));
        #[cfg(not(target_os = "linux"))]
        let _ = (id, volume, mute);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reaction {
    Nothing,
    Switch {
        id: String,
        announce: bool,
    },
    Lost {
        title: String,
        fallback: Option<String>,
    },
}

fn rank(order: &[String], id: &str) -> usize {
    order.iter().position(|o| o == id).unwrap_or(usize::MAX)
}

pub fn best<'a>(outputs: &'a [Output], order: &[String]) -> Option<&'a Output> {
    outputs
        .iter()
        .filter(|o| o.available)
        .min_by_key(|o| (rank(order, &o.id), o.standby, !o.selected))
}

pub fn react(before: Option<&[Output]>, now: &[Output], order: &[String]) -> Reaction {
    let Some(before) = before else {
        return match best(now, order) {
            Some(b) if !b.selected && rank(order, &b.id) != usize::MAX => Reaction::Switch {
                id: b.id.clone(),
                announce: false,
            },
            _ => Reaction::Nothing,
        };
    };
    let present = |list: &[Output], id: &str| list.iter().any(|o| o.id == id && o.available);
    if let Some(lost) = before.iter().find(|o| o.selected && o.available)
        && !present(now, &lost.id)
    {
        return Reaction::Lost {
            title: lost.title.clone(),
            fallback: best(now, order).map(|o| o.id.clone()),
        };
    }
    let arrived = now
        .iter()
        .filter(|o| o.available && !present(before, &o.id))
        .filter(|o| !(o.standby && o.kind == Kind::Hdmi) || order.contains(&o.id))
        .min_by_key(|o| rank(order, &o.id));
    match arrived {
        Some(o) => Reaction::Switch {
            id: o.id.clone(),
            announce: true,
        },
        None => Reaction::Nothing,
    }
}

pub fn promote(order: &mut Vec<String>, id: &str) {
    order.retain(|o| o != id);
    order.insert(0, id.to_owned());
    order.truncate(32);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    pub volume: u8,
    pub mute: bool,
}

impl Level {
    pub fn of(o: &Output) -> Level {
        Level {
            volume: (o.volume * 100.0).round().clamp(0.0, 100.0) as u8,
            mute: o.mute,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Keep,
    Send(Level),
    Adopt(Level),
}

const VOLUME_TRIES: u8 = 3;

#[derive(Debug, Default)]
pub struct Keeper {
    sink: Option<String>,
    target: Option<Level>,
    confirmed: bool,
    misses: u8,
}

impl Keeper {
    pub fn want(&mut self, sink: &str, level: Level) {
        self.sink = Some(sink.to_owned());
        self.target = Some(level);
        self.confirmed = false;
        self.misses = 0;
    }

    pub fn forget(&mut self) {
        *self = Keeper::default();
    }

    pub fn observe(&mut self, sink: &str, seen: Level, device_sets_volume: bool) -> Step {
        let Some(target) = self.target.filter(|_| self.sink.as_deref() == Some(sink)) else {
            return Step::Keep;
        };
        if seen.mute == target.mute && seen.volume.abs_diff(target.volume) <= 1 {
            self.confirmed = true;
            self.misses = 0;
            return Step::Keep;
        }
        let give_up = self.misses >= VOLUME_TRIES || (device_sets_volume && self.confirmed);
        if seen.mute == target.mute && give_up {
            self.target = Some(seen);
            self.confirmed = true;
            self.misses = 0;
            return Step::Adopt(seen);
        }
        self.misses = self.misses.saturating_add(1);
        Step::Send(target)
    }
}

pub fn to_cubic(linear: f32) -> f32 {
    linear.max(0.0).cbrt()
}

pub fn to_linear(cubic: f32) -> f32 {
    let v = cubic.clamp(0.0, 1.0);
    v * v * v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(id: &str, kind: Kind, available: bool, selected: bool) -> Output {
        Output {
            id: id.into(),
            title: id.to_uppercase(),
            sub: String::new(),
            kind,
            bluetooth: false,
            codec: None,
            available,
            standby: false,
            selected,
            volume: 0.5,
            mute: false,
            latency_ms: None,
        }
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn startup_restores_the_best_saved_output() {
        let now = [
            out("spk", Kind::Speakers, true, true),
            out("hdmi", Kind::Hdmi, true, false),
        ];
        assert_eq!(
            react(None, &now, &ids(&["hdmi", "spk"])),
            Reaction::Switch {
                id: "hdmi".into(),
                announce: false
            }
        );
        assert_eq!(react(None, &now, &[]), Reaction::Nothing);
    }

    #[test]
    fn a_connected_output_always_takes_over() {
        let before = [out("spk", Kind::Speakers, true, true)];
        let now = [
            out("spk", Kind::Speakers, true, true),
            out("bt", Kind::Headphones, true, false),
        ];
        let switch = Reaction::Switch {
            id: "bt".into(),
            announce: true,
        };
        assert_eq!(react(Some(&before), &now, &ids(&["spk"])), switch);
        assert_eq!(react(Some(&before), &now, &ids(&["spk", "bt"])), switch);
        assert_eq!(
            react(Some(&now), &now, &ids(&["spk", "bt"])),
            Reaction::Nothing
        );
    }

    #[test]
    fn a_display_with_speakers_waits_to_be_chosen() {
        let before = [out("spk", Kind::Speakers, true, true)];
        let mut tv = out("tv", Kind::Hdmi, true, false);
        tv.standby = true;
        let now = [before[0].clone(), tv];
        assert_eq!(react(Some(&before), &now, &[]), Reaction::Nothing);
        assert_eq!(
            react(Some(&before), &now, &ids(&["tv", "spk"])),
            Reaction::Switch {
                id: "tv".into(),
                announce: true
            }
        );
    }

    #[test]
    fn a_higher_ranked_output_coming_back_wins() {
        let before = [out("spk", Kind::Speakers, true, true)];
        let now = [
            out("spk", Kind::Speakers, true, true),
            out("hdmi", Kind::Hdmi, true, false),
        ];
        let order = ids(&["hdmi", "spk"]);
        assert_eq!(
            react(Some(&before), &now, &order),
            Reaction::Switch {
                id: "hdmi".into(),
                announce: true
            }
        );
    }

    #[test]
    fn losing_the_current_output_falls_back() {
        let before = [
            out("spk", Kind::Speakers, true, false),
            out("jack", Kind::Headphones, true, true),
        ];
        let now = [
            out("spk", Kind::Speakers, true, true),
            out("jack", Kind::Headphones, false, false),
        ];
        assert_eq!(
            react(Some(&before), &now, &ids(&["jack", "spk"])),
            Reaction::Lost {
                title: "JACK".into(),
                fallback: Some("spk".into())
            }
        );
    }

    #[test]
    fn promote_moves_to_front() {
        let mut order = ids(&["a", "b", "c"]);
        promote(&mut order, "c");
        assert_eq!(order, ids(&["c", "a", "b"]));
    }

    fn level(volume: u8, mute: bool) -> Level {
        Level { volume, mute }
    }

    #[test]
    fn a_sink_that_comes_up_unmuted_is_muted_again_on_every_event() {
        let mut k = Keeper::default();
        let saved = level(30, true);
        k.want("spk", saved);
        for _ in 0..10 {
            assert_eq!(k.observe("spk", level(70, false), false), Step::Send(saved));
        }
        assert_eq!(k.observe("spk", level(30, true), false), Step::Keep);
        assert_eq!(k.observe("spk", level(70, false), false), Step::Send(saved));
    }

    #[test]
    fn a_late_restore_by_the_session_manager_is_overridden() {
        let mut k = Keeper::default();
        let saved = level(30, true);
        k.want("spk", saved);
        assert_eq!(k.observe("spk", level(30, true), false), Step::Keep);
        assert_eq!(k.observe("spk", level(70, false), false), Step::Send(saved));
        assert_eq!(k.observe("spk", level(70, true), false), Step::Send(saved));
        assert_eq!(k.observe("spk", level(31, true), false), Step::Keep);
    }

    #[test]
    fn a_volume_the_sink_cannot_reach_is_adopted_but_mute_never() {
        let mut k = Keeper::default();
        k.want("hdmi", level(30, true));
        for _ in 0..VOLUME_TRIES {
            assert_eq!(
                k.observe("hdmi", level(100, true), false),
                Step::Send(level(30, true))
            );
        }
        assert_eq!(
            k.observe("hdmi", level(100, true), false),
            Step::Adopt(level(100, true))
        );
        assert_eq!(k.observe("hdmi", level(100, true), false), Step::Keep);
        assert_eq!(
            k.observe("hdmi", level(100, false), false),
            Step::Send(level(100, true))
        );
    }

    #[test]
    fn headphone_buttons_change_the_volume_once_restored() {
        let mut k = Keeper::default();
        k.want("bt", level(40, false));
        assert_eq!(
            k.observe("bt", level(80, false), true),
            Step::Send(level(40, false))
        );
        assert_eq!(k.observe("bt", level(40, false), true), Step::Keep);
        assert_eq!(
            k.observe("bt", level(55, false), true),
            Step::Adopt(level(55, false))
        );
    }

    #[test]
    fn events_for_another_or_a_forgotten_sink_change_nothing() {
        let mut k = Keeper::default();
        k.want("spk", level(30, true));
        assert_eq!(k.observe("bt", level(70, false), true), Step::Keep);
        k.forget();
        assert_eq!(k.observe("spk", level(70, false), false), Step::Keep);
    }

    #[test]
    fn level_of_rounds_the_cubic_volume() {
        let mut o = out("spk", Kind::Speakers, true, true);
        o.volume = to_cubic(to_linear(0.3));
        o.mute = true;
        assert_eq!(Level::of(&o), level(30, true));
    }

    #[test]
    fn cubic_round_trips() {
        for v in [0.0, 0.25, 0.5, 1.0] {
            assert!((to_cubic(to_linear(v)) - v).abs() < 1e-5);
        }
    }
}
