import struct
import sys
import zlib

INFO_GUID = bytes.fromhex("3bd66749292ed84a8399f6a339e3d001")
EOW_GUID = bytes.fromhex("3b4da89280dd0e4d9e4eb1e3284eaed8")
CHUNK = 64 * 1024
META = 64 * 1024


def crc_with(buf, at):
    buf = bytearray(buf)
    buf[at:at + 4] = b"\0" * 4
    return zlib.crc32(bytes(buf))


def record(bits, bitmap, seq):
    head = struct.pack("<10sHIIQII", b"FVE-EOWBR\0", 36, 36 + len(bitmap), bits, seq, 1, 0)
    rec = bytearray(head + bitmap)
    struct.pack_into("<I", rec, 32, crc_with(rec, 32))
    return bytes(rec)


def bitmap_block(size, bits, active, stale):
    first = 64
    second = first + len(stale)
    total = second + len(active)
    head = bytearray(struct.pack("<10sHIIQQQIIII", b"FVE-EOWBM\0", 60, total, 0, 0, size, 0, first, second, len(active), 0))
    head += b"\0" * (first - len(head))
    struct.pack_into("<I", head, 56, crc_with(head, 56))
    return bytes(head) + stale + active


def convert(image_path, clear_path):
    with open(image_path, "r+b") as img, open(clear_path, "rb") as clear:
        size = img.seek(0, 2)
        img.seek(0)
        boot = bytearray(img.read(512))
        at = boot.find(INFO_GUID)
        if at < 0:
            sys.exit("no BitLocker information GUID in the boot sector")
        infos = struct.unpack_from("<3Q", boot, at + 16)
        img.seek(infos[0])
        header = img.read(64)
        backup_sectors = struct.unpack_from("<I", header, 28)[0]
        backup_offset = struct.unpack_from("<Q", header, 56)[0]

        eow = (size - 8 * CHUNK) // CHUNK * CHUNK
        reserved = [(0, CHUNK), (backup_offset, backup_sectors * 512), (eow, 2 * CHUNK)]
        reserved += [(offset, META) for offset in infos]

        bits = (size + CHUNK - 1) // CHUNK
        bitmap = bytearray(b"\xff" * ((bits + 7) // 8))
        plain = 0
        for chunk in range(1, bits, 2):
            start, end = chunk * CHUNK, min((chunk + 1) * CHUNK, size)
            if any(start < o + n and o < end for o, n in reserved):
                continue
            bitmap[chunk // 8] &= ~(1 << (chunk % 8)) & 0xFF
            clear.seek(start)
            img.seek(start)
            img.write(clear.read(end - start))
            plain += 1

        stale = record(bits, b"\xff" * len(bitmap), 1)
        active = record(bits, bytes(bitmap), 2)
        info = bytearray(struct.pack("<8sHHIIIIIII2QQ", b"FVE-EOW\0", 56, 64, 512, CHUNK, CHUNK, 0, 0, 1, 0, eow, eow, eow + 4096))
        struct.pack_into("<I", info, 36, crc_with(info, 36))
        img.seek(eow)
        img.write(bytes(info))
        img.seek(eow + 4096)
        img.write(bitmap_block(size, bits, active, stale))

        boot[at:at + 16] = EOW_GUID
        struct.pack_into("<2Q", boot, at + 40, eow, eow)
        img.seek(0)
        img.write(bytes(boot))
        print(f"{plain} of {bits} chunks left as plaintext, EOW information at {eow:#x}")
        return eow


def compare(clear_path, read_path, eow):
    with open(clear_path, "rb") as a, open(read_path, "rb") as b:
        offset = 0
        while True:
            x, y = a.read(CHUNK), b.read(CHUNK)
            if not x and not y:
                return
            if x != y and not eow <= offset < eow + 2 * CHUNK:
                sys.exit(f"read back differs at {offset:#x}")
            offset += CHUNK


if __name__ == "__main__":
    if sys.argv[1] == "convert":
        print(convert(sys.argv[2], sys.argv[3]))
    else:
        compare(sys.argv[2], sys.argv[3], int(sys.argv[4], 0))
