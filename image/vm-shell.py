#!/usr/bin/env python3
"""Boot the test image in QEMU and run shell commands on it over the serial console, for debugging.

Fast because it skips what a debug run does not need: the kernel is booted directly (no UEFI, no GRUB), the root runs
from the stick instead of being copied to RAM first (unless --copy), and files changed since the last build are put on
top of the root at boot instead of rebuilding the image. They go in a cpio appended to the initramfs, which the
initramfs copies over the root (see scripts/mio). That covers everything under image/mkosi.extra except the
initramfs itself, and with --app the freshly built player and mio-devd binaries.

    python3 image/vm-shell.py 'systemctl is-active getty@tty1' 'journalctl -b -u getty@tty1 | tail -3'
    python3 image/vm-shell.py --entry player --wait-for PLAYER_RESULT --screenshot /tmp/shot.png 'cat /run/mio/selftest.log'
"""
import argparse
import json
import os
import re
import socket
import subprocess
import sys
import tempfile
import time

from qemu_common import Qmp, cpu_budget, pick_accel, qmp

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXTRA = os.path.join(REPO, "image", "mkosi.extra")
DEV_OVERLAY = os.path.join(REPO, "image", "dev-overlay")
WORK = os.environ.get("WORK", "/var/tmp/mio-build")
DEFAULT_IMAGE = f"{WORK}/out/mio-{os.environ.get('VERSION', '0.0.0')}-test.img"
ENTRIES = {"console": "console only", "player": "player test", "prod": "Mio"}
ANSI = re.compile(rb"\x1b\[[0-9;?]*[a-zA-Z]|\x1b[()][0-9A-Za-z]|\r")


SCREEN = (1920, 1080)


def esp_file(image, name, dest):
    subprocess.run(["mcopy", "-n", "-i", f"{image}@@1M", f"::{name}", dest], check=True)


def kernel_cmdline(grub_cfg, entry):
    text = open(grub_cfg).read()
    for m in re.finditer(r'menuentry "([^"]*)" \{(.*?)\n\}', text, re.S):
        title = m.group(1).lower()
        if title == "mio" if entry == "prod" else ENTRIES[entry].lower() in title:
            line = re.search(r"^\s*linux\s+\S+\s+(.*)$", m.group(2), re.M).group(1)
            line = line.replace("${slot_args}", "").replace("${root_arg}", "").replace("${slot}", "a")
            return " ".join(a for a in line.split() if a != "mio.test=poweroff")
    raise SystemExit(f"no '{ENTRIES[entry]}' entry in the image's grub.cfg")


def cpio(files):
    out, ino = bytearray(), 1

    def add(name, mode, data=b""):
        nonlocal ino
        name_b = name.encode() + b"\0"
        fields = [ino, mode, 0, 0, 2 if mode & 0o040000 else 1, int(time.time()), len(data), 0, 0, 0, 0, len(name_b), 0]
        out.extend(b"070701" + b"".join(b"%08X" % f for f in fields) + name_b)
        out.extend(b"\0" * (-len(out) % 4))
        out.extend(data)
        out.extend(b"\0" * (-len(out) % 4))
        ino += 1

    dirs = {"mio-dev"}
    for path in files:
        parts = ("mio-dev/" + path.strip("/")).split("/")[:-1]
        dirs.update("/".join(parts[:i]) for i in range(1, len(parts) + 1))
    for d in sorted(dirs):
        add(d, 0o040755)
    for path, (data, mode) in sorted(files.items()):
        add("mio-dev/" + path.strip("/"), 0o100000 | mode, data)
    add("TRAILER!!!", 0)
    return bytes(out)


def dev_overlay_files():
    files = {}
    for top, _, names in os.walk(DEV_OVERLAY):
        for n in names:
            local = os.path.join(top, n)
            rel = os.path.relpath(local, DEV_OVERLAY).replace(os.sep, "/")
            files[rel] = (open(local, "rb").read(), 0o644)
    return files


def changed_extra_files(since, everything):
    files, skipped = {}, []
    for top, _, names in os.walk(EXTRA):
        for n in names:
            local = os.path.join(top, n)
            rel = os.path.relpath(local, EXTRA).replace(os.sep, "/")
            if not everything and os.path.getmtime(local) <= since:
                continue
            if rel.startswith("etc/initramfs-tools/"):
                skipped.append(rel)
                continue
            mode = 0o755 if rel.startswith("usr/local/bin/") else 0o644
            files[rel] = (open(local, "rb").read(), mode)
    return files, skipped


