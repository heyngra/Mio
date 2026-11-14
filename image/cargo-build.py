#!/usr/bin/env python3
"""cargo build ARGS in $CARGO_TARGET_DIR, then prune what no recent build needs.

Each distinct set of ARGS records the units it used in TARGET/.mio-keep. After a
successful build, every hashed entry in deps/, build/, .fingerprint/ and examples/
that no record from the last KEEP_DAYS names is removed, along with orphaned
uplifted files and incremental/. Usage: cargo-build.py --release -p mio-os"""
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
SUBDIRS = ("deps", "build", ".fingerprint", "examples")


def hash_of(name):
    m = HASHED.match(name)
    return m.group(1) if m else None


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
            parts = [hash_of(p) for p in os.path.relpath(path, target).split(os.sep)]
            if any(parts):
                hashes.update(filter(None, parts))
                continue
            paths.add(os.path.relpath(path, target))
    code = proc.wait()
    inodes = {}
    for rel in paths:
        uplifted = uplift_source(os.path.join(target, rel), inodes)
        if uplifted:
            hashes.add(uplifted)
    return code, hashes, paths


def uplift_source(path, inodes):
    deps = os.path.join(os.path.dirname(path), "deps")
    if deps not in inodes:
        table = {}
        if os.path.isdir(deps):
            for entry in os.scandir(deps):
                h = hash_of(entry.name)
                if h and entry.is_file(follow_symlinks=False):
                    table[entry.inode()] = h
        inodes[deps] = table
    try:
        return inodes[deps].get(os.stat(path).st_ino)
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


def prune_locked(base, profile, hashes, paths):
    removed = freed = 0
    incremental = os.path.join(base, "incremental")
    if os.path.isdir(incremental) and os.listdir(incremental):
        freed += remove(incremental)
        removed += 1
    for sub in SUBDIRS:
        folder = os.path.join(base, sub)
        if not os.path.isdir(folder):
            continue
        for entry in os.scandir(folder):
            h = hash_of(entry.name)
            if h and h not in hashes:
                freed += remove(entry.path)
                removed += 1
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


def main():
    target = os.environ.get("CARGO_TARGET_DIR")
    if not target:
        raise SystemExit("cargo-build: set CARGO_TARGET_DIR")
    target = os.path.abspath(target)
    args = sys.argv[1:]
    keep_dir = os.path.join(target, ".mio-keep")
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
        kept_hashes, kept_paths = records(keep_dir)
        removed = freed = 0
        for entry in os.scandir(target):
            if entry.is_dir() and os.path.isdir(os.path.join(entry.path, ".fingerprint")):
                r, f = prune_profile(target, entry.name, kept_hashes, kept_paths)
                removed += r
                freed += f
        if removed:
            print(f"cargo-build: pruned {removed} stale entries, {freed >> 20} MiB", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
