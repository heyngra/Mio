#![cfg(unix)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

const SCRIPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../image/mkosi.extra/usr/local/bin/mio-modem-off"
);

struct Modem {
    root: PathBuf,
}

impl Modem {
    fn new(name: &str, removable: Option<&str>, port: bool) -> Self {
        let root = std::env::temp_dir().join(format!("mio-modem-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("1-2:1.0")).unwrap();
        fs::write(root.join("idVendor"), "2cb7\n").unwrap();
        fs::write(root.join("idProduct"), "0210\n").unwrap();
        if let Some(removable) = removable {
            fs::write(root.join("removable"), format!("{removable}\n")).unwrap();
        }
        if port {
            fs::create_dir_all(root.join("port")).unwrap();
            fs::write(root.join("port/disable"), "0\n").unwrap();
        }
        Self { root }
    }

    fn run(&self) -> String {
        let out = Command::new("sh")
            .arg(SCRIPT)
            .arg(self.root.join("1-2:1.0"))
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    }

    fn disabled(&self) -> bool {
        fs::read_to_string(self.root.join("port/disable")).is_ok_and(|v| v.trim() == "1")
    }
}

impl Drop for Modem {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_built_in_modem_is_switched_off() {
    let modem = Modem::new("fixed", Some("fixed"), true);
    assert_eq!(modem.run(), "mio: modem 2cb7:0210 switched off\n");
    assert!(modem.disabled());
}

#[test]
fn a_plugged_in_or_unclear_modem_is_left_alone() {
    for (name, removable) in [
        ("plugged", Some("removable")),
        ("unclear", Some("unknown")),
        ("silent", None),
    ] {
        let modem = Modem::new(name, removable, true);
        assert!(modem.run().contains("left on"), "{name}");
        assert!(!modem.disabled(), "{name}");
    }
}

#[test]
fn a_port_without_a_switch_is_left_alone() {
    let modem = Modem::new("noport", Some("fixed"), false);
    assert!(modem.run().contains("cannot be switched off"));
}
