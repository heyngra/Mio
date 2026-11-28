import json
import os
import socket
import subprocess
import sys
import time


def pick_accel(tag="vm"):
    if not os.access("/dev/kvm", os.W_OK):
        for module in ("kvm_amd", "kvm_intel"):
            subprocess.run(["modprobe", module], stderr=subprocess.DEVNULL)
        for _ in range(20):
            if os.access("/dev/kvm", os.W_OK):
                break
            time.sleep(0.05)
    if os.access("/dev/kvm", os.W_OK):
        return "kvm"
    print(f"[{tag}] WARNING: no /dev/kvm, so QEMU emulates the CPU (TCG), about 3 times slower", file=sys.stderr)
    return "tcg"


def cpu_budget():
    return max(2, int(os.environ.get("MIO_VM_CPUS") or 0) or (os.cpu_count() or 4) // 2)


class Qmp:
    def __init__(self, path, timeout=0):
        deadline = time.time() + timeout
        while True:
            try:
                sock = socket.socket(socket.AF_UNIX)
                sock.connect(path)
                break
            except OSError:
                sock.close()
                if time.time() >= deadline:
                    raise
                time.sleep(0.5)
        self.sock = sock
        self.f = sock.makefile("rw")
        self.f.readline()
        self.run("qmp_capabilities")

    def run(self, cmd, *, deleted=None, **args):
        self.f.write(json.dumps({"execute": cmd, "arguments": args}) + "\n")
        self.f.flush()
        reply = None
        while reply is None or deleted is not None:
            line = json.loads(self.f.readline())
            if "error" in line:
                return line
            if "return" in line:
                reply = line
            elif line.get("event") == "DEVICE_DELETED" and line.get("data", {}).get("device") == deleted:
                deleted = None
        return reply

    @classmethod
    def unplug(cls, path, device):
        monitor = cls(path)
        try:
            monitor.sock.settimeout(15)
            reply = monitor.run("device_del", id=device, deleted=device)
            if "error" in reply:
                raise RuntimeError(f"cannot unplug {device}: {reply['error']}")
        finally:
            monitor.close()

    def close(self):
        self.sock.close()


def qmp(path, *commands):
    q = Qmp(path)
    try:
        return [q.run(cmd, **args) for cmd, args in commands]
    finally:
        q.close()
