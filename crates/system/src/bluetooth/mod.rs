#[cfg(target_os = "linux")]
mod bluez;

pub const KEYS_DIR: &str = "/var/lib/bluetooth";

pub fn restore_keys(saved: Vec<(String, String)>) -> bool {
    if mio_helper::remote() {
        return mio_helper::call(crate::privileged::BT_RESTORE, &saved).unwrap_or_else(|e| {
            eprintln!("mio: cannot restore the Bluetooth keys: {e:#}");
            false
        });
    }
    restore_keys_here(saved)
}

pub fn restore_keys_here(saved: Vec<(String, String)>) -> bool {
    let wrote = write_keys(std::path::Path::new(KEYS_DIR), saved);
    if wrote {
        let _ = std::process::Command::new("systemctl")
            .args(["restart", "bluetooth.service"])
            .status();
    }
    wrote
}

pub fn read_keys(adapter: &str, devices: Vec<String>) -> Vec<(String, String)> {
    if mio_helper::remote() {
        let asked = (adapter.to_owned(), devices);
        return mio_helper::call(crate::privileged::BT_READ, &asked).unwrap_or_else(|e| {
            eprintln!("mio: cannot read the Bluetooth keys: {e:#}");
            Vec::new()
        });
    }
    read_keys_here(adapter, devices)
}

pub fn read_keys_here(adapter: &str, devices: Vec<String>) -> Vec<(String, String)> {
    let root = std::path::Path::new(KEYS_DIR).join(adapter);
    devices
        .into_iter()
        .filter_map(|device| {
            let info = std::fs::read_to_string(root.join(&device).join("info")).ok()?;
            Some((device, info))
        })
        .collect()
}

fn write_keys(root: &std::path::Path, saved: Vec<(String, String)>) -> bool {
    let mut wrote = false;
    for (name, info) in saved {
        let Some((adapter, device)) = key_parts(&name) else {
            continue;
        };
        let dir = root.join(adapter).join(device);
        if dir.join("info").exists() {
            continue;
        }
        if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(dir.join("info"), info).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    dir.join("info"),
                    std::fs::Permissions::from_mode(0o600),
                );
            }
            wrote = true;
        }
    }
    wrote
}

pub fn wait_ready(cancel: &crate::Cancel, timeout: std::time::Duration) -> bool {
    #[cfg(target_os = "linux")]
    return bluez::wait_ready(cancel, timeout);
    #[cfg(not(target_os = "linux"))]
    cancel.sleep(timeout)
}

pub fn adapter_present() -> bool {
    std::fs::read_dir("/sys/class/bluetooth").is_ok_and(|mut d| d.next().is_some())
}

pub fn firmware_missing() -> Option<String> {
    if adapter_present() {
        return None;
    }
    usb_adapter(std::path::Path::new("/sys/bus/usb/devices"))
}

