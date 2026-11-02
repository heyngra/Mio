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

    pub fn set_volume(&self, volume: f32, mute: bool) {
        #[cfg(target_os = "linux")]
        self.inner
            .send(pw::Cmd::Volume(volume.clamp(0.0, 1.0), mute));
        #[cfg(not(target_os = "linux"))]
        let _ = (volume, mute);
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
        .min_by_key(|o| (rank(order, &o.id), !o.selected))
}

pub fn react(
    before: Option<&[Output]>,
    now: &[Output],
    order: &[String],
    known: &[String],
) -> Reaction {
    let current = now.iter().find(|o| o.selected && o.available);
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
    let current_rank = current.map_or(usize::MAX, |c| rank(order, &c.id));
    let arrived = now
        .iter()
        .filter(|o| o.available && !present(before, &o.id))
        .filter(|o| {
            rank(order, &o.id) < current_rank
                || (o.kind.is_personal() && !known.iter().any(|k| k == &o.id))
        })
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
            react(None, &now, &ids(&["hdmi", "spk"]), &[]),
            Reaction::Switch {
                id: "hdmi".into(),
                announce: false
            }
        );
        assert_eq!(react(None, &now, &[], &[]), Reaction::Nothing);
    }

    #[test]
    fn new_headphones_take_over_once() {
        let before = [out("spk", Kind::Speakers, true, true)];
        let now = [
            out("spk", Kind::Speakers, true, true),
            out("bt", Kind::Headphones, true, false),
        ];
        let order = ids(&["spk"]);
        assert_eq!(
            react(Some(&before), &now, &order, &ids(&["spk"])),
            Reaction::Switch {
                id: "bt".into(),
                announce: true
            }
        );
        assert_eq!(
            react(Some(&before), &now, &order, &ids(&["spk", "bt"])),
            Reaction::Nothing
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
            react(Some(&before), &now, &order, &order),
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
            react(Some(&before), &now, &ids(&["jack", "spk"]), &[]),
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

    #[test]
    fn cubic_round_trips() {
        for v in [0.0, 0.25, 0.5, 1.0] {
            assert!((to_cubic(to_linear(v)) - v).abs() < 1e-5);
        }
    }
}
