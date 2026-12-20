use mio_player::Player;

pub const SPEEDS: [f64; 6] = [1.0, 1.25, 1.5, 2.0, 0.5, 0.75];
pub const SUB_POSITIONS: [&str; 3] = ["Lower", "Default", "Higher"];
pub const ASPECTS: [&str; 4] = ["Auto", "16:9", "4:3", "Fill"];
const SUB_POS_OFFSETS: [i32; 3] = [4, 0, -8];
pub const SUB_POS_LOWEST: i32 = 100;
pub const SUB_POS_HIGHEST: i32 = 70;
pub const SUB_SIZE_MIN: i32 = 50;
pub const SUB_SIZE_MAX: i32 = 200;
pub const SUB_COLORS: [u32; 4] = [0xffffff, 0xffe066, 0x8fa8ff, 0x8fe3a5];
pub const SUB_COLOR_IDS: [&str; 4] = ["white", "yellow", "blue", "green"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubBack {
    None,
    Outline,
    Shadow,
    Box,
}

impl SubBack {
    pub const ALL: [SubBack; 4] = [
        SubBack::None,
        SubBack::Outline,
        SubBack::Shadow,
        SubBack::Box,
    ];

    pub fn id(self) -> &'static str {
        match self {
            SubBack::None => "none",
            SubBack::Outline => "outline",
            SubBack::Shadow => "shadow",
            SubBack::Box => "box",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SubBack::None => "None",
            SubBack::Outline => "Outline",
            SubBack::Shadow => "Shadow",
            SubBack::Box => "Box",
        }
    }
}
const RAISE: i32 = 12;
pub const BOOST_MAX: i32 = 300;
pub const BOOST_ON: i32 = 200;
const BOOST_STEP: i32 = 25;
pub const BOOSTS: [i32; 9] = [100, 125, 150, 175, 200, 225, 250, 275, 300];
const EVENER: &str = "acompressor=threshold=0.03:ratio=6:attack=5:release=300:knee=4:makeup=5";
const LIMITER: &str = "alimiter=limit=0.95:level=disabled";
const STRETCH: &str = "rubberband=engine=finer";

#[derive(Debug, Clone, PartialEq)]
pub struct Tune {
    pub speed: f64,
    pub sub_delay: i32,
    pub audio_delay: i32,
    pub sub_size: i32,
    pub sub_pos: usize,
    pub sub_base: i32,
    pub sub_color: usize,
    pub sub_back: SubBack,
    pub override_styling: bool,
    pub boost: i32,
    pub evener: bool,
    pub aspect: usize,
    pub zoom: i32,
    pub deband: bool,
    pub deinterlace: bool,
}

impl Default for Tune {
    fn default() -> Self {
        Self {
            speed: 1.0,
            sub_delay: 0,
            audio_delay: 0,
            sub_size: 100,
            sub_pos: 1,
            sub_base: SUB_POS_LOWEST,
            sub_color: 0,
            sub_back: SubBack::Outline,
            override_styling: false,
            boost: 100,
            evener: false,
            aspect: 0,
            zoom: 0,
            deband: true,
            deinterlace: true,
        }
    }
}

pub fn boost_text(boost: i32) -> String {
    if boost > 100 {
        format!("{boost}%")
    } else {
        "Off".into()
    }
}

pub fn speed_text(speed: f64) -> String {
    let text = format!("{speed:.2}");
    format!("{}×", text.trim_end_matches('0').trim_end_matches('.'))
}

pub fn delay_text(ms: i32) -> String {
    format!("{:+.2} s", ms as f64 / 1000.0)
}

impl Tune {
    pub fn step_sub_delay(&mut self, direction: i32) {
        self.sub_delay = (self.sub_delay + direction * 100).clamp(-10_000, 10_000);
    }

    pub fn step_audio_delay(&mut self, direction: i32) {
        self.audio_delay = (self.audio_delay + direction * 100).clamp(-10_000, 10_000);
    }

    pub fn step_sub_size(&mut self, direction: i32) {
        self.sub_size = (self.sub_size + direction * 10).clamp(SUB_SIZE_MIN, SUB_SIZE_MAX);
    }

