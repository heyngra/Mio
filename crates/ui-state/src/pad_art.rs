use std::fmt::Write;

use mio_system::pad::{Family, PadButton};

pub const WIDTH: f32 = 840.0;
pub const HEIGHT: f32 = 430.0;
const CX: f32 = 420.0;
const CY: f32 = 252.0;
const S: f32 = 0.9;
const ROWS: usize = 7;

pub const SLOTS: [PadButton; 14] = [
    PadButton::Lt,
    PadButton::Lb,
    PadButton::Select,
    PadButton::Up,
    PadButton::Left,
    PadButton::Right,
    PadButton::Down,
    PadButton::Rt,
    PadButton::Rb,
    PadButton::Start,
    PadButton::North,
    PadButton::West,
    PadButton::East,
    PadButton::South,
];

pub fn slot(button: PadButton) -> usize {
    SLOTS.iter().position(|b| *b == button).unwrap_or(0)
}

pub fn row_y(slot: usize) -> f32 {
    34.0 + 60.0 * (slot % ROWS) as f32
}

pub fn left(slot: usize) -> bool {
    slot < ROWS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    Body,
    Outline,
    Button,
    Bumper,
    Hub,
    Mark,
    Leader,
}

impl Ink {
    pub fn code(self) -> i32 {
        self as i32
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub commands: String,
    pub ink: Ink,
    pub slot: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub x: f32,
    pub y: f32,
    pub text: &'static str,
    pub size: f32,
    pub slot: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Art {
    pub shapes: Vec<Shape>,
    pub labels: Vec<Label>,
}

#[derive(Clone, Copy)]
enum Small {
    Dot,
    Pill,
    Sign,
}

#[derive(Clone, Copy)]
enum Face {
    Letters([&'static str; 4]),
    Shapes,
}

struct Spec {
    body: &'static str,
    bumper: fn(f32) -> String,
    bumper_y: f32,
    trigger: [f32; 4],
    stick_left: (f32, f32),
    dpad: (f32, f32),
    stick_right: (f32, f32),
    face: (f32, f32),
    gap: f32,
    small: (f32, f32),
    small_kind: Small,
    face_kind: Face,
    signs: [&'static str; 2],
    deco: fn(&mut Vec<Shape>),
}

const XBOX_BODY: &str = "M -130 -133 C -90 -145 -40 -141 0 -139 C 40 -141 90 -145 130 -133 C 174 -119 194 -75 204 -19 C 216 47 226 107 206 139 C 186 167 150 159 128 131 C 110 107 94 89 66 87 L -66 87 C -94 89 -110 107 -128 131 C -150 159 -186 167 -206 139 C -226 107 -216 47 -204 -19 C -194 -75 -174 -119 -130 -133 Z";
const PLAYSTATION_BODY: &str = "M -150 -128 L 150 -128 C 186 -126 204 -98 212 -48 C 222 22 236 100 222 140 C 210 172 170 172 150 140 C 132 110 118 96 92 92 L -92 92 C -118 96 -132 110 -150 140 C -170 172 -210 172 -222 140 C -236 100 -222 22 -212 -48 C -204 -98 -186 -126 -150 -128 Z";
const NINTENDO_BODY: &str = "M -120 -132 C -60 -142 60 -142 120 -132 C 170 -124 196 -84 206 -24 C 218 44 230 110 210 142 C 190 170 152 162 130 132 C 112 108 96 92 70 90 L -70 90 C -96 92 -112 108 -130 132 C -152 162 -190 170 -210 142 C -230 110 -218 44 -206 -24 C -196 -84 -170 -124 -120 -132 Z";

fn spec(family: Family) -> Spec {
    match family {
        Family::Xbox => Spec {
            body: XBOX_BODY,
            bumper: |s| {
                format!(
                    "M {} -122 C {} -146 {} -156 {} -150",
                    s * 176.0,
                    s * 156.0,
                    s * 116.0,
                    s * 80.0
                )
            },
            bumper_y: -146.0,
            trigger: [-170.0, -176.0, 70.0, 40.0],
            stick_left: (-110.0, -58.0),
            dpad: (-58.0, 32.0),
            stick_right: (58.0, 32.0),
            face: (112.0, -58.0),
            gap: 28.0,
            small: (36.0, -60.0),
            small_kind: Small::Dot,
            face_kind: Face::Letters(["Y", "X", "B", "A"]),
            signs: ["", ""],
            deco: |shapes| shapes.push(outline(circle(0.0, -98.0, 16.0))),
        },
        Family::PlayStation => Spec {
            body: PLAYSTATION_BODY,
            bumper: |s| format!("M {} -136 L {} -136", s * 178.0, s * 108.0),
            bumper_y: -136.0,
            trigger: [-176.0, -174.0, 66.0, 40.0],
            stick_left: (-62.0, 38.0),
            dpad: (-132.0, -46.0),
            stick_right: (62.0, 38.0),
            face: (132.0, -46.0),
            gap: 30.0,
            small: (84.0, -104.0),
            small_kind: Small::Pill,
            face_kind: Face::Shapes,
            signs: ["", ""],
            deco: |shapes| {
                shapes.push(outline(rounded(-60.0, -124.0, 120.0, 70.0, 10.0)));
                shapes.push(outline(circle(0.0, 34.0, 8.0)));
            },
        },
        Family::Nintendo => Spec {
            body: NINTENDO_BODY,
            bumper: |s| {
                format!(
                    "M {} -120 C {} -142 {} -146 {} -142",
                    s * 172.0,
                    s * 150.0,
                    s * 112.0,
                    s * 78.0
                )
            },
            bumper_y: -146.0,
            trigger: [-166.0, -170.0, 66.0, 40.0],
            stick_left: (-112.0, -56.0),
            dpad: (-58.0, 32.0),
            stick_right: (58.0, 32.0),
            face: (112.0, -56.0),
            gap: 28.0,
            small: (36.0, -86.0),
            small_kind: Small::Sign,
            face_kind: Face::Letters(["X", "Y", "A", "B"]),
            signs: ["\u{2212}", "+"],
            deco: |shapes| {
                shapes.push(outline(circle(22.0, -52.0, 8.0)));
                shapes.push(outline(rounded(-30.0, -60.0, 16.0, 16.0, 3.0)));
            },
        },
    }
}

fn at(x: f32, y: f32) -> (f32, f32) {
    (CX + x * S, CY + y * S)
}

fn num(text: &mut String, v: f32) {
    let _ = write!(text, "{} ", (v * 10.0).round() / 10.0);
}

fn place(path: &str) -> String {
    let mut out = String::new();
    let mut x = None;
    for token in path.split_whitespace() {
        match token.parse::<f32>() {
            Ok(v) => match x.take() {
                None => x = Some(v),
                Some(px) => {
                    let (cx, cy) = at(px, v);
                    num(&mut out, cx);
                    num(&mut out, cy);
                }
            },
            Err(_) => {
                out.push_str(token);
                out.push(' ');
            }
        }
    }
    out.trim_end().to_owned()
}

fn circle(x: f32, y: f32, r: f32) -> String {
    let (cx, cy) = at(x, y);
    let r = r * S;
    let mut d = String::from("M ");
    num(&mut d, cx - r);
    num(&mut d, cy);
    for end in [cx + r, cx - r] {
        d.push_str("A ");
        num(&mut d, r);
        num(&mut d, r);
        d.push_str("0 1 0 ");
        num(&mut d, end);
        num(&mut d, cy);
    }
    d.push('Z');
    d
}

fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> String {
    let (x0, y0) = at(x, y);
    let (w, h, r) = (w * S, h * S, (r * S).min(w * S / 2.0).min(h * S / 2.0));
    let mut d = String::from("M ");
    num(&mut d, x0 + r);
    num(&mut d, y0);
    let corner = |d: &mut String, ex: f32, ey: f32| {
        d.push_str("A ");
        num(d, r);
        num(d, r);
        d.push_str("0 0 1 ");
        num(d, ex);
        num(d, ey);
    };
    let line = |d: &mut String, lx: f32, ly: f32| {
        d.push_str("L ");
        num(d, lx);
        num(d, ly);
    };
    line(&mut d, x0 + w - r, y0);
    corner(&mut d, x0 + w, y0 + r);
    line(&mut d, x0 + w, y0 + h - r);
    corner(&mut d, x0 + w - r, y0 + h);
    line(&mut d, x0 + r, y0 + h);
    corner(&mut d, x0, y0 + h - r);
    line(&mut d, x0, y0 + r);
    corner(&mut d, x0 + r, y0);
    d.push('Z');
    d
}

fn outline(commands: String) -> Shape {
    Shape {
        commands,
        ink: Ink::Outline,
        slot: None,
    }
}

fn button(commands: String, b: PadButton) -> Shape {
    Shape {
        commands,
        ink: Ink::Button,
        slot: Some(slot(b)),
    }
}

fn mark(family_shape: usize, x: f32, y: f32, b: PadButton) -> Shape {
    let r = 5.5;
    let commands = match family_shape {
        0 => place(&format!(
            "M {} {} L {} {} M {} {} L {} {}",
            x - r,
            y - r,
            x + r,
            y + r,
            x + r,
            y - r,
            x - r,
            y + r
        )),
        1 => circle(x, y, r),
        2 => rounded(x - r, y - r, 2.0 * r, 2.0 * r, 1.5),
        _ => place(&format!(
            "M {} {} L {} {} L {} {} Z",
            x,
            y - r * 1.1,
            x + r * 1.05,
            y + r * 0.75,
            x - r * 1.05,
            y + r * 0.75
        )),
    };
    Shape {
        commands,
        ink: Ink::Mark,
        slot: Some(slot(b)),
    }
}

fn anchor(spec: &Spec, b: PadButton) -> (f32, f32) {
    let (fx, fy) = spec.face;
    let g = spec.gap;
    let (dx, dy) = spec.dpad;
    let [tx, ty, tw, _] = spec.trigger;
    let (sx, sy) = spec.small;
    match b {
        PadButton::North => (fx, fy - g),
        PadButton::West => (fx - g, fy),
        PadButton::East => (fx + g, fy),
        PadButton::South => (fx, fy + g),
        PadButton::Up => (dx, dy - 22.0),
        PadButton::Down => (dx, dy + 22.0),
        PadButton::Left => (dx - 22.0, dy),
        PadButton::Right => (dx + 22.0, dy),
        PadButton::Lb => (-128.0, spec.bumper_y),
        PadButton::Rb => (128.0, spec.bumper_y),
        PadButton::Lt => (tx + tw / 2.0, ty),
        PadButton::Rt => (-(tx + tw / 2.0), ty),
        PadButton::Select => (-sx, sy),
        PadButton::Start => (sx, sy),
    }
}

fn leader(spec: &Spec, i: usize) -> Shape {
    let y = row_y(i);
    let (x0, xe) = if left(i) {
        (196.0, 214.0)
    } else {
        (WIDTH - 196.0, WIDTH - 214.0)
    };
    let (ax, ay) = anchor(spec, SLOTS[i]);
    let (ax, ay) = at(ax, ay);
    let mut d = String::from("M ");
    num(&mut d, x0);
    num(&mut d, y);
    d.push_str("L ");
    num(&mut d, xe);
    num(&mut d, y);
    d.push_str("L ");
    num(&mut d, ax);
    num(&mut d, ay);
    Shape {
        commands: d.trim_end().to_owned(),
        ink: Ink::Leader,
        slot: Some(i),
    }
}

pub fn art(family: Family) -> Art {
    let spec = spec(family);
    let mut shapes = Vec::new();
    let mut labels = Vec::new();
    let [tx, ty, tw, th] = spec.trigger;
    shapes.push(button(rounded(tx, ty, tw, th, 14.0), PadButton::Lt));
    shapes.push(button(rounded(-tx - tw, ty, tw, th, 14.0), PadButton::Rt));
    shapes.push(Shape {
        commands: place(spec.body),
        ink: Ink::Body,
        slot: None,
    });
    for (side, b) in [(-1.0, PadButton::Lb), (1.0, PadButton::Rb)] {
        shapes.push(Shape {
            commands: place(&(spec.bumper)(side)),
            ink: Ink::Bumper,
            slot: Some(slot(b)),
        });
    }
    (spec.deco)(&mut shapes);
    for (x, y) in [spec.stick_left, spec.stick_right] {
        shapes.push(outline(circle(x, y, 31.0)));
        shapes.push(outline(circle(x, y, 21.0)));
    }
    shapes.extend((0..SLOTS.len()).map(|i| leader(&spec, i)));
    let (dx, dy) = spec.dpad;
    shapes.push(button(
        rounded(dx - 11.0, dy - 33.0, 22.0, 24.0, 4.0),
        PadButton::Up,
    ));
    shapes.push(button(
        rounded(dx - 11.0, dy + 9.0, 22.0, 24.0, 4.0),
        PadButton::Down,
    ));
    shapes.push(button(
        rounded(dx - 33.0, dy - 11.0, 24.0, 22.0, 4.0),
        PadButton::Left,
    ));
    shapes.push(button(
        rounded(dx + 9.0, dy - 11.0, 24.0, 22.0, 4.0),
        PadButton::Right,
    ));
    shapes.push(Shape {
        commands: rounded(dx - 9.0, dy - 9.0, 18.0, 18.0, 0.0),
        ink: Ink::Hub,
        slot: None,
    });
    let faces = [
        PadButton::North,
        PadButton::West,
        PadButton::East,
        PadButton::South,
    ];
    for (n, b) in faces.into_iter().enumerate() {
        let (x, y) = anchor(&spec, b);
        shapes.push(button(circle(x, y, 15.0), b));
        match spec.face_kind {
            Face::Letters(letters) => {
                let (lx, ly) = at(x, y);
                labels.push(Label {
                    x: lx,
                    y: ly,
                    text: letters[n],
                    size: 14.4,
                    slot: slot(b),
                });
            }
            Face::Shapes => {
                let shape = match b {
                    PadButton::South => 0,
                    PadButton::East => 1,
                    PadButton::West => 2,
                    _ => 3,
                };
                shapes.push(mark(shape, x, y, b));
            }
        }
    }
    for (n, b) in [PadButton::Select, PadButton::Start]
        .into_iter()
        .enumerate()
    {
        let (x, y) = anchor(&spec, b);
        match spec.small_kind {
            Small::Pill => shapes.push(button(rounded(x - 5.0, y - 11.0, 10.0, 22.0, 5.0), b)),
            Small::Dot | Small::Sign => shapes.push(button(circle(x, y, 9.0), b)),
        }
        if let Small::Sign = spec.small_kind {
            let (lx, ly) = at(x, y);
            labels.push(Label {
                x: lx,
                y: ly,
                text: spec.signs[n],
                size: 12.0,
                slot: slot(b),
            });
        }
    }
    Art { shapes, labels }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_button_has_one_slot_and_one_leader() {
        for b in crate::padmap::BUTTONS {
            assert_eq!(SLOTS[slot(b)], b);
        }
        for family in [Family::Xbox, Family::PlayStation, Family::Nintendo] {
            let art = art(family);
            for i in 0..SLOTS.len() {
                let leaders = art
                    .shapes
                    .iter()
                    .filter(|s| s.ink == Ink::Leader && s.slot == Some(i))
                    .count();
                assert_eq!(leaders, 1);
                assert!(
                    art.shapes
                        .iter()
                        .any(|s| s.ink != Ink::Leader && s.slot == Some(i))
                );
            }
        }
    }

    #[test]
    fn the_drawing_stays_inside_the_canvas() {
        for family in [Family::Xbox, Family::PlayStation, Family::Nintendo] {
            for shape in art(family).shapes {
                let numbers: Vec<f32> = shape
                    .commands
                    .split_whitespace()
                    .filter_map(|t| t.parse().ok())
                    .collect();
                assert!(numbers.iter().all(|v| (0.0..=WIDTH).contains(v)));
            }
        }
        assert!(place(XBOX_BODY).starts_with("M 303 132.3 C"));
    }
}
