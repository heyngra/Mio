#!/usr/bin/env python3
import os
import struct
import sys

ALLOWED = {
    "usr/lib/x86_64-linux-gnu/caca/libgl_plugin.so.0.0.0",
}
EM_X86_64 = 62
PT_LOAD = 1
PT_DYNAMIC = 2
DT_NEEDED = 1
DT_STRTAB = 5
DT_RPATH = 15
DT_RUNPATH = 29


def dynamic(path):
    with open(path, "rb") as f:
        head = f.read(64)
        if len(head) < 64 or head[:4] != b"\x7fELF" or head[4] != 2 or head[5] != 1:
            return None
        if struct.unpack_from("<H", head, 18)[0] != EM_X86_64:
            return None
        phoff = struct.unpack_from("<Q", head, 32)[0]
        phentsize, phnum = struct.unpack_from("<HH", head, 54)
        f.seek(phoff)
        table = f.read(phentsize * phnum)
        loads = []
        dyn = None
        for i in range(phnum):
            p_type, _, p_offset, p_vaddr, _, p_filesz, _, _ = struct.unpack_from("<IIQQQQQQ", table, i * phentsize)
            if p_type == PT_LOAD:
                loads.append((p_vaddr, p_offset, p_filesz))
            elif p_type == PT_DYNAMIC:
                dyn = (p_offset, p_filesz)
        if dyn is None:
            return None
        f.seek(dyn[0])
        data = f.read(dyn[1])
        entries = [struct.unpack_from("<qQ", data, i) for i in range(0, len(data) - 15, 16)]
        strtab = next((v for t, v in entries if t == DT_STRTAB), None)
        if strtab is None:
            return None
        base = next((off + strtab - va for va, off, size in loads if va <= strtab < va + size), None)
        if base is None:
            return None

        def string(offset):
            f.seek(base + offset)
            out = b""
            while b"\0" not in out:
                chunk = f.read(256)
                if not chunk:
                    break
                out += chunk
            return out.split(b"\0", 1)[0].decode()

        needed = [string(v) for t, v in entries if t == DT_NEEDED]
        paths = [p for t, v in entries if t in (DT_RPATH, DT_RUNPATH) for p in string(v).split(":") if p]
        return needed, paths


def resolve(root, path, depth=0):
    if depth > 40:
        return None
    parts = [p for p in path.split("/") if p]
    current = ""
    for i, part in enumerate(parts):
        candidate = f"{current}/{part}"
        full = root + candidate
        if os.path.islink(full):
            target = os.readlink(full)
            rest = "/".join(parts[i + 1:])
            joined = target if target.startswith("/") else f"{current}/{target}"
            return resolve(root, f"{joined}/{rest}" if rest else joined, depth + 1)
        if not os.path.exists(full):
            return None
        current = os.path.normpath(candidate)
    return current or "/"


def ld_dirs(root):
    dirs = []
    conf = os.path.join(root, "etc/ld.so.conf.d")
    if os.path.isdir(conf):
        for name in sorted(os.listdir(conf)):
            if name.endswith(".conf"):
                with open(os.path.join(conf, name)) as f:
                    dirs += [line.strip() for line in f if line.strip().startswith("/")]
    return dirs + ["/usr/lib/x86_64-linux-gnu", "/usr/lib", "/lib/x86_64-linux-gnu", "/lib"]


def main():
    root = os.path.abspath(sys.argv[1])
    default = ld_dirs(root)
    missing = []
    checked = 0
    for dirpath, dirnames, filenames in os.walk(root):
        rel_dir = os.path.relpath(dirpath, root)
        if rel_dir.split(os.sep)[0] in ("proc", "sys", "dev", "run", "tmp"):
            dirnames[:] = []
            continue
        for name in filenames:
            full = os.path.join(dirpath, name)
            if os.path.islink(full) or not os.path.isfile(full) or name.endswith(".ko"):
                continue
            try:
                info = dynamic(full)
            except (OSError, struct.error, UnicodeDecodeError):
                continue
            if info is None:
                continue
            checked += 1
            needed, paths = info
            rel = os.path.relpath(full, root).replace(os.sep, "/")
            origin = "/" + os.path.dirname(rel)
            search = [p.replace("$ORIGIN", origin).replace("${ORIGIN}", origin) for p in paths] + default + [origin]
            for lib in needed:
                if "/" in lib:
                    found = resolve(root, lib)
                else:
                    found = next((r for d in search if (r := resolve(root, f"{d}/{lib}"))), None)
                if found is None and rel not in ALLOWED:
                    missing.append(f"{rel}: {lib}")
    if missing:
        print("unresolved NEEDED libraries:", file=sys.stderr)
        for line in missing:
            print(f"  {line}", file=sys.stderr)
        sys.exit(1)
    print(f"all NEEDED libraries resolve ({checked} ELF files)")


if __name__ == "__main__":
    main()
