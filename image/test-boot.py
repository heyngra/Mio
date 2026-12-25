#!/usr/bin/env python3
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

from qemu_common import Qmp, cpu_budget, pick_accel

OVMF_DIR = "/usr/share/OVMF"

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

def esp_env(image, tmp, *assignments):
    env = os.path.join(tmp, "grubenv")
    subprocess.run(["mcopy", "-n", "-o", "-i", f"{image}@@1M", "::EFI/debian/grubenv", env], check=True)
    if assignments:
        subprocess.run(["grub-editenv", env, "set", *assignments], check=True)
        subprocess.run(["mcopy", "-o", "-i", f"{image}@@1M", env, "::EFI/debian/grubenv"], check=True)
    return dict(l.split("=", 1) for l in open(env).read().splitlines() if "=" in l and not l.startswith("#"))

def make_sd_card(image, tmp):
    k = esp_env(image, tmp)["a_k"]
    kernel, initrd, cfg = (os.path.join(tmp, n) for n in ("vmlinuz", "initrd.img", "grub.cfg"))
    for src, dst in ((f"::k/{k}/vmlinuz", kernel), (f"::k/{k}/initrd.img", initrd), ("::EFI/debian/grub.cfg", cfg)):
        subprocess.run(["mcopy", "-n", "-o", "-i", f"{image}@@1M", src, dst], check=True)
    entry = open(cfg).read().split("player test", 1)[1]
    line = re.search(r"linux /k/\$\{k\}/vmlinuz (.*)", entry).group(1)
    append = " ".join(line.replace("${slot}", "a").replace("${root_arg}", "").replace("${slot_args}", "").split())
    size = 1 << (os.path.getsize(image) - 1).bit_length()
    card = os.path.join(tmp, "sd.qcow2")
    subprocess.run(["qemu-img", "create", "-q", "-f", "qcow2", "-b", os.path.abspath(image), "-F", "raw", card, str(size)], check=True)
    return card, ["-kernel", kernel, "-initrd", initrd, "-append", append]

def make_trial_copy(image, tmp, good):
    out = os.path.join(tmp, "trial.img")
    shutil.copyfile(image, out)
    dump = subprocess.run(["sfdisk", "-d", out], capture_output=True, text=True, check=True).stdout
    line = next(l for l in dump.splitlines() if "root-a" in l)
    start, size = (int(re.search(rf"{k}=\s*(\d+)", line).group(1)) for k in ("start", "size"))
    end = max(int(re.search(r"start=\s*(\d+)", l).group(1)) + int(re.search(r"size=\s*(\d+)", l).group(1))
              for l in dump.splitlines() if "start=" in l)
    with open(out, "r+b") as f:
        f.truncate((end + size + 2048) * 512)
    subprocess.run(["sfdisk", "--quiet", "--relocate", "gpt-bak-std", out], check=True)
    subprocess.run(["sfdisk", "--quiet", "--append", out], input=f'start={end}, size={size}, type=4F68BCE3-E8CD-4DB1-96E7-FBCAF984B709, name="root-b"\n',
                   text=True, check=True)
    if good:
        subprocess.run(["dd", f"if={out}", f"of={out}", "bs=512", f"skip={start}", f"seek={end}", f"count={size}",
                        "conv=notrunc", "status=none"], check=True)
    a_k = esp_env(out, tmp)["a_k"]
    esp_env(out, tmp, f"b_k={a_k}", "trial=b", "tries=3")
    return out

