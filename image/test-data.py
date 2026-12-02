#!/usr/bin/env python3
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_IMAGE = os.environ.get("MIO_TEST_IMAGE", "/var/tmp/mio-build/out/mio-0.0.0-test.img")
BOOT = ["--entry", "console", "--append", "mio.mode=player mio.player=prod mio.log_ui", "--wait-for", "PLAYER_START prod"]
MACHINES = "/run/mio/stick/mio/machines"
STORE_EXISTS = f"find {MACHINES} -name store.bin -type f -size +0c -print -quit 2>/dev/null | grep -q ."


def vm(image, extra, commands, script=None):
    cmd = [sys.executable, os.path.join(HERE, "vm-shell.py"), "--image", image, *BOOT, *extra]
    if script:
        cmd += ["--script", script]
    out = subprocess.run(cmd + commands, capture_output=True, text=True, timeout=300)
    return out.stdout + out.stderr


def main():
    image = sys.argv[1] if len(sys.argv) > 1 else DEFAULT_IMAGE
    tmp = tempfile.mkdtemp(prefix="mio-data-")
    stick = os.path.join(tmp, "stick.qcow2")
    failures = []

    def check(name, ok, detail=""):
        print(f"[data] {'PASS' if ok else 'FAIL'}  {name} {detail}")
        if not ok:
            failures.append(name)

    first = vm(
        image, ["--disk-mib", "3072", "--keep", stick, "--copy"],
        [
            "timeout 45 sh -c 'until findmnt -rn -o OPTIONS /run/mio/stick | grep -qw rw; do sleep 0.25; done' "
            "&& ! lsblk -rn -o PARTLABEL,MOUNTPOINTS | grep -Eq '^data +/run/mio/mnt/' && echo DATA_RETURNED",
            "grep -c /run/mio/stick /proc/mounts",
            "blockdev --getsize64 /dev/disk/by-partlabel/data",
            "lsblk -no PARTLABEL \"/dev/$(lsblk -no pkname /dev/disk/by-partlabel/data | head -n1)\"",
            "blockdev --getsize64 /dev/disk/by-partlabel/root-a", "blockdev --getsize64 /dev/disk/by-partlabel/root-b",
            "echo ROOTB_MOUNTS=$(grep -c root-b /proc/mounts)",
        ],
        script=(
            "sh timeout 45 sh -c 'until grep -q \"ui: screen=Onboarding \" /run/mio/player.log 2>/dev/null\n"
            "do sleep 0.25\ndone'; keys ret; "
            f"sh timeout 45 sh -c 'until {STORE_EXISTS}\ndo sleep 0.25\ndone' && sync && echo STORE_SAVED; unplug; "
            "sh timeout 30 sh -c 'while mountpoint -q /run/mio/stick\ndo sleep 0.25\ndone' && echo DATA_UNMOUNTED; plug"
        ),
    )
    check("first-boot data unmounts on unplug", re.search(r"^DATA_UNMOUNTED$", first, re.M) is not None)
    check("first-boot data returns writable after unplug", re.search(r"^DATA_RETURNED$", first, re.M) is not None)
    data_mib = 3072 // 50
    check("first boot creates the data partition", f"DATA creating data ({data_mib} MiB)" in first)
    check("the data partition is 2% of the stick", re.search(rf"\n{data_mib * 1024 * 1024}\n", first) is not None)
    check("first boot reserves the second root slot", "DATA creating root-b" in first)
    check("data is created after root-b", 0 <= first.find("DATA creating root-b") < first.find("DATA creating data"))
    sizes = re.findall(r"\n(\d{8,})\n", first)
    check("root-b is as big as root-a", len(sizes) >= 3 and sizes[-1] == sizes[-2], str(sizes))
    check("root-b is reserved, not mounted", "\nROOTB_MOUNTS=0" in first)
    check("first boot mounts it", "DATA mounted" in first)
    check("the app saved its store on the stick", re.search(r"^STORE_SAVED$", first, re.M) is not None)

    fill = "dd if=/dev/urandom of=/run/mio/stick/fill bs=1M count=44 status=none; sync; echo FILL=$(sha256sum /run/mio/stick/fill | cut -c1-64)"
    second = vm(image, ["--keep", stick], [f"{STORE_EXISTS} && echo STORE_PERSISTED", "lsblk -no PARTLABEL /dev/sda", fill])
    check("second boot mounts the same partition", "DATA mounted" in second)
    check("second boot does not create another", "DATA creating" not in second)
    check("the second slot is still there", "root-b" in second)
    check("the store survived the reboot", re.search(r"^STORE_PERSISTED$", second, re.M) is not None)
    filled = re.search(r"\nFILL=([0-9a-f]{64})", second)

    third = vm(
        image, ["--keep", stick, "--pull"], ["grep -c /run/mio/stick /proc/mounts; pgrep -x mio | head -1"],
        script="sleep 6",
    )
    after_pull = re.search(r"\n0\n(\d+)\n", third)
    check("a full data partition grows in place", f"in place from {data_mib} to {data_mib * 2} MiB" in third)
    check("the filesystem grows with it", f"DATA grown to {data_mib * 2} MiB" in third)
    check("a pulled stick is unmounted", "\n0\n" in third)
    check("the app keeps running without the stick", after_pull is not None, after_pull.group(1) if after_pull else "")

    fourth = vm(
        image, ["--keep", stick, "--app", "--copy"],
        [f"grep -c /run/mio/stick /proc/mounts; stat -c %Y {MACHINES}/*/store.bin", "echo FILL=$(sha256sum /run/mio/stick/fill | cut -c1-64)"],
        script=f"sleep 9; sh stat -c %Y {MACHINES}/*/store.bin; unplug; sleep 14; sh grep -c /run/mio/stick /proc/mounts; plug; sleep 12",
    )
    nums = [int(ln) for ln in fourth.splitlines() if re.fullmatch(r"\d+", ln.strip())]
    ok = len(nums) == 4
    check("a pulled stick is unmounted before it comes back", ok and nums[1] == 0, str(nums))
    check("a stick plugged in again is mounted once", ok and nums[2] == 1, str(nums))
    check("the app saved to it again", ok and nums[3] > nums[0], str(nums))
    check("the grown data is intact", filled is not None and f"\nFILL={filled.group(1)}" in fourth)

    fifth = "No saved test image"
    if os.path.isfile(stick):
        damaged = os.path.join(tmp, "damaged.qcow2")
        raw = os.path.join(tmp, "inspect.img")
        subprocess.run(["qemu-img", "convert", "-O", "raw", stick, raw], check=True)
        table = json.loads(subprocess.check_output(["sfdisk", "--json", raw]))["partitiontable"]
        start = next(p["start"] for p in table["partitions"] if p.get("name") == "data")
        offset = start * table["sectorsize"]
        shutil.copyfile(stick, damaged)
        subprocess.run(["qemu-io", "-f", "qcow2", "-c", f"write -q -z {offset} 4096", damaged], check=True)
        fifth = vm(image, ["--keep", damaged], [
            "test -e /run/mio/data-failed && test ! -e /run/mio/mkfs.log "
            "&& ! grep -q ' /run/mio/stick ' /proc/mounts && echo DATA_DAMAGE_PRESERVED",
        ])
    check("a damaged existing filesystem stays unmounted without formatting", "\nDATA_DAMAGE_PRESERVED\n" in fifth)

    if failures:
        print("[data] logs kept in", tmp)
        for name, text in (("first", first), ("second", second), ("third", third), ("fourth", fourth), ("damaged", fifth)):
            print(f"----- {name} boot -----\n{text[-1500:]}")
    else:
        shutil.rmtree(tmp, ignore_errors=True)
    print("[data] RESULT:", "PASS" if not failures else "FAIL (" + ", ".join(failures) + ")")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
