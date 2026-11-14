use mio_store::{Store, load_json, save_json};
use serde::{Deserialize, Serialize};

use crate::conf::{Conf, ConfError};

const BLOB: &str = "vpn";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Scope {
    #[default]
    Torrents,
    All,
}

impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Scope::Torrents => "Torrents only",
            Scope::All => "All traffic",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    pub conf: Conf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profiles {
    pub list: Vec<Profile>,
    pub active: usize,
    pub on: bool,
    pub scope: Scope,
    pub kill_switch: bool,
}

impl Default for Profiles {
    fn default() -> Self {
        Self {
            list: Vec::new(),
            active: 0,
            on: false,
            scope: Scope::Torrents,
            kill_switch: true,
        }
    }
}

pub fn profile_name(file_name: &str) -> String {
    let base = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    let stem = base
        .strip_suffix(".conf")
        .or_else(|| base.strip_suffix(".CONF"))
        .unwrap_or(base)
        .trim();
    if stem.is_empty() {
        "WireGuard".to_owned()
    } else {
        stem.to_owned()
    }
}

impl Profiles {
    pub fn load(store: &dyn Store) -> Profiles {
        let mut profiles: Profiles = load_json(store, BLOB).unwrap_or_default();
        if profiles.active >= profiles.list.len() {
            profiles.active = 0;
            profiles.on &= !profiles.list.is_empty();
        }
        profiles
    }

    pub fn save(&self, store: &dyn Store) {
        save_json(store, BLOB, self);
    }

    pub fn active(&self) -> Option<&Profile> {
        self.list.get(self.active)
    }

    pub fn wants_tunnel(&self) -> bool {
        self.on && self.active().is_some()
    }

    pub fn import(&mut self, file_name: &str, text: &str) -> Result<usize, ConfError> {
        let conf = Conf::parse(text)?;
        let base = profile_name(file_name);
        let mut name = base.clone();
        let mut n = 2;
        while self.list.iter().any(|p| p.name == name) {
            name = format!("{base} ({n})");
            n += 1;
        }
        self.list.push(Profile { name, conf });
        if self.list.len() == 1 {
            self.active = 0;
        }
        Ok(self.list.len() - 1)
    }

    pub fn select(&mut self, index: usize) -> bool {
        if index >= self.list.len() || index == self.active {
            return false;
        }
        self.active = index;
        true
    }

    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.list.len() {
            return false;
        }
        let was_active = index == self.active;
        self.list.remove(index);
        if index < self.active {
            self.active -= 1;
        }
        if was_active {
            self.active = 0;
            self.on = false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mio_store::MemoryStore;

    use super::*;

    fn conf_text(endpoint: &str) -> String {
        format!(
            "[Interface]\nPrivateKey = yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=\nAddress = 10.0.0.2/32\n\
             [Peer]\nPublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=\nEndpoint = {endpoint}\nAllowedIPs = 0.0.0.0/0\n"
        )
    }

    #[test]
    fn names_come_from_the_file_and_never_collide() {
        assert_eq!(profile_name("/media/usb/Mullvad NL.conf"), "Mullvad NL");
        assert_eq!(profile_name("proton.CONF"), "proton");
        assert_eq!(profile_name(".conf"), "WireGuard");
        let mut profiles = Profiles::default();
        profiles
            .import("a/wg.conf", &conf_text("1.2.3.4:1"))
            .unwrap();
        profiles
            .import("b/wg.conf", &conf_text("1.2.3.5:1"))
            .unwrap();
        profiles
            .import("c/wg.conf", &conf_text("1.2.3.6:1"))
            .unwrap();
        let names: Vec<&str> = profiles.list.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["wg", "wg (2)", "wg (3)"]);
    }

    #[test]
    fn a_broken_file_is_not_imported() {
        let mut profiles = Profiles::default();
        assert_eq!(
            profiles.import("x.conf", "[Interface]\n").unwrap_err().what,
            "Missing private key"
        );
        assert!(profiles.list.is_empty());
    }

    #[test]
    fn removing_the_active_profile_turns_the_vpn_off() {
        let mut profiles = Profiles::default();
        for name in ["a", "b", "c"] {
            profiles.import(name, &conf_text("1.2.3.4:1")).unwrap();
        }
        assert!(profiles.select(2));
        assert!(!profiles.select(2));
        profiles.on = true;
        assert!(profiles.remove(0));
        assert_eq!(profiles.active().unwrap().name, "c");
        assert!(profiles.on);
        assert!(profiles.remove(1));
        assert!(!profiles.on);
        assert_eq!(profiles.active().unwrap().name, "b");
    }

    #[test]
    fn profiles_survive_the_store_and_defaults_fill_old_data() {
        let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
        assert_eq!(Profiles::load(&*store), Profiles::default());
        let mut profiles = Profiles::default();
        profiles
            .import("home.conf", &conf_text("vpn.example.org:51820"))
            .unwrap();
        profiles.on = true;
        profiles.scope = Scope::All;
        profiles.save(&*store);
        assert_eq!(Profiles::load(&*store), profiles);
        store.set_blob(BLOB, b"{\"on\":true}").unwrap();
        let old = Profiles::load(&*store);
        assert!(!old.on && old.kill_switch && old.scope == Scope::Torrents);
    }
}
