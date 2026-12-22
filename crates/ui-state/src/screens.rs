use mio_store::Store;
use serde::{Deserialize, Serialize};

use crate::theme::auto_scale;

const SETTING: &str = "screens";
const FIXED: f64 = 256.0;
const SMALLEST_HEIGHT: i32 = 720;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    pub width: i32,
    pub height: i32,
    pub mhz: i32,
    pub preferred: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Head {
    pub connector: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    pub width_mm: i32,
    pub height_mm: i32,
    pub modes: Vec<Mode>,
    pub enabled: bool,
    pub current: Option<usize>,
    pub x: i32,
    pub y: i32,
    pub scale: f64,
    pub twin: bool,
    pub turned: bool,
}

impl Head {
    fn turn(&self, (width, height): (i32, i32)) -> (i32, i32) {
        if self.turned {
            (height, width)
        } else {
            (width, height)
        }
    }

    fn shown(&self, mode: usize) -> Mode {
        let m = self.modes[mode];
        let (width, height) = self.turn((m.width, m.height));
        Mode { width, height, ..m }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub connector: String,
    pub enabled: bool,
    pub mode: usize,
    pub x: i32,
    pub y: i32,
    pub scale: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    #[default]
    Mirror,
    VideoOnly,
    Companion,
    Off,
}

impl Role {
    pub const ALL: [Role; 4] = [Role::Mirror, Role::VideoOnly, Role::Companion, Role::Off];

    pub fn label(self) -> &'static str {
        match self {
            Role::Mirror => "Mirror",
            Role::VideoOnly => "Video only",
            Role::Companion => "Companion",
            Role::Off => "Off",
        }
    }