    pub fn step_boost(&mut self, direction: i32) {
        self.boost = (self.boost + direction * BOOST_STEP).clamp(100, BOOST_MAX);
    }

    pub fn set_boost_fraction(&mut self, fraction: f32) {
        let span = (BOOST_MAX - 100) as f32;
        let raw = 100.0 + fraction.clamp(0.0, 1.0) * span;
        self.boost = ((raw / 10.0).round() as i32 * 10).clamp(100, BOOST_MAX);
    }

    pub fn boost_fraction(&self) -> f32 {
        (self.boost - 100) as f32 / (BOOST_MAX - 100) as f32
    }

    pub fn boost_on(&self) -> bool {
        self.boost > 100
    }

    pub fn boost_text(&self) -> String {
        boost_text(self.boost)
    }

    pub fn apply_boost(&self, player: &Player) {
        player.set_property("volume-gain", "0");
        player.set_property("af", self.audio_filters());
    }

    fn audio_filters(&self) -> String {
        let mut chain = Vec::new();
        let mut graph = Vec::new();
        if self.evener {
            graph.push(EVENER.to_owned());
        }
        if self.boost_on() {
            let gain = 20.0 * (self.boost as f64 / 100.0).log10();
            graph.push(format!("volume={gain:.2}dB"));
        }
        if !graph.is_empty() {
            graph.push(LIMITER.to_owned());
            chain.push(format!("lavfi=[{}]", graph.join(",")));
        }
        if !crate::speed::is_normal(self.speed) {
            chain.push(STRETCH.to_owned());
        }
        chain.join(",")
    }

    pub fn step_zoom(&mut self, direction: i32) {
        self.zoom = (self.zoom + direction * 5).clamp(0, 100);
    }

    pub fn sub_pos_value(&self, controls: bool) -> i32 {
        let base = self.sub_base + SUB_POS_OFFSETS[self.sub_pos.min(2)];
        if controls { base - RAISE } else { base }
    }

    fn sub_style(&self) -> [(&'static str, String); 6] {
        let (border, outline, shadow) = match self.sub_back {
            SubBack::None => ("outline-and-shadow", 0.0, 0.0),
            SubBack::Outline => ("outline-and-shadow", 3.0, 0.0),
            SubBack::Shadow => ("outline-and-shadow", 0.0, 2.5),
            SubBack::Box => ("background-box", 2.0, 0.0),
        };
        [
            (
                "sub-color",
                format!("#{:06X}", SUB_COLORS[self.sub_color.min(3)]),
            ),
            ("sub-border-style", border.into()),
            ("sub-outline-size", outline.to_string()),
            ("sub-shadow-offset", shadow.to_string()),
            ("sub-shadow-color", "#C0000000".into()),
            ("sub-back-color", "#B0000000".into()),
        ]
    }

    fn aspect_value(&self) -> &'static str {
        match self.aspect {
            1 => "16:9",
            2 => "4:3",
            _ => "no",
        }
    }