DEV_PORT = int(os.environ.get("MIO_DEV_PORT", "17878"))
DEV_UUID = "55630107-a83b-4036-87cf-8ae854b2c2e0"
DEV_RUN = """#!/bin/sh
if ! mountpoint -q /run/mio/stick; then
    /usr/local/bin/mio-data || exit 1
fi
if ! mountpoint -q /run/mio/stick || [ ! -s /run/mio/stick/mio/install-salt ]; then
    echo "developer VM needs a mounted data partition"
    exit 1
fi
export XDG_RUNTIME_DIR=/run/user/0 LIBSEAT_BACKEND=builtin WLR_DRM_NO_ATOMIC=1
mkdir -p /run/user/0 /run/mio && chmod 700 /run/user/0
(while :; do if [ -e /root/onboarding ]; then unset MIO_SKIP_ONBOARDING; sed -i -E 's/"onboard(ed|ing_step)":"[^"]*",?//g; s/,}/}/g' /root/d/store.json; else export MIO_SKIP_ONBOARDING=1; fi; /usr/bin/cage -d -s -- /usr/bin/mio --data /root/d >> /run/mio/player.log 2>&1; rc=$?; echo "MIO: PLAYER_EXIT rc=$rc" >> /run/mio/player.log; [ "$rc" = 0 ] && break; sleep 1; done) &
"""
def dev_files(onboarding):
    settings = {"developer_mode": "on"}
    seed = os.environ.get("MIO_DEV_SEED")
    if seed:
        with open(seed) as f:
            settings.update(json.load(f))
    store = json.dumps({"watch": [], "folders": [], "settings": settings}).encode()
    return {
        "root/run-app.sh": (DEV_RUN.encode(), 0o755),
        "root/d/store.json": (store, 0o644),
        **({"root/onboarding": (b"", 0o644)} if onboarding else {}),
    }


def build_app():
    prebuilt = os.environ.get("MIO_APP_BIN")
    if prebuilt:
        folder = os.path.dirname(prebuilt)
        return {"mio": open(prebuilt, "rb").read(), "mio-devd": open(os.path.join(folder, "mio-devd"), "rb").read()}
    env = dict(os.environ, CARGO_TARGET_DIR=f"{WORK}/target", PATH=os.path.expanduser("~/.cargo/bin") + ":" + os.environ["PATH"])
    subprocess.run([sys.executable, f"{REPO}/image/cargo-build.py", "--release", "--manifest-path", f"{REPO}/Cargo.toml", "-p", "mio-os", "-p", "mio-devd"], env=env, check=True)
    return {name: open(f"{WORK}/target/release/{name}", "rb").read() for name in ("mio", "mio-devd")}


class Serial:
    def __init__(self, path, log):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(path)
        self.sock.settimeout(0.2)
        self.buf = b""
        self.log = open(log, "wb")

    def pump(self):
        try:
            data = self.sock.recv(65536)
        except socket.timeout:
            return
        if data:
            self.buf += data
            self.log.write(data)
            self.log.flush()

    def wait_for(self, pattern, seconds, start=0):
        end = time.time() + seconds
        while time.time() < end:
            m = re.search(pattern, self.buf[start:])
            if m:
                return start + m.end()
            self.pump()
        return None

    def run(self, command, seconds):
        token = f"@@vm-shell-{time.time_ns()}@@"
        mark = len(self.buf)
        self.sock.sendall(f"{command}; printf '\\n%s %s\\n' '{token[:6]}''{token[6:]}' \"$?\"\n".encode())
        end = self.wait_for(re.escape(token.encode()) + rb" (\d+)", seconds, mark)
        if end is None:
            return None, ANSI.sub(b"", self.buf[mark:]).decode(errors="replace")
        body = self.buf[mark:end]
        rc = int(re.search(rb" (\d+)$", body).group(1))
        body = ANSI.sub(b"", body[: body.rfind(token.encode())]).decode(errors="replace")
        return rc, re.sub(r"^root@mio[^\n]*# ?$\n?", "", body, flags=re.M).strip("\n")


QCODES = {" ": "spc", "\n": "ret", "-": "minus", "=": "equal", ".": "dot", ",": "comma", "/": "slash", ";": "semicolon"}


