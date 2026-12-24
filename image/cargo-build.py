#!/usr/bin/env python3
"""cargo build ARGS in $CARGO_TARGET_DIR, then prune what no recent build needs.

Each distinct set of ARGS records the units it used in TARGET/.mio-keep. After a
successful build, every hashed entry in deps/, build/, .fingerprint/ and examples/
(both legacy <name>-<16hex> and Cargo's build/<crate>/<16hex>/ layout) that no
record from the last KEEP_DAYS names is removed, along with orphaned uplifted
files and incremental/. Usage: cargo-build.py --release -p mio-os
Pass --prune-only to prune stale entries without running cargo build."""
import fcntl
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time

KEEP_DAYS = 14
HASHED = re.compile(r"^.+?-([0-9a-f]{16})(\..*)?$")
BARE_HASH = re.compile(r"^[0-9a-f]{16}$")
LEGACY_SUBDIRS = ("deps", ".fingerprint", "examples")


def hash_of(name, *, allow_bare=False):
    m = HASHED.match(name)
    if m:
        return m.group(1)
    if allow_bare and BARE_HASH.match(name):
        return name
    return None


def build(target, args):
    cmd = ["cargo", "build", *args, "--message-format=json-render-diagnostics"]
    env = dict(os.environ, CARGO_INCREMENTAL="0")
    proc = subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE, text=True)
    hashes, paths = set(), set()
    for line in proc.stdout:
        try:
            msg = json.loads(line)
        except ValueError:
            sys.stderr.write(line)
            continue
        if msg.get("reason") == "compiler-artifact":
            found = list(msg.get("filenames") or []) + [msg.get("executable") or ""]
        elif msg.get("reason") == "build-script-executed":
            found = [msg.get("out_dir") or ""]
        else:
            continue
        for path in filter(None, found):
            rel = os.path.relpath(path, target)
            segs = rel.split(os.sep)
            parts = [
                hash_of(p, allow_bare=(i >= 2 and segs[i - 2] == "build"))
                for i, p in enumerate(segs)
            ]
            if any(parts):
                hashes.update(filter(None, parts))
                continue
            paths.add(rel)
    code = proc.wait()
    inodes = {}
    for rel in paths:
        uplifted = uplift_source(os.path.join(target, rel), inodes)
        if uplifted:
            hashes.add(uplifted)
    return code, hashes, paths


def index_profile_inodes(profile_dir):
    table = {}
    deps = os.path.join(profile_dir, "deps")
    if os.path.isdir(deps):
        for entry in os.scandir(deps):
            h = hash_of(entry.name)
            if h and entry.is_file(follow_symlinks=False):
                table[entry.inode()] = h
    build_dir = os.path.join(profile_dir, "build")
    if os.path.isdir(build_dir):
        for crate in os.scandir(build_dir):
            if not crate.is_dir(follow_symlinks=False) or hash_of(crate.name):
                continue
            for unit in os.scandir(crate.path):
                if not unit.is_dir(follow_symlinks=False) or not BARE_HASH.match(unit.name):
                    continue
                out_dir = os.path.join(unit.path, "out")
                if not os.path.isdir(out_dir):
                    continue
                for entry in os.scandir(out_dir):
                    if entry.is_file(follow_symlinks=False):
                        table[entry.inode()] = unit.name
    return table


def uplift_source(path, inodes):
    profile_dir = os.path.dirname(path)
    if profile_dir not in inodes:
        inodes[profile_dir] = index_profile_inodes(profile_dir)
    try:
        return inodes[profile_dir].get(os.stat(path).st_ino)
    except OSError:
        return None


def records(keep_dir):
    hashes, paths = set(), set()
    cutoff = time.time() - KEEP_DAYS * 86400
    for entry in os.scandir(keep_dir):
        if not entry.name.endswith(".json"):
            continue
        if entry.stat().st_mtime < cutoff:
            os.remove(entry.path)
            continue
        try:
            with open(entry.path) as f:
                rec = json.load(f)
        except (OSError, ValueError):
            os.remove(entry.path)
            continue
        hashes.update(rec.get("hashes", []))
        paths.update(rec.get("paths", []))
    return hashes, paths


def size_of(path):
    if os.path.isdir(path) and not os.path.islink(path):
        total = 0
        for root, _, files in os.walk(path):
            for name in files:
                try:
                    total += os.lstat(os.path.join(root, name)).st_blocks * 512
                except OSError:
                    pass
        return total
    try:
        st = os.lstat(path)
        return st.st_blocks * 512 if st.st_nlink == 1 else 0
    except OSError:
        return 0


