#!/usr/bin/env python3
"""Developer mode end to end: boot IMAGE with vm-shell --dev and drive the app with the
Linux build of `cargo x dev`: pair, remote control on, state, tap Settings, a full-screen
screenshot, restart."""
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


def build_client():
    env = dict(os.environ, CARGO_TARGET_DIR=f"{WORK}/target", PATH=os.path.expanduser("~/.cargo/bin") + ":" + os.environ["PATH"])
    subprocess.run(["cargo", "build", "-q", "--manifest-path", f"{REPO}/Cargo.toml", "-p", "xtask"], env=env, check=True)


def client(out):
    env = dict(os.environ, MIO_DEV_PAIRINGS=os.path.join(out, "pairings.json"))
    results = {}

    def dev(name, *args, timeout=120):
        try:
            p = subprocess.run([CLIENT, "dev", "--host", f"127.0.0.1:{PORT}", *args], env=env, capture_output=True, text=True, timeout=timeout)
            results[name] = {"rc": p.returncode, "out": p.stdout, "err": p.stderr}
        except subprocess.TimeoutExpired:
            results[name] = {"rc": None, "out": "", "err": "timed out"}
        return results[name]

    dev("pair", "pair")
    dev("control", "control", "on")
    dev("state", "state")
    dev("tap", "tap", "Settings")
    subprocess.run(["sleep", "1.5"])
    dev("state_after", "state")
    dev("shot", "shot", "-o", os.path.join(out, "shot.png"))
    dev("restart", "restart")
    subprocess.run(["sleep", "3"])
    dev("wait", "wait", "--timeout", "90", timeout=120)
    dev("state_restarted", "state")
    with open(os.path.join(out, "results.json"), "w") as f:
        json.dump(results, f, indent=2)


def png_size(path):
    with open(path, "rb") as f:
        head = f.read(24)
    if head[:8] != b"\x89PNG\r\n\x1a\n":
        return None
    return int.from_bytes(head[16:20], "big"), int.from_bytes(head[20:24], "big")


def state_of(r):
    try:
        return json.loads(r["out"])
    except (KeyError, ValueError, TypeError):
        return {}


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("image", nargs="?")
    ap.add_argument("--client", metavar="DIR", help=argparse.SUPPRESS)
    args = ap.parse_args()
    if args.client:
        client(args.client)
        return 0
    if not args.image:
        ap.error("IMAGE is needed")
    build_client()
    out = tempfile.mkdtemp(prefix="mio-test-dev-")
    script = f"host python3 {HERE}/test-dev.py --client {out}; sleep 6; keys left ret; sleep 6; keys left ret; wait-host"
    vm = subprocess.run([sys.executable, f"{HERE}/vm-shell.py", "--image", args.image, "--dev", "-q", "--timeout", "240", "--script", script, "true"], capture_output=True, text=True)
    try:
        with open(os.path.join(out, "results.json")) as f:
            r = json.load(f)
    except OSError:
        print(vm.stdout[-3000:], vm.stderr[-3000:])
        print("DEV FAIL: the client did not finish")
        return 1

    checks = [
        ("pairs after the code is confirmed", r["pair"]["rc"] == 0),
        ("remote control is switched on remotely", r["control"]["rc"] == 0),
        ("the app starts on Home", state_of(r["state"]).get("screen") == "Home"),
        ("tap by label works", r["tap"]["rc"] == 0),
        ("the tap opens Settings", state_of(r["state_after"]).get("screen") == "Settings"),
        ("the screenshot fills the 1920x1080 screen", r["shot"]["rc"] == 0 and png_size(os.path.join(out, "shot.png")) == (1920, 1080)),
        ("restart brings the app back", r["wait"]["rc"] == 0 and state_of(r["state_restarted"]).get("pid") not in (None, state_of(r["state"]).get("pid"))),
    ]
    rc = 0
    for name, ok in checks:
        print(f"DEV {'PASS' if ok else 'FAIL'}: {name}")
        rc = rc or (0 if ok else 1)
    if rc:
        for name, res in r.items():
            if res["rc"] != 0:
                print(f"  {name}: rc={res['rc']} {res['err'].strip()[-400:]}")
    return rc


if __name__ == "__main__":
    sys.exit(main())
