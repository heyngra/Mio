#!/usr/bin/env python3
import argparse
import hashlib
import http.server
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time

from qemu_common import pick_accel

HERE = os.path.dirname(os.path.abspath(__file__))
WORK = os.environ.get("WORK", "/var/tmp/mio-build")
OVMF_DIR = "/usr/share/OVMF"
MIB = 1 << 20


def serve(bundle, cut):
    class Handler(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *a, **k):
            super().__init__(*a, directory=bundle, **k)

        def log_message(self, *a):
            pass

        def copyfile(self, src, dst):
            if cut and self.path.endswith("root.img"):
                dst.write(src.read(cut))
                dst.flush()
                self.connection.shutdown(socket.SHUT_RDWR)
                return
            shutil.copyfileobj(src, dst)

    server = http.server.ThreadingHTTPServer(("0.0.0.0", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


ENV = "mount -t vfat /dev/disk/by-partlabel/ESP /mnt && grep -a = /mnt/EFI/debian/grubenv; umount /mnt"
LABELS = "lsblk -rno PARTLABEL,PARTUUID | grep root-"
SPANS = "lsblk -rnbo PARTLABEL,START,SIZE | grep root- | sed 's/^/span /'"


def vm_shell(image, overlay, disk_mib, cpus, commands, append="", wait="PLAYER_START prod", quiet=True):
    cmd = [sys.executable, os.path.join(HERE, "vm-shell.py"), "--image", image, "--keep", overlay,
           "--disk-mib", str(disk_mib), "--net", "--no-extra", *(["-q"] if quiet else []), "--cpus", str(cpus),
           "--timeout", "300", "--append", f"mio.mode=player mio.player=prod {append}".strip(), "--wait-for", wait,
           *commands]
    return subprocess.run(cmd, capture_output=True, text=True).stdout


def big_bundle(bundle, tmp):
    out = os.path.join(tmp, "big")
    os.makedirs(out)
    for name in ("vmlinuz", "initrd.img"):
        os.symlink(os.path.join(bundle, name), os.path.join(out, name))
    root = os.path.join(out, "root.img")
    shutil.copy(os.path.join(bundle, "root.img"), root)
    os.truncate(root, os.path.getsize(root) * 3 // 2)
    digest = hashlib.sha256()
    with open(root, "rb") as f:
        for chunk in iter(lambda: f.read(MIB), b""):
            digest.update(chunk)
    manifest = json.load(open(os.path.join(bundle, "manifest.json")))
    manifest["root"] = {"size": os.path.getsize(root), "sha256": digest.hexdigest()}
    json.dump(manifest, open(os.path.join(out, "manifest.json"), "w"))
    return out, os.path.getsize(root)


def spans_from(out):
    return {label: (int(start), int(size)) for label, start, size in re.findall(r"^span (root-[ab]) (\d+) (\d+)$", out, re.M)}


def uefi_boot(overlay, tmp, cpus, timeout):
    serial_log = os.path.join(tmp, "uefi.log")
    vars_copy = os.path.join(tmp, "vars.fd")
    shutil.copy(f"{OVMF_DIR}/OVMF_VARS_4M.fd", vars_copy)
    accel = pick_accel("test")
    qemu = subprocess.Popen([
        "qemu-system-x86_64", "-machine", f"q35,accel={accel}", "-cpu", "host" if accel == "kvm" else "max",
        "-smp", str(cpus), "-m", "3G",
        "-drive", f"if=pflash,format=raw,unit=0,file={OVMF_DIR}/OVMF_CODE_4M.fd,readonly=on",
        "-drive", f"if=pflash,format=raw,unit=1,file={vars_copy}",
        "-device", "qemu-xhci,id=xhci",
        "-drive", f"if=none,id=stick,format=qcow2,file={overlay},snapshot=on",
        "-device", "usb-storage,bus=xhci.0,drive=stick,id=stickdev,bootindex=0",
        "-nic", "none", "-display", "none", "-serial", f"file:{serial_log}",
    ], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    text, started = "", time.time()
    try:
        while time.time() - started < timeout and qemu.poll() is None:
            time.sleep(0.25)
            try:
                text = open(serial_log, errors="replace").read()
            except FileNotFoundError:
                continue
            if "MIO: BOOT_OK" in text or "Kernel panic" in text or "Rebooting automatically" in text:
                break
    finally:
        qemu.kill()
        qemu.wait()
    return text


def env_from(out):
    return dict(re.findall(r"^(a_k|a_root|b_k|b_root|trial|tries)=(\S*)", out, re.M))


def labels_from(out):
    return dict(re.findall(r"^(root-[ab]) (\S+)$", out, re.M))


def split_at(out, name):
    cut = re.search(rf"^{name}=(\d+)", out, re.M)
    return (out[:cut.start()], out[cut.start():]) if cut else (out, "")


def run(kind, image, bundle, cpus):
    tmp = tempfile.mkdtemp(prefix=f"mio-update-{kind}-")
    overlay = os.path.join(tmp, "stick.qcow2")
    image_mib = os.path.getsize(image) // MIB
    big_size = 0
    if kind == "good":
        bundle, big_size = big_bundle(bundle, tmp)
    root_mib = os.path.getsize(os.path.join(bundle, "root.img")) // MIB
    server = serve(bundle, 64 * MIB if kind == "broken" else 0)
    port = server.server_address[1]
    out = vm_shell(image, overlay, image_mib * (5 if big_size else 2) + 512, cpus, [
        SPANS, f"mio update http://10.0.2.2:{port}/ --no-reboot; echo rc=$?", ENV, LABELS, SPANS,
    ])
    server.shutdown()
    failures = []

    def check(name, ok, detail=""):
        print(f"[update] {'PASS' if ok else 'FAIL'}  {name} {detail}")
        if not ok:
            failures.append(name)

    env = env_from(out)
    rc = (re.search(r"^rc=(\d+)", out, re.M) or [None, "?"])[1]
    print(f"[update] {kind}: root image {root_mib} MiB over the network")
    labels = labels_from(out)
    if kind in ("good", "fallback"):
        ready = re.search(r"UPDATE_READY (\S+) kernel (\S+)", out)
        check("mio update finished", rc == "0" and ready is not None, (re.search(r"UPDATE_\w+.*", out) or [""])[0])
        check("grubenv arms a trial of slot b", env.get("trial") == "b" and env.get("tries") == "3"
              and env.get("b_k") and env.get("b_k") == (ready.group(2) if ready else None)
              and env.get("b_root") and env.get("b_root") == labels.get("root-b"), f"{env} {labels}")
    if big_size:
        cut = re.search(r"^rc=", out, re.M)
        before, after = spans_from(out[:cut.start()] if cut else ""), spans_from(out[cut.start():] if cut else "")
        check("root-b grows in place for a bigger system", before.get("root-b") and after.get("root-b")
              and after["root-b"][0] == before["root-b"][0] and after["root-b"][1] >= big_size > before["root-b"][1],
              f"{before} -> {after}, needs {big_size}")
    if kind == "fallback":
        out = vm_shell(image, overlay, 0, cpus, [], append=f"mio.slot=b mio.root=PARTUUID={env.get('b_root')} mio.trial_wait=20",
                       wait="TRIAL_WATCHDOG", quiet=False)
        check("the watchdog restarts a trial boot that is not kept", "MIO: TRIAL_WATCHDOG" in out
              and "did not appear" not in out, (re.search(r"MIO: TRIAL_WATCHDOG.*", out) or [""])[0])
        out = vm_shell(image, overlay, 0, cpus, [
            "mount -t vfat /dev/disk/by-partlabel/ESP /mnt && at=$(grep -abo 'tries=3' /mnt/EFI/debian/grubenv | cut -d: -f1)"
            " && printf 0 | dd of=/mnt/EFI/debian/grubenv bs=1 seek=$((at + 6)) conv=notrunc status=none; sync; umount /mnt",
        ])
        out = vm_shell(image, overlay, 0, cpus, ["sleep 8", ENV, "head -c 1048576 /dev/disk/by-partlabel/root-b | tr -d '\\0' | wc -c | sed 's/^/rootb_bytes=/'",
                                                 "journalctl -b | grep -a 'mio:' | tail -5"])
        env = env_from(out)
        check("a failed trial is cleared at the next boot", env.get("trial") == "" and env.get("b_k") == ""
              and env.get("b_root") == "" and env.get("a_k"), str(env))
        check("the failed system is wiped", "rootb_bytes=0" in out, (re.search(r"rootb_bytes=\d+", out) or [""])[0])
    if kind == "good":
        text = uefi_boot(overlay, tmp, cpus, 240)
        cmdline = (re.search(r"Kernel command line: (.*)", text) or [None, ""])[1]
        check("GRUB boots slot b after the update", "mio.slot=b" in cmdline.split()
              and f"/k/{env.get('b_k')}/vmlinuz" in cmdline, cmdline.strip())
        check("the system comes up from root-b by PARTUUID", f"waiting for /dev/disk/by-partuuid/{env.get('b_root')}" in text
              and "MIO: BOOT_OK" in text)
        new_root, new_k, old_k = env.get("b_root"), env.get("b_k"), env.get("a_k")
        server = serve(bundle, 0)
        port = server.server_address[1]
        out = vm_shell(image, overlay, 0, cpus, [
            "sleep 40", ENV, LABELS, "journalctl -b | grep -a 'mio:' | tail -5",
            "head -c 4 /dev/disk/by-partlabel/root-b | sed 's/^/rootb_magic=/'; echo",
            f"mount -t vfat /dev/disk/by-partlabel/ESP /mnt && ls /mnt/k/{old_k}/vmlinuz /mnt/k/{old_k}/initrd.img >/dev/null && echo old_kernel=kept; umount /mnt",
            f"mio update http://10.0.2.2:{port}/ --no-reboot; echo again=$?", ENV, SPANS,
        ], append=f"mio.slot=b mio.root=PARTUUID={new_root}")
        server.shutdown()
        cut = re.search(r"^again=(\d+)", out, re.M)
        first, second = (out[:cut.start()], out[cut.start():]) if cut else (out, "")
        env, labels = env_from(first), labels_from(first)
        check("the app keeps the update after 30 s", env.get("a_k") == new_k and env.get("a_root") == new_root
              and env.get("trial") == "", str(env))
        check("the kept system is named root-a", labels.get("root-a") == new_root and labels.get("root-b")
              and labels.get("root-b") != new_root, str(labels))
        check("the previous system stays bootable as slot b", env.get("b_k") == old_k and env.get("b_root") == labels.get("root-b")
              and "rootb_magic=hsqs" in first and "old_kernel=kept" in first, f"{env} {labels}")
        again = env_from(second)
        check("a second update in the same boot goes into the old slot", second.startswith("again=0")
              and again.get("trial") == "b" and again.get("b_root") == labels.get("root-b")
              and again.get("a_root") == new_root, f"{cut.group(0) if cut else 'no rc'} {again}")
        moved = spans_from(second)
        check("root-b moves past the other partitions for a bigger system", moved.get("root-b") and moved.get("root-a")
              and moved["root-b"][0] > moved["root-a"][0] and moved["root-b"][1] >= big_size, f"{moved}, needs {big_size}")
        text = uefi_boot(overlay, tmp, cpus, 240)
        cmdline = (re.search(r"Kernel command line: (.*)", text) or [None, ""])[1]
        check("GRUB then boots the second update from the old slot", "mio.slot=b" in cmdline.split()
              and f"mio.root=PARTUUID={again.get('b_root')}" in cmdline.split() and "MIO: BOOT_OK" in text, cmdline.strip())
        second_root = again.get("b_root")
        out = vm_shell(image, overlay, 0, cpus, [
            "sleep 40", ENV, LABELS, "mio update --roll-back; echo back=$?", ENV,
        ], append=f"mio.slot=b mio.root=PARTUUID={second_root}")
        first, second = split_at(out, "back")
        env, labels = env_from(first), labels_from(first)
        check("after the second update is kept the first one is the previous system", env.get("a_root") == second_root
              and env.get("b_root") == new_root and env.get("b_k") == new_k and labels.get("root-b") == new_root
              and env.get("trial") == "", f"{env} {labels}")
        back = env_from(second)
        check("roll back arms the first update", second.startswith("back=0") and back.get("trial") == "b"
              and back.get("tries") == "3" and back.get("b_root") == new_root, f"{second[:8]!r} {back}")
        text = uefi_boot(overlay, tmp, cpus, 240)
        cmdline = (re.search(r"Kernel command line: (.*)", text) or [None, ""])[1]
        check("GRUB boots the first update again after the roll back", "mio.slot=b" in cmdline.split()
              and f"mio.root=PARTUUID={new_root}" in cmdline.split() and "MIO: BOOT_OK" in text, cmdline.strip())
        server = serve(bundle, 0)
        port = server.server_address[1]
        out = vm_shell(image, overlay, 0, cpus, [
            "sleep 40", ENV, f"mio update http://10.0.2.2:{port}/ --no-reboot; echo third=$?", ENV,
        ], append=f"mio.slot=b mio.root=PARTUUID={new_root}")
        server.shutdown()
        first, second = split_at(out, "third")
        env = env_from(first)
        check("the rolled-back system is kept with the second update as the previous one", env.get("a_root") == new_root
              and env.get("b_root") == second_root and env.get("b_k") and env.get("trial") == "", str(env))
        third = env_from(second)
        check("an update after the roll back goes into the other slot", second.startswith("third=0")
              and third.get("trial") == "b" and third.get("b_root") == second_root and third.get("a_root") == new_root,
              f"{second[:9]!r} {third}")
        text = uefi_boot(overlay, tmp, cpus, 240)
        cmdline = (re.search(r"Kernel command line: (.*)", text) or [None, ""])[1]
        check("GRUB boots the update after the roll back", "mio.slot=b" in cmdline.split()
              and f"mio.root=PARTUUID={second_root}" in cmdline.split() and "MIO: BOOT_OK" in text, cmdline.strip())
        out = vm_shell(image, overlay, 0, cpus, [
            "sleep 40", ENV, f"head -c 4 /dev/disk/by-partuuid/{new_root} | sed 's/^/old_magic=/'; echo",
        ], append=f"mio.slot=b mio.root=PARTUUID={second_root}")
        env = env_from(out)
        check("after that keep the rolled-back system is the previous one", env.get("a_root") == second_root
              and env.get("b_root") == new_root and env.get("b_k") and env.get("trial") == ""
              and "old_magic=hsqs" in out, str(env))
    if kind == "broken":
        failed = (re.search(r"UPDATE_FAILED.*", out) or [""])[0]
        check("mio update fails on the broken download", rc == "1" and "root.img" in failed, failed)
        check("grubenv still boots slot a", env.get("trial") == "" and env.get("b_k") == "" and env.get("a_k"), str(env))
    if failures:
        print(out)
        print(f"[update] kept: {tmp}")
    else:
        shutil.rmtree(tmp, ignore_errors=True)
    print(f"[update] RESULT ({kind}):", "PASS" if not failures else "FAIL (" + ", ".join(failures) + ")")
    return 1 if failures else 0


def main():
    ap = argparse.ArgumentParser(description="Update a test stick in the VM from a local server, then boot it")
    ap.add_argument("image")
    ap.add_argument("--bundle", default=f"{WORK}/out/update")
    ap.add_argument("--only", choices=["good", "fallback", "broken"])
    ap.add_argument("--cpus", type=int, default=2)
    args = ap.parse_args()
    kinds = [args.only] if args.only else ["good", "fallback", "broken"]
    if len(kinds) == 1:
        return run(kinds[0], args.image, args.bundle, args.cpus)
    procs = [subprocess.Popen([sys.executable, os.path.abspath(__file__), args.image, "--bundle", args.bundle,
                               "--only", k, "--cpus", str(args.cpus)], stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, text=True) for k in kinds]
    rc = 0
    for p in procs:
        print(p.communicate()[0], end="")
        rc = rc or p.returncode
    return rc


if __name__ == "__main__":
    sys.exit(main())
