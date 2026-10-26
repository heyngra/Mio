#!/usr/bin/env python3
import os
import re
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_IMAGE = os.environ.get("ANIMEOS_TEST_IMAGE", "/var/tmp/animeos-build/out/animeos-0.0.0-spike-test.img")
BOOT = ["--entry", "console", "--append", "animeos.mode=player animeos.player=prod", "--wait-for", "PLAYER_START prod"]
MACHINES = "/run/animeos/stick/animeos/machines"


def vm(image, extra, commands, script=None):
    cmd = [sys.executable, os.path.join(HERE, "vm-shell.py"), "--image", image, *BOOT, *extra]
    if script:
        cmd += ["--script", script]
    out = subprocess.run(cmd + commands, capture_output=True, text=True, timeout=300)
    return out.stdout + out.stderr


def main():
    image = sys.argv[1] if len(sys.argv) > 1 else DEFAULT_IMAGE
    tmp = tempfile.mkdtemp(prefix="animeos-data-")
    stick = os.path.join(tmp, "stick.qcow2")
    failures = []

    def check(name, ok, detail=""):
        print(f"[data] {'PASS' if ok else 'FAIL'}  {name} {detail}")
        if not ok:
            failures.append(name)

    first = vm(
        image, ["--disk-mib", "1536", "--keep", stick],
        ["grep -c /run/animeos/stick /proc/mounts", f"ls {MACHINES}/*/store.bin", "blockdev --getsize64 /dev/disk/by-partlabel/data"],
        script="sleep 9; keys esc; sleep 1.5; keys esc; sleep 3",
    )
    check("first boot creates the data partition", "DATA creating a 32 MiB data partition" in first)
    check("the data partition is 32 MiB", re.search(rf"\n{32 * 1024 * 1024}\n", first) is not None)
    check("first boot mounts it", "DATA mounted" in first)
    check("the app saved its store on the stick", re.search(r"machines/\S+/store\.bin", first) is not None)

    second = vm(image, ["--keep", stick], [f"ls -la {MACHINES}/*/store.bin", "lsblk -no PARTLABEL /dev/sda"])
    check("second boot mounts the same partition", "DATA mounted" in second)
    check("second boot does not create another", "DATA creating" not in second)
    check("the store survived the reboot", re.search(r"-rw[-r]+ .*/store\.bin", second) is not None)

    third = vm(
        image, ["--keep", stick, "--pull"], ["grep -c /run/animeos/stick /proc/mounts; pgrep -x animeos | head -1"],
        script="sleep 6",
    )
    after_pull = re.search(r"\n0\n(\d+)\n", third)
    check("a pulled stick is unmounted", "\n0\n" in third)
    check("the app keeps running without the stick", after_pull is not None, after_pull.group(1) if after_pull else "")

    fourth = vm(
        image, ["--keep", stick, "--app", "--copy"],
        [f"grep -c /run/animeos/stick /proc/mounts; stat -c %Y {MACHINES}/*/store.bin"],
        script=f"sleep 9; sh stat -c %Y {MACHINES}/*/store.bin; unplug; sleep 14; sh grep -c /run/animeos/stick /proc/mounts; plug; sleep 12",
    )
    nums = [int(ln) for ln in fourth.splitlines() if re.fullmatch(r"\d+", ln.strip())]
    ok = len(nums) == 4
    check("a pulled stick is unmounted before it comes back", ok and nums[1] == 0, str(nums))
    check("a stick plugged in again is mounted once", ok and nums[2] == 1, str(nums))
    check("the app saved to it again", ok and nums[3] > nums[0], str(nums))

    if failures:
        print("[data] logs kept in", tmp)
        for name, text in (("first", first), ("second", second), ("third", third), ("fourth", fourth)):
            print(f"----- {name} boot -----\n{text[-1500:]}")
    else:
        shutil.rmtree(tmp, ignore_errors=True)
    print("[data] RESULT:", "PASS" if not failures else "FAIL (" + ", ".join(failures) + ")")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
