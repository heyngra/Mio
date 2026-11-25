use std::fs;
use std::io::{self, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use mio_dev::http::{Request, respond_error, respond_json};
use serde_json::{Value, json};

use crate::uinput::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, Devices, key_code, output_size, pad_code};
use crate::{Daemon, Tls};

const MAX_UPLOAD: usize = 512 << 20;
const MAX_OUTPUT: u64 = 1 << 20;

fn point(v: &Value) -> Option<(f64, f64)> {
    Some((v.get(0)?.as_f64()?, v.get(1)?.as_f64()?))
}

fn ms(step: &Value, default: u64) -> Duration {
    Duration::from_millis(step["ms"].as_u64().unwrap_or(default).min(10_000))
}

fn read_to(r: &mut BufReader<Tls>, len: usize, path: &Path) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    let copied = io::copy(&mut r.take(len as u64), &mut file)?;
    if copied as usize != len {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "upload cut short",
        ));
    }
    file.sync_all()
}

fn replace(from: &Path, to: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(from, fs::Permissions::from_mode(mode))?;
    fs::rename(from, to)
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

fn tail(path: &Path, lines: usize) -> String {
    let text = fs::read_to_string(path).unwrap_or_default();
    let all: Vec<&str> = text.lines().filter(|l| !l.contains("[INFO]")).collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

pub(crate) fn run(cmd: &[String]) -> io::Result<()> {
    let Some((program, args)) = cmd.split_first() else {
        return Ok(());
    };
    let status = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("{program} exited with {status}")))
    }
}

