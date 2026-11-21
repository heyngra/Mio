use std::collections::{HashMap, HashSet};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::Value;

const COLUMNS: &str =
    "NAME,PATH,FSTYPE,LABEL,UUID,SIZE,MOUNTPOINTS,RM,TYPE,PKNAME,PARTLABEL,PARTTYPE,PARTUUID,MODEL";

#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct BlockDev {
    pub name: String,
    pub path: String,
    pub fstype: Option<String>,
    pub label: Option<String>,
    pub uuid: Option<String>,
    pub size: u64,
    pub mountpoints: Vec<String>,
    pub removable: bool,
    pub kind: String,
    pub parent: Option<String>,
    pub partlabel: Option<String>,
    pub parttype: Option<String>,
    pub partuuid: Option<String>,
    pub model: Option<String>,
    pub disk: String,
    pub has_children: bool,
}

pub(super) fn read() -> Result<Vec<BlockDev>> {
    let output = Command::new("lsblk")
        .args(["-J", "-b", "-o", COLUMNS])
        .output()
        .context("cannot run lsblk")?;
    if !output.status.success() {
        bail!(
            "lsblk failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    parse(&String::from_utf8_lossy(&output.stdout)).context("cannot parse lsblk output")
}

fn text(node: &Value, key: &str) -> Option<String> {
    node.get(key)?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn number(node: &Value, key: &str) -> Option<u64> {
    match node.get(key)? {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f.max(0.0) as u64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn flag(node: &Value, key: &str) -> bool {
    match node.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => s == "1" || s == "true",
        _ => false,
    }
}

fn collect(node: &Value, tree_parent: Option<&str>, out: &mut Vec<BlockDev>) {
    let Some(name) = text(node, "name") else {
        return;
    };
    let mountpoints = match node.get("mountpoints").and_then(Value::as_array) {
        Some(items) => items
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        None => text(node, "mountpoint").into_iter().collect(),
    };
    out.push(BlockDev {
        path: text(node, "path").unwrap_or_else(|| format!("/dev/{name}")),
        fstype: text(node, "fstype"),
        label: text(node, "label"),
        uuid: text(node, "uuid"),
        size: number(node, "size").unwrap_or(0),
        mountpoints,
        removable: flag(node, "rm"),
        kind: text(node, "type").unwrap_or_default(),
        parent: tree_parent
            .map(str::to_owned)
            .or_else(|| text(node, "pkname")),
        partlabel: text(node, "partlabel"),
        parttype: text(node, "parttype"),
        partuuid: text(node, "partuuid"),
        model: text(node, "model")
            .map(|m| m.trim().to_owned())
            .filter(|m| !m.is_empty()),
        name: name.clone(),
        disk: String::new(),
        has_children: false,
    });
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for child in children {
            collect(child, Some(&name), out);
        }
    }
}

pub(super) fn parse(text: &str) -> Result<Vec<BlockDev>> {
    let root: Value = serde_json::from_str(text)?;
    let Some(nodes) = root.get("blockdevices").and_then(Value::as_array) else {
        bail!("lsblk output has no blockdevices");
    };
    let mut devs = Vec::new();
    for node in nodes {
        collect(node, None, &mut devs);
    }
    let parents: HashMap<String, Option<String>> = devs
        .iter()
        .map(|d| (d.name.clone(), d.parent.clone()))
        .collect();
    let models: HashMap<String, Option<String>> = devs
        .iter()
        .map(|d| (d.name.clone(), d.model.clone()))
        .collect();
    let with_children: HashSet<String> = devs.iter().filter_map(|d| d.parent.clone()).collect();
    for dev in &mut devs {
        let mut disk = dev.name.clone();
        for _ in 0..16 {
            match parents.get(&disk) {
                Some(Some(parent)) => disk = parent.clone(),
                _ => break,
            }
        }
        if dev.model.is_none() {
            dev.model = models.get(&disk).cloned().flatten();
        }
        dev.disk = disk;
        dev.has_children = with_children.contains(&dev.name);
    }
    Ok(devs)
}

#[cfg(test)]
pub(super) const SAMPLE: &str = r#"{
   "blockdevices": [
      {"name": "sda", "path": "/dev/sda", "fstype": null, "label": null, "size": 500107862016, "mountpoints": [null], "rm": false, "type": "disk", "pkname": null, "partlabel": null,
         "children": [
            {"name": "sda1", "path": "/dev/sda1", "fstype": "vfat", "label": null, "size": 104857600, "mountpoints": [null], "rm": false, "type": "part", "pkname": "sda", "partlabel": "EFI system partition"},
            {"name": "sda2", "path": "/dev/sda2", "fstype": "ntfs", "label": "Anime \"Vault\" é", "size": 400000000000, "mountpoints": [null], "rm": false, "type": "part", "pkname": "sda", "partlabel": "Basic data partition"},
            {"name": "sda3", "path": "/dev/sda3", "fstype": "BitLocker", "label": null, "size": 1000, "mountpoints": [null], "rm": false, "type": "part", "pkname": "sda", "partlabel": null},
            {"name": "sda4", "path": "/dev/sda4", "fstype": "swap", "label": null, "size": 1000, "mountpoints": ["[SWAP]"], "rm": false, "type": "part", "pkname": "sda", "partlabel": null}
         ]
      },
      {"name": "sdb", "path": "/dev/sdb", "fstype": null, "label": null, "size": 32000000000, "mountpoints": [null], "rm": true, "type": "disk", "pkname": null, "partlabel": null,
         "children": [
            {"name": "sdb1", "path": "/dev/sdb1", "fstype": "vfat", "label": "ESP", "size": 500000000, "mountpoints": ["/run/mio/img"], "rm": true, "type": "part", "pkname": "sdb", "partlabel": "ESP"},
            {"name": "sdb2", "path": "/dev/sdb2", "fstype": "ext4", "label": "root", "size": 4000000000, "mountpoints": [null], "rm": true, "type": "part", "pkname": "sdb", "partlabel": "root-a"},
            {"name": "sdb3", "path": "/dev/sdb3", "fstype": "ext4", "label": "data", "size": 4000000000, "mountpoints": [null], "rm": true, "type": "part", "pkname": "sdb", "partlabel": "data"}
         ]
      },
      {"name": "sdc", "path": "/dev/sdc", "fstype": "exfat", "label": "Backup", "size": 2000000000000, "mountpoints": [null], "rm": "1", "type": "disk", "pkname": null, "partlabel": null},
      {"name": "sdd", "path": "/dev/sdd", "fstype": "xfs", "label": "Mounted", "size": 1, "mountpoints": ["/media/mounted"], "rm": 0, "type": "disk", "pkname": null, "partlabel": null},
      {"name": "loop0", "path": "/dev/loop0", "fstype": "squashfs", "label": null, "size": 1, "mountpoints": [null], "rm": false, "type": "loop", "pkname": null, "partlabel": null},
      {"name": "sr0", "path": "/dev/sr0", "fstype": "iso9660", "label": "DISC", "size": 1, "mountpoints": [null], "rm": true, "type": "rom", "pkname": null, "partlabel": null}
   ]
}"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drives::IMG_MOUNT;

    #[test]
    fn parses_lsblk_json() {
        let devs = parse(SAMPLE).unwrap();
        assert_eq!(devs.len(), 13);
        let sda2 = devs.iter().find(|d| d.name == "sda2").unwrap();
        assert_eq!(sda2.label.as_deref(), Some("Anime \"Vault\" \u{e9}"));
        assert_eq!(sda2.disk, "sda");
        assert_eq!(sda2.size, 400_000_000_000);
        assert!(sda2.mountpoints.is_empty());
        let sdb1 = devs.iter().find(|d| d.name == "sdb1").unwrap();
        assert_eq!(sdb1.mountpoints, [IMG_MOUNT]);
        assert!(sdb1.removable);
        assert!(devs.iter().find(|d| d.name == "sdc").unwrap().removable);
        assert!(devs.iter().find(|d| d.name == "sda").unwrap().has_children);
        assert!(!devs.iter().find(|d| d.name == "sdc").unwrap().has_children);
    }

    #[test]
    fn parses_legacy_mountpoint_and_flat_pkname() {
        let text = r#"{"blockdevices":[
            {"name":"sda","type":"disk","pkname":null},
            {"name":"sda1","type":"part","pkname":"sda","fstype":"ext4","mountpoint":"/mnt/x"}]}"#;
        let devs = parse(text).unwrap();
        assert_eq!(devs[1].disk, "sda");
        assert_eq!(devs[1].mountpoints, ["/mnt/x"]);
        assert_eq!(devs[1].path, "/dev/sda1");
        assert!(devs[0].has_children);
    }

    #[test]
    fn a_partition_takes_its_disks_model() {
        let text = r#"{"blockdevices":[
            {"name":"sda","type":"disk","model":"  Cruzer  ",
             "children":[{"name":"sda1","type":"part"}]}]}"#;
        let devs = parse(text).unwrap();
        assert_eq!(devs[0].model.as_deref(), Some("Cruzer"));
        assert_eq!(devs[1].model.as_deref(), Some("Cruzer"));
    }

    #[test]
    fn rejects_garbage_json() {
        assert!(parse("").is_err());
        assert!(parse("{\"blockdevices\": [").is_err());
        assert!(parse("{\"other\": []}").is_err());
    }
}
