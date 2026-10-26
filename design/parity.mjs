import { readFile, writeFile, mkdir, readdir } from "node:fs/promises";
import { inflateSync, deflateSync } from "node:zlib";
import { join, dirname, basename } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const shotsDir = join(root, ".local", "shots", "parity");
const mockDir = join(root, ".local", "mockups");
const outDir = join(root, ".local", "parity");

const PAIRS = {
  home: "01-home",
  "home-selected": "01-home",
  library: "02-library",
  "library-selected": "02-library",
  series: "03-series",
  "search-typing": "04-search",
  "search-osk": "05-search-keyboard",
  browser: "07-files",
  settings: "25-settings-appearance",
  "settings-page": "25-settings-appearance",
  player: "12-player-controls",
  "player-episodes": "14-player-episodes",
  "player-subs": "15-player-subtitles",
  "player-next": "17-player-next",
};

const CHANNELS = { 2: 3, 6: 4 };

function decode(buf) {
  if (buf.readUInt32BE(0) !== 0x89504e47) throw new Error("not a png");
  let at = 8;
  let width = 0;
  let height = 0;
  let kind = 0;
  const parts = [];
  while (at < buf.length) {
    const len = buf.readUInt32BE(at);
    const tag = buf.toString("ascii", at + 4, at + 8);
    const body = buf.subarray(at + 8, at + 8 + len);
    if (tag === "IHDR") {
      width = body.readUInt32BE(0);
      height = body.readUInt32BE(4);
      if (body[8] !== 8 || body[12] !== 0) throw new Error("only 8 bit, non-interlaced pngs");
      kind = body[9];
    } else if (tag === "IDAT") parts.push(body);
    at += 12 + len;
  }
  const ch = CHANNELS[kind];
  if (!ch) throw new Error(`color type ${kind} not handled`);
  const raw = inflateSync(Buffer.concat(parts));
  const stride = width * ch;
  const out = Buffer.alloc(width * height * 4);
  const rows = Buffer.alloc((stride + 1) * height);
  raw.copy(rows, 0, 0, (stride + 1) * height);
  for (let y = 0; y < height; y++) {
    const base = y * (stride + 1);
    const filter = rows[base];
    const cur = rows.subarray(base + 1, base + 1 + stride);
    const prev = y > 0 ? rows.subarray(base - stride, base) : null;
    for (let i = 0; i < stride; i++) {
      const a = i >= ch ? cur[i - ch] : 0;
      const b = prev ? prev[i] : 0;
      const c = prev && i >= ch ? prev[i - ch] : 0;
      let v = cur[i];
      if (filter === 1) v += a;
      else if (filter === 2) v += b;
      else if (filter === 3) v += (a + b) >> 1;
      else if (filter === 4) {
        const p = a + b - c;
        const pa = Math.abs(p - a);
        const pb = Math.abs(p - b);
        const pc = Math.abs(p - c);
        v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      } else if (filter !== 0) throw new Error(`filter ${filter}`);
      cur[i] = v & 0xff;
    }
    for (let x = 0; x < width; x++) {
      const s = x * ch;
      const d = (y * width + x) * 4;
      out[d] = cur[s];
      out[d + 1] = cur[s + 1];
      out[d + 2] = cur[s + 2];
      out[d + 3] = ch === 4 ? cur[s + 3] : 255;
    }
  }
  return { width, height, data: out };
}

const crcTable = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
function crc32(buf) {
  let c = 0xffffffff;
  for (const byte of buf) c = crcTable[(c ^ byte) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function chunk(out, tag, body) {
  const len = Buffer.alloc(4);
  len.writeUInt32BE(body.length);
  const head = Buffer.concat([len, Buffer.from(tag, "ascii"), body]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(head.subarray(4)));
  out.push(head, crc);
}

function encode({ width, height, data }) {
  const out = [Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])];
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 6;
  chunk(out, "IHDR", ihdr);
  const stride = width * 4;
  const raw = Buffer.alloc((stride + 1) * height);
  for (let y = 0; y < height; y++) data.copy(raw, y * (stride + 1) + 1, y * stride, (y + 1) * stride);
  chunk(out, "IDAT", deflateSync(raw, { level: 6 }));
  chunk(out, "IEND", Buffer.alloc(0));
  return Buffer.concat(out);
}

function compare(a, b, tolerance) {
  const { width, height } = a;
  const diff = { width, height, data: Buffer.alloc(width * height * 4) };
  let bad = 0;
  let total = 0;
  for (let i = 0; i < a.data.length; i += 4) {
    const d = Math.max(
      Math.abs(a.data[i] - b.data[i]),
      Math.abs(a.data[i + 1] - b.data[i + 1]),
      Math.abs(a.data[i + 2] - b.data[i + 2]),
    );
    total += d;
    const hit = d > tolerance;
    if (hit) bad++;
    const dim = 0.35;
    diff.data[i] = hit ? 255 : a.data[i] * dim;
    diff.data[i + 1] = hit ? 0 : a.data[i + 1] * dim;
    diff.data[i + 2] = hit ? 255 : a.data[i + 2] * dim;
    diff.data[i + 3] = 255;
  }
  return { diff, bad, mean: total / (a.data.length / 4) };
}

function stack(top, bottom) {
  const { width, height } = top;
  const out = { width, height: height * 2, data: Buffer.alloc(width * height * 2 * 4) };
  top.data.copy(out.data, 0);
  bottom.data.copy(out.data, width * height * 4);
  return out;
}

const filter = process.argv[2];
await mkdir(outDir, { recursive: true });
const shots = new Set((await readdir(shotsDir)).map((f) => basename(f, ".png")));
const rows = [];
for (const [shot, mock] of Object.entries(PAIRS)) {
  if (!shots.has(shot) || (filter && !shot.includes(filter))) continue;
  const app = decode(await readFile(join(shotsDir, shot + ".png")));
  const spec = decode(await readFile(join(mockDir, mock + ".png")));
  if (app.width !== spec.width || app.height !== spec.height) {
    rows.push({ shot, mock, note: `size ${app.width}x${app.height} vs ${spec.width}x${spec.height}` });
    continue;
  }
  const { diff, bad, mean } = compare(app, spec, 24);
  await writeFile(join(outDir, shot + ".diff.png"), encode(diff));
  await writeFile(join(outDir, shot + ".stack.png"), encode(stack(spec, app)));
  rows.push({ shot, mock, percent: (100 * bad) / (app.width * app.height), mean, width: app.width, height: app.height });
}

const list = rows.sort((a, b) => (b.percent ?? 100) - (a.percent ?? 100));
const md = [
  "# App vs mockup",
  "",
  "`pixels` is the share of the 1920x1080 frame that differs by more than 24 in any channel. Content and art differ by",
  "design, so read it as a ranking, not a grade.",
  "",
  "| screen | mockup | pixels | mean color delta |",
  "| --- | --- | --- | --- |",
  ...list.map((r) =>
    r.note
      ? `| ${r.shot} | ${r.mock} | ${r.note} | |`
      : `| ${r.shot} | ${r.mock} | ${r.percent.toFixed(1)}% | ${r.mean.toFixed(1)} |`,
  ),
  "",
];
await writeFile(join(outDir, "report.md"), md.join("\n"));
await writeFile(join(outDir, "report.json"), JSON.stringify(list, null, 2));
console.log(md.join("\n"));
