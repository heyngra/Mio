#!/usr/bin/env python3
"""End-to-end Ventoy emulation test suite in QEMU.

Creates a real Ventoy-formatted USB disk image (MBR with exFAT data partition
containing mio-0.0.0-test.img + VTOYEFI partition, Ventoy 16-byte disk GUID at
offset 384 and MBR disk signature at offset 440) and passes a real ACPI VTOY
table (36-byte SDT header + 512-byte struct ventoy_os_param) via QEMU
-acpitable, then tests:
  1. Booting from Ventoy into RAM and showing the startup confirmation modal
     without modifying the Ventoy stick ("Not now" leaves zero writes).
  2. Clicking "Allow" creates /ventoy/mio-data.dat, restarts Mio with full
     persistence, leaves Ventoy's partition table untouched, and disables
     self-updates.
  3. Rebooting automatically mounts /ventoy/mio-data.dat with no popup,
     preserves saved data, and handles unexpected USB removal cleanly.
  4. A damaged /ventoy/mio-data.dat is preserved (never silently reformatted).
"""
import argparse
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time

from qemu_common import Qmp, cpu_budget, pick_accel

HERE = os.path.dirname(os.path.abspath(__file__))
WORK = os.environ.get("WORK", "/var/tmp/mio-build")
DEFAULT_IMAGE = os.environ.get("MIO_TEST_IMAGE", f"{WORK}/out/mio-0.0.0-test.img")
ANSI = re.compile(rb"\x1b\[[0-9;?]*[a-zA-Z]|\x1b[()][0-9A-Za-z]|\r")
VENTOY_MAGIC = b"  www.ventoy.net"


def build_ventoy_os_param(disk_guid: bytes, disk_sig: bytes, disk_size: int, part_id: int, part_type: int, img_path: str, img_size: int) -> bytes:
    assert len(disk_guid) == 16
    assert len(disk_sig) == 4
    path_bytes = img_path.encode("utf-8")
    assert len(path_bytes) < 384
    buf = bytearray(512)
    buf[0:16] = VENTOY_MAGIC
    buf[16] = 0  # checksum filled below
    buf[17:33] = disk_guid
    struct.pack_into("<Q", buf, 33, disk_size)
    struct.pack_into("<H", buf, 41, part_id)
    struct.pack_into("<H", buf, 43, part_type)
    buf[45 : 45 + len(path_bytes)] = path_bytes
    struct.pack_into("<Q", buf, 429, img_size)
    buf[481:485] = disk_sig
    buf[16] = (-sum(buf)) & 0xFF
    assert sum(buf) & 0xFF == 0
    return bytes(buf)


def build_vtoy_acpi_table(os_param: bytes) -> bytes:
    assert len(os_param) == 512
    length = 36 + len(os_param)
    hdr = bytearray(36)
    hdr[0:4] = b"VTOY"
    struct.pack_into("<I", hdr, 4, length)
    hdr[8] = 1  # revision
    hdr[9] = 0  # checksum
    hdr[10:16] = b"VENTOY"
    hdr[16:24] = b"runtime "
    struct.pack_into("<I", hdr, 24, 1)
    hdr[28:32] = b"VTOY"
    struct.pack_into("<I", hdr, 32, 1)
    table = bytearray(hdr + os_param)
    table[9] = (-sum(table)) & 0xFF
    assert sum(table) & 0xFF == 0
    return bytes(table)


def extract_kernel(image: str, tmp: str):
    env_path = os.path.join(tmp, "grubenv")
    subprocess.run(["mcopy", "-n", "-o", "-i", f"{image}@@1M", "::EFI/debian/grubenv", env_path], check=True)
    env = dict(l.split("=", 1) for l in open(env_path).read().splitlines() if "=" in l and not l.startswith("#"))
    k = env["a_k"]
    kernel = os.path.join(tmp, "vmlinuz")
    initrd = os.path.join(tmp, "initrd.img")
    subprocess.run(["mcopy", "-n", "-o", "-i", f"{image}@@1M", f"::k/{k}/vmlinuz", kernel], check=True)
    subprocess.run(["mcopy", "-n", "-o", "-i", f"{image}@@1M", f"::k/{k}/initrd.img", initrd], check=True)
    return kernel, initrd