def run_trial(image, kind, secure, cpus, timeout):
    tmp = tempfile.mkdtemp(prefix="mio-trial-")
    serial_log = os.path.join(tmp, "serial.log")
    disk = make_trial_copy(image, tmp, good=(kind == "good"))
    partitions = json.loads(subprocess.check_output(["sfdisk", "--json", disk]))["partitiontable"]["partitions"]
    trial_root = next(part["uuid"].lower() for part in partitions if part.get("name") == "root-b")
    vars_copy = os.path.join(tmp, "vars.fd")
    if secure:
        code, machine = f"{OVMF_DIR}/OVMF_CODE_4M.secboot.fd", "q35,smm=on"
        shutil.copy(f"{OVMF_DIR}/OVMF_VARS_4M.ms.fd", vars_copy)
    else:
        code, machine = f"{OVMF_DIR}/OVMF_CODE_4M.fd", "q35"
        shutil.copy(f"{OVMF_DIR}/OVMF_VARS_4M.fd", vars_copy)
    accel = "tcg" if secure else pick_accel("test")
    cmd = [
        "qemu-system-x86_64", "-machine", f"{machine},accel={accel}",
        "-cpu", "host" if accel == "kvm" else "max", "-smp", str(cpus), "-m", "3G",
        "-drive", f"if=pflash,format=raw,unit=0,file={code},readonly=on",
        "-drive", f"if=pflash,format=raw,unit=1,file={vars_copy}",
        "-device", "qemu-xhci,id=xhci",
        "-drive", f"if=none,id=stick,format=raw,file={disk}",
        "-device", "usb-storage,bus=xhci.0,drive=stick,id=stickdev,bootindex=0",
        "-nic", "none", "-display", "none", "-serial", f"file:{serial_log}",
        "-device", "virtio-gpu-pci,xres=1920,yres=1080",
        "-audiodev", "none,id=snd0", "-device", "intel-hda", "-device", "hda-duplex,audiodev=snd0",
    ]
    if secure:
        cmd[1:1] = ["-global", "driver=cfi.pflash01,property=secure,value=on"]
    print(f"[trial] {kind}, secure boot {'on' if secure else 'off'}, {accel} accel; log: {serial_log}")
    qemu = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    text, started = "", time.time()
    try:
        while time.time() - started < timeout and qemu.poll() is None:
            time.sleep(0.25)
            try:
                with open(serial_log, "r", errors="replace") as f:
                    text = f.read()
            except FileNotFoundError:
                continue
            if re.search(r"MIO: TEST_DONE\b" if secure else r"MIO: SECUREBOOT .*\n", text):
                break
        if secure and "MIO: TEST_DONE" in text and qemu.poll() is None:
            try:
                qemu.wait(timeout=60)
            except subprocess.TimeoutExpired:
                pass
    finally:
        if qemu.poll() is None:
            qemu.kill()
        out = qemu.communicate()[0]
    try:
        with open(serial_log, "r", errors="replace") as f:
            text = f.read()
    except FileNotFoundError:
        pass
    env = esp_env(disk, tmp)
    tried_b = text.count("waiting for /dev/disk/by-partlabel/root-b")
    tried_a = text.count("waiting for /dev/disk/by-partlabel/root-a")
    sb = (re.search(r"MIO: SECUREBOOT (.*)", text) or [None, ""])[1].strip()
    failures = []

    def check(name, ok, detail=""):
        print(f"[trial] {'PASS' if ok else 'FAIL'}  {name} {detail}")
        if not ok:
            failures.append(name)

    if secure:
        cmdline = (re.search(r"Kernel command line: (.*)", text) or [None, ""])[1].strip()
        check("firmware booted shim and GRUB with Secure Boot on",
              "UEFI Secure Boot is enabled" in text or "Secure boot enabled" in text)
        check("GRUB booted slot b's kernel", f"/k/{env.get('b_k')}/vmlinuz" in cmdline and "mio.slot=b" in cmdline.split(), cmdline)
        check("the tested slot was kept", env.get("trial") == "" and env.get("a_root", "").lower() == trial_root,
              f"{env} want={trial_root}")
        check("booted to userspace with Secure Boot enabled", "MIO: BOOT_OK" in text and "enabled" in sb.lower(), sb)
        check("Mio player self-test passed", bool(re.search(r"MIO: PLAYER_VERDICT .*selftest PASS", text)))
    else:
        check("booted to userspace", "MIO: BOOT_OK" in text)
        check("secure boot off", "enabled" not in sb.lower(), sb)
    if kind == "good" and not secure:
        check("booted the trial slot b", tried_b == 1 and tried_a == 0, f"(b tried {tried_b}, a tried {tried_a})")
        check("GRUB counted the try down (save_env)", env.get("tries") == "2", f"tries={env.get('tries')}")
    elif kind == "fail":
        check("tried slot b three times, then fell back to a", tried_b == 3 and tried_a == 1, f"(b tried {tried_b}, a tried {tried_a})")
        check("tries used up", env.get("tries") == "0", f"tries={env.get('tries')}")
    if failures and out.strip():
        print(out.strip())
    shutil.rmtree(tmp, ignore_errors=True) if not failures else print(f"[trial] kept: {tmp}")
    print("[trial] RESULT:", "PASS" if not failures else "FAIL (" + ", ".join(failures) + ")")
    return 1 if failures else 0