def type_keys(text):
    presses = []
    for ch in text:
        if ch.isalpha() and ch.isascii():
            keys = [ch.lower()] + (["shift"] if ch.isupper() else [])
        elif ch.isdigit():
            keys = [ch]
        elif ch in QCODES:
            keys = [QCODES[ch]]
        else:
            raise SystemExit(f"cannot type {ch!r}")
        presses.append([{"type": "qcode", "data": k} for k in keys])
    return presses


def run_script(script, qmp_sock, serial, tmp):
    hosts = []
    rc = 0
    for step in (s.strip() for s in script.split(";")):
        if not step:
            continue
        verb, _, rest = step.partition(" ")
        if verb == "host":
            print(f"[vm] host: {rest}")
            hosts.append(subprocess.Popen(rest, shell=True, cwd=REPO))
        elif verb == "wait-host":
            for h in hosts:
                status = h.wait()
                if status:
                    print(f"[vm] host command failed ({status}): {h.args}")
                    rc = rc or 1
            hosts.clear()
        elif verb == "sleep":
            time.sleep(float(rest))
        elif verb == "keys":
            for chord in rest.split():
                qmp(qmp_sock, ("send-key", {"keys": [{"type": "qcode", "data": k} for k in chord.split("-")]}))
                time.sleep(0.4)
        elif verb == "type":
            for keys in type_keys(rest):
                qmp(qmp_sock, ("send-key", {"keys": keys}))
                time.sleep(0.15)
        elif verb == "click":
            x, y = (int(v) for v in rest.split())
            move = [{"type": "abs", "data": {"axis": "x", "value": x * 32767 // (SCREEN[0] - 1)}},
                    {"type": "abs", "data": {"axis": "y", "value": y * 32767 // (SCREEN[1] - 1)}}]
            qmp(qmp_sock, ("input-send-event", {"events": move}))
            time.sleep(0.1)
            for down in (True, False):
                qmp(qmp_sock, ("input-send-event", {"events": [{"type": "btn", "data": {"button": "left", "down": down}}]}))
                time.sleep(0.08)
            time.sleep(0.4)
        elif verb == "unplug":
            Qmp.unplug(qmp_sock, "stickdev")
        elif verb == "plug":
            print("[vm] plug:", qmp(qmp_sock, ("device_add", {"driver": "usb-storage", "bus": "xhci.0", "drive": "stick", "id": "stickdev"}))[0])
        elif verb == "disk-unplug":
            Qmp.unplug(qmp_sock, f"extradev{int(rest or 0)}")
        elif verb == "disk-plug":
            n = int(rest or 0)
            print("[vm] disk plug:", qmp(qmp_sock, ("device_add", {"driver": "usb-storage", "bus": "xhci.0", "drive": f"extra{n}", "id": f"extradev{n}"}))[0])
        elif verb == "audio-plug":
            print("[vm] audio plug:", qmp(qmp_sock, ("device_add", {"driver": "usb-audio", "bus": "xhci.0", "audiodev": "snd0", "id": "usbaudio"}))[0])
        elif verb == "audio-unplug":
            print("[vm] audio unplug:", qmp(qmp_sock, ("device_del", {"id": "usbaudio"}))[0])
        elif verb == "shot":
            ppm = os.path.join(tmp, "screen.ppm")
            qmp(qmp_sock, ("screendump", {"filename": ppm}))
            subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", ppm, rest], check=True)
            print(f"[vm] screen saved to {rest}")
        elif verb == "sh":
            print(f"$ {rest}")
            code, out = serial.run(rest, 60)
            print(out or "")
        else:
            raise SystemExit(f"unknown script step: {step}")
    return rc


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("commands", nargs="*", help="shell commands, run one after another as root")
    ap.add_argument("--image", default=DEFAULT_IMAGE)
    ap.add_argument("--entry", choices=ENTRIES, default="console", help="boot menu entry to take the kernel command line from")
    ap.add_argument("--append", default="", help="extra kernel command line arguments")
    ap.add_argument("--all-extra", action="store_true", help="put all of image/mkosi.extra on top, not only files changed since the build")
    ap.add_argument("--no-extra", action="store_true", help="boot the image as built")
    ap.add_argument("--app", action="store_true", help="build the player and mio-devd (cargo, release) and use them as /usr/bin/mio and /usr/bin/mio-devd")
    ap.add_argument("--file", action="append", default=[], metavar="LOCAL:REMOTE", help="also put this file on the root")
    ap.add_argument("--wait-for", metavar="REGEX", help="before the commands, wait until this appears on the serial console")
    ap.add_argument("--disk-mib", type=int, help="make the stick this big (MiB), so the first boot has room to create the data partition")
    ap.add_argument("--keep", metavar="FILE", help="keep the stick's changes in this qcow2 file between runs (made with --disk-mib on first use)")
    ap.add_argument("--script", metavar="STEPS", help="after boot, run steps separated by semicolons: sleep N; keys ret down shift-a; click X Y; type TEXT; shot FILE.png; sh COMMAND; host COMMAND (on this machine, in the background); wait-host; plug; unplug; disk-plug N; disk-unplug N (a --plug-disk drive); audio-plug; audio-unplug")
    ap.add_argument("--pull", action="store_true", help="unplug the USB stick before the commands (implies --copy)")
    ap.add_argument("--copy", action="store_true", help="copy the root image to RAM as on a real boot (about 5 s); without it the root runs from the stick (mio.nocopy)")
    ap.add_argument("--screenshot", metavar="PNG", help="save the screen after the commands")
    ap.add_argument("--boot-shot", action="append", default=[], metavar="SECONDS:PNG", help="save the screen this long after QEMU starts, during the boot (the splash); repeatable")
    ap.add_argument("--timeout", type=int, default=120, help="seconds for the boot, --wait-for and each command")
    ap.add_argument("--memory", default="3G")
    ap.add_argument("--size", default="1920x1080", metavar="WxH")
    ap.add_argument("--outputs", type=int, default=1, metavar="N", help="give the VM N screens of --size each (up to 8)")
    ap.add_argument("--boot-key", action="append", default=[], metavar="SECONDS:KEY", help="press this key this long after QEMU starts")
    ap.add_argument("--boot-unplug", type=float, metavar="SECONDS", help="unplug the USB stick this long after QEMU starts")
    ap.add_argument("--dev", action="store_true", help=f"developer mode: start the app with developer mode on, a wired network and this machine's port {DEV_PORT} forwarded to devd (MIO_DEV_PORT changes it); drive it with `cargo x dev --host 127.0.0.1:{DEV_PORT}` from --script host steps")
    ap.add_argument("--onboarding", action="store_true", help="with --dev: start the app with onboarding from the welcome screen while /root/onboarding exists (touch or remove it, then restart)")
    ap.add_argument("--net", action="store_true", help="a wired network (QEMU user networking): the guest reaches this machine at 10.0.2.2")
    ap.add_argument("--forward", action="append", default=[], metavar="HOST:GUEST", help="with --net: forward this machine's TCP port HOST to the guest's port GUEST")
    ap.add_argument("--plug-disk", action="append", default=[], metavar="FILE", help="attach this raw image as a second USB disk, as the host's own drive")
    ap.add_argument("--cpus", type=int, help="VM CPUs (default: half of this machine's threads)")
    ap.add_argument("-q", "--quiet", action="store_true", help="do not print the MIO boot lines")
    ap.add_argument("--stay", action="store_true", help="keep the VM running after the commands until Ctrl+C (with --dev: drive it from this PC with `cargo x dev --host vm`)")
    args = ap.parse_args()
    global SCREEN
    SCREEN = tuple(int(v) for v in args.size.split("x"))

    t0 = time.time()
    if not os.path.exists(args.image):
        raise SystemExit(f"{args.image} not found: build it with 'bash image/build.sh --fast --with-test-image'")
    tmp = tempfile.mkdtemp(prefix="vm-shell-", dir="/tmp")
    serial_log = os.path.join(tmp, "serial.log")

    kernel, initrd, grub_cfg, grubenv = (os.path.join(tmp, n) for n in ("vmlinuz", "initrd.img", "grub.cfg", "grubenv"))
    esp_file(args.image, "EFI/debian/grubenv", grubenv)
    kernel_id = re.search(r"^a_k=(\S+)$", open(grubenv).read(), re.M).group(1)
    esp_file(args.image, f"k/{kernel_id}/vmlinuz", kernel)
    esp_file(args.image, f"k/{kernel_id}/initrd.img", initrd)
    esp_file(args.image, "EFI/debian/grub.cfg", grub_cfg)
    cmdline = kernel_cmdline(grub_cfg, args.entry)
    if "console=ttyS0" not in cmdline:
        cmdline += " console=ttyS0,115200"
    if "forward_to_console" not in cmdline:
        cmdline += " systemd.journald.forward_to_console=1"
    if not (args.copy or args.pull):
        cmdline += " mio.nocopy"
    cmdline = f"{cmdline} {args.append}".strip()

    files = dev_overlay_files()
    if not args.no_extra:
        extra, skipped = changed_extra_files(os.path.getmtime(args.image), args.all_extra)
        files.update(extra)
        for rel in skipped:
            print(f"[vm] NOT applied (needs an image rebuild): {rel}")
    if args.app:
        for name, data in build_app().items():
            files[f"usr/bin/{name}"] = (data, 0o755)
    if args.dev:
        args.net = True
        args.forward.append(f"{DEV_PORT}:7878")
        if args.disk_mib is None:
            args.disk_mib = max(2048, (os.path.getsize(args.image) >> 20) + 512)
        files.update(dev_files(args.onboarding))
    for spec in args.file:
        local, remote = spec.rsplit(":", 1)
        files[remote] = (open(local, "rb").read(), 0o755 if os.access(local, os.X_OK) or "/bin/" in remote else 0o644)
    if files:
        with open(initrd, "ab") as f:
            f.write(b"\0" * (-f.tell() % 4))
            f.write(cpio(files))
        print(f"[vm] on top of the image: {', '.join(sorted(files))}")

    if args.outputs > 1:
        cmdline += "".join(f" video=Virtual-{n}:{SCREEN[0]}x{SCREEN[1]}e" for n in range(2, args.outputs + 1))

    serial_sock, qmp_sock = os.path.join(tmp, "serial.sock"), os.path.join(tmp, "qmp.sock")
    drive = f"if=none,id=stick,format=raw,file={args.image},snapshot=on"
    blockdev = False
    if args.disk_mib or args.keep:
        overlay = args.keep or os.path.join(tmp, "stick.qcow2")
        if not os.path.exists(overlay):
            size = f"{args.disk_mib}M" if args.disk_mib else []
            subprocess.run(["qemu-img", "create", "-q", "-f", "qcow2", "-b", os.path.abspath(args.image), "-F", "raw", overlay] + ([size] if size else []), check=True)
        drive = f"driver=qcow2,node-name=stick,file.driver=file,file.filename={overlay}"
        blockdev = True
    accel = pick_accel("vm")
    extra_disks = []
    for i, disk in enumerate(args.plug_disk):
        layer = os.path.join(tmp, f"extra{i}.qcow2")
        subprocess.run(["qemu-img", "create", "-q", "-f", "qcow2", "-b", os.path.abspath(disk), "-F", "raw", layer], check=True)
        extra_disks += ["-blockdev", f"driver=qcow2,node-name=extra{i},file.driver=file,file.filename={layer}", "-device", f"usb-storage,bus=xhci.0,drive=extra{i},id=extradev{i}"]
    cmd = [
        "qemu-system-x86_64", "-machine", f"q35,accel={accel}", "-cpu", "host" if accel == "kvm" else "max",
        *(["-uuid", DEV_UUID] if args.dev else []),
        "-smp", str(args.cpus or cpu_budget()), "-m", args.memory,
        "-kernel", kernel, "-initrd", initrd, "-append", cmdline,
        "-device", "qemu-xhci,id=xhci",
        "-blockdev" if blockdev else "-drive", drive,
        "-device", "usb-storage,bus=xhci.0,drive=stick,id=stickdev",
        *extra_disks,
        "-vga", "none", "-device", f"virtio-gpu-pci,xres={SCREEN[0]},yres={SCREEN[1]},max_outputs={args.outputs}", "-device", "usb-tablet",
        "-audiodev", "none,id=snd0", "-device", "intel-hda", "-device", "hda-duplex,audiodev=snd0",
        "-nic", "user,model=virtio-net-pci" + "".join(f",hostfwd=tcp:127.0.0.1:{f.replace(':', '-:')}" for f in args.forward) if args.net else "none", "-display", "none",
        "-serial", f"unix:{serial_sock},server=on,wait=off", "-qmp", f"unix:{qmp_sock},server=on,wait=off",
    ]
    print(f"[vm] {accel}, entry '{args.entry}': {cmdline}")
    qemu = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    if args.boot_unplug is not None:
        import threading

        threading.Timer(args.boot_unplug, lambda: print("[vm] unplug during boot:", qmp(qmp_sock, ("device_del", {"id": "stickdev"}))[0])).start()
    if args.boot_key:
        import threading

        for spec in args.boot_key:
            at, key = spec.split(":", 1)
            threading.Timer(float(at), lambda key=key: print("[vm] key during boot:", key, qmp(qmp_sock, ("send-key", {"keys": [{"type": "qcode", "data": key}]})))).start()
    if args.boot_shot:
        import threading

        def boot_shots(started):
            for spec in sorted(args.boot_shot, key=lambda s: float(s.split(":", 1)[0])):
                at, png = spec.split(":", 1)
                time.sleep(max(0.0, started + float(at) - time.time()))
                ppm = os.path.join(tmp, f"boot-{at}.ppm")
                qmp(qmp_sock, ("screendump", {"filename": ppm}))
                subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", ppm, png], check=False)
                print(f"[vm] boot screen at {at} s saved to {png}")

        threading.Thread(target=boot_shots, args=(time.time(),), daemon=True).start()
    rc = 0
    try:
        serial = None
        for _ in range(100):
            if qemu.poll() is not None:
                raise SystemExit("qemu exited: " + qemu.stderr.read().decode(errors="replace"))
            try:
                serial = Serial(serial_sock, serial_log)
                break
            except OSError:
                time.sleep(0.05)
        if serial is None:
            raise SystemExit("no serial socket")

        if serial.wait_for(rb"root@mio[^\n]*# ", args.timeout) is None:
            print(ANSI.sub(b"", serial.buf[-3000:]).decode(errors="replace"))
            raise SystemExit(f"[vm] no root shell on the serial console after {args.timeout} s; log: {serial_log}")
        print(f"[vm] root shell after {time.time() - t0:.1f} s")
        serial.run("stty -echo; dmesg -n 1", 10)
        if args.wait_for and serial.wait_for(args.wait_for.encode(), args.timeout) is None:
            print(f"[vm] '{args.wait_for}' did not appear within {args.timeout} s")
            rc = 1
        if not args.quiet:
            text = ANSI.sub(b"", serial.buf).decode(errors="replace")
            text = re.sub(r"(?<=[^\r\n])(?:\[\s*\d+\.\d+\](?:(?!(?:MIO|mio): )[^\r\n])*\r?\n)+", "", text)
            for line in re.findall(r"(?:MIO|mio): .*", text):
                print("   ", re.sub(r"^.*?(MIO|mio): ", r"\1: ", line))
        if args.pull:
            print("[vm] unplugging the USB stick:", qmp(qmp_sock, ("device_del", {"id": "stickdev"}))[0])
            time.sleep(1)

        if args.dev:
            code, out = serial.run(
                "sh /root/run-app.sh && { for i in $(seq 120); do [ -S /run/mio/devd.sock ] && break; sleep 0.5; done;"
                " [ -S /run/mio/devd.sock ]; }", args.timeout)
            if code != 0:
                print(out)
                print(f"[vm] devd did not start; serial log: {serial_log}")
                return 1
            print("[vm] the app and devd are up")
            time.sleep(2)

        if args.script:
            rc |= run_script(args.script, qmp_sock, serial, tmp)

        for command in args.commands:
            print(f"$ {command}")
            code, out = serial.run(command, args.timeout)
            if out:
                print(out)
            if code is None:
                print(f"[vm] timed out after {args.timeout} s")
                rc = 1
                break
            if code != 0:
                print(f"[vm] exit status {code}")
                rc = rc or code

        if args.screenshot:
            ppm = os.path.join(tmp, "screen.ppm")
            qmp(qmp_sock, ("screendump", {"filename": ppm}))
            subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", ppm, args.screenshot], check=True)
            print(f"[vm] screen saved to {args.screenshot}")

        if args.stay:
            hint = "cargo x dev --host vm state" if args.dev else "the serial log"
            print(f"[vm] running until stopped (Ctrl+C); try: {hint}", flush=True)
            while qemu.poll() is None:
                serial.pump()
                time.sleep(0.5)
    finally:
        qemu.kill()
        qemu.wait()
        for n in ("vmlinuz", "initrd.img", "grubenv"):
            os.remove(os.path.join(tmp, n))
    print(f"[vm] done in {time.time() - t0:.1f} s; serial log: {serial_log}")
    return rc


if __name__ == "__main__":
    sys.exit(main())
