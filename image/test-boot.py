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
    out = os.path.join(tmp, "corrupt.qcow2")
    subprocess.run(["qemu-img", "create", "-q", "-f", "qcow2", "-b", os.path.abspath(image), "-F", "raw", out], check=True)
    dump = subprocess.run(["sfdisk", "-d", image], capture_output=True, text=True, check=True).stdout
    start = next(int(re.search(r"start=\s*(\d+)", l).group(1)) for l in dump.splitlines() if "root-a" in l or "img2" in l)
    base = start * 512
    with open(image, "rb") as f:
        f.seek(base + 40)
        used = int.from_bytes(f.read(8), "little")
    pattern = os.path.join(tmp, "damage.bin")
    with open(pattern, "wb") as f:
        f.write(bytes((i * 37 + 11) & 0xFF for i in range(8192)))
    writes = ["-c", f"write -q -s {pattern} {base + used - 8192} 8192"]
    if wipe_trailer:
        mib = 1 << 20
        writes += ["-c", f"write -q -z {base + ((used + mib - 1) // mib) * mib} 4096"]
    subprocess.run(["qemu-io", "-f", "qcow2", *writes, out], check=True)
    return out

def cpu_budget():
    return max(2, int(os.environ.get("ANIMEOS_VM_CPUS") or 0) or (os.cpu_count() or 4) // 2)

def run_suite(image):
    me = os.path.abspath(__file__)
    budget = cpu_budget()
    main_cpus, corrupt_cpus = str(max(2, budget - 2)), "1"
    print(f"[suite] {budget} CPUs for the VMs: {main_cpus} for the full boot, {corrupt_cpus} for each damaged-image boot")
    runs = [("boot, stick pulled", ["--cpus", main_cpus]), ("damaged root image", ["--corrupt", "end", "--cpus", corrupt_cpus]),
            ("damaged root image, no trailer", ["--corrupt", "end-no-trailer", "--cpus", corrupt_cpus])]
    procs = [(name, subprocess.Popen([sys.executable, me, image, *extra], stdout=subprocess.PIPE,
                                     stderr=subprocess.STDOUT, text=True)) for name, extra in runs]
    failed = []
    for name, p in procs:
        out, _ = p.communicate()
        print(f"[suite] ==== {name}")
        print(out, end="")
        if p.returncode != 0:
            failed.append(name)
    print("[suite] RESULT:", "PASS" if not failed else "FAIL (" + ", ".join(failed) + ")")
    return 1 if failed else 0

def pick_accel():
    if not os.access("/dev/kvm", os.W_OK):
        for module in ("kvm_amd", "kvm_intel"):
            subprocess.run(["modprobe", module], stderr=subprocess.DEVNULL)
        for _ in range(20):
            if os.access("/dev/kvm", os.W_OK):
                break
            time.sleep(0.05)
    if os.access("/dev/kvm", os.W_OK):
        return "kvm"
    print("[test] WARNING: no /dev/kvm, so QEMU emulates the CPU (TCG), about 3 times slower", file=sys.stderr)
    return "tcg"

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("image")
    ap.add_argument("--no-pull", action="store_true", help="do not unplug the stick")
    ap.add_argument("--memory", default="3G")
    ap.add_argument("--cpus", type=int, help="VM CPUs (default: half of this machine's threads)")
    ap.add_argument("--timeout", type=int, default=1200)
    ap.add_argument("--corrupt", choices=["end", "end-no-trailer"],
                    help="damage the end of the root image (squashfs tables) on a temporary copy and expect the "
                         "initramfs to explain what is wrong instead of a cryptic mount error")
    ap.add_argument("--suite", action="store_true", help="run the normal boot and both --corrupt checks in parallel")
    args = ap.parse_args()
    if args.suite:
        return run_suite(args.image)

    tmp = tempfile.mkdtemp(prefix="animeos-qemu-")
    serial_log = os.path.join(tmp, "serial.log")
    stick = f"if=none,id=stick,format=raw,file={args.image},snapshot=on"
    if args.corrupt:
        overlay = make_corrupt_copy(args.image, tmp, wipe_trailer=(args.corrupt == "end-no-trailer"))
        stick = f"if=none,id=stick,format=qcow2,file={overlay}"
        args.no_pull = True
    qmp_sock = os.path.join(tmp, "qmp.sock")
    code = f"{OVMF_DIR}/OVMF_CODE_4M.fd"
    vars_copy = os.path.join(tmp, "vars.fd")
    shutil.copy(f"{OVMF_DIR}/OVMF_VARS_4M.fd", vars_copy)

    accel = pick_accel()
    gpu = "virtio-gpu-pci,xres=1920,yres=1080"
    cmd = [
        "qemu-system-x86_64",
        "-machine", f"q35,accel={accel}",
        "-cpu", "host" if accel == "kvm" else "max", "-smp", str(args.cpus or cpu_budget()), "-m", args.memory,
        "-drive", f"if=pflash,format=raw,unit=0,file={code},readonly=on",
        "-drive", f"if=pflash,format=raw,unit=1,file={vars_copy}",
        "-device", "qemu-xhci,id=xhci",
        "-drive", stick,
        "-device", "usb-storage,bus=xhci.0,drive=stick,id=stickdev,bootindex=0",
        "-device", gpu,
        "-device", "usb-tablet",
        "-audiodev", "none,id=snd0", "-device", "intel-hda", "-device", "hda-duplex,audiodev=snd0",
        "-nic", "none",
        "-display", "none",
        "-serial", f"file:{serial_log}",
        "-qmp", f"unix:{qmp_sock},server,nowait",
    ]
    print(f"[test] {accel} accel; log: {serial_log}")
    qemu = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    results = {}
    try:
        q = qmp_connect(qmp_sock)
        started = time.time()
        pulled_at = None
        alive_after_pull = 0
        text = ""
        while time.time() - started < args.timeout:
            time.sleep(0.25)
            if qemu.poll() is not None:
                break
            try:
                with open(serial_log, "r", errors="replace") as f:
                    text = f.read()
            except FileNotFoundError:
                continue
            for m in re.finditer(r"ANIMEOS: (\S+) ?(.*)", text):
                results.setdefault(m.group(1), m.group(2).strip())
            if not args.no_pull and pulled_at is None and "BOOT_OK" in results:
                print("[test] hot-unplugging the USB stick")
                r = qmp(q, "device_del", id="stickdev")
                if "error" in r:
                    print("[test] device_del failed:", r["error"])
                pulled_at = len(text)
            if pulled_at is not None:
                alive_after_pull = len(re.findall(r"ANIMEOS: ALIVE \d+ ", text[pulled_at:]))
            if "TEST_DONE" in results:
                break
            if args.corrupt and re.search(r"animeos: CHECK: (checksum MISMATCH|no checksum trailer|the root image on the stick is intact)", text):
                break
        if not results:
            shot = serial_log + ".ppm"
            qmp(q, "screendump", filename=shot)
            print(f"[test] no output on serial; screen saved to {shot}")
        if "TEST_DONE" in results:
            try:
                qemu.wait(timeout=10)
            except subprocess.TimeoutExpired:
                pass
        else:
            time.sleep(0.5)
        with open(serial_log, "r", errors="replace") as f:
            text = f.read()
    finally:
        powered_off = qemu.poll() is not None
        if not powered_off:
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
    check("audio: PipeWire socket up", results.get("AUDIO_SOCKET") == "ok", results.get("AUDIO_SOCKET", ""))
    check("audio: PipeWire sees a sound card (sink)", int(results.get("AUDIO_SINKS", "0") or 0) >= 1, results.get("AUDIO_SINKS", ""))
    if "PLAYER_START" in results:
        check("player: wayland display handed to mpv", "wayland" in results.get("PLAYER_DISPLAY", ""), results.get("PLAYER_DISPLAY", ""))
        check("player: selftest finished and passed", results.get("PLAYER_VERDICT", "") == "selftest PASS", results.get("PLAYER_VERDICT", ""))
        print(f"[test] info  QEMU/TCG cannot judge speed: no GPU, software GL in an emulated CPU. Idle CPU and draw rate are checked on the laptop and natively under cage in WSL, not here.")
        print(f"[test] info  {results.get('PLAYER_HWDEC', '')}")
    sb_on = "enabled" in results.get("SECUREBOOT", "").lower()
    check("secure boot off, as the test VM is set up", not sb_on, results.get("SECUREBOOT", ""))
    if not args.no_pull:
        check("kept running after the stick was pulled", alive_after_pull >= 3, f"({alive_after_pull} ALIVE lines after unplug)")
        check("stick really gone from the guest", re.search(r"ALIVE \d+ stick=no", text) is not None)
        check("no I/O errors after unplug", not re.search(r"I/O error|Buffer I/O|squashfs.*error", text, re.I))
    check("clean power-off", "TEST_DONE" in results and powered_off)

    shutil.rmtree(tmp, ignore_errors=True) if not failures else print(f"[test] serial log kept: {serial_log}")
    print("[test] RESULT:", "PASS" if not failures else "FAIL (" + ", ".join(failures) + ")")
    return 1 if failures else 0

if __name__ == "__main__":
    sys.exit(main())