impl Daemon {
    pub(crate) fn remote(&self, req: &Request, r: &mut BufReader<Tls>) -> io::Result<()> {
        match (req.method.as_str(), req.path.as_str()) {
            ("PUT", "/app") => return self.swap_app(req, r),
            ("PUT", "/file") => return self.put_file(req, r),
            ("PUT", "/devd") => return self.swap_devd(req, r),
            _ => {}
        }
        let body = match req.body(r, 1 << 20) {
            Ok(b) => b,
            Err(_) => return respond_error(r.get_mut(), 413, "request too large"),
        };
        let body: Value = if body.is_empty() {
            Value::Null
        } else {
            match serde_json::from_slice(&body) {
                Ok(v) => v,
                Err(_) => return respond_error(r.get_mut(), 400, "the body must be JSON"),
            }
        };
        let w = r.get_mut();
        match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/input") => match self.input(&body) {
                Ok(done) => respond_json(w, 200, &json!({ "steps": done })),
                Err(e) => respond_error(w, 400, &e),
            },
            ("POST", "/exec") => self.exec(&body, w),
            ("POST", "/restart") => {
                let _operation = self.app_operations.lock().unwrap();
                self.expect_exit();
                if let Err(e) = run(&self.config.restart) {
                    self.state.lock().unwrap().expect_exit = None;
                    return respond_error(w, 500, &e.to_string());
                }
                respond_json(w, 200, &json!({ "restarting": true }))
            }
            ("POST", "/power") => {
                let action = body["action"].as_str().unwrap_or("");
                if !matches!(action, "reboot" | "poweroff") {
                    return respond_error(w, 400, "action must be reboot or poweroff");
                }
                let mut cmd = self.config.power.clone();
                cmd.push(action.to_owned());
                self.expect_exit();
                respond_json(w, 200, &json!({ "action": action }))?;
                std::thread::spawn(move || {
                    sleep(Duration::from_millis(500));
                    let _ = run(&cmd);
                });
                Ok(())
            }
            ("DELETE", "/app") => self.revert_app(w),
            ("DELETE", "/devd") => self.revert_devd(w),
            ("POST", "/fault") | ("GET" | "DELETE", "/faults") => self.faults(req, &body, w),
            ("GET" | "DELETE", "/files") => self.files(req, w),
            ("GET", "/snapshots") => self.snapshots(w),
            ("POST", "/snapshot") => self.snapshot(&body, w),
            ("POST", "/player") => match self.ask_app_with("player", body) {
                Ok(v) if v.get("error").is_none() => respond_json(w, 200, &v),
                Ok(v) => respond_json(w, 400, &v),
                Err(e) => respond_error(w, 503, e),
            },
            _ => respond_error(w, 404, "unknown request"),
        }
    }

    fn devices<R>(&self, f: impl FnOnce(&mut Devices) -> io::Result<R>) -> io::Result<R> {
        let mut slot = self.input.lock().unwrap();
        if slot.is_none() {
            let (w, h) = output_size(&self.config.drm_dir)
                .or_else(|| {
                    let t = self.ask_app("tree").ok()?;
                    Some((t["width"].as_i64()? as i32, t["height"].as_i64()? as i32))
                })
                .unwrap_or((1920, 1080));
            *slot = Some(Devices::create(w, h)?);
        }
        f(slot.as_mut().unwrap())
    }

    fn input(&self, body: &Value) -> Result<usize, String> {
        let steps = body["steps"].as_array().ok_or("expected {steps: [...]}")?;
        for (i, step) in steps.iter().enumerate() {
            if let Err(e) = self.step(step) {
                self.release_pad();
                return Err(format!("step {}: {e}", i + 1));
            }
        }
        Ok(steps.len())
    }

    pub(crate) fn release_pad(&self) {
        if let Some(d) = self.input.lock().unwrap().as_mut()
            && let Err(e) = d.release_pad()
        {
            eprintln!("devd: cannot let go of the held pad buttons: {e}");
        }
    }

    fn step(&self, step: &Value) -> Result<(), String> {
        let io = |e: io::Error| e.to_string();
        if let Some(text) = step["type"].as_str() {
            return match self.ask_app_with("type", json!(text)) {
                Ok(_) => Ok(()),
                Err(e) => Err(e.into()),
            };
        }
        if step["release"].as_bool() == Some(true) {
            self.release_pad();
            return Ok(());
        }
        if let Some(wait) = step["wait"].as_u64() {
            sleep(Duration::from_millis(wait.min(60_000)));
            return Ok(());
        }
        if let Some(chord) = step["key"].as_str() {
            let codes = chord
                .split('+')
                .map(|k| key_code(k).ok_or(format!("unknown key {k}")))
                .collect::<Result<Vec<u16>, String>>()?;
            let repeat = step["repeat"].as_u64().unwrap_or(1).clamp(1, 100);
            return self
                .devices(|d| {
                    for _ in 0..repeat {
                        for c in &codes {
                            d.key(*c, true)?;
                            sleep(Duration::from_millis(15));
                        }
                        for c in codes.iter().rev() {
                            d.key(*c, false)?;
                            sleep(Duration::from_millis(15));
                        }
                        sleep(Duration::from_millis(40));
                    }
                    Ok(())
                })
                .map_err(io);
        }
        if let Some(name) = step["pad"].as_str() {
            let (name, down, up) = match (name.strip_suffix('+'), name.strip_suffix('-')) {
                (Some(n), _) => (n, true, false),
                (_, Some(n)) => (n, false, true),
                _ => (name, true, true),
            };
            let code = pad_code(name).ok_or(format!("unknown pad button {name}"))?;
            return self
                .devices(|d| {
                    if down {
                        d.pad(code, true)?;
                        sleep(Duration::from_millis(40));
                    }
                    if up {
                        d.pad(code, false)?;
                        sleep(Duration::from_millis(60));
                    }
                    Ok(())
                })
                .map_err(io);
        }
        if let Some((x, y)) = point(&step["move"]) {
            return self.devices(|d| d.move_to(x, y)).map_err(io);
        }
        if let Some((x, y)) = point(&step["click"]) {
            let button = match step["button"].as_str().unwrap_or("left") {
                "left" => BTN_LEFT,
                "right" => BTN_RIGHT,
                "middle" => BTN_MIDDLE,
                other => return Err(format!("unknown button {other}")),
            };
            let count = step["count"].as_u64().unwrap_or(1).clamp(1, 3);
            return self
                .devices(|d| {
                    d.move_to(x, y)?;
                    sleep(Duration::from_millis(30));
                    for _ in 0..count {
                        d.button(button, true)?;
                        sleep(Duration::from_millis(40));
                        d.button(button, false)?;
                        sleep(Duration::from_millis(60));
                    }
                    Ok(())
                })
                .map_err(io);
        }
        if let Some(path) = step["drag"].as_array().or(step["swipe"].as_array()) {
            let touch = step.get("swipe").is_some();
            let points: Vec<(f64, f64)> = path.iter().filter_map(point).collect();
            if points.len() < 2 || points.len() != path.len() {
                return Err("a drag needs [[x, y], [x, y], ...]".into());
            }
            let a = points[0];
            let dur = ms(step, 300);
            let lengths: Vec<f64> = points
                .windows(2)
                .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
                .collect();
            let total: f64 = lengths.iter().sum::<f64>().max(1.0);
            return self
                .devices(|d| {
                    if touch {
                        d.touch_down(a.0, a.1)?;
                    } else {
                        d.move_to(a.0, a.1)?;
                        sleep(Duration::from_millis(30));
                        d.button(BTN_LEFT, true)?;
                    }
                    for (w, length) in points.windows(2).zip(&lengths) {
                        let (from, to) = (w[0], w[1]);
                        let part = dur.mul_f64(length / total);
                        let steps = (part.as_millis() / 16).max(2) as u32;
                        for i in 1..=steps {
                            let t = f64::from(i) / f64::from(steps);
                            let (x, y) =
                                (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
                            if touch {
                                d.touch_move(x, y)?;
                            } else {
                                d.move_to(x, y)?;
                            }
                            sleep(part / steps);
                        }
                    }
                    if touch {
                        d.touch_up()
                    } else {
                        d.button(BTN_LEFT, false)
                    }
                })
                .map_err(io);
        }
        if let Some((x, y)) = point(&step["tap"]).or(point(&step["hold"])) {
            let hold = if step.get("hold").is_some() {
                ms(step, 800)
            } else {
                Duration::from_millis(60)
            };
            return self
                .devices(|d| {
                    d.touch_down(x, y)?;
                    sleep(hold);
                    d.touch_up()
                })
                .map_err(io);
        }
        if let Some((dx, dy)) = point(&step["scroll"]) {
            let at = point(&step["at"]);
            return self
                .devices(|d| {
                    if let Some((x, y)) = at {
                        d.move_to(x, y)?;
                        sleep(Duration::from_millis(30));
                    }
                    d.wheel(dx as i32, dy as i32)
                })
                .map_err(io);
        }
        Err(format!("unknown step {step}"))
    }

    fn exec(&self, body: &Value, w: &mut Tls) -> io::Result<()> {
        let Some(cmd) = body["cmd"].as_str() else {
            return respond_error(w, 400, "expected {cmd}");
        };
        let timeout = Duration::from_secs(body["timeout"].as_u64().unwrap_or(60).clamp(1, 3600));
        let mut child = match Command::new("sh")
            .args(["-c", cmd])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => return respond_error(w, 503, &format!("cannot run sh: {e}")),
        };
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        let started = Instant::now();
        let (code, timed_out) = loop {
            match child.try_wait() {
                Ok(Some(status)) => break (status.code(), false),
                Ok(None) if started.elapsed() >= timeout => {
                    let _ = child.kill();
                    break (child.wait().ok().and_then(|s| s.code()), true);
                }
                Ok(None) => sleep(Duration::from_millis(20)),
                Err(e) => return respond_error(w, 503, &e.to_string()),
            }
        };
        respond_json(
            w,
            200,
            &json!({
                "code": code,
                "timed_out": timed_out,
                "stdout": stdout.finish(),
                "stderr": stderr.finish(),
            }),
        )
    }

    pub(crate) fn app_generation(&self) -> u64 {
        self.state
            .lock()
            .unwrap()
            .app
            .as_ref()
            .map_or(0, |(id, _)| *id)
    }

    fn wait_for_new_app(&self, before: u64) -> bool {
        self.wait_for_new_app_for(before, self.config.swap_wait)
    }

    pub(crate) fn wait_for_new_app_for(&self, before: u64, wait: Duration) -> bool {
        let started = Instant::now();
        while started.elapsed() < wait {
            let now = self.app_generation();
            if now != 0 && now != before && self.ask_app("ping").is_ok() {
                return true;
            }
            sleep(Duration::from_millis(250));
        }
        false
    }

    fn install_app(&self, from: &Path) -> io::Result<()> {
        let bin = &self.config.app_bin;
        let staged = sibling(bin, ".devnew");
        fs::copy(from, &staged)?;
        replace(&staged, bin, 0o755)
    }

    fn swap_app(&self, req: &Request, r: &mut BufReader<Tls>) -> io::Result<()> {
        let _operation = self.app_operations.lock().unwrap();
        let len = req.length();
        if len == 0 || len > MAX_UPLOAD {
            return respond_error(r.get_mut(), 413, "the binary must be 1 byte to 512 MiB");
        }
        let dir = &self.config.dev_dir;
        let bin = &self.config.app_bin;
        fs::create_dir_all(dir)?;
        let original = dir.join("app.original");
        let previous = dir.join("app.previous");
        let upload = dir.join("app.upload");
        if let Err(e) = read_to(r, len, &upload) {
            return respond_error(r.get_mut(), 400, &format!("upload failed: {e}"));
        }
        let w = r.get_mut();
        if !original.exists() {
            fs::copy(bin, &original)?;
        }
        fs::copy(bin, &previous)?;
        let before = self.app_generation();
        self.install_app(&upload)?;
        let _ = fs::remove_file(&upload);
        self.expect_exit();
        run(&self.config.restart)?;
        if self.wait_for_new_app(before) {
            return respond_json(w, 200, &json!({ "ok": true }));
        }
        let log = tail(&self.config.app_log, 40);
        self.install_app(&previous)?;
        let before = self.app_generation();
        self.expect_exit();
        run(&self.config.restart)?;
        let back = self.wait_for_new_app(before);
        respond_json(
            w,
            500,
            &json!({
                "error": "the new app did not start, so the previous one is back",
                "previous_running": back,
                "log": log,
            }),
        )
    }

    fn revert_app(&self, w: &mut Tls) -> io::Result<()> {
        let _operation = self.app_operations.lock().unwrap();
        let original = self.config.dev_dir.join("app.original");
        if !original.exists() {
            return respond_json(w, 200, &json!({ "reverted": false }));
        }
        let before = self.app_generation();
        self.install_app(&original)?;
        let _ = fs::remove_file(&original);
        self.expect_exit();
        run(&self.config.restart)?;
        let back = self.wait_for_new_app(before);
        respond_json(w, 200, &json!({ "reverted": true, "running": back }))
    }

    fn restart_devd_soon(&self) {
        let cmd = self.config.restart_devd.clone();
        std::thread::spawn(move || {
            sleep(Duration::from_millis(500));
            let _ = run(&cmd);
        });
    }

    fn swap_devd(&self, req: &Request, r: &mut BufReader<Tls>) -> io::Result<()> {
        let len = req.length();
        if len == 0 || len > MAX_UPLOAD {
            return respond_error(r.get_mut(), 413, "the binary must be 1 byte to 512 MiB");
        }
        let dir = &self.config.dev_dir;
        let bin = &self.config.devd_bin;
        fs::create_dir_all(dir)?;
        let upload = dir.join("devd.upload");
        if let Err(e) = read_to(r, len, &upload) {
            return respond_error(r.get_mut(), 400, &format!("upload failed: {e}"));
        }
        let original = dir.join("devd.original");
        if !original.exists() && bin.exists() {
            fs::copy(bin, &original)?;
        }
        let staged = sibling(bin, ".devnew");
        fs::copy(&upload, &staged)?;
        let _ = fs::remove_file(&upload);
        replace(&staged, bin, 0o755)?;
        respond_json(r.get_mut(), 200, &json!({ "restarting": true }))?;
        self.restart_devd_soon();
        Ok(())
    }

    fn revert_devd(&self, w: &mut Tls) -> io::Result<()> {
        let original = self.config.dev_dir.join("devd.original");
        if !original.exists() {
            return respond_json(w, 200, &json!({ "reverted": false }));
        }
        let staged = sibling(&self.config.devd_bin, ".devnew");
        fs::copy(&original, &staged)?;
        replace(&staged, &self.config.devd_bin, 0o755)?;
        let _ = fs::remove_file(&original);
        respond_json(w, 200, &json!({ "reverted": true, "restarting": true }))?;
        self.restart_devd_soon();
        Ok(())
    }

    fn put_file(&self, req: &Request, r: &mut BufReader<Tls>) -> io::Result<()> {
        let len = req.length();
        let Some(target) = req
            .param("path")
            .map(|p| PathBuf::from(mio_dev::http::decode(p)))
            .filter(|p| p.is_absolute() && !p.components().any(|c| c.as_os_str() == ".."))
        else {
            return respond_error(r.get_mut(), 400, "path must be absolute");
        };
        if len > MAX_UPLOAD {
            return respond_error(r.get_mut(), 413, "the file must be at most 512 MiB");
        }
        let mode = req
            .param("mode")
            .and_then(|m| u32::from_str_radix(m, 8).ok())
            .or_else(|| {
                fs::metadata(&target)
                    .ok()
                    .map(|m| m.permissions().mode() & 0o7777)
            })
            .unwrap_or(0o644);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let staged = sibling(&target, ".devnew");
        if let Err(e) = read_to(r, len, &staged) {
            return respond_error(r.get_mut(), 400, &format!("upload failed: {e}"));
        }
        let keep = self.kept(&target);
        let mut files = self.overlay();
        if let std::collections::btree_map::Entry::Vacant(slot) =
            files.entry(target.to_string_lossy().to_string())
        {
            let had = target.exists();
            if had {
                fs::create_dir_all(keep.parent().unwrap_or(Path::new("/")))?;
                fs::copy(&target, &keep)?;
            }
            slot.insert(had);
            self.save_overlay(&files)?;
        }
        replace(&staged, &target, mode)?;
        r.get_mut().flush()?;
        respond_json(
            r.get_mut(),
            200,
            &json!({ "path": target, "bytes": len, "mode": format!("{mode:o}") }),
        )
    }

    fn kept(&self, target: &Path) -> PathBuf {
        self.config.dev_dir.join("files").join(
            target
                .to_string_lossy()
                .trim_start_matches('/')
                .replace('/', "%"),
        )
    }

    fn overlay(&self) -> std::collections::BTreeMap<String, bool> {
        fs::read(self.config.dev_dir.join("files.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save_overlay(&self, files: &std::collections::BTreeMap<String, bool>) -> io::Result<()> {
        fs::create_dir_all(&self.config.dev_dir)?;
        fs::write(
            self.config.dev_dir.join("files.json"),
            serde_json::to_vec(files).unwrap_or_default(),
        )
    }

    fn revert_file(&self, path: &str) -> io::Result<bool> {
        let mut files = self.overlay();
        let Some(had) = files.remove(path) else {
            return Ok(false);
        };
        let target = PathBuf::from(path);
        let keep = self.kept(&target);
        if had {
            let staged = sibling(&target, ".devnew");
            fs::copy(&keep, &staged)?;
            let mode = fs::metadata(&keep).map_or(0o644, |m| m.permissions().mode() & 0o7777);
            replace(&staged, &target, mode)?;
            let _ = fs::remove_file(&keep);
        } else {
            let _ = fs::remove_file(&target);
        }
        self.save_overlay(&files)?;
        Ok(true)
    }

    fn files(&self, req: &Request, w: &mut Tls) -> io::Result<()> {
        match req.method.as_str() {
            "GET" => {
                let list: Vec<Value> = self
                    .overlay()
                    .into_iter()
                    .map(|(path, had)| json!({ "path": path, "replaced": had }))
                    .collect();
                respond_json(w, 200, &json!({ "files": list }))
            }
            _ => {
                let paths: Vec<String> = match req.param("path") {
                    Some(p) => vec![mio_dev::http::decode(p)],
                    None => self.overlay().into_keys().collect(),
                };
                let mut reverted = Vec::new();
                for p in paths {
                    if self.revert_file(&p)? {
                        reverted.push(p);
                    }
                }
                respond_json(w, 200, &json!({ "reverted": reverted }))
            }
        }
    }
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> Drained {
    let out = Arc::new(Mutex::new(Vec::new()));
    let (done, ended) = std::sync::mpsc::channel();
    let sink = out.clone();
    std::thread::spawn(move || {
        if let Some(mut p) = pipe.map(|p| p.take(MAX_OUTPUT)) {
            let mut buf = [0u8; 8192];
            while let Ok(n @ 1..) = p.read(&mut buf) {
                sink.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        }
        let _ = done.send(());
    });
    Drained { out, ended }
}

struct Drained {
    out: Arc<Mutex<Vec<u8>>>,
    ended: std::sync::mpsc::Receiver<()>,
}

impl Drained {
    fn finish(self) -> String {
        let _ = self.ended.recv_timeout(Duration::from_secs(1));
        String::from_utf8_lossy(&self.out.lock().unwrap()).into_owned()
    }
}
