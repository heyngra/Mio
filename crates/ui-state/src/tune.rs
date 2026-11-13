use mio_player::Player;

pub const SPEEDS: [f64; 6] = [1.0, 1.25, 1.5, 2.0, 0.5, 0.75];
pub const SUB_POSITIONS: [&str; 3] = ["Lower", "Default", "Higher"];
pub const ASPECTS: [&str; 4] = ["Auto", "16:9", "4:3", "Fill"];
const SUB_POS_VALUES: [i32; 3] = [104, 100, 92];
const RAISE: i32 = 12;
pub const BOOST_MAX: i32 = 300;
pub const BOOST_ON: i32 = 200;
const BOOST_STEP: i32 = 25;
const EVENER: &str = "acompressor=threshold=0.03:ratio=6:attack=5:release=300:knee=4:makeup=5";
const LIMITER: &str = "alimiter=limit=0.95:level=disabled";

#[derive(Debug, Clone, PartialEq)]
pub struct Tune {
    pub speed: usize,
    pub sub_delay: i32,
    pub audio_delay: i32,
    pub sub_size: i32,
    pub sub_pos: usize,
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
            speed: 0,
            sub_delay: 0,
            audio_delay: 0,
            sub_size: 100,
            sub_pos: 1,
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

pub fn speed_text(speed: f64) -> String {
    if speed.fract() == 0.0 {
        format!("{speed:.0}×")
    } else {
        format!("{speed}×")
    }
}

pub fn delay_text(ms: i32) -> String {
    format!("{:+.2} s", ms as f64 / 1000.0)
}

impl Tune {
    pub fn speed_value(&self) -> f64 {
        SPEEDS[self.speed % SPEEDS.len()]
    }

    pub fn speed_label(&self) -> String {
        speed_text(self.speed_value())
    }

    pub fn cycle_speed(&mut self) {
        self.speed = (self.speed + 1) % SPEEDS.len();
    }

    pub fn step_sub_delay(&mut self, direction: i32) {
        self.sub_delay = (self.sub_delay + direction * 100).clamp(-10_000, 10_000);
    }

    pub fn step_audio_delay(&mut self, direction: i32) {
        self.audio_delay = (self.audio_delay + direction * 100).clamp(-10_000, 10_000);
    }

    pub fn step_sub_size(&mut self, direction: i32) {
        self.sub_size = (self.sub_size + direction * 10).clamp(50, 200);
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
        if self.boost_on() {
            format!("{}%", self.boost)
        } else {
            "Off".into()
        }
    }

    pub fn apply_boost(&self, player: &Player) {
        player.set_property("volume-gain", "0");
        player.set_property("af", self.audio_filters());
    }

    fn audio_filters(&self) -> String {
        let mut graph = Vec::new();
        if self.evener {
            graph.push(EVENER.to_owned());
        }
        if self.boost_on() {
            let gain = 20.0 * (self.boost as f64 / 100.0).log10();
            graph.push(format!("volume={gain:.2}dB"));
        }
        if graph.is_empty() {
            return String::new();
        }
        graph.push(LIMITER.to_owned());
        format!("lavfi=[{}]", graph.join(","))
    }

    pub fn step_zoom(&mut self, direction: i32) {
        self.zoom = (self.zoom + direction * 5).clamp(0, 100);
    }

    pub fn sub_pos_value(&self, controls: bool) -> i32 {
        let base = SUB_POS_VALUES[self.sub_pos.min(2)];
        if controls { base - RAISE } else { base }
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
        player.set_property("speed", self.speed_value().to_string());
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
        self.apply_boost(player);
        player.set_property("video-aspect-override", self.aspect_value());
        player.set_property("panscan", self.panscan());
        player.set_property("video-zoom", self.zoom_value().to_string());
        player.set_property("deband", if self.deband { "yes" } else { "no" });
        player.set_property("deinterlace", if self.deinterlace { "yes" } else { "no" });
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
    fn speeds_cycle_and_label() {
        let mut t = Tune::default();
        assert_eq!(t.speed_label(), "1×");
        t.cycle_speed();
        assert_eq!(t.speed_label(), "1.25×");
        for _ in 0..5 {
            t.cycle_speed();
        }
        assert_eq!(t.speed_label(), "1×");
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
