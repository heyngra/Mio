#!/usr/bin/env python3
"""Boot a disposable, pre-paired developer VM and drive it with the Linux
build of `cargo x dev`: verify the pairing, the smoke flow (tap Settings, a
full-screen screenshot, back, restart, idle), the screen, overlay, settings, player and
onboarding flows, a crash that devd records, and a fault."""
import argparse
import json
import os
import shlex
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
WORK = os.environ.get("WORK", "/var/tmp/mio-build")
TARGET = os.environ.get("MIO_TARGET_DIR", f"{WORK}/target")
PORT = int(os.environ.get("MIO_DEV_PORT", "17878"))
CLIENT = f"{TARGET}/debug/xtask"
FLOWS = ("screens", "overlays", "settings", "player", "onboarding", "gamepad", "bluetooth-pads")


def cargo_env():
    return dict(os.environ, CARGO_TARGET_DIR=TARGET, PATH=os.path.expanduser("~/.cargo/bin") + ":" + os.environ["PATH"])


def build_client():
    env = cargo_env()
    subprocess.run([sys.executable, f"{HERE}/cargo-build.py", "-q", "--manifest-path", f"{REPO}/Cargo.toml", "-p", "xtask"], env=env, check=True)


def client(out):
    env = dict(os.environ, MIO_DEV_PAIRINGS=os.path.join(out, "pairings.json"))
    results = {}

    def dev(name, *args, timeout=180):
        try:
            p = subprocess.run([CLIENT, "dev", "--host", f"127.0.0.1:{PORT}", *args], env=env, capture_output=True, text=True, timeout=timeout, cwd=REPO)
            results[name] = {"rc": p.returncode, "out": p.stdout, "err": p.stderr}
        except subprocess.TimeoutExpired:
            results[name] = {"rc": None, "out": "", "err": "timed out"}
        return results[name]

    if dev("ping", "ping")["rc"] != 0:
        with open(os.path.join(out, "results.json"), "w") as f:
            json.dump(results, f, indent=2)
        return
    dev("control", "control", "on")
    previous = dev("flow", "run", f"{HERE}/flows/smoke.flow", "--var", f"OUT={out}")
    for name in FLOWS:
        if previous["rc"] != 0:
            dev(f"recover_{name}", "restart")
        previous = dev(name, "run", f"{HERE}/flows/{name}.flow")
    if previous["rc"] != 0:
        dev("recover_idle", "restart")
    if dev("idle_settings", "tap", "Settings")["rc"] == 0:
        for _ in range(3):
            if dev("idle", "idle", "--secs", "5")["rc"] == 0:
                break
        dev("idle_home", "key", "esc")
    dev("crash", "exec", "pkill -ABRT -x mio")
    dev("crash_seen", "events", "--no-logs", "--until", "crash", "--timeout", "30", timeout=60)
    dev("back", "until", "up", "screen=Home", "--timeout", "60", timeout=90)
    dev("crashes", "crashes")
    dev("fault", "fault", "dns-off", "--for", "0")
    dev("faults", "faults")
    dev("clear", "faults", "clear")
    with open(os.path.join(out, "results.json"), "w") as f:
        json.dump(results, f, indent=2)


def png_size(path):
    try:
        with open(path, "rb") as f:
            head = f.read(24)
    except OSError:
        return None
    if head[:8] != b"\x89PNG\r\n\x1a\n":
        return None
    return int.from_bytes(head[16:20], "big"), int.from_bytes(head[20:24], "big")


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("image", nargs="?")
    ap.add_argument("--client", metavar="DIR", help=argparse.SUPPRESS)
    ap.add_argument("--app", action="store_true", help="use freshly built mio and mio-devd on top of the image")
    args = ap.parse_args()
    if args.client:
        client(args.client)
        return 0
    if not args.image:
        ap.error("IMAGE is needed")
    build_client()
    out = tempfile.mkdtemp(prefix="mio-test-dev-")
    script = f"host {shlex.join([sys.executable, __file__, '--client', out])}; wait-host"
    env = dict(cargo_env(), MIO_DEV_PAIRINGS=os.path.join(out, "pairings.json"))
    vm = subprocess.run([CLIENT, "vm", "--image", args.image, "--dev", *(["--app"] if args.app else []), "-q", "--timeout", "600", "--script", script, "true"], env=env, cwd=REPO, capture_output=True, text=True)
    try:
        with open(os.path.join(out, "results.json")) as f:
            r = json.load(f)
    except OSError:
        print(vm.stdout[-3000:], vm.stderr[-3000:])
        print("DEV FAIL: the client did not finish")
        return 1

    ok = lambda name: r.get(name, {}).get("rc") == 0
    checks = [
        ("connects with the seeded pairing", ok("ping")),
        ("remote control is enabled", ok("control")),
        ("the smoke flow passes", ok("flow")),
        *((f"the {name} flow passes", ok(name)) for name in FLOWS),
        ("Settings is idle after the flows", ok("idle")),
        ("the screenshot fills the 1920x1080 screen", png_size(os.path.join(out, "shot.png")) == (1920, 1080)),
        ("a crash shows up as an event", ok("crash_seen") and "CRASH" in r["crash_seen"]["out"]),
        ("the app comes back after the crash", ok("back")),
        ("the crash is kept with its reason", ok("crashes") and "SIGABRT" in r["crashes"]["out"]),
        ("a fault goes on, is listed and is undone", ok("fault") and "dns-off" in r["faults"]["out"] and ok("clear")),
    ]
    rc = int(vm.returncode != 0)
    for name, passed in checks:
        print(f"DEV {'PASS' if passed else 'FAIL'}: {name}")
        rc = rc or (0 if passed else 1)
    if rc:
        for name, res in r.items():
            if res["rc"] != 0 or name == "flow":
                print(f"  {name}: rc={res['rc']}\n{res['out'][-2500:]}\n{res['err'].strip()[-1500:]}")
    return rc


if __name__ == "__main__":
    sys.exit(main())