def remove(path):
    freed = size_of(path)
    if os.path.isdir(path) and not os.path.islink(path):
        shutil.rmtree(path, ignore_errors=True)
    else:
        try:
            os.remove(path)
        except FileNotFoundError:
            pass
    return freed


def prune_profile(target, profile, hashes, paths):
    base = os.path.join(target, profile)
    locks = []
    for name in (".cargo-build-lock", ".cargo-lock"):
        path = os.path.join(base, name)
        if name == ".cargo-lock" or os.path.exists(path):
            locks.append(open(path, "a"))
            fcntl.flock(locks[-1], fcntl.LOCK_EX)
    try:
        return prune_locked(base, profile, hashes, paths)
    finally:
        for lock in reversed(locks):
            lock.close()


def is_profile_dir(path):
    return any(
        os.path.isdir(os.path.join(path, marker))
        for marker in (".fingerprint", "deps", "build")
    )


def prune_locked(base, profile, hashes, paths):
    removed = freed = 0
    incremental = os.path.join(base, "incremental")
    if os.path.isdir(incremental) and os.listdir(incremental):
        freed += remove(incremental)
        removed += 1
    for sub in LEGACY_SUBDIRS:
        folder = os.path.join(base, sub)
        if not os.path.isdir(folder):
            continue
        for entry in os.scandir(folder):
            h = hash_of(entry.name)
            if h and h not in hashes:
                freed += remove(entry.path)
                removed += 1
    build_dir = os.path.join(base, "build")
    if os.path.isdir(build_dir):
        for entry in os.scandir(build_dir):
            h = hash_of(entry.name)
            if h:
                if h not in hashes:
                    freed += remove(entry.path)
                    removed += 1
            elif entry.is_dir(follow_symlinks=False):
                for unit in os.scandir(entry.path):
                    if BARE_HASH.match(unit.name) and unit.name not in hashes:
                        freed += remove(unit.path)
                        removed += 1
                try:
                    if not any(os.scandir(entry.path)):
                        os.rmdir(entry.path)
                except OSError:
                    pass
    stems = {os.path.splitext(p)[0] for p in paths}
    for entry in os.scandir(base):
        if entry.name.startswith(".") or not entry.is_file(follow_symlinks=False):
            continue
        rel = os.path.join(profile, entry.name)
        if rel in paths or (rel.endswith(".d") and rel[:-2] in stems):
            continue
        if entry.stat(follow_symlinks=False).st_nlink == 1:
            freed += remove(entry.path)
            removed += 1
    return removed, freed


def prune_target(target, keep_dir):
    kept_hashes, kept_paths = records(keep_dir)
    removed = freed = 0
    for entry in os.scandir(target):
        if entry.name.startswith(".") or not entry.is_dir(follow_symlinks=False):
            continue
        if is_profile_dir(entry.path):
            r, f = prune_profile(target, entry.name, kept_hashes, kept_paths)
            removed += r
            freed += f
    if removed:
        print(f"cargo-build: pruned {removed} stale entries, {freed >> 20} MiB", file=sys.stderr)
    return removed, freed


def main():
    target = os.environ.get("CARGO_TARGET_DIR")
    if not target:
        raise SystemExit("cargo-build: set CARGO_TARGET_DIR")
    target = os.path.abspath(target)
    args = sys.argv[1:]
    keep_dir = os.path.join(target, ".mio-keep")
    if args == ["--prune-only"]:
        if not os.path.isdir(keep_dir):
            return 0
        with open(os.path.join(keep_dir, ".lock"), "a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            prune_target(target, keep_dir)
        return 0
    os.makedirs(keep_dir, exist_ok=True)
    with open(os.path.join(keep_dir, ".lock"), "a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        code, hashes, paths = build(target, args)
        if code != 0:
            return code
        key = hashlib.sha256("\0".join(args).encode()).hexdigest()[:16]
        tmp = os.path.join(keep_dir, f"{key}.tmp")
        with open(tmp, "w") as f:
            json.dump({"args": args, "hashes": sorted(hashes), "paths": sorted(paths)}, f)
        os.replace(tmp, os.path.join(keep_dir, f"{key}.json"))
        prune_target(target, keep_dir)
    return 0


if __name__ == "__main__":
    sys.exit(main())