fn usb_adapter(devices: &std::path::Path) -> Option<String> {
    let read = |path: std::path::PathBuf| {
        std::fs::read_to_string(path)
            .map(|s| s.trim().to_owned())
            .unwrap_or_default()
    };
    std::fs::read_dir(devices)
        .ok()?
        .flatten()
        .find_map(|entry| {
            let interface = entry.path();
            let class = [
                "bInterfaceClass",
                "bInterfaceSubClass",
                "bInterfaceProtocol",
            ]
            .map(|f| read(interface.join(f)));
            if class != ["e0", "01", "01"] {
                return None;
            }
            let device = interface.join("..");
            let product = read(device.join("product"));
            let name = if product.is_empty() {
                "Bluetooth adapter".to_owned()
            } else {
                product
            };
            Some(format!(
                "{name}, {}:{}",
                read(device.join("idVendor")),
                read(device.join("idProduct"))
            ))
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Headphones,
    Headset,
    Speaker,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub address: String,
    pub name: String,
    pub kind: DeviceKind,
    pub paired: bool,
    pub connected: bool,
    pub battery: Option<u8>,
    pub audio: bool,
    pub pad: bool,
    pub keyboard: bool,
    pub mouse: bool,
}

impl Device {
    pub fn input(&self) -> bool {
        self.pad || self.keyboard || self.mouse
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scan {
    Audio,
    Pads,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub adapter: Option<String>,
    pub powered: bool,
    pub discovering: bool,
    pub devices: Vec<Device>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Changed(Snapshot),
    Paired(String),
    PairFailed(String),
    ConnectFailed(String),
    Passkey {
        address: String,
        code: String,
        typed: Option<u16>,
    },
    PasskeyAsked(String),
    PasskeyDone,
}

pub type OnEvent = Box<dyn Fn(Event) + Send + Sync + 'static>;

pub struct Bluetooth {
    #[cfg(target_os = "linux")]
    inner: bluez::Handle,
}

impl Drop for Bluetooth {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        self.inner.cancel();
    }
}

impl Bluetooth {
    #[cfg(target_os = "linux")]
    pub fn start(on_event: OnEvent) -> Option<Bluetooth> {
        bluez::Handle::start(on_event).map(|inner| Bluetooth { inner })
    }

    #[cfg(not(target_os = "linux"))]
    pub fn start(_on_event: OnEvent) -> Option<Bluetooth> {
        None
    }

    pub fn power(&self, on: bool) {
        #[cfg(target_os = "linux")]
        self.inner.power(on);
        #[cfg(not(target_os = "linux"))]
        let _ = on;
    }

    pub fn discover(&self, scan: Option<Scan>) {
        #[cfg(target_os = "linux")]
        self.inner.discover(scan);
        #[cfg(not(target_os = "linux"))]
        let _ = scan;
    }

    pub fn pair(&self, address: &str) {
        #[cfg(target_os = "linux")]
        self.inner.pair(address.to_owned());
        #[cfg(not(target_os = "linux"))]
        let _ = address;
    }

    pub fn answer_passkey(&self, passkey: Option<u32>) {
        #[cfg(target_os = "linux")]
        bluez::answer_passkey(passkey);
        #[cfg(not(target_os = "linux"))]
        let _ = passkey;
    }

    pub fn cancel_pairing(&self, address: &str) {
        #[cfg(target_os = "linux")]
        self.inner.cancel_pairing(address.to_owned());
        #[cfg(not(target_os = "linux"))]
        let _ = address;
    }

    pub fn connect(&self, address: &str) {
        #[cfg(target_os = "linux")]
        self.inner.connect(address.to_owned());
        #[cfg(not(target_os = "linux"))]
        let _ = address;
    }

    pub fn reconnect(&self, address: &str) {
        #[cfg(target_os = "linux")]
        self.inner.reconnect(address.to_owned());
        #[cfg(not(target_os = "linux"))]
        let _ = address;
    }

    pub fn disconnect(&self, address: &str) {
        #[cfg(target_os = "linux")]
        self.inner.disconnect(address.to_owned());
        #[cfg(not(target_os = "linux"))]
        let _ = address;
    }

    pub fn forget(&self, address: &str) {
        #[cfg(target_os = "linux")]
        self.inner.forget(address.to_owned());
        #[cfg(not(target_os = "linux"))]
        let _ = address;
    }
}

pub fn is_audio(class: Option<u32>, icon: &str, uuids: &[String]) -> bool {
    const AUDIO_UUIDS: [&str; 5] = [
        "0000110b-0000-1000-8000-00805f9b34fb",
        "0000110d-0000-1000-8000-00805f9b34fb",
        "0000111e-0000-1000-8000-00805f9b34fb",
        "00001108-0000-1000-8000-00805f9b34fb",
        "0000184e-0000-1000-8000-00805f9b34fb",
    ];
    class.is_some_and(|c| (c >> 8) & 0x1f == 4)
        || icon.starts_with("audio-")
        || uuids
            .iter()
            .any(|u| AUDIO_UUIDS.contains(&u.to_ascii_lowercase().as_str()))
}

pub fn is_pad(class: Option<u32>, icon: &str, appearance: Option<u16>) -> bool {
    icon == "input-gaming"
        || matches!(appearance, Some(0x03c3 | 0x03c4))
        || class.is_some_and(|c| (c >> 8) & 0x1f == 5 && matches!((c >> 2) & 0x0f, 1 | 2))
}

pub fn is_keyboard(class: Option<u32>, icon: &str, appearance: Option<u16>) -> bool {
    icon == "input-keyboard"
        || appearance == Some(0x03c1)
        || class.is_some_and(|c| (c >> 8) & 0x1f == 5 && (c >> 6) & 0x01 == 1)
}

pub fn is_mouse(class: Option<u32>, icon: &str, appearance: Option<u16>) -> bool {
    matches!(icon, "input-mouse" | "input-tablet")
        || matches!(appearance, Some(0x03c2 | 0x03c5))
        || class.is_some_and(|c| (c >> 8) & 0x1f == 5 && (c >> 6) & 0x03 == 2)
}

pub fn address_of(path: &str) -> Option<String> {
    let dev = path.rsplit('/').next()?.strip_prefix("dev_")?;
    let address = dev.replace('_', ":");
    (address.len() == 17).then_some(address)
}

pub fn pin_for(keyboard: bool, random: u32) -> String {
    if keyboard {
        format!("{:06}", random % 1_000_000)
    } else {
        "0000".to_owned()
    }
}

pub fn roles(
    class: Option<u32>,
    icon: &str,
    appearance: Option<u16>,
    uuids: &[String],
) -> (bool, bool) {
    let pad = is_pad(class, icon, appearance);
    (!pad && is_audio(class, icon, uuids), pad)
}

pub fn kind_of(class: Option<u32>, icon: &str) -> DeviceKind {
    match icon {
        "audio-headphones" => return DeviceKind::Headphones,
        "audio-headset" => return DeviceKind::Headset,
        "audio-card" | "audio-speakers" => return DeviceKind::Speaker,
        _ => {}
    }
    match class.map(|c| (c >> 2) & 0x3f) {
        Some(1) => DeviceKind::Headset,
        Some(6) => DeviceKind::Headphones,
        Some(5) | Some(7) | Some(10) => DeviceKind::Speaker,
        _ => DeviceKind::Other,
    }
}

pub fn saved_key(adapter: &str, device: &str) -> String {
    format!("bt.{adapter}/{device}")
}

pub fn key_parts(setting: &str) -> Option<(&str, &str)> {
    setting.strip_prefix("bt.")?.split_once('/')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboards_and_mice_are_recognised() {
        assert!(is_keyboard(Some(0x002540), "", None));
        assert!(is_keyboard(None, "input-keyboard", None));
        assert!(is_keyboard(None, "", Some(0x03c1)));
        assert!(!is_keyboard(Some(0x002580), "", None));
        assert!(is_mouse(Some(0x002580), "", None));
        assert!(is_keyboard(Some(0x0025c0), "", None));
        assert!(!is_keyboard(Some(0x002508), "input-gaming", None));
        assert!(!is_mouse(Some(0x240404), "", None));
    }

    #[test]
    fn device_paths_turn_into_addresses() {
        assert_eq!(
            address_of("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_0F").as_deref(),
            Some("AA:BB:CC:DD:EE:0F")
        );
        assert_eq!(address_of("/org/bluez/hci0"), None);
    }

    #[test]
    fn keyboards_get_a_six_digit_pin_and_others_the_usual_one() {
        assert_eq!(pin_for(true, 42), "000042");
        assert_eq!(pin_for(true, 4_123_456), "123456");
        assert_eq!(pin_for(false, 42), "0000");
    }

    #[test]
    fn audio_devices_are_recognised() {
        assert!(is_audio(Some(0x240404), "", &[]));
        assert!(is_audio(None, "audio-headphones", &[]));
        assert!(is_audio(
            None,
            "",
            &["0000110B-0000-1000-8000-00805F9B34FB".into()]
        ));
        assert!(!is_audio(Some(0x002540), "input-keyboard", &[]));
    }

    #[test]
    fn gamepads_are_recognised_by_icon_appearance_or_class() {
        assert!(is_pad(None, "input-gaming", None));
        assert!(is_pad(None, "", Some(0x03c4)));
        assert!(is_pad(None, "", Some(0x03c3)));
        assert!(is_pad(Some(0x002508), "", None));
        assert!(is_pad(Some(0x000504), "", None));
        assert!(!is_pad(Some(0x002540), "input-keyboard", None));
        assert!(!is_pad(Some(0x002580), "input-mouse", None));
        assert!(!is_pad(Some(0x240404), "audio-headset", Some(0x0941)));
        assert!(!is_pad(None, "", Some(0x03c1)));
    }

    #[test]
    fn a_device_is_listed_as_audio_or_as_a_gamepad_never_both() {
        let a2dp = ["0000110b-0000-1000-8000-00805f9b34fb".to_owned()];
        assert_eq!(
            roles(Some(0x240404), "audio-headset", None, &a2dp),
            (true, false)
        );
        assert_eq!(
            roles(None, "input-gaming", Some(0x03c4), &a2dp),
            (false, true)
        );
        assert_eq!(roles(Some(0x002508), "", None, &[]), (false, true));
        assert_eq!(
            roles(Some(0x002540), "input-keyboard", None, &[]),
            (false, false)
        );
    }

    #[test]
    fn kinds_follow_icon_then_class() {
        assert_eq!(kind_of(None, "audio-headset"), DeviceKind::Headset);
        assert_eq!(kind_of(Some(0x240418), ""), DeviceKind::Headphones);
        assert_eq!(kind_of(Some(0x240414), ""), DeviceKind::Speaker);
    }

    #[test]
    fn a_bluetooth_usb_interface_names_its_adapter() {
        let dir = tempfile::tempdir().unwrap();
        let device = dir.path().join("1-7");
        let interface = device.join("1-7.1.0");
        std::fs::create_dir_all(&interface).unwrap();
        for (file, value) in [
            (
                "bInterfaceClass",
                "e0
",
            ),
            (
                "bInterfaceSubClass",
                "01
",
            ),
            (
                "bInterfaceProtocol",
                "01
",
            ),
        ] {
            std::fs::write(interface.join(file), value).unwrap();
        }
        std::fs::write(
            device.join("idVendor"),
            "0a5c
",
        )
        .unwrap();
        std::fs::write(
            device.join("idProduct"),
            "6412
",
        )
        .unwrap();
        assert_eq!(
            usb_adapter(&device).as_deref(),
            Some("Bluetooth adapter, 0a5c:6412")
        );
        std::fs::write(
            device.join("product"),
            "BCM4350
",
        )
        .unwrap();
        assert_eq!(usb_adapter(&device).as_deref(), Some("BCM4350, 0a5c:6412"));
        assert_eq!(usb_adapter(&interface), None);
    }

    #[test]
    fn saved_keys_round_trip() {
        let k = saved_key("AA:BB:CC:DD:EE:FF", "11:22:33:44:55:66");
        assert_eq!(
            key_parts(&k),
            Some(("AA:BB:CC:DD:EE:FF", "11:22:33:44:55:66"))
        );
        assert_eq!(key_parts("wifi.home"), None);
    }
}
