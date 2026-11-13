use std::fs;
use std::path::Path;
use std::process::Command;

use crate::{root, run};

const LUCIDE_VERSION: &str = "0.468.0";

fn slint_sources(dir: &Path, out: &mut String) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            slint_sources(&path, out);
        } else if path.extension().is_some_and(|x| x == "slint")
            && path.file_name().is_none_or(|n| n != "icons.slint")
            && let Ok(text) = fs::read_to_string(&path)
        {
            out.push_str(&text);
        }
    }
}

fn used_in_slint(sources: &str, name: &str) -> bool {
    let needle = format!("Icons.{name}");
    sources.match_indices(&needle).any(|(at, _)| {
        !sources[at + needle.len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

pub fn icons(_: &[String]) -> Result<(), String> {
    let ui = root().join("crates/ui-view");
    let list = fs::read_to_string(ui.join("icons.txt")).map_err(|e| format!("icons.txt: {e}"))?;
    let mut names: Vec<(&str, bool)> = list
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| match l.split_once(' ') {
            Some((name, flag)) => (name, flag.trim() == "spin"),
            None => (l, false),
        })
        .collect();
    names.sort();
    names.dedup_by_key(|(name, _)| *name);

    let mut sources = String::new();
    slint_sources(&ui.join("ui"), &mut sources);
    slint_sources(&root().join("tools/preview/previews"), &mut sources);
    slint_sources(&root().join("tools/preview/components"), &mut sources);

    let cache = root().join(".local/lucide");
    let source = cache.join("package/icons");
    if !source.is_dir() {
        fetch_lucide(&cache)?;
    }

    let out = ui.join("ui/icons");
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let mut slint = String::from("export global Icons {\n");
    let mut used = 0;
    for (name, _) in &names {
        let from = source.join(format!("{name}.svg"));
        let svg =
            fs::read_to_string(&from).map_err(|_| format!("no Lucide icon named '{name}'"))?;
        fs::write(
            out.join(format!("{name}.svg")),
            svg.replace("currentColor", "#ffffff"),
        )
        .map_err(|e| e.to_string())?;
        if used_in_slint(&sources, name) {
            used += 1;
            slint.push_str(&format!(
                "    out property <image> {name}: @image-url(\"icons/{name}.svg\");\n"
            ));
        }
    }
    slint.push_str("}\n");
    let mut rs = String::from("pub(crate) const ICONS: &[(&str, &[u8], bool)] = &[\n");
    for (name, spin) in &names {
        rs.push_str(&format!(
            "    (\"{name}\", include_bytes!(\"../ui/icons/{name}.svg\"), {spin}),\n"
        ));
    }
    rs.push_str("];\n");
    fs::write(ui.join("src/icons_data.rs"), rs).map_err(|e| e.to_string())?;
    run(Command::new("rustfmt")
        .args(["--edition", "2024"])
        .arg(ui.join("src/icons_data.rs")))?;
    fs::write(ui.join("ui/icons.slint"), slint).map_err(|e| e.to_string())?;
    let license = cache.join("package/LICENSE");
    if license.is_file() {
        fs::copy(&license, out.join("LICENSE")).map_err(|e| e.to_string())?;
    }
    println!(
        "{} icons -> crates/ui-view/ui/icons/ ({used} exposed to Slint)",
        names.len()
    );
    Ok(())
}

fn fetch_lucide(cache: &Path) -> Result<(), String> {
    fs::create_dir_all(cache).map_err(|e| e.to_string())?;
    let tgz = cache.join("lucide.tgz");
    let url =
        format!("https://registry.npmjs.org/lucide-static/-/lucide-static-{LUCIDE_VERSION}.tgz");
    run(Command::new("curl")
        .args(["-sSLf", "-o"])
        .arg(&tgz)
        .arg(url))?;
    run(Command::new("tar")
        .arg("xzf")
        .arg(&tgz)
        .arg("-C")
        .arg(cache)
        .args(["package/icons", "package/LICENSE"]))
}

pub fn i18n(_: &[String]) -> Result<(), String> {
    let ui = root().join("crates/ui-view");
    fs::create_dir_all(ui.join("i18n")).map_err(|e| e.to_string())?;
    let mut files: Vec<_> = fs::read_dir(ui.join("ui"))
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "slint"))
        .collect();
    files.sort();
    let mut cmd = Command::new("slint-tr-extractor");
    cmd.arg("-o").arg(ui.join("i18n/mio.pot")).args(files);
    run(&mut cmd).map_err(|e| {
        format!("{e}\n(install the extractor with `cargo install slint-tr-extractor`)")
    })
}