    pub fn extended(self) -> bool {
        matches!(self, Role::VideoOnly | Role::Companion)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    fn right(self) -> i32 {
        self.x + self.w
    }

    fn bottom(self) -> i32 {
        self.y + self.h
    }

    fn overlaps(self, other: Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    pub fn union(self, other: Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Rect {
            x,
            y,
            w: self.right().max(other.right()) - x,
            h: self.bottom().max(other.bottom()) - y,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub key: String,
    #[serde(default)]
    pub role: Role,
    #[serde(default)]
    pub place: Option<(i32, i32)>,
    #[serde(default)]
    pub rate: Option<i32>,
    #[serde(default)]
    pub size: Option<(i32, i32)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Setup {
    #[serde(default)]
    pub screens: Vec<Saved>,
    #[serde(default)]
    pub mains: Vec<String>,
    #[serde(skip)]
    pub plain: bool,
}

fn identity(head: &Head) -> String {
    [&head.make, &head.model, &head.serial]
        .into_iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn key(head: &Head) -> String {
    let own = identity(head);
    match (own.is_empty(), head.twin) {
        (true, _) => head.connector.clone(),
        (false, true) => format!("{own} {}", head.connector),
        (false, false) => own,
    }
}

pub fn built_in(head: &Head) -> bool {
    ["eDP", "LVDS", "DSI"]
        .iter()
        .any(|p| head.connector.starts_with(p))
}

pub fn name(head: &Head) -> String {
    if built_in(head) {
        return "Built-in screen".into();
    }
    [&head.model, &head.make]
        .into_iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty() && !s.starts_with("0x"))
        .map_or_else(|| head.connector.clone(), str::to_owned)
}

pub fn order(heads: &mut [Head]) {
    heads.sort_by(|a, b| (!built_in(a), &a.connector).cmp(&(!built_in(b), &b.connector)));
    let all: Vec<String> = heads.iter().map(identity).collect();
    for (head, own) in heads.iter_mut().zip(&all) {
        head.twin = all.iter().filter(|other| *other == own).count() > 1;
    }
}

pub fn best_mode(head: &Head) -> Option<usize> {
    let size = head
        .modes
        .iter()
        .find(|m| m.preferred)
        .or_else(|| {
            head.modes
                .iter()
                .filter(|m| usable(m))
                .max_by_key(|m| i64::from(m.width) * i64::from(m.height))
        })
        .map(|m| (m.width, m.height))?;
    fastest(head, size)
}

fn usable(mode: &Mode) -> bool {
    mode.width > 0 && mode.height > 0
}

fn fastest(head: &Head, size: (i32, i32)) -> Option<usize> {
    head.modes
        .iter()
        .enumerate()
        .filter(|(_, m)| usable(m))
        .filter(|(_, m)| (m.width, m.height) == size)
        .max_by_key(|(_, m)| m.mhz)
        .map(|(i, _)| i)
}

pub fn hertz(mhz: i32) -> i32 {
    (mhz + 500) / 1000
}

pub fn rates(head: &Head, mode: usize) -> Vec<i32> {
    let Some(size) = head.modes.get(mode).map(|m| (m.width, m.height)) else {
        return Vec::new();
    };
    let mut rates: Vec<i32> = head
        .modes
        .iter()
        .filter(|m| (m.width, m.height) == size)
        .map(|m| m.mhz)
        .collect();
    rates.sort_unstable_by(|a, b| b.cmp(a));
    rates.dedup_by_key(|mhz| hertz(*mhz));
    rates
}

pub fn sizes(head: &Head) -> Vec<(i32, i32)> {
    let mut sizes: Vec<(i32, i32)> = head
        .modes
        .iter()
        .filter(|m| usable(m) && m.height >= SMALLEST_HEIGHT)
        .map(|m| (m.width, m.height))
        .collect();
    sizes.sort_unstable_by_key(|&(w, h)| std::cmp::Reverse((i64::from(w) * i64::from(h), w)));
    sizes.dedup();
    sizes
}

fn fit(mode: Mode, main: (i32, i32)) -> f64 {
    let s =
        (f64::from(mode.width) / f64::from(main.0)).min(f64::from(mode.height) / f64::from(main.1));
    (s * FIXED).floor().max(1.0) / FIXED
}

fn closest(head: &Head, size: (i32, i32), mhz: i32) -> Option<usize> {
    head.modes
        .iter()
        .enumerate()
        .filter(|(_, m)| (m.width, m.height) == size)
        .min_by_key(|(_, m)| (m.mhz - mhz).abs())
        .map(|(i, _)| i)
}

fn mirror_mode(head: &Head, main: Mode) -> Option<usize> {
    let rate = main.mhz;
    let main = (main.width, main.height);
    let best = best_mode(head)?;
    let mode = head.shown(best);
    let exact = f64::from(mode.width) / f64::from(main.0);
    let same_shape =
        i64::from(mode.width) * i64::from(main.1) == i64::from(mode.height) * i64::from(main.0);
    if same_shape
        && (exact * FIXED).fract() != 0.0
        && let Some(same) = closest(head, head.turn(main), rate)
    {
        return Some(same);
    }
    closest(head, head.turn((mode.width, mode.height)), rate)
}

fn logical(mode: Mode, scale: f64) -> (i32, i32) {
    (
        (f64::from(mode.width) / scale) as i32,
        (f64::from(mode.height) / scale) as i32,
    )
}

impl Setup {
    pub fn load(store: &dyn Store) -> Self {
        store
            .setting(SETTING)
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, store: &dyn Store) {
        let saved = serde_json::to_string(self)
            .map_err(|e| e.to_string())
            .and_then(|v| store.set_setting(SETTING, &v).map_err(|e| e.to_string()));
        if let Err(e) = saved {
            eprintln!("mio: cannot save the screen setup: {e}");
        }
    }

    pub fn identify(&mut self, heads: &mut [Head]) {
        for head in heads.iter_mut() {
            let own = identity(head);
            if own.is_empty() {
                continue;
            }
            if !head.twin {
                head.twin = self.known(&format!("{own} {}", head.connector));
                continue;
            }
            let split = key(head);
            if !self.known(&split)
                && let Some(shared) = self.screens.iter().find(|s| s.key == own)
            {
                let mut copy = shared.clone();
                copy.key = split.clone();
                self.screens.push(copy);
                if self.mains.contains(&own) {
                    self.mains.push(split);
                }
            }
        }
    }

    pub fn automatic(&self) -> Self {
        let mut plain = self.clone();
        plain.plain = true;
        for screen in &mut plain.screens {
            screen.rate = None;
            screen.size = None;
        }
        plain
    }

    pub fn known(&self, key: &str) -> bool {
        self.screens.iter().any(|s| s.key == key)
    }

    fn entry(&mut self, key: &str) -> &mut Saved {
        let at = match self.screens.iter().position(|s| s.key == key) {
            Some(at) => at,
            None => {
                self.screens.push(Saved {
                    key: key.to_owned(),
                    ..Saved::default()
                });
                self.screens.len() - 1
            }
        };
        &mut self.screens[at]
    }

    pub fn remember(&mut self, key: &str) {
        self.entry(key);
    }

    pub fn role(&self, key: &str) -> Role {
        self.screens
            .iter()
            .find(|s| s.key == key)
            .map_or(Role::default(), |s| s.role)
    }

    pub fn set_role(&mut self, key: &str, role: Role) {
        self.entry(key).role = role;
    }

    pub fn rate(&self, key: &str) -> Option<i32> {
        self.screens
            .iter()
            .find(|s| s.key == key)
            .and_then(|s| s.rate)
    }

    pub fn set_rate(&mut self, key: &str, rate: Option<i32>) {
        self.entry(key).rate = rate;
    }

    pub fn size(&self, key: &str) -> Option<(i32, i32)> {
        self.screens
            .iter()
            .find(|s| s.key == key)
            .and_then(|s| s.size)
    }

    pub fn set_size(&mut self, key: &str, size: Option<(i32, i32)>) {
        self.entry(key).size = size;
    }

    fn own_mode(&self, head: &Head) -> Option<usize> {
        self.size(&key(head))
            .and_then(|size| fastest(head, size))
            .or_else(|| best_mode(head))
    }

    fn main_mode(&self, heads: &[Head], main: usize) -> Option<usize> {
        let head = &heads[main];
        if let Some(mode) = self.size(&key(head)).and_then(|size| fastest(head, size)) {
            return Some(mode);
        }
        let best = best_mode(head)?;
        if self.plain {
            return Some(best);
        }
        let own = head.shown(best);
        let area = |w: i32, h: i32| i64::from(w) * i64::from(h);
        heads
            .iter()
            .enumerate()
            .filter(|&(i, other)| i != main && self.role(&key(other)) == Role::Mirror)
            .filter_map(|(_, other)| best_mode(other).map(|m| other.shown(m)))
            .filter(|m| area(m.width, m.height) > area(own.width, own.height))
            .filter(|m| {
                i64::from(m.width) * i64::from(own.height)
                    == i64::from(m.height) * i64::from(own.width)
            })
            .max_by_key(|m| area(m.width, m.height))
            .and_then(|m| fastest(head, head.turn((m.width, m.height))))
            .or(Some(best))
    }

    fn rated(&self, head: &Head, mode: usize) -> usize {
        self.rate(&key(head))
            .and_then(|rate| {
                let m = head.modes[mode];
                closest(head, (m.width, m.height), rate)
            })
            .unwrap_or(mode)
    }

    pub fn set_main(&mut self, key: &str, previous: Option<&str>) {
        self.set_role(key, Role::Mirror);
        if let Some(previous) = previous {
            self.set_role(previous, Role::Mirror);
        }
        self.mains.retain(|m| m != key);
        self.mains.insert(0, key.to_owned());
    }

    pub fn mirror_all(&mut self) {
        self.mains.clear();
        for screen in &mut self.screens {
            screen.role = Role::Mirror;
            screen.rate = None;
            screen.size = None;
        }
    }

    pub fn main(&self, heads: &[Head], failed: &[String]) -> Option<usize> {
        let usable =
            |h: &Head| !h.modes.is_empty() && !failed.iter().any(|f| f.as_str() == h.connector);
        self.mains
            .iter()
            .find_map(|m| heads.iter().position(|h| usable(h) && key(h) == *m))
            .or_else(|| heads.iter().position(|h| usable(h) && built_in(h)))
            .or_else(|| heads.iter().position(usable))
    }

    pub fn plan(&self, heads: &[Head], failed: &[String]) -> Vec<Placement> {
        let Some(main) = self.main(heads, failed) else {
            return Vec::new();
        };
        let Some(main_mode) = self
            .main_mode(heads, main)
            .map(|m| self.rated(&heads[main], m))
        else {
            return Vec::new();
        };
        let leading = heads[main].shown(main_mode);
        let size = (leading.width, leading.height);
        let mut block = Rect {
            x: 0,
            y: 0,
            w: size.0,
            h: size.1,
        };
        let mut plan: Vec<Placement> = Vec::new();
        for (i, head) in heads.iter().enumerate() {
            let role = if i == main {
                Role::Mirror
            } else {
                self.role(&key(head))
            };
            let mode = if i == main {
                Some(main_mode)
            } else if role.extended() {
                self.own_mode(head).and_then(|best| {
                    let mode = head.modes[best];
                    closest(head, (mode.width, mode.height), leading.mhz)
                })
            } else {
                mirror_mode(head, leading)
            };
            let Some(mode) = mode.map(|m| self.rated(head, m)) else {
                continue;
            };
            let scale = if i == main || role.extended() {
                1.0
            } else {
                fit(head.shown(mode), size)
            };
            let (w, h) = logical(head.shown(mode), scale);
            let place = Rect {
                x: -((w - size.0) / 2),
                y: -((h - size.1) / 2),
                w,
                h,
            };
            if role == Role::Mirror {
                block = block.union(place);
            }
            plan.push(Placement {
                connector: head.connector.clone(),
                enabled: role != Role::Off,
                mode,
                x: place.x,
                y: place.y,
                scale,
            });
        }
        self.extend(heads, main, block, &mut plan);
        plan
    }

    fn extend(&self, heads: &[Head], main: usize, block: Rect, plan: &mut [Placement]) {
        let map = self.map(heads);
        let origin = map[main];
        let mut waiting: Vec<usize> = (0..heads.len())
            .filter(|&i| i != main && self.role(&key(&heads[i])).extended())
            .collect();
        waiting.sort_by_key(|&i| {
            let (dx, dy) = (
                i64::from(map[i].x - origin.x),
                i64::from(map[i].y - origin.y),
            );
            dx * dx + dy * dy
        });
        let mut placed = vec![block];
        for i in waiting {
            let connector = &heads[i].connector;
            let Some(p) = plan.iter_mut().find(|p| &p.connector == connector) else {
                continue;
            };
            let (w, h) = logical(heads[i].modes[p.mode], 1.0);
            let wanted = Rect {
                x: map[i].x - origin.x,
                y: map[i].y - origin.y,
                w,
                h,
            };
            let at = snap(wanted, &placed).unwrap_or(Rect {
                x: placed
                    .iter()
                    .map(|r| r.right())
                    .max()
                    .unwrap_or(block.right()),
                y: 0,
                w,
                h,
            });
            (p.x, p.y) = (at.x, at.y);
            placed.push(at);
        }
    }

    pub fn areas(&self, heads: &[Head], failed: &[String]) -> Areas {
        let mut areas = Areas::default();
        let Some(main) = self.main(heads, failed) else {
            return areas;
        };
        let Some(all) = heads.iter().filter_map(geometry).reduce(Rect::union) else {
            return areas;
        };
        let part = |r: Rect| {
            [
                (r.x - all.x) as f32 / all.w as f32,
                (r.y - all.y) as f32 / all.h as f32,
                r.w as f32 / all.w as f32,
                r.h as f32 / all.h as f32,
            ]
        };
        let Some(on) = geometry(&heads[main]) else {
            return areas;
        };
        areas.main = part(on);
        for (i, head) in heads.iter().enumerate() {
            let role = self.role(&key(head));
            if i == main || !role.extended() {
                continue;
            }
            let Some(rect) = geometry(head).filter(|r| !r.overlaps(on)) else {
                continue;
            };
            areas.others.push(Area {
                head: i,
                role,
                part: part(rect),
            });
        }
        areas
    }

    pub fn neighbour(
        &self,
        heads: &[Head],
        among: &[usize],
        from: usize,
        direction: Direction,
    ) -> Option<usize> {
        let map = self.map(heads);
        let centre = |i: usize| {
            let r = map[i];
            (i64::from(r.x + r.w / 2), i64::from(r.y + r.h / 2))
        };
        let (x, y) = centre(from);
        among
            .iter()
            .copied()
            .filter(|&i| i != from)
            .filter_map(|i| {
                let (dx, dy) = (centre(i).0 - x, centre(i).1 - y);
                let (ahead, aside) = match direction {
                    Direction::Left => (-dx, dy.abs()),
                    Direction::Right => (dx, dy.abs()),
                    Direction::Up => (-dy, dx.abs()),
                    Direction::Down => (dy, dx.abs()),
                };
                (ahead > 0).then_some((ahead + aside * 2, i))
            })
            .min()
            .map(|(_, i)| i)
    }

    pub fn map(&self, heads: &[Head]) -> Vec<Rect> {
        let mut rects: Vec<Option<Rect>> = heads
            .iter()
            .map(|head| {
                let (x, y) = self.screens.iter().find(|s| s.key == key(head))?.place?;
                let (w, h) = size_of(head);
                Some(Rect { x, y, w, h })
            })
            .collect();
        for i in 0..heads.len() {
            if rects[i].is_some() {
                continue;
            }
            let (w, h) = size_of(&heads[i]);
            let placed = rects.iter().flatten().copied();
            let rect = match placed.clone().max_by_key(|r| r.right()) {
                Some(last) => Rect {
                    x: last.right(),
                    y: last.bottom() - h,
                    w,
                    h,
                },
                None => Rect { x: 0, y: 0, w, h },
            };
            rects[i] = Some(rect);
        }
        rects.into_iter().flatten().collect()
    }

    pub fn place(&mut self, heads: &[Head], moved: usize, x: i32, y: i32) {
        let mut rects = self.map(heads);
        let Some(&from) = rects.get(moved) else {
            return;
        };
        let others: Vec<Rect> = rects
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != moved)
            .map(|(_, r)| *r)
            .collect();
        rects[moved] = snap(Rect { x, y, ..from }, &others).unwrap_or(from);
        self.keep_places(heads, &rects);
    }

    pub fn step(&mut self, heads: &[Head], moved: usize, direction: Direction) {
        let rects = self.map(heads);
        let anchor = self.main(heads, &[]).filter(|a| *a != moved);
        let anchor = anchor.unwrap_or(usize::from(moved == 0));
        let (Some(&from), Some(&base)) = (rects.get(moved), rects.get(anchor)) else {
            return;
        };
        let (x, y) = stepped(from, base, direction);
        self.place(heads, moved, x, y);
    }

    fn keep_places(&mut self, heads: &[Head], rects: &[Rect]) {
        for (head, rect) in heads.iter().zip(rects) {
            self.entry(&key(head)).place = Some((rect.x, rect.y));
        }
    }
}

fn size_of(head: &Head) -> (i32, i32) {
    best_mode(head).map_or((1920, 1080), |m| {
        let shown = head.shown(m);
        (shown.width, shown.height)
    })
}

fn stepped(from: Rect, base: Rect, direction: Direction) -> (i32, i32) {
    use Direction::{Down, Left, Right, Up};
    let beside = from.x >= base.right() || from.right() <= base.x;
    let centred = (
        base.x + (base.w - from.w) / 2,
        base.y + (base.h - from.h) / 2,
    );
    let along = if beside {
        matches!(direction, Up | Down)
    } else {
        matches!(direction, Left | Right)
    };
    if along {
        let step = if beside { base.h / 4 } else { base.w / 4 };
        let sign = if matches!(direction, Up | Left) {
            -1
        } else {
            1
        };
        let (mut x, mut y) = (from.x, from.y);
        if beside {
            y += sign * step;
            if y + from.h > base.y && y < base.bottom() {
                return (x, y);
            }
        } else {
            x += sign * step;
            if x + from.w > base.x && x < base.right() {
                return (x, y);
            }
        }
    }
    match direction {
        Left => (base.x - from.w, centred.1),
        Right => (base.right(), centred.1),
        Up => (centred.0, base.y - from.h),
        Down => (centred.0, base.bottom()),
    }
}

fn snap(wanted: Rect, others: &[Rect]) -> Option<Rect> {
    if others.is_empty() {
        return Some(wanted);
    }
    let near = wanted.h / 12;
    let magnet = |value: i32, targets: [i32; 3]| {
        targets
            .into_iter()
            .find(|t| (value - t).abs() <= near)
            .unwrap_or(value)
    };
    others
        .iter()
        .flat_map(|o| {
            let y = magnet(
                wanted
                    .y
                    .clamp(o.y - wanted.h + near, (o.bottom() - near).max(o.y)),
                [o.y, o.bottom() - wanted.h, o.y + (o.h - wanted.h) / 2],
            );
            let x = magnet(
                wanted
                    .x
                    .clamp(o.x - wanted.w + near, (o.right() - near).max(o.x)),
                [o.x, o.right() - wanted.w, o.x + (o.w - wanted.w) / 2],
            );
            [
                Rect {
                    x: o.x - wanted.w,
                    y,
                    ..wanted
                },
                Rect {
                    x: o.right(),
                    y,
                    ..wanted
                },
                Rect {
                    x,
                    y: o.y - wanted.h,
                    ..wanted
                },
                Rect {
                    x,
                    y: o.bottom(),
                    ..wanted
                },
            ]
        })
        .filter(|c| !others.iter().any(|o| c.overlaps(*o)))
        .min_by_key(|c| {
            let (dx, dy) = (i64::from(c.x - wanted.x), i64::from(c.y - wanted.y));
            dx * dx + dy * dy
        })
}

pub fn applied(heads: &[Head], plan: &[Placement]) -> bool {
    plan.iter().all(|p| {
        heads
            .iter()
            .find(|h| h.connector == p.connector)
            .is_some_and(|h| {
                h.enabled == p.enabled
                    && (!p.enabled
                        || (h.current == Some(p.mode)
                            && (h.x, h.y) == (p.x, p.y)
                            && (h.scale - p.scale).abs() < 0.5 / FIXED))
            })
    })
}

pub fn side_by_side(heads: &[Head], plan: &[Placement], main: &str) -> Vec<Placement> {
    let mut at = 0;
    let mut out = plan.to_vec();
    out.sort_by_key(|p| p.connector != main);
    for p in out.iter_mut().filter(|p| p.enabled) {
        let Some(head) = heads.iter().find(|h| h.connector == p.connector) else {
            continue;
        };
        p.scale = 1.0;
        p.x = at;
        p.y = 0;
        at += head.shown(p.mode).width;
    }
    out
}

pub fn zoom(screen: &Head, main: &Head) -> f32 {
    let scale = |head: &Head| {
        let mode = head.current.filter(|i| *i < head.modes.len())?;
        let mode = head.shown(mode);
        Some(auto_scale(
            mode.width,
            mode.height,
            head.width_mm,
            head.height_mm,
        ))
    };
    match (scale(screen), scale(main)) {
        (Some(own), Some(window)) => own / window,
        _ => 1.0,
    }
}

pub fn composited(heads: &[Head], main: usize) -> bool {
    let shown = |head: &Head| {
        let geometry = geometry(head)?;
        let mode = head.shown(head.current?);
        Some((geometry, mode.width, mode.height))
    };
    let Some(whole) = heads.get(main).and_then(shown) else {
        return false;
    };
    heads.iter().filter_map(shown).any(|other| other != whole)
}

pub fn pacing(heads: &[Head]) -> Option<usize> {
    heads
        .iter()
        .enumerate()
        .filter_map(|(i, head)| {
            let r = geometry(head)?;
            Some((i64::from(r.w) * i64::from(r.h), i))
        })
        .max()
        .map(|(_, i)| i)
}

pub fn geometry(head: &Head) -> Option<Rect> {
    let at = head.current.filter(|i| *i < head.modes.len())?;
    let (w, h) = logical(head.shown(at), head.scale.max(1.0 / FIXED));
    head.enabled.then_some(Rect {
        x: head.x,
        y: head.y,
        w,
        h,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub head: usize,
    pub role: Role,
    pub part: [f32; 4],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Areas {
    pub main: [f32; 4],
    pub others: Vec<Area>,
}

impl Default for Areas {
    fn default() -> Self {
        Self {
            main: [0.0, 0.0, 1.0, 1.0],
            others: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mio_store::MemoryStore;

    fn mode(width: i32, height: i32, mhz: i32, preferred: bool) -> Mode {
        Mode {
            width,
            height,
            mhz,
            preferred,
        }
    }

    fn head(connector: &str, modes: Vec<Mode>) -> Head {
        Head {
            connector: connector.into(),
            modes,
            enabled: true,
            current: Some(0),
            scale: 1.0,
            ..Head::default()
        }
    }

    fn laptop() -> Head {
        head("eDP-1", vec![mode(1920, 1080, 60_020, true)])
    }

    fn monitor(modes: Vec<Mode>) -> Head {
        head("HDMI-A-2", modes)
    }

    fn placed(plan: &[Placement], connector: &str) -> Placement {
        plan.iter()
            .find(|p| p.connector == connector)
            .unwrap()
            .clone()
    }

    #[test]
    fn a_screen_of_the_same_size_mirrors_one_to_one_at_the_main_rate() {
        let heads = [
            laptop(),
            monitor(vec![
                mode(1920, 1080, 74_973, true),
                mode(1920, 1080, 60_000, false),
                mode(2560, 1440, 30_000, false),
            ]),
        ];
        let plan = Setup::default().plan(&heads, &[]);
        let second = placed(&plan, "HDMI-A-2");
        assert_eq!((second.x, second.y, second.scale), (0, 0, 1.0));
        assert_eq!(second.mode, 1);
    }

    #[test]
    fn a_chosen_refresh_rate_wins_over_the_automatic_one() {
        let heads = [
            laptop(),
            monitor(vec![
                mode(1920, 1080, 74_973, true),
                mode(1920, 1080, 60_000, false),
                mode(1920, 1080, 59_940, false),
                mode(1280, 720, 60_000, false),
            ]),
        ];
        assert_eq!(rates(&heads[1], 0), [74_973, 60_000]);
        let mut setup = Setup::default();
        for role in [Role::Mirror, Role::VideoOnly] {
            setup.set_role("HDMI-A-2", role);
            setup.set_rate("HDMI-A-2", None);
            assert_eq!(placed(&setup.plan(&heads, &[]), "HDMI-A-2").mode, 1);
            setup.set_rate("HDMI-A-2", Some(74_973));
            assert_eq!(placed(&setup.plan(&heads, &[]), "HDMI-A-2").mode, 0);
        }
        setup.mirror_all();
        assert_eq!(setup.rate("HDMI-A-2"), None);
    }

    #[test]
    fn a_small_main_screen_is_raised_to_what_a_mirror_shows() {
        let tv = head(
            "HDMI-A-2",
            vec![
                mode(1280, 720, 50_000, true),
                mode(1920, 1080, 60_000, false),
                mode(1280, 720, 60_000, false),
                mode(720, 576, 50_000, false),
            ],
        );
        let heads = [laptop(), tv];
        assert_eq!(sizes(&heads[1]), [(1920, 1080), (1280, 720)]);
        let mut setup = Setup::default();
        setup.set_main("HDMI-A-2", Some("eDP-1"));
        let plan = setup.plan(&heads, &[]);
        assert_eq!(placed(&plan, "HDMI-A-2").mode, 1);
        assert_eq!(placed(&plan, "eDP-1").scale, 1.0);
        setup.set_role("eDP-1", Role::Off);
        assert_eq!(placed(&setup.plan(&heads, &[]), "HDMI-A-2").mode, 2);
        setup.set_role("eDP-1", Role::Mirror);
        setup.set_size("HDMI-A-2", Some((1280, 720)));
        let plan = setup.plan(&heads, &[]);
        assert_eq!(placed(&plan, "HDMI-A-2").mode, 2);
        assert_eq!(placed(&plan, "eDP-1").scale, 1.5);
        setup.mirror_all();
        assert_eq!(setup.size("HDMI-A-2"), None);
    }

    #[test]
    fn identical_screens_keep_their_own_settings_when_one_leaves() {
        let panel = |connector: &str| Head {
            make: "Acme".into(),
            model: "Panel".into(),
            ..head(connector, vec![mode(1920, 1080, 60_000, true)])
        };
        let mut setup = Setup::default();
        let mut both = [panel("DP-1"), panel("DP-2")];
        order(&mut both);
        setup.identify(&mut both);
        assert_eq!(key(&both[0]), "Acme Panel DP-1");
        setup.set_role(&key(&both[0]), Role::Off);
        setup.set_role(&key(&both[1]), Role::VideoOnly);
        let mut one = [panel("DP-2")];
        order(&mut one);
        setup.identify(&mut one);
        assert_eq!(setup.role(&key(&one[0])), Role::VideoOnly);
    }

    #[test]
    fn a_turned_screen_is_laid_out_upright() {
        let mut turned = monitor(vec![mode(1920, 1080, 60_000, true)]);
        turned.turned = true;
        turned.current = Some(0);
        assert_eq!(size_of(&turned), (1080, 1920));
        assert_eq!(
            geometry(&turned),
            Some(Rect {
                x: 0,
                y: 0,
                w: 1080,
                h: 1920
            })
        );
        let mut setup = Setup::default();
        setup.set_role("HDMI-A-2", Role::Companion);
        let heads = [laptop(), turned];
        let side = placed(&setup.plan(&heads, &[]), "HDMI-A-2");
        assert!(side.x >= 1920 || side.x <= -1080);
    }

    #[test]
    fn a_refused_setup_is_retried_without_chosen_modes() {
        let heads = [
            laptop(),
            monitor(vec![
                mode(1920, 1080, 60_000, true),
                mode(1280, 720, 60_000, false),
            ]),
        ];
        let mut setup = Setup::default();
        setup.set_size("HDMI-A-2", Some((1280, 720)));
        setup.set_role("HDMI-A-2", Role::Companion);
        assert_eq!(placed(&setup.plan(&heads, &[]), "HDMI-A-2").mode, 1);
        let plain = setup.automatic();
        assert_eq!(placed(&plain.plan(&heads, &[]), "HDMI-A-2").mode, 0);
        assert_eq!(plain.role("HDMI-A-2"), Role::Companion);
    }

    #[test]
    fn a_different_shape_gets_black_bars_around_the_main_picture() {
        let heads = [laptop(), monitor(vec![mode(1280, 1024, 60_000, true)])];
        let second = placed(&Setup::default().plan(&heads, &[]), "HDMI-A-2");
        assert_eq!(second.scale, 170.0 / 256.0);
        assert_eq!((second.x, second.y), (-3, -231));
    }

    #[test]
    fn a_smaller_screen_of_the_same_shape_uses_the_main_size_when_it_can() {
        let heads = [
            laptop(),
            monitor(vec![
                mode(1280, 720, 60_000, true),
                mode(1920, 1080, 60_000, false),
            ]),
        ];
        let second = placed(&Setup::default().plan(&heads, &[]), "HDMI-A-2");
        assert_eq!((second.mode, second.scale), (1, 1.0));
    }

    #[test]
    fn the_main_screen_is_never_off_and_a_missing_one_is_replaced() {
        let heads = [laptop(), monitor(vec![mode(1920, 1080, 60_000, true)])];
        let mut setup = Setup::default();
        setup.set_main("HDMI-A-2", Some("eDP-1"));
        setup.set_role("eDP-1", Role::Off);
        let plan = setup.plan(&heads, &[]);
        assert!(!placed(&plan, "eDP-1").enabled);
        assert!(placed(&plan, "HDMI-A-2").enabled);
        let alone = setup.plan(&heads[..1], &[]);
        assert!(placed(&alone, "eDP-1").enabled);
        let failed = setup.plan(&heads, &["HDMI-A-2".into()]);
        assert!(placed(&failed, "eDP-1").enabled);
    }

    #[test]
    fn mirroring_everything_again_brings_the_built_in_screen_back() {
        let heads = [laptop(), monitor(vec![mode(1920, 1080, 60_000, true)])];
        let mut setup = Setup::default();
        setup.set_main("HDMI-A-2", Some("eDP-1"));
        setup.set_role("eDP-1", Role::Off);
        setup.mirror_all();
        assert_eq!(setup.main(&heads, &[]), Some(0));
        assert!(setup.plan(&heads, &[]).iter().all(|p| p.enabled));
    }

    #[test]
    fn the_setup_survives_a_restart() {
        let store = MemoryStore::new();
        let mut setup = Setup::default();
        setup.set_role("Acer 1", Role::Off);
        setup.save(&store);
        assert_eq!(Setup::load(&store), setup);
    }

    #[test]
    fn areas_follow_what_the_compositor_shows() {
        let mut heads = [laptop(), monitor(vec![mode(1920, 1080, 60_000, true)])];
        let mut setup = Setup::default();
        setup.set_role("HDMI-A-2", Role::VideoOnly);
        heads[1].x = 1920;
        let areas = setup.areas(&heads, &[]);
        assert_eq!(areas.main, [0.0, 0.0, 0.5, 1.0]);
        assert_eq!(areas.others.len(), 1);
        assert_eq!(areas.others[0].part, [0.5, 0.0, 0.5, 1.0]);
        heads[1].x = 0;
        let areas = setup.areas(&heads, &[]);
        assert_eq!(areas.main, [0.0, 0.0, 1.0, 1.0]);
        assert!(areas.others.is_empty());
    }

    #[test]
    fn extended_screens_sit_beside_the_main_one_without_gaps() {
        let heads = [
            laptop(),
            head("DP-1", vec![mode(1280, 1024, 60_000, true)]),
            monitor(vec![mode(1920, 1080, 74_973, true)]),
        ];
        let mut setup = Setup::default();
        setup.set_role("HDMI-A-2", Role::Companion);
        let plan = setup.plan(&heads, &[]);
        let companion = placed(&plan, "HDMI-A-2");
        assert_eq!(companion.scale, 1.0);
        let mirror = placed(&plan, "DP-1");
        let right = mirror.x + (1280.0 / mirror.scale) as i32;
        assert_eq!((companion.x, companion.y), (right, 0));
    }

    #[test]
    fn an_extended_screen_runs_at_the_main_rate_when_it_can() {
        let heads = [
            laptop(),
            monitor(vec![
                mode(1920, 1080, 74_973, true),
                mode(1920, 1080, 60_000, false),
            ]),
        ];
        let mut setup = Setup::default();
        setup.set_role("HDMI-A-2", Role::VideoOnly);
        assert_eq!(placed(&setup.plan(&heads, &[]), "HDMI-A-2").mode, 1);
    }

    #[test]
    fn a_screen_placed_on_the_left_stays_on_the_left() {
        let heads = [laptop(), monitor(vec![mode(1920, 1080, 60_000, true)])];
        let mut setup = Setup::default();
        setup.set_role("HDMI-A-2", Role::VideoOnly);
        setup.step(&heads, 1, Direction::Left);
        let second = placed(&setup.plan(&heads, &[]), "HDMI-A-2");
        assert_eq!((second.x, second.y), (-1920, 0));
    }

    #[test]
    fn focus_moves_to_the_screen_in_that_direction() {
        let heads = [laptop(), monitor(vec![mode(1920, 1080, 60_000, true)])];
        let setup = Setup::default();
        let among = [0, 1];
        assert_eq!(
            setup.neighbour(&heads, &among, 0, Direction::Right),
            Some(1)
        );
        assert_eq!(setup.neighbour(&heads, &among, 0, Direction::Left), None);
        assert_eq!(setup.neighbour(&heads, &among, 1, Direction::Left), Some(0));
    }

    #[test]
    fn the_largest_screen_paces_the_window_and_the_later_one_wins_a_tie() {
        let mut heads = [laptop(), monitor(vec![mode(1920, 1080, 74_973, true)])];
        assert_eq!(pacing(&heads), Some(1));
        heads[1].modes[0] = mode(1280, 720, 60_000, true);
        assert_eq!(pacing(&heads), Some(0));
    }

    #[test]
    fn only_screens_showing_something_else_are_composited() {
        let mut heads = [laptop(), monitor(vec![mode(1920, 1080, 60_000, true)])];
        assert!(!composited(&heads, 0));
        heads[1].x = 1920;
        assert!(composited(&heads, 0));
        heads[1].enabled = false;
        assert!(!composited(&heads, 0));
        let scaled = [laptop(), monitor(vec![mode(1280, 720, 60_000, true)])];
        assert!(composited(&scaled, 0));
    }

    #[test]
    fn a_video_screen_keeps_its_own_text_size() {
        let mut panel = laptop();
        (panel.width_mm, panel.height_mm) = (294, 165);
        let mut wide = monitor(vec![mode(1920, 1080, 60_000, true)]);
        (wide.width_mm, wide.height_mm) = (530, 300);
        assert_eq!(zoom(&wide, &panel), 0.8);
        assert_eq!(zoom(&panel, &wide), 1.25);
        assert_eq!(zoom(&panel, &panel), 1.0);
    }

    #[test]
    fn identical_screens_keep_separate_setups() {
        let twin = |connector: &str| Head {
            make: "Acme".into(),
            model: "Panel".into(),
            ..head(connector, vec![mode(1920, 1080, 60_000, true)])
        };
        let mut heads = [twin("DP-2"), twin("DP-1")];
        order(&mut heads);
        assert_eq!(key(&heads[0]), "Acme Panel DP-1");
        assert_eq!(key(&heads[1]), "Acme Panel DP-2");
    }

    #[test]
    fn a_dragged_screen_snaps_beside_another_without_overlap() {
        let heads = [laptop(), monitor(vec![mode(1920, 1080, 60_000, true)])];
        let mut setup = Setup::default();
        setup.place(&heads, 1, 300, -1000);
        let rects = setup.map(&heads);
        assert_eq!((rects[1].x, rects[1].y), (300, -1080));
        setup.place(&heads, 1, -1800, 30);
        let rects = setup.map(&heads);
        assert_eq!((rects[1].x, rects[1].y), (-1920, 0));
    }

    #[test]
    fn arrows_move_a_screen_around_the_main_one() {
        let heads = [laptop(), monitor(vec![mode(1920, 1080, 60_000, true)])];
        let mut setup = Setup::default();
        setup.step(&heads, 1, Direction::Left);
        assert_eq!(setup.map(&heads)[1].x, -1920);
        setup.step(&heads, 1, Direction::Up);
        assert_eq!(setup.map(&heads)[1].y, -270);
        setup.step(&heads, 1, Direction::Right);
        assert_eq!(setup.map(&heads)[1].x, 1920);
    }
}