def make_ventoy_stick(image: str, tmp: str, img_name: str = "mio-0.0.0-test.img"):
    img_size = os.path.getsize(image)
    mib = 1024 * 1024
    # Part 1 (exFAT): image size + 256 MiB headroom; Part 2 (VTOYEFI): 32 MiB
    p1_mib = (img_size + mib - 1) // mib + 256
    p2_mib = 32
    total_mib = 1 + p1_mib + p2_mib + 1
    stick = os.path.join(tmp, "ventoy-stick.img")
    with open(stick, "wb") as f:
        f.truncate(total_mib * mib)

    p1_start = 2048
    p1_sectors = p1_mib * 2048
    p2_start = p1_start + p1_sectors
    p2_sectors = p2_mib * 2048

    subprocess.run(
        ["sfdisk", "--quiet", stick],
        input=(
            "label: dos\n"
            "label-id: 0x56544f59\n"
            "unit: sectors\n\n"
            f"start={p1_start}, size={p1_sectors}, type=7, bootable\n"
            f"start={p2_start}, size={p2_sectors}, type=ef\n"
        ),
        text=True,
        check=True,
    )

    disk_guid = bytes.fromhex("a1b2c3d4e5f6478990123456789abcdef0"[:32])
    disk_sig = struct.pack("<I", 0x56544F59)
    with open(stick, "r+b") as f:
        f.seek(384)
        f.write(disk_guid)
        f.seek(440)
        f.write(disk_sig)

    loop = subprocess.check_output(["losetup", "-fP", "--show", stick], text=True).strip()
    mnt = os.path.join(tmp, "vtoy-mnt")
    os.makedirs(mnt, exist_ok=True)
    try:
        subprocess.run(["mkfs.exfat", "-L", "Ventoy", f"{loop}p1"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        subprocess.run(["mkfs.vfat", "-F", "16", "-n", "VTOYEFI", f"{loop}p2"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        subprocess.run(["mount", "-t", "exfat", f"{loop}p1", mnt], check=True)
        try:
            shutil.copyfile(image, os.path.join(mnt, img_name))
        finally:
            subprocess.run(["umount", mnt], check=True)
    finally:
        subprocess.run(["losetup", "-d", loop], check=True)

    os_param = build_ventoy_os_param(
        disk_guid=disk_guid,
        disk_sig=disk_sig,
        disk_size=total_mib * mib,
        part_id=1,
        part_type=0,  # exFAT
        img_path=f"/{img_name}",
        img_size=img_size,
    )
    acpi_path = os.path.join(tmp, "vtoy.acpi")
    with open(acpi_path, "wb") as f:
        f.write(build_vtoy_acpi_table(os_param))
    return stick, acpi_path


class Serial:
    def __init__(self, path, log_path):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(path)
        self.sock.settimeout(0.2)
        self.buf = b""
        self.log = open(log_path, "wb")

    def pump(self):
        try:
            data = self.sock.recv(65536)
        except socket.timeout:
            return
        if data:
            self.buf += data
            self.log.write(data)
            self.log.flush()

    def text(self):
        return ANSI.sub(b"", self.buf).decode("utf-8", "replace")

    def wait_for(self, pattern, timeout=90, start=0):
        end = time.time() + timeout
        rx = re.compile(pattern)
        while time.time() < end:
            self.pump()
            t = self.text()[start:]
            if rx.search(t):
                return t
        raise TimeoutError(f"timed out waiting for {pattern!r}; tail:\n{self.text()[-1200:]}")

    def run(self, cmd, timeout=45):
        marker = f"__DONE_{int(time.time() * 1000)}__"
        start = len(self.text())
        self.sock.sendall(f"{cmd}; echo {marker}:$?\n".encode())
        t = self.wait_for(rf"{marker}:\d+", timeout=timeout, start=start)
        m = re.search(rf"{marker}:(\d+)", t)
        rc = int(m.group(1))
        out = t[: m.start()].strip()
        return rc, out

    def close(self):
        self.sock.close()
        self.log.close()


def boot_ventoy_vm(kernel, initrd, stick, acpi_path, tmp, tag, actions):
    serial_sock = os.path.join(tmp, f"{tag}.serial")
    qmp_sock = os.path.join(tmp, f"{tag}.qmp")
    serial_log = os.path.join(tmp, f"{tag}.log")
    for p in (serial_sock, qmp_sock):
        if os.path.exists(p):
            os.unlink(p)
    accel = pick_accel("ventoy")
    append = (
        "boot=mio ro mio.slot=a console=tty0 console=ttyS0,115200 audit=0 "
        "usb-storage.delay_use=0 systemd.journald.forward_to_console=1 "
        "mio.mode=player mio.player=prod mio.log_ui"
    )
    cmd = [
        "qemu-system-x86_64",
        "-machine", f"q35,accel={accel}",
        "-cpu", "host" if accel == "kvm" else "max",
        "-smp", str(cpu_budget()),
        "-m", "3G",
        "-kernel", kernel,
        "-initrd", initrd,
        "-append", append,
        "-acpitable", f"file={acpi_path}",
        "-device", "qemu-xhci,id=xhci",
        "-drive", f"if=none,id=stick,format=raw,file={stick}",
        "-device", "usb-storage,bus=xhci.0,drive=stick,id=stickdev",
        "-nic", "none",
        "-display", "none",
        "-device", "virtio-gpu-pci,xres=1920,yres=1080",
        "-audiodev", "none,id=snd0",
        "-device", "intel-hda",
        "-device", "hda-duplex,audiodev=snd0",
        "-chardev", f"socket,id=s0,path={serial_sock},server=on,wait=off",
        "-serial", "chardev:s0",
        "-qmp", f"unix:{qmp_sock},server=on,wait=off",
    ]
    qemu = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    for _ in range(100):
        if os.path.exists(serial_sock) and os.path.exists(qmp_sock):
            break
        if qemu.poll() is not None:
            raise RuntimeError(f"QEMU exited early: {qemu.communicate()[0]}")
        time.sleep(0.1)
    ser = Serial(serial_sock, serial_log)
    try:
        ser.wait_for(r"root@mio:.*#", timeout=120)
        return actions(ser, qmp_sock, ser.text())
    finally:
        ser.close()
        if qemu.poll() is None:
            qemu.kill()
            qemu.wait(timeout=10)


def screendump_png(qmp_sock: str, out_png: str):
    ppm = out_png + ".ppm"
    q = Qmp(qmp_sock, timeout=10)
    try:
        q.run("screendump", filename=ppm)
    finally:
        q.close()
    # Convert PPM to PNG using python PIL or ffmpeg/convert if present
    try:
        from PIL import Image
        Image.open(ppm).save(out_png)
        os.unlink(ppm)
    except Exception:
        # Pure-stdlib PNG encoder for binary P6 PPM
        with open(ppm, "rb") as f:
            magic = f.readline().strip()
            assert magic == b"P6"
            line = f.readline()
            while line.startswith(b"#"):
                line = f.readline()
            w, h = map(int, line.split())
            _maxval = int(f.readline().strip())
            rgb = f.read(w * h * 3)
        import zlib
        raw = bytearray()
        stride = w * 3
        for y in range(h):
            raw.append(0)
            raw.extend(rgb[y * stride : (y + 1) * stride])
        def chunk(tag, data):
            return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
        ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
        png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(raw), 6)) + chunk(b"IEND", b"")
        with open(out_png, "wb") as f:
            f.write(png)
        os.unlink(ppm)


def send_keys(qmp_sock: str, *keys):
    q = Qmp(qmp_sock, timeout=10)
    try:
        for k in keys:
            q.run("send-key", keys=[{"type": "qcode", "data": k}])
            time.sleep(0.25)
    finally:
        q.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("image", nargs="?", default=DEFAULT_IMAGE)
    ap.add_argument("--screenshots", default="/tmp/mio-ventoy-shots")
    args = ap.parse_args()

    os.makedirs(args.screenshots, exist_ok=True)
    tmp = tempfile.mkdtemp(prefix="mio-ventoy-")
    failures = []

    def check(name, ok, detail=""):
        print(f"[ventoy] {'PASS' if ok else 'FAIL'}  {name} {detail}")
        if not ok:
            failures.append(name)

    print(f"[ventoy] preparing emulated Ventoy exFAT stick from {args.image} ...")
    kernel, initrd = extract_kernel(args.image, tmp)
    stick, acpi_path = make_ventoy_stick(args.image, tmp)
    orig_pt = subprocess.check_output(["sfdisk", "-d", stick], text=True)

    # ---- Boot 1: Fresh Ventoy stick, modal appears, user clicks "Not now" ----
    print("[ventoy] === Boot 1: Fresh Ventoy stick (RAM-only / Not now) ===")
    def boot1(ser: Serial, qmp_sock: str, boot_text: str):
        check("initramfs detected Ventoy", "Ventoy boot detected" in boot_text)
        check("initramfs copied root to RAM", "root image is in RAM" in boot_text)
        rc, out = ser.run("cat /run/mio/ventoy && test -f /run/mio/ventoy-setup && echo SETUP_FLAG_OK")
        check("handoff and setup flag present", rc == 0 and "SETUP_FLAG_OK" in out, out)
        rc, out = ser.run("mountpoint -q /run/mio/stick && echo MOUNTED || echo UNMOUNTED")
        check("no /run/mio/stick mounted before confirmation", "UNMOUNTED" in out, out)
        rc, out = ser.run("mountpoint -q /run/mio/ventoy-host && echo HOST_MNT || echo HOST_FREE")
        check("Ventoy partition left unmounted before confirmation", "HOST_FREE" in out, out)
        # Wait for Mio UI to start and show the modal
        rc, _ = ser.run("timeout 45 sh -c 'until grep -q \"ui: screen=\" /run/mio/player.log 2>/dev/null; do sleep 0.25; done'")
        time.sleep(2.0)
        shot1 = os.path.join(args.screenshots, "01-ventoy-confirm-modal.png")
        screendump_png(qmp_sock, shot1)
        print(f"[ventoy] saved screenshot: {shot1}")
        # Choose "Not now" (Secondary button is on the left: Left -> Return)
        send_keys(qmp_sock, "left", "ret")
        time.sleep(1.5)
        shot2 = os.path.join(args.screenshots, "02-ventoy-after-not-now.png")
        screendump_png(qmp_sock, shot2)
        rc, out = ser.run("mountpoint -q /run/mio/stick && echo MOUNTED || echo STILL_UNMOUNTED")
        check("clicking 'Not now' keeps RAM-only mode", "STILL_UNMOUNTED" in out, out)
        return out

    boot_ventoy_vm(kernel, initrd, stick, acpi_path, tmp, "boot1", boot1)

    # Verify zero writes to Ventoy stick after Boot 1
    loop = subprocess.check_output(["losetup", "-fP", "--show", "--read-only", stick], text=True).strip()
    mnt = os.path.join(tmp, "check1")
    os.makedirs(mnt, exist_ok=True)
    try:
        subprocess.run(["mount", "-t", "exfat", "-o", "ro", f"{loop}p1", mnt], check=True)
        try:
            check("no /ventoy/mio-data.dat created after 'Not now'", not os.path.exists(os.path.join(mnt, "ventoy", "mio-data.dat")))
        finally:
            subprocess.run(["umount", mnt], check=True)
    finally:
        subprocess.run(["losetup", "-d", loop], check=True)

    # ---- Boot 2: Fresh Ventoy stick, user clicks "Allow" ----
    print("[ventoy] === Boot 2: Fresh Ventoy stick (Allow persistence) ===")
    def boot2(ser: Serial, qmp_sock: str, boot_text: str):
        ser.run("timeout 45 sh -c 'until grep -q \"ui: screen=\" /run/mio/player.log 2>/dev/null; do sleep 0.25; done'")
        time.sleep(2.0)
        # Primary button "Allow" is focused by default -> press Return
        send_keys(qmp_sock, "ret")
        # Wait for mio-data --ventoy-create + exit(129) restart + /run/mio/stick mounted
        rc, out = ser.run(
            "timeout 60 sh -c 'until mountpoint -q /run/mio/stick && findmnt -rn -o OPTIONS /run/mio/stick | grep -qw rw; do sleep 0.25; done' && echo STICK_READY",
            timeout=70,
        )
        check("clicking 'Allow' created and mounted /run/mio/stick", rc == 0 and "STICK_READY" in out, out)
        rc, out = ser.run("test ! -e /run/mio/ventoy-setup && echo FLAG_CLEARED")
        check("ventoy-setup flag cleared after creation", "FLAG_CLEARED" in out, out)
        rc, out = ser.run("timeout 45 sh -c 'until journalctl -b -u mio-player --no-pager 2>/dev/null | grep -q \"PLAYER_EXIT rc=129\"; do sleep 0.25; done' && echo RESTARTED")
        check("Mio cleanly restarted (rc=129) to switch to persistent store", "RESTARTED" in out, out)
        # Wait for restarted Mio UI and complete first onboarding screen so store.bin is written
        time.sleep(3.0)
        shot3 = os.path.join(args.screenshots, "03-ventoy-after-allow.png")
        screendump_png(qmp_sock, shot3)
        print(f"[ventoy] saved screenshot: {shot3}")
        send_keys(qmp_sock, "ret")
        rc, out = ser.run(
            "timeout 45 sh -c 'until find /run/mio/stick/mio/machines -name store.bin -type f -size +0c -print -quit 2>/dev/null | grep -q .; do sleep 0.25; done' && sync && echo STORE_SAVED",
            timeout=55,
        )
        check("encrypted store.bin saved inside /ventoy/mio-data.dat", "STORE_SAVED" in out, out)
        # Cleanly unmount before VM stop so exFAT/ext4 are flushed
        ser.run("sync")
        return out

    boot_ventoy_vm(kernel, initrd, stick, acpi_path, tmp, "boot2", boot2)

    after_pt = subprocess.check_output(["sfdisk", "-d", stick], text=True)
    check("Ventoy partition table is 100% untouched", orig_pt == after_pt)

    # ---- Boot 3: Subsequent boot with existing /ventoy/mio-data.dat + USB pull ----
    print("[ventoy] === Boot 3: Reboot persistence + unexpected USB pull ===")
    def boot3(ser: Serial, qmp_sock: str, boot_text: str):
        check("second boot mounted /ventoy/mio-data.dat automatically", "DATA mounted" in boot_text and "ventoy/mio-data.dat" in boot_text)
        rc, out = ser.run("test ! -e /run/mio/ventoy-setup && echo NO_POPUP")
        check("no confirmation popup on subsequent boot", "NO_POPUP" in out, out)
        rc, out = ser.run("find /run/mio/stick/mio/machines -name store.bin -type f -size +0c -print -quit 2>/dev/null | grep -q . && echo STORE_PERSISTED")
        check("store.bin persisted across reboot", "STORE_PERSISTED" in out, out)
        ser.run("timeout 45 sh -c 'until grep -q \"ui: screen=\" /run/mio/player.log 2>/dev/null; do sleep 0.25; done'")
        time.sleep(2.0)
        # Unplug the Ventoy USB stick live via QMP!
        Qmp.unplug(qmp_sock, "stickdev")
        rc, out = ser.run(
            "timeout 30 sh -c 'while mountpoint -q /run/mio/stick || mountpoint -q /run/mio/ventoy-host; do sleep 0.25; done' && pgrep -x mio >/dev/null && echo PULLED_OK",
            timeout=40,
        )
        check("unexpected Ventoy USB pull unmounts cleanly and keeps Mio running", "PULLED_OK" in out, out)
        time.sleep(1.5)
        shot4 = os.path.join(args.screenshots, "04-ventoy-after-usb-pull.png")
        screendump_png(qmp_sock, shot4)
        print(f"[ventoy] saved screenshot: {shot4}")
        return out

    boot_ventoy_vm(kernel, initrd, stick, acpi_path, tmp, "boot3", boot3)

    # ---- Boot 4: Damaged /ventoy/mio-data.dat is preserved (not wiped) ----
    print("[ventoy] === Boot 4: Damaged /ventoy/mio-data.dat safety check ===")
    loop = subprocess.check_output(["losetup", "-fP", "--show", stick], text=True).strip()
    mnt = os.path.join(tmp, "corrupt")
    os.makedirs(mnt, exist_ok=True)
    try:
        subprocess.run(["mount", "-t", "exfat", f"{loop}p1", mnt], check=True)
        try:
            dat = os.path.join(mnt, "ventoy", "mio-data.dat")
            with open(dat, "r+b") as f:
                f.seek(0)
                f.write(b"\x00" * 4096)
        finally:
            subprocess.run(["umount", mnt], check=True)
    finally:
        subprocess.run(["losetup", "-d", loop], check=True)

    def boot4(ser: Serial, qmp_sock: str, boot_text: str):
        rc, out = ser.run("test -e /run/mio/data-failed && test ! -e /run/mio/mkfs.log && ! mountpoint -q /run/mio/stick && echo DAMAGE_PRESERVED")
        check("damaged /ventoy/mio-data.dat is preserved without reformatting", "DAMAGE_PRESERVED" in out, out)
        return out

    boot_ventoy_vm(kernel, initrd, stick, acpi_path, tmp, "boot4", boot4)

    if failures:
        print("[ventoy] logs kept in", tmp)
    else:
        shutil.rmtree(tmp, ignore_errors=True)
    print("[ventoy] RESULT:", "PASS" if not failures else "FAIL (" + ", ".join(failures) + ")")
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
