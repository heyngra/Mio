use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::thread::sleep;
use std::time::Duration;

const UI_SET_EVBIT: libc::c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: libc::c_ulong = 0x4004_5565;
const UI_SET_RELBIT: libc::c_ulong = 0x4004_5566;
const UI_SET_ABSBIT: libc::c_ulong = 0x4004_5567;
const UI_SET_PROPBIT: libc::c_ulong = 0x4004_556e;
const UI_DEV_SETUP: libc::c_ulong = 0x405c_5503;
const UI_ABS_SETUP: libc::c_ulong = 0x401c_5504;
const UI_DEV_CREATE: libc::c_ulong = 0x5501;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const SYN_REPORT: u16 = 0;
const REL_HWHEEL: u16 = 6;
const REL_WHEEL: u16 = 8;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;
pub const BTN_LEFT: u16 = 0x110;
pub const BTN_RIGHT: u16 = 0x111;
pub const BTN_MIDDLE: u16 = 0x112;
const BTN_TOOL_FINGER: u16 = 0x145;
const BTN_TOUCH: u16 = 0x14a;
const INPUT_PROP_DIRECT: u16 = 1;
const BUS_VIRTUAL: u16 = 6;
const POINTER_MAX: i32 = 32767;

#[repr(C)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
struct Setup {
    id: InputId,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
struct AbsSetup {
    code: u16,
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[repr(C)]
struct Event {
    sec: libc::time_t,
    usec: libc::suseconds_t,
    kind: u16,
    code: u16,
    value: i32,
}

struct Device {
    file: File,
}

fn ioctl(file: &File, request: libc::c_ulong, arg: libc::c_ulong) -> io::Result<()> {
    if unsafe { libc::ioctl(file.as_raw_fd(), request, arg) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

impl Device {
    fn open() -> io::Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/uinput")?;
        Ok(Self { file })
    }

    fn enable(&self, bit: libc::c_ulong, codes: impl IntoIterator<Item = u16>) -> io::Result<()> {
        for code in codes {
            ioctl(&self.file, bit, code as libc::c_ulong)?;
        }
        Ok(())
    }

    fn axis(&self, code: u16, maximum: i32) -> io::Result<()> {
        let setup = AbsSetup {
            code,
            value: 0,
            minimum: 0,
            maximum,
            fuzz: 0,
            flat: 0,
            resolution: 0,
        };
        ioctl(
            &self.file,
            UI_ABS_SETUP,
            &setup as *const AbsSetup as libc::c_ulong,
        )
    }

    fn create(self, name: &str, product: u16) -> io::Result<Self> {
        let mut setup = Setup {
            id: InputId {
                bustype: BUS_VIRTUAL,
                vendor: 0x6d69,
                product,
                version: 1,
            },
            name: [0; 80],
            ff_effects_max: 0,
        };
        setup.name[..name.len()].copy_from_slice(name.as_bytes());
        ioctl(
            &self.file,
            UI_DEV_SETUP,
            &setup as *const Setup as libc::c_ulong,
        )?;
        ioctl(&self.file, UI_DEV_CREATE, 0)?;
        Ok(self)
    }

    fn emit(&mut self, kind: u16, code: u16, value: i32) -> io::Result<()> {
        let e = Event {
            sec: 0,
            usec: 0,
            kind,
            code,
            value,
        };
        let bytes = unsafe {
            std::slice::from_raw_parts(
                &e as *const Event as *const u8,
                std::mem::size_of::<Event>(),
            )
        };
        self.file.write_all(bytes)
    }

    fn sync(&mut self) -> io::Result<()> {
        self.emit(EV_SYN, SYN_REPORT, 0)
    }
}

pub struct Devices {
    keyboard: Device,
    pad: Option<Device>,
    pointer: Device,
    touch: Device,
    width: i32,
    height: i32,
    tracking: i32,
    held: Vec<u16>,
}

impl Devices {
    pub fn create(width: i32, height: i32) -> io::Result<Self> {
        let _ = std::process::Command::new("modprobe")
            .arg("uinput")
            .status();
        let keyboard = Device::open()?;
        keyboard.enable(UI_SET_EVBIT, [EV_KEY])?;
        keyboard.enable(UI_SET_KEYBIT, 1..=248)?;
        let keyboard = keyboard.create("Mio remote keyboard", 1)?;

        let pointer = Device::open()?;
        pointer.enable(UI_SET_EVBIT, [EV_KEY, EV_REL, EV_ABS])?;
        pointer.enable(UI_SET_KEYBIT, [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE])?;
        pointer.enable(UI_SET_RELBIT, [REL_WHEEL, REL_HWHEEL])?;
        pointer.enable(UI_SET_ABSBIT, [ABS_X, ABS_Y])?;
        pointer.axis(ABS_X, POINTER_MAX)?;
        pointer.axis(ABS_Y, POINTER_MAX)?;
        let pointer = pointer.create("Mio remote pointer", 2)?;

        let touch = Device::open()?;
        touch.enable(UI_SET_EVBIT, [EV_KEY, EV_ABS])?;
        touch.enable(UI_SET_KEYBIT, [BTN_TOUCH, BTN_TOOL_FINGER])?;
        touch.enable(
            UI_SET_ABSBIT,
            [
                ABS_X,
                ABS_Y,
                ABS_MT_SLOT,
                ABS_MT_POSITION_X,
                ABS_MT_POSITION_Y,
                ABS_MT_TRACKING_ID,
            ],
        )?;
        touch.enable(UI_SET_PROPBIT, [INPUT_PROP_DIRECT])?;
        for (code, max) in [
            (ABS_X, width - 1),
            (ABS_Y, height - 1),
            (ABS_MT_POSITION_X, width - 1),
            (ABS_MT_POSITION_Y, height - 1),
            (ABS_MT_SLOT, 1),
            (ABS_MT_TRACKING_ID, 65535),
        ] {
            touch.axis(code, max)?;
        }
        let touch = touch.create("Mio remote touchscreen", 3)?;
        sleep(Duration::from_millis(800));
        Ok(Self {
            keyboard,
            pad: None,
            pointer,
            touch,
            width,
            height,
            tracking: 0,
            held: Vec::new(),
        })
    }

    pub fn key(&mut self, code: u16, down: bool) -> io::Result<()> {
        self.keyboard.emit(EV_KEY, code, i32::from(down))?;
        self.keyboard.sync()
    }

    pub fn pad(&mut self, code: u16, down: bool) -> io::Result<()> {
        if self.pad.is_none() {
            let pad = Device::open()?;
            pad.enable(UI_SET_EVBIT, [EV_KEY])?;
            pad.enable(UI_SET_KEYBIT, PAD_BUTTONS.iter().map(|(_, code)| *code))?;
            self.pad = Some(pad.create("Mio remote pad", 4)?);
            sleep(Duration::from_millis(800));
        }
        let pad = self.pad.as_mut().expect("created above");
        pad.emit(EV_KEY, code, i32::from(down))?;
        pad.sync()?;
        self.held.retain(|c| *c != code);
        if down {
            self.held.push(code);
        }
        Ok(())
    }

    pub fn release_pad(&mut self) -> io::Result<()> {
        for code in std::mem::take(&mut self.held) {
            self.pad(code, false)?;
        }
        Ok(())
    }

    fn scale(&self, x: f64, y: f64) -> (i32, i32) {
        let sx = (x / f64::from((self.width - 1).max(1)) * f64::from(POINTER_MAX)).round();
        let sy = (y / f64::from((self.height - 1).max(1)) * f64::from(POINTER_MAX)).round();
        (
            (sx as i32).clamp(0, POINTER_MAX),
            (sy as i32).clamp(0, POINTER_MAX),
        )
    }

    pub fn move_to(&mut self, x: f64, y: f64) -> io::Result<()> {
        let (sx, sy) = self.scale(x, y);
        self.pointer.emit(EV_ABS, ABS_X, sx)?;
        self.pointer.emit(EV_ABS, ABS_Y, sy)?;
        self.pointer.sync()
    }

    pub fn button(&mut self, code: u16, down: bool) -> io::Result<()> {
        self.pointer.emit(EV_KEY, code, i32::from(down))?;
        self.pointer.sync()
    }

    pub fn wheel(&mut self, dx: i32, dy: i32) -> io::Result<()> {
        if dy != 0 {
            self.pointer.emit(EV_REL, REL_WHEEL, -dy)?;
        }
        if dx != 0 {
            self.pointer.emit(EV_REL, REL_HWHEEL, dx)?;
        }
        self.pointer.sync()
    }

    pub fn touch_down(&mut self, x: f64, y: f64) -> io::Result<()> {
        self.tracking = (self.tracking + 1) % 65535;
        let t = &mut self.touch;
        t.emit(EV_ABS, ABS_MT_SLOT, 0)?;
        t.emit(EV_ABS, ABS_MT_TRACKING_ID, self.tracking)?;
        self.touch_at(x, y, true)
    }

    pub fn touch_move(&mut self, x: f64, y: f64) -> io::Result<()> {
        self.touch_at(x, y, false)
    }

    fn touch_at(&mut self, x: f64, y: f64, first: bool) -> io::Result<()> {
        let (x, y) = (
            (x.round() as i32).clamp(0, self.width - 1),
            (y.round() as i32).clamp(0, self.height - 1),
        );
        let t = &mut self.touch;
        t.emit(EV_ABS, ABS_MT_POSITION_X, x)?;
        t.emit(EV_ABS, ABS_MT_POSITION_Y, y)?;
        if first {
            t.emit(EV_KEY, BTN_TOUCH, 1)?;
            t.emit(EV_KEY, BTN_TOOL_FINGER, 1)?;
        }
        t.emit(EV_ABS, ABS_X, x)?;
        t.emit(EV_ABS, ABS_Y, y)?;
        t.sync()
    }

    pub fn touch_up(&mut self) -> io::Result<()> {
        let t = &mut self.touch;
        t.emit(EV_ABS, ABS_MT_SLOT, 0)?;
        t.emit(EV_ABS, ABS_MT_TRACKING_ID, -1)?;
        t.emit(EV_KEY, BTN_TOUCH, 0)?;
        t.emit(EV_KEY, BTN_TOOL_FINGER, 0)?;
        t.sync()
    }
}

const PAD_BUTTONS: [(&str, u16); 14] = [
    ("a", 0x130),
    ("b", 0x131),
    ("x", 0x133),
    ("y", 0x134),
    ("lb", 0x136),
    ("rb", 0x137),
    ("lt", 0x138),
    ("rt", 0x139),
    ("select", 0x13a),
    ("start", 0x13b),
    ("up", 0x220),
    ("down", 0x221),
    ("left", 0x222),
    ("right", 0x223),
];

pub fn pad_code(name: &str) -> Option<u16> {
    PAD_BUTTONS
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, code)| *code)
}

pub fn key_code(name: &str) -> Option<u16> {
    let n = name.to_ascii_lowercase();
    let letters = "qwertyuiop";
    let row2 = "asdfghjkl";
    let row3 = "zxcvbnm";
    if n.len() == 1 {
        let c = n.chars().next()?;
        if let Some(i) = letters.find(c) {
            return Some(16 + i as u16);
        }
        if let Some(i) = row2.find(c) {
            return Some(30 + i as u16);
        }
        if let Some(i) = row3.find(c) {
            return Some(44 + i as u16);
        }
        if c == '0' {
            return Some(11);
        }
        if let Some(d) = c.to_digit(10) {
            return Some(1 + d as u16);
        }
    }
    if let Some(f) = n.strip_prefix('f').and_then(|d| d.parse::<u16>().ok()) {
        return match f {
            1..=10 => Some(58 + f),
            11 => Some(87),
            12 => Some(88),
            _ => None,
        };
    }
    Some(match n.as_str() {
        "esc" | "escape" => 1,
        "minus" => 12,
        "equal" => 13,
        "backspace" => 14,
        "tab" => 15,
        "enter" | "ret" | "return" => 28,
        "ctrl" | "control" | "leftctrl" => 29,
        "semicolon" => 39,
        "apostrophe" => 40,
        "grave" => 41,
        "shift" | "leftshift" => 42,
        "backslash" => 43,
        "comma" => 51,
        "dot" | "period" => 52,
        "slash" => 53,
        "rightshift" => 54,
        "alt" | "leftalt" => 56,
        "space" => 57,
        "capslock" => 58,
        "rightctrl" => 97,
        "altgr" | "rightalt" => 100,
        "home" => 102,
        "up" => 103,
        "pageup" | "pgup" => 104,
        "left" => 105,
        "right" => 106,
        "end" => 107,
        "down" => 108,
        "pagedown" | "pgdn" => 109,
        "insert" => 110,
        "delete" | "del" => 111,
        "mute" => 113,
        "volumedown" => 114,
        "volumeup" => 115,
        "power" => 116,
        "pause" => 119,
        "super" | "meta" | "leftmeta" => 125,
        "menu" | "compose" => 127,
        "back" => 158,
        "nextsong" | "next" => 163,
        "playpause" => 164,
        "previoussong" | "previous" => 165,
        "stopcd" | "stop" => 166,
        "brightnessdown" => 224,
        "brightnessup" => 225,
        _ => return None,
    })
}

pub fn output_size(drm: &std::path::Path) -> Option<(i32, i32)> {
    let mut connectors: Vec<_> = std::fs::read_dir(drm)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            std::fs::read_to_string(p.join("status")).is_ok_and(|s| s.trim() == "connected")
        })
        .collect();
    connectors.sort_by_key(|p| {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        !(name.contains("eDP") || name.contains("LVDS") || name.contains("DSI"))
    });
    connectors.iter().find_map(|p| {
        let modes = std::fs::read_to_string(p.join("modes")).ok()?;
        let (w, h) = modes.lines().next()?.split_once('x')?;
        let h: String = h.chars().take_while(char::is_ascii_digit).collect();
        Some((w.parse().ok()?, h.parse().ok()?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_map_to_linux_key_codes() {
        assert_eq!(key_code("a"), Some(30));
        assert_eq!(key_code("Q"), Some(16));
        assert_eq!(key_code("m"), Some(50));
        assert_eq!(key_code("1"), Some(2));
        assert_eq!(key_code("0"), Some(11));
        assert_eq!(key_code("ret"), Some(28));
        assert_eq!(key_code("f1"), Some(59));
        assert_eq!(key_code("f12"), Some(88));
        assert_eq!(key_code("down"), Some(108));
        assert_eq!(key_code("playpause"), Some(164));
        assert_eq!(key_code("nope"), None);
    }

    #[test]
    fn the_layout_matches_the_kernel_abi() {
        assert_eq!(std::mem::size_of::<Setup>(), 92);
        assert_eq!(std::mem::size_of::<AbsSetup>(), 28);
        assert_eq!(std::mem::size_of::<Event>(), 24);
    }

    #[test]
    fn finds_the_connected_panel_mode() {
        let dir = tempfile::tempdir().unwrap();
        for (name, status, modes) in [
            ("card1-HDMI-A-1", "disconnected", ""),
            ("card1-DP-1", "connected", "2560x1440\n"),
            ("card1-eDP-1", "connected", "1920x1080\n1280x720\n"),
        ] {
            let p = dir.path().join(name);
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join("status"), status).unwrap();
            std::fs::write(p.join("modes"), modes).unwrap();
        }
        assert_eq!(output_size(dir.path()), Some((1920, 1080)));
    }
}
