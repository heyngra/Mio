use mio_player::Player;

pub const SPEEDS: [f64; 6] = [1.0, 1.25, 1.5, 2.0, 0.5, 0.75];
pub const SUB_POSITIONS: [&str; 3] = ["Lower", "Default", "Higher"];
pub const ASPECTS: [&str; 4] = ["Auto", "16:9", "4:3", "Fill"];
const SUB_POS_VALUES: [i32; 3] = [104, 100, 92];
const RAISE: i32 = 12;

#[derive(Debug, Clone, PartialEq)]
pub struct Tune {
    pub speed: usize,
    pub sub_delay: i32,
    pub audio_delay: i32,
    pub sub_size: i32,
    pub sub_pos: usize,
    pub override_styling: bool,
    pub boost: bool,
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
            boost: false,
            aspect: 0,
            zoom: 0,
            deband: true,
            deinterlace: true,
        }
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
        let s = self.speed_value();
        if s.fract() == 0.0 {
            format!("{s:.0}×")
        } else {
            format!("{s}×")
        }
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
        player.set_property("volume-gain", if self.boost { "6" } else { "0" });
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
