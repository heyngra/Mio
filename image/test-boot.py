#!/usr/bin/env python3
import argparse
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time

OVMF_DIR = "/usr/share/OVMF"

def qmp_connect(path, timeout=30):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            s = socket.socket(socket.AF_UNIX)
            s.connect(path)
            f = s.makefile("rw")
            f.readline()
            f.write(json.dumps({"execute": "qmp_capabilities"}) + "\n")
            f.flush()
            f.readline()
            return f
        except OSError:
            time.sleep(0.5)
    raise RuntimeError("could not connect to QMP")

def qmp(f, cmd, **args):
    f.write(json.dumps({"execute": cmd, "arguments": args}) + "\n")
    f.flush()
    while True:
        line = json.loads(f.readline())
        if "return" in line or "error" in line:
            return line

def make_corrupt_copy(image, tmp, wipe_trailer):
    out = os.path.join(tmp, "corrupt.img")
    shutil.copyfile(image, out)
    dump = subprocess.run(["sfdisk", "-d", out], capture_output=True, text=True, check=True).stdout
    start = next(int(re.search(r"start=\s*(\d+)", l).group(1)) for l in dump.splitlines() if "root-a" in l or "img2" in l)
    base = start * 512
    with open(out, "r+b") as f:
        f.seek(base + 40)
        used = int.from_bytes(f.read(8), "little")
        f.seek(base + used - 8192)
        f.write(bytes((i * 37 + 11) & 0xFF for i in range(8192)))
        if wipe_trailer:
            mib = 1 << 20
            f.seek(base + ((used + mib - 1) // mib) * mib)
            f.write(bytes(4096))
    return out

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("image")
    group = ap.add_mutually_exclusive_group()
    group.add_argument("--secure-boot", dest="sb", action="store_true", default=True)
    group.add_argument("--no-secure-boot", dest="sb", action="store_false")
    ap.add_argument("--no-pull", action="store_true", help="do not unplug the stick")
    ap.add_argument("--memory", default="3G")
    ap.add_argument("--timeout", type=int, default=1200)
    ap.add_argument("--corrupt", choices=["end", "end-no-trailer"],
                    help="damage the end of the root image (squashfs tables) on a temporary copy and expect the "
                         "initramfs to explain what is wrong instead of a cryptic mount error")
    args = ap.parse_args()

    tmp = tempfile.mkdtemp(prefix="animeos-qemu-")
    serial_log = os.path.join(tmp, "serial.log")
    if args.corrupt:
        args.image = make_corrupt_copy(args.image, tmp, wipe_trailer=(args.corrupt == "end-no-trailer"))
        args.no_pull = True
    qmp_sock = os.path.join(tmp, "qmp.sock")
    code = f"{OVMF_DIR}/OVMF_CODE_4M.secboot.fd" if args.sb else f"{OVMF_DIR}/OVMF_CODE_4M.fd"
    vars_src = f"{OVMF_DIR}/OVMF_VARS_4M.ms.fd" if args.sb else f"{OVMF_DIR}/OVMF_VARS_4M.fd"
    vars_copy = os.path.join(tmp, "vars.fd")
    shutil.copy(vars_src, vars_copy)

    accel = os.environ.get("ANIMEOS_QEMU_ACCEL") or ("kvm" if os.access("/dev/kvm", os.W_OK) else "tcg")
    gpu = "virtio-gpu-pci,xres=1920,yres=1080"
    cmd = [
        "qemu-system-x86_64",
        "-machine", f"q35,smm=on,accel={accel}",
        "-cpu", "max", "-smp", "2", "-m", args.memory,
        "-global", "driver=cfi.pflash01,property=secure,value=on",
        "-drive", f"if=pflash,format=raw,unit=0,file={code},readonly=on",
        "-drive", f"if=pflash,format=raw,unit=1,file={vars_copy}",
        "-device", "qemu-xhci,id=xhci",
        "-drive", f"if=none,id=stick,format=raw,file={args.image},snapshot=on",
        "-device", "usb-storage,bus=xhci.0,drive=stick,id=stickdev,bootindex=0",
        "-device", gpu,
        "-device", "usb-tablet",
        "-nic", "none",
        "-display", "none",
        "-serial", f"file:{serial_log}",
        "-qmp", f"unix:{qmp_sock},server,nowait",
    ]
    print(f"[test] {accel} accel, secure boot {'on' if args.sb else 'off'}; log: {serial_log}")
    qemu = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    results = {}
    try:
        q = qmp_connect(qmp_sock)
        started = time.time()
        pulled = False
        pulled_at_alive = None
        alive_after_pull = 0
        seen = 0
        text = ""
        while time.time() - started < args.timeout:
            time.sleep(1)
            if qemu.poll() is not None:
                break
            try:
                with open(serial_log, "r", errors="replace") as f:
                    text = f.read()
            except FileNotFoundError:
                continue
            for m in re.finditer(r"ANIMEOS: (\S+) ?(.*)", text):
                results.setdefault(m.group(1), m.group(2).strip())
            alive = [int(x) for x in re.findall(r"ANIMEOS: ALIVE (\d+) ", text)]
            if not args.no_pull and not pulled and alive and alive[-1] >= 2:
                print("[test] hot-unplugging the USB stick")
                r = qmp(q, "device_del", id="stickdev")
                if "error" in r:
                    print("[test] device_del failed:", r["error"])
                pulled, pulled_at_alive = True, alive[-1]
            if pulled:
                alive_after_pull = sum(1 for a in alive if a > pulled_at_alive)
            if "TEST_DONE" in results:
                break
            if args.corrupt and re.search(r"animeos: CHECK: (checksum MISMATCH|no checksum trailer|the root image on the stick is intact)", text):
                break
        if not results:
            shot = serial_log + ".ppm"
            qmp(q, "screendump", filename=shot)
            print(f"[test] no output on serial; screen saved to {shot}")
        time.sleep(2)
        with open(serial_log, "r", errors="replace") as f:
            text = f.read()
    finally:
        if qemu.poll() is None:
            qemu.kill()
        qemu.wait()

    failures = []
    if args.corrupt:
        want = "checksum MISMATCH" if args.corrupt == "end" else "no checksum trailer"
        lines = re.findall(r"animeos: .*", text)
        for line in lines:
            print("   ", line)
        ok = want in text
        print(f"[test] {'PASS' if ok else 'FAIL'}  damaged image is diagnosed as '{want}'")
        shutil.rmtree(tmp, ignore_errors=True) if ok else print(f"[test] serial log kept: {serial_log}")
        print("[test] RESULT:", "PASS" if ok else "FAIL")
        return 0 if ok else 1

    def check(name, ok, detail=""):
        print(f"[test] {'PASS' if ok else 'FAIL'}  {name} {detail}")
        if not ok:
            failures.append(name)

    for line in re.findall(r"ANIMEOS: .*", text):
        print("   ", line)
    check("booted to userspace", "BOOT_OK" in results)
    check("root image copied to RAM", results.get("BOOT_MODE") == "ram", results.get("BOOT_MODE", ""))
    check("console login possible (login binary, PAM, root unlocked)", results.get("LOGIN", "") == "bin=ok pam=ok root_pw=unlockable", results.get("LOGIN", ""))
    check("device firmware installed (iwlwifi, i915)", "iwlwifi=ok i915=ok" in results.get("FIRMWARE", ""), results.get("FIRMWARE", ""))
    check("root is an overlay", results.get("ROOT_FS", "").startswith("overlay"), results.get("ROOT_FS", ""))
    if "PLAYER_START" in results:
        check("player: wayland display handed to mpv", "wayland" in results.get("PLAYER_DISPLAY", ""), results.get("PLAYER_DISPLAY", ""))
        check("player: selftest finished and passed", results.get("PLAYER_VERDICT", "") == "selftest PASS", results.get("PLAYER_VERDICT", ""))
        print(f"[test] info  QEMU/TCG cannot judge speed: no GPU, software GL in an emulated CPU. Idle CPU and draw rate are checked on the laptop and natively under cage in WSL, not here.")
        print(f"[test] info  {results.get('PLAYER_HWDEC', '')}")
    sb_on = "enabled" in results.get("SECUREBOOT", "").lower()
    check("secure boot state matches the VM", sb_on == args.sb, results.get("SECUREBOOT", ""))
    if args.sb:
        check("kernel lockdown active", "[integrity]" in results.get("LOCKDOWN", "") or "[confidentiality]" in results.get("LOCKDOWN", ""), results.get("LOCKDOWN", ""))
    if not args.no_pull:
        check("kept running after the stick was pulled", alive_after_pull >= 3, f"({alive_after_pull} ALIVE lines after unplug)")
        check("stick really gone from the guest", re.search(r"ALIVE \d+ stick=no", text) is not None)
        check("no I/O errors after unplug", not re.search(r"I/O error|Buffer I/O|squashfs.*error", text, re.I))
    check("clean power-off", "TEST_DONE" in results)

    shutil.rmtree(tmp, ignore_errors=True) if not failures else print(f"[test] serial log kept: {serial_log}")
    print("[test] RESULT:", "PASS" if not failures else "FAIL (" + ", ".join(failures) + ")")
    return 1 if failures else 0

if __name__ == "__main__":
    sys.exit(main())
