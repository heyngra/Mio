import { createServer } from "node:http";
import { readFile, readdir } from "node:fs/promises";
import { join, dirname, extname, normalize } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "..", "..");
const pngs = join(root, ".local", "mockups");
const assets = join(root, ".local", "mockup-assets");
const previews = join(root, ".local", "previews");
const port = Number(process.argv[2] || 8787);

const TYPES = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".woff2": "font/woff2", ".jpg": "image/jpeg", ".png": "image/png", ".md": "text/plain; charset=utf-8" };

const SECTIONS = [[1, "Browse"], [11, "Player"], [21, "Status cluster, toasts, modals"], [25, "Settings"], [30, "Boot, onboarding and gamepad"], [40, "Themes"], [50, "Old 15.6\" laptop, 1366×768"], [60, "Torrents and extensions states"]];

async function gallery() {
  const files = (await readdir(pngs)).filter((f) => f.endsWith(".png")).sort();
  const built = new Set(await readdir(previews).catch(() => []));
  let html = "", section = -1;
  for (const f of files) {
    const n = parseInt(f, 10);
    const s = SECTIONS.findLastIndex(([from]) => n >= from);
    if (s !== section) {
      section = s;
      html += `<h2>${SECTIONS[s][1]}</h2>`;
    }
    const name = f.replace(/^\d+-/, "").replace(".png", "").replace(/-/g, " ");
    const img = (src) => `<a href="${src}"><img src="${src}" loading="lazy"></a>`;
    html += built.has(f)
      ? `<figure id="${f}"><div class="pair">${img("/png/" + f)}${img("/preview/" + f)}</div><figcaption>${f.slice(0, 2)} · ${name} · left: mockup, right: Slint</figcaption></figure>`
      : `<figure id="${f}">${img("/png/" + f)}<figcaption>${f.slice(0, 2)} · ${name}</figcaption></figure>`;
  }
  return `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1"><title>Anime OS mockups</title>
<style>body{margin:0;background:#0d0e13;color:#e8e9f0;font:15px system-ui,sans-serif}main{max-width:1600px;margin:auto;padding:24px}
h1{margin:0 0 4px}p{color:#9a9cb0;margin:0 0 8px}h2{margin:40px 0 12px;font-size:20px}figure{margin:0 0 28px}
img{width:100%;border-radius:10px;display:block;border:1px solid #ffffff14}figcaption{color:#9a9cb0;margin-top:8px;font-weight:600}.pair{display:grid;grid-template-columns:1fr 1fr;gap:8px}a{color:#9fb0ff}</style>
<main><h1>Anime OS mockups</h1><p>${files.length} screens at 1920×1080. Tap an image for full size. <a href="/plan">The plan (UI.md)</a></p>${html}</main>`;
}

createServer(async (req, res) => {
  const path = decodeURIComponent(new URL(req.url, "http://x").pathname);
  const send = (body, type) => { res.writeHead(200, { "Content-Type": type, "Cache-Control": "no-cache" }); res.end(body); };
  try {
    if (path === "/") return send(await gallery(), TYPES[".html"]);
    if (path === "/plan") return send(await readFile(join(here, "..", "UI.md")), TYPES[".md"]);
    const rel = normalize(path).replace(/^[\\/]+/, "");
    if (rel.includes("..")) throw new Error("bad path");
    const file = rel.startsWith("png") ? join(pngs, rel.slice(4))
      : rel.startsWith("preview") ? join(previews, rel.slice(8))
      : rel.startsWith("assets") ? join(assets, rel.slice(7))
      : rel.startsWith("live") ? join(here, rel.slice(5) || "index.html")
      : null;
    if (!file) throw new Error("not found");
    send(await readFile(file), TYPES[extname(file)] || "application/octet-stream");
  } catch {
    res.writeHead(404);
    res.end();
  }
}).listen(port, "127.0.0.1", () => console.log(`http://127.0.0.1:${port}`));