def run_suite(image):
    me = os.path.abspath(__file__)
    budget = cpu_budget()
    main_cpus, corrupt_cpus = str(budget), "1"
    print(f"[suite] {budget} CPUs: run the full boot alone, then up to {budget} other VMs at once")
    runs = [("boot, stick pulled", ["--cpus", main_cpus]), ("damaged root image", ["--corrupt", "end", "--cpus", corrupt_cpus]),
            ("damaged root image, no trailer", ["--corrupt", "end-no-trailer", "--cpus", corrupt_cpus]),
            ("trial slot", ["--trial", "good", "--cpus", corrupt_cpus]),
            ("trial slot, secure boot", ["--trial", "good", "--secure-boot", "--cpus", corrupt_cpus]),
            ("trial slot that fails, fallback", ["--trial", "fail", "--cpus", corrupt_cpus]),
            ("boot from an SD card", ["--sd", "--cpus", corrupt_cpus])]
    def run_case(case):
        name, extra = case
        result = subprocess.run([sys.executable, me, image, *extra], stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, text=True)
        return name, result

    results = [run_case(runs[0])]
    with ThreadPoolExecutor(max_workers=budget) as pool:
        results.extend(pool.map(run_case, runs[1:]))
    failed = []
    for name, result in results:
        print(f"[suite] ==== {name}")
        print(result.stdout, end="")
        if result.returncode != 0:
            failed.append(name)
    print("[suite] RESULT:", "PASS" if not failed else "FAIL (" + ", ".join(failed) + ")")
    return 1 if failed else 0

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
    ap.add_argument("--trial", choices=["good", "fail"],
                    help="on a copy with root-b and a pending trial of slot b in grubenv: 'good' boots b and counts a try down, "
                         "'fail' leaves root-b empty and expects three tries of b, then slot a")
    ap.add_argument("--secure-boot", action="store_true", help="with --trial: Secure Boot firmware with the Microsoft keys")
    ap.add_argument("--sd", action="store_true", help="attach the image as an SD card on an SDHCI controller and boot its kernel directly")
    ap.add_argument("--suite", action="store_true", help="run the boot, corruption, trial and SD-card checks")
    args = ap.parse_args()
    if args.suite:
        return run_suite(args.image)
    if args.trial:
        return run_trial(args.image, args.trial, args.secure_boot, args.cpus or 2, args.timeout)

    tmp = tempfile.mkdtemp(prefix="mio-qemu-")
    serial_log = os.path.join(tmp, "serial.log")
    stick = f"if=none,id=stick,format=raw,file={args.image},snapshot=on"
    if args.corrupt:
        overlay = make_corrupt_copy(args.image, tmp, wipe_trailer=(args.corrupt == "end-no-trailer"))
        stick = f"if=none,id=stick,format=qcow2,file={overlay}"
        args.no_pull = True
    attach = ["-device", "usb-storage,bus=xhci.0,drive=stick,id=stickdev,bootindex=0"]
    if args.sd:
        card, direct = make_sd_card(args.image, tmp)
        stick = f"if=none,id=stick,format=qcow2,file={card}"
        attach = ["-device", "sdhci-pci", "-device", "sd-card,drive=stick", *direct]
        args.no_pull = True
    qmp_sock = os.path.join(tmp, "qmp.sock")
    code = f"{OVMF_DIR}/OVMF_CODE_4M.fd"
    vars_copy = os.path.join(tmp, "vars.fd")
    shutil.copy(f"{OVMF_DIR}/OVMF_VARS_4M.fd", vars_copy)

    accel = pick_accel("test")
    gpu = "virtio-gpu-pci,xres=1920,yres=1080"
    cmd = [
        "qemu-system-x86_64",
        "-machine", f"q35,accel={accel}",
        "-cpu", "host" if accel == "kvm" else "max", "-smp", str(args.cpus or cpu_budget()), "-m", args.memory,
        "-drive", f"if=pflash,format=raw,unit=0,file={code},readonly=on",
        "-drive", f"if=pflash,format=raw,unit=1,file={vars_copy}",
        "-device", "qemu-xhci,id=xhci",
        "-drive", stick,
        *attach,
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
    try:
        q = Qmp(qmp_sock, 30)
        started = time.time()
        pulled_at = None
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
            if not args.no_pull and pulled_at is None and "MIO: BOOT_OK " in text:
                print("[test] hot-unplugging the USB stick")
                r = q.run("device_del", id="stickdev")
                if "error" in r:
                    print("[test] device_del failed:", r["error"])
                pulled_at = len(text)
            if "MIO: TEST_DONE" in text:
                break
            if args.corrupt and re.search(r"mio: CHECK: (checksum MISMATCH|no checksum trailer|the root image on the stick is intact)", text):
                break
        if "MIO: " not in text and qemu.poll() is None:
            shot = serial_log + ".ppm"
            q.run("screendump", filename=shot)
            print(f"[test] no output on serial; screen saved to {shot}")
        if "MIO: TEST_DONE" in text:
            try:
                qemu.wait(timeout=60)
            except subprocess.TimeoutExpired:
                pass
        else:
            time.sleep(0.5)
        with open(serial_log, "r", errors="replace") as f:
            text = f.read()
    finally:
        powered_off = qemu.poll() == 0
        if qemu.returncode is None:
            qemu.kill()
        qemu.wait()

    def strip_kmsg(s):
        return re.sub(r"(?<=[^\r\n])(?:\[\s*\d+\.\d+\](?:(?!MIO: )[^\r\n])*\r?\n)+", "", s)
    clean = strip_kmsg(text)
    results = {}
    for m in re.finditer(r"MIO: (\S+) ?(.*)", clean):
        results.setdefault(m.group(1), m.group(2).strip())
    failures = []
    if args.corrupt:
        want = "checksum MISMATCH" if args.corrupt == "end" else "no checksum trailer"
        lines = re.findall(r"mio: .*", text)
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

    for line in re.findall(r"MIO: .*", clean):
        print("   ", line)
    check("booted to userspace", "BOOT_OK" in results)
    if args.sd:
        check("root found on the SD card (mmcblk0p2)", re.search(r"mmcblk0: p1 p2", text) is not None)
    check("root image copied to RAM", results.get("BOOT_MODE") == "ram", results.get("BOOT_MODE", ""))
    check("console login closed (login binary, PAM, root locked, session user)", results.get("LOGIN") == "bin=ok pam=ok root=L session=mio", results.get("LOGIN", ""))
    check("device firmware installed (iwlwifi, i915)", "iwlwifi=ok i915=ok" in results.get("FIRMWARE", ""), results.get("FIRMWARE", ""))
    check("Bluetooth gamepads: HID modules, BlueZ input plugin and config", results.get("BTPAD") == "ok", results.get("BTPAD", ""))
    check("BitLocker: cryptsetup, dislocker-fuse and FUSE present", results.get("BITLOCKER") == "cryptsetup=ok dislocker=ok fuse=ok", results.get("BITLOCKER", ""))
    check("root is an overlay", results.get("ROOT_FS", "").startswith("overlay"), results.get("ROOT_FS", ""))
    check("audio: PipeWire socket up", results.get("AUDIO_SOCKET") == "ok", results.get("AUDIO_SOCKET", ""))
    check("audio: PipeWire sees a sound card (sink)", int(results.get("AUDIO_SINKS", "0") or 0) >= 1, results.get("AUDIO_SINKS", ""))
    check("player: wayland display handed to mpv", "wayland" in results.get("PLAYER_DISPLAY", ""), results.get("PLAYER_DISPLAY", ""))
    check("player: selftest finished and passed", results.get("PLAYER_VERDICT", "") == "selftest PASS", results.get("PLAYER_VERDICT", ""))
    print(f"[test] info  QEMU/TCG cannot judge speed: no GPU, software GL in an emulated CPU. Idle CPU and draw rate are checked on the laptop and natively under cage in WSL, not here.")
    print(f"[test] info  {results.get('PLAYER_HWDEC', '')}")
    sb_on = "enabled" in results.get("SECUREBOOT", "").lower()
    check("secure boot off, as the test VM is set up", not sb_on, results.get("SECUREBOOT", ""))
    if not args.no_pull:
        alive_after_pull = len(re.findall(r"MIO: ALIVE \d+ ", strip_kmsg(text[pulled_at:]))) if pulled_at is not None else 0
        check("kept running after the stick was pulled", alive_after_pull >= 3, f"({alive_after_pull} ALIVE lines after unplug)")
        check("stick really gone from the guest", re.search(r"ALIVE \d+ stick=no", clean) is not None)
        check("no I/O errors after unplug", not re.search(r"I/O error|Buffer I/O|squashfs.*error", text, re.I))
    check("clean power-off", "TEST_DONE" in results and powered_off)

    shutil.rmtree(tmp, ignore_errors=True) if not failures else print(f"[test] serial log kept: {serial_log}")
    print("[test] RESULT:", "PASS" if not failures else "FAIL (" + ", ".join(failures) + ")")
    return 1 if failures else 0

if __name__ == "__main__":
    sys.exit(main())
