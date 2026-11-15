#!/usr/bin/env python3
"""Developer mode end to end: boot IMAGE with vm-shell --dev and drive the app with the
Linux build of `cargo x dev`: pair, remote control on, the smoke flow (tap Settings, a
full-screen screenshot, back, restart, idle), the screen, overlay, settings, player and
onboarding flows, a crash that devd records, and a fault."""
import argparse
import json
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
WORK = os.environ.get("WORK", "/var/tmp/mio-build")
PORT = int(os.environ.get("MIO_DEV_PORT", "17878"))
CLIENT = f"{WORK}/target/debug/xtask"
FLOWS = ("screens", "overlays", "settings", "player", "onboarding", "gamepad", "bluetooth-pads")


def build_client():
    env = dict(os.environ, CARGO_TARGET_DIR=f"{WORK}/target", PATH=os.path.expanduser("~/.cargo/bin") + ":" + os.environ["PATH"])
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

    dev("pair", "pair")
    dev("control", "control", "on")
    dev("flow", "run", f"{HERE}/flows/smoke.flow", "--var", f"OUT={out}")
    for name in FLOWS:
        dev(name, "run", f"{HERE}/flows/{name}.flow")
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
    script = f"host python3 {HERE}/test-dev.py --client {out}; sleep 6; keys left ret; sleep 6; keys left ret; wait-host"
    vm = subprocess.run([sys.executable, f"{HERE}/vm-shell.py", "--image", args.image, "--dev", *(["--app"] if args.app else []), "-q", "--timeout", "600", "--script", script, "true"], capture_output=True, text=True)
    try:
        with open(os.path.join(out, "results.json")) as f:
            r = json.load(f)
    except OSError:
        print(vm.stdout[-3000:], vm.stderr[-3000:])
        print("DEV FAIL: the client did not finish")
        return 1

    ok = lambda name: r[name]["rc"] == 0
    checks = [
        ("pairs after the code is confirmed", ok("pair")),
        ("remote control is switched on remotely", ok("control")),
        ("the smoke flow passes", ok("flow")),
        *((f"the {name} flow passes", ok(name)) for name in FLOWS),
        ("the screenshot fills the 1920x1080 screen", png_size(os.path.join(out, "shot.png")) == (1920, 1080)),
        ("a crash shows up as an event", ok("crash_seen") and "CRASH" in r["crash_seen"]["out"]),
        ("the app comes back after the crash", ok("back")),
        ("the crash is kept with its reason", ok("crashes") and "SIGABRT" in r["crashes"]["out"]),
        ("a fault goes on, is listed and is undone", ok("fault") and "dns-off" in r["faults"]["out"] and ok("clear")),
    ]
    rc = 0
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