    fn panscan(&self) -> &'static str {
        if self.aspect == 3 { "1" } else { "0" }
    }

    fn zoom_value(&self) -> f64 {
        self.zoom as f64 / 100.0
    }

    pub fn apply(&self, player: &Player, controls: bool) {
        player.set_property("speed", self.speed.to_string());
        player.set_property("sub-delay", (self.sub_delay as f64 / 1000.0).to_string());
        player.set_property(
            "audio-delay",
            (self.audio_delay as f64 / 1000.0).to_string(),
        );
        player.set_property("sub-scale", (self.sub_size as f64 / 100.0).to_string());
        player.set_property("sub-pos", self.sub_pos_value(controls).to_string());
        player.set_property(
            "sub-ass-override",
            if self.override_styling {
                "force"
            } else {
                "scale"
            },
        );
        for (name, value) in self.sub_style() {
            player.set_property(name, value);
        }
        self.apply_boost(player);
        player.set_property("video-aspect-override", self.aspect_value());
        player.set_property("panscan", self.panscan());
        player.set_property("video-zoom", self.zoom_value().to_string());
        player.set_property("deband", if self.deband { "yes" } else { "no" });
        player.set_property("deinterlace", if self.deinterlace { "auto" } else { "no" });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limiter_comes_after_the_boost_gain() {
        let mut t = Tune::default();
        assert_eq!(t.audio_filters(), "");
        t.boost = 300;
        assert_eq!(
            t.audio_filters(),
            "lavfi=[volume=9.54dB,alimiter=limit=0.95:level=disabled]"
        );
        t.evener = true;
        t.boost = 100;
        assert!(t.audio_filters().starts_with("lavfi=[acompressor="));
        assert!(
            t.audio_filters()
                .ends_with(",alimiter=limit=0.95:level=disabled]")
        );
    }

    #[test]
    fn slowed_or_sped_up_audio_is_stretched_after_the_lavfi_graph() {
        let mut t = Tune {
            speed: 0.5,
            ..Tune::default()
        };
        assert_eq!(t.audio_filters(), "rubberband=engine=finer");
        t.boost = 300;
        assert_eq!(
            t.audio_filters(),
            "lavfi=[volume=9.54dB,alimiter=limit=0.95:level=disabled],rubberband=engine=finer"
        );
        t.speed = 1.0;
        assert!(!t.audio_filters().contains("rubberband"));
    }

    #[test]
    fn speed_labels_drop_trailing_zeros() {
        assert_eq!(speed_text(1.0), "1×");
        assert_eq!(speed_text(1.25), "1.25×");
        assert_eq!(speed_text(1.1), "1.1×");
        assert_eq!(speed_text(crate::speed::step(1.0, 1)), "1.05×");
        assert_eq!(speed_text(0.5), "0.5×");
    }

    #[test]
    fn delays_step_by_a_tenth_and_stay_bounded() {
        let mut t = Tune::default();
        t.step_sub_delay(2);
        assert_eq!(delay_text(t.sub_delay), "+0.20 s");
        t.step_sub_delay(-5);
        assert_eq!(delay_text(t.sub_delay), "-0.30 s");
        for _ in 0..200 {
            t.step_audio_delay(1);
        }
        assert_eq!(t.audio_delay, 10_000);
    }

    #[test]
    fn subtitles_rise_with_the_controls() {
        let mut t = Tune::default();
        assert_eq!(t.sub_pos_value(false), 100);
        assert_eq!(t.sub_pos_value(true), 88);
        t.sub_pos = 2;
        assert_eq!(t.sub_pos_value(false), 92);
        t.sub_base = 80;
        assert_eq!(t.sub_pos_value(false), 72);
        t.sub_pos = 0;
        assert_eq!(t.sub_pos_value(true), 72);
    }

    #[test]
    fn the_background_picks_the_border_style() {
        let style = |sub_back| {
            Tune {
                sub_back,
                sub_color: 1,
                ..Tune::default()
            }
            .sub_style()
        };
        let boxed = style(SubBack::Box);
        assert_eq!(boxed[0], ("sub-color", "#FFE066".to_string()));
        assert_eq!(boxed[1].1, "background-box");
        let shadow = style(SubBack::Shadow);
        assert_eq!((shadow[2].1.as_str(), shadow[3].1.as_str()), ("0", "2.5"));
        assert_eq!(style(SubBack::Outline)[2].1, "3");
        assert_eq!(style(SubBack::None)[2].1, "0");
    }

    #[test]
    fn size_and_zoom_are_bounded() {
        let mut t = Tune::default();
        for _ in 0..30 {
            t.step_sub_size(-1);
            t.step_zoom(1);
        }
        assert_eq!(t.sub_size, 50);
        assert_eq!(t.zoom, 100);
    }

    #[test]
    fn fill_uses_panscan_not_an_aspect() {
        let t = Tune {
            aspect: 3,
            ..Tune::default()
        };
        assert_eq!(t.aspect_value(), "no");
        assert_eq!(t.panscan(), "1");
    }
}
