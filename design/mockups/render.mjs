import { createServer } from "node:http";
import { readFile, writeFile, mkdir, mkdtemp, rm } from "node:fs/promises";
import { existsSync } from "node:fs";
import { execFile } from "node:child_process";
import { join, dirname, extname } from "node:path";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "..", "..");
const assets = join(root, ".local", "mockup-assets");
const out = join(root, ".local", "mockups");

const L = [1536, 864, 1.25], S = [1366, 768, 1];
const SHOTS = [
  ["01-home", "home", "dusk", ...L],
  ["02-library", "library", "dusk", ...L],
  ["02b-library-no-art", "library-no-art", "dusk", ...L],
  ["03-series", "series", "dusk", ...L],
  ["03f-series-filler", "series-filler", "dusk", 1536, 1400, 1.25],
  ["12f-player-next-filler", "player-next-filler", "dusk", ...L],
  ["04-search", "search", "dusk", ...L],
  ["05-search-keyboard", "search-osk", "dusk", ...L],
  ["06-schedule", "schedule", "dusk", ...L],
  ["07-files", "files", "dusk", ...L],
  ["08-torrents", "torrents", "dusk", ...L],
  ["09-torrent-add", "torrent-add", "dusk", ...L],
  ["10-torrent-picker", "torrent-picker", "dusk", ...L],
  ["11-player-clean", "player-clean", "dusk", ...L],
  ["12-player-controls", "player-controls", "dusk", ...L],
  ["13-player-scrub", "player-scrub", "dusk", ...L],
  ["14-player-episodes", "player-episodes", "dusk", ...L],
  ["15-player-subtitles", "player-settings", "dusk", ...L],
  ["16-player-skip", "player-skip", "dusk", ...L],
  ["17-player-next", "player-next", "dusk", ...L],
  ["18-player-gestures", "player-gestures", "dusk", ...L],
  ["19-player-buffering", "player-buffering", "dusk", ...L],
  ["20-player-battery", "player-battery", "dusk", ...L],
  ["21-quick-settings", "quick-settings", "dusk", ...L],
  ["22-mixer", "mixer", "dusk", ...L],
  ["23-toasts", "toasts", "dusk", ...L],
  ["24-usb-removed", "modal-usb", "dusk", ...L],
  ["25-settings-appearance", "settings-appearance", "dusk", ...L],
  ["26-settings-network-vpn", "settings-network", "dusk", ...L],
  ["27-settings-extensions", "settings-extensions", "dusk", ...L],
  ["28-settings-accounts", "settings-accounts", "dusk", ...L],
  ["28b-account-signin", "account-signin", "dusk", ...L],
  ["29-settings-updates", "settings-updates", "dusk", ...L],
  ["30-boot-splash", "boot-splash", "dusk", ...L],
  ["31-boot-unplugged", "boot-unplugged", "dusk", ...L],
  ["32-boot-error", "boot-error", "dusk", ...L],
  ["33-onboarding-language", "onboarding-language", "dusk", ...L],
  ["34-onboarding-keyboard", "onboarding-keyboard", "dusk", ...L],
  ["35b-onboarding-wifi-password", "onboarding-wifi-password", "dusk", ...L],
  ["35-onboarding-wifi", "onboarding-wifi", "dusk", ...L],
  ["36-onboarding-theme", "onboarding-theme", "dusk", ...L],
  ["37-onboarding-accounts", "onboarding-accounts", "dusk", ...L],
  ["38-gamepad", "gamepad", "dusk", ...L],
  ["40-theme-midnight", "home", "midnight", ...L],
  ["41-theme-amethyst", "home", "amethyst", ...L],
  ["42-theme-sakura", "home", "sakura", ...L],
  ["43-theme-daylight", "home", "daylight", ...L],
  ["44-theme-pastel", "home", "pastel", ...L],
  ["45-daylight-series", "series", "daylight", ...L],
  ["46-pastel-settings", "settings-appearance", "pastel", ...L],
  ["50-small-home", "home", "dusk", ...S],
  ["51-small-player", "player-controls", "dusk", ...S],
  ["52-small-series", "series", "dusk", ...S],
  ["60-series-no-sources", "series-no-sources", "dusk", ...L],
  ["61-torrent-files", "torrent-files", "dusk", ...L],
  ["62-picker-empty", "picker-empty", "dusk", ...L],
  ["63-picker-offline", "picker-offline", "dusk", ...L],
  ["64-picker-stutter", "picker-stutter", "dusk", ...L],
  ["65-extension-add", "extension-add", "dusk", ...L],
  ["66-extension-add-error", "extension-add-error", "dusk", ...L],
  ["67-extension-settings", "extension-settings", "dusk", ...L],
  ["68-settings-extensions-empty", "settings-extensions-empty", "dusk", ...L],
  ["69-settings-torrents", "settings-torrents", "dusk", ...L],
  ["70-player-next-release", "player-next-release", "dusk", ...L],
  ["80-settings-sound", "settings-sound", "dusk", ...L],
  ["81-settings-sound-pairing", "settings-sound-pairing", "dusk", ...L],
  ["82-settings-sound-off", "settings-sound-off", "dusk", ...L],
  ["83-settings-sound-missing", "settings-sound-missing", "dusk", ...L],
  ["84-mixer-bluetooth", "mixer-bluetooth", "dusk", ...L],
  ["85-quick-settings-bluetooth", "quick-settings-bluetooth", "dusk", ...L],
  ["86-toasts-output", "toasts-output", "dusk", ...L],
  ["87-player-audio-delay", "player-audio-delay", "dusk", ...L],
  ["90-library-lists", "library-lists", "dusk", ...L],
  ["91-badges", "badges", "dusk", ...L],
  ["92-series-list", "series-list", "dusk", ...L],
  ["93-status-menu", "status-menu", "dusk", ...L],
  ["94-edit-anilist", "edit-anilist", "dusk", ...L],
  ["95-edit-mal", "edit-mal", "dusk", ...L],
  ["96-edit-scores", "edit-scores", "dusk", ...L],
  ["97-toast-move", "toast-move", "dusk", ...L],
  ["98-private-chip", "private-chip", "dusk", ...L],
  ["99-search-facet", "search-facet", "dusk", ...L],
  ["100-accounts-signin-again", "accounts-signin-again", "dusk", ...L],
  ["101-signin-unreachable", "signin-unreachable", "dusk", ...L],
  ["102-signin-scanned", "signin-scanned", "dusk", ...L],
  ["103-home-lists", "home-lists", "dusk", ...L],
  ["104-home-lists-lower", "home-lists-lower", "dusk", ...L],
  ["105-library-filtered", "library-filtered", "dusk", ...L],
  ["106-library-card-menu", "library-card-menu", "dusk", ...L],
  ["107-library-card-menu-drive", "library-card-menu-drive", "dusk", ...L],
  ["108-library-deleted", "library-deleted", "dusk", ...L],
  ["110-speed", "night-speed", "dusk", ...L],
  ["111-sleep", "night-sleep", "dusk", ...L],
  ["112-sleep-end", "night-sleep-end", "dusk", ...L],
  ["113-welcome", "night-welcome", "dusk", ...L],
  ["114-ob-time", "night-ob-time", "dusk", ...L],
  ["115-ob-sources", "night-ob-sources", "dusk", ...L],
  ["116-ob-library", "night-ob-library", "dusk", ...L],
  ["117-ob-player", "night-ob-player", "dusk", ...L],
  ["118-fix-match", "night-fix-match", "dusk", ...L],
  ["119-sound-device", "night-sound-device", "dusk", ...L],
  ["120-sound-button-menu", "night-sound-button-menu", "dusk", ...L],
  ["121-updates-downloading", "night-updates-downloading", "dusk", ...L],
  ["122-updates-ready", "night-updates-ready", "dusk", ...L],
  ["123-updates-none", "night-updates-none", "dusk", ...L],
  ["124-sftp", "night-sftp", "dusk", ...L],
  ["125-sftp-error", "night-sftp-error", "dusk", ...L],
  ["126-bitlocker", "night-bitlocker", "dusk", ...L],
  ["127-picker-all", "night-picker-all", "dusk", ...L],
  ["128-related", "night-related", "dusk", ...L],
  ["129-quick", "night-quick", "dusk", ...L],
  ["130-appearance", "night-appearance", "dusk", ...L],
  ["131-settings-player", "night-settings-player", "dusk", ...L],
  ["132-settings-subtitles", "night-settings-subtitles", "dusk", ...L],
  ["133-pad-xbox", "pad-map-xbox", "dusk", ...L],
  ["134-pad-swapped", "pad-map-swapped", "dusk", ...L],
  ["135-pad-listening", "pad-map-listening", "dusk", ...L],
  ["136-pad-pressed", "pad-map-pressed", "dusk", ...L],
  ["137-pad-nintendo", "pad-map-nintendo", "dusk", ...L],
  ["138-pad-small", "pad-map-xbox", "dusk", ...S],
  ["139-screens-settings", "screens-settings", "dusk", ...L],
  ["140-screens-role-menu", "screens-role-menu", "dusk", ...L],
  ["141-screens-three", "screens-three", "dusk", ...L],
  ["142-screens-confirm", "screens-confirm", "dusk", ...L],
  ["143-screens-connected", "screens-connected", "dusk", ...L],
  ["144-screens-reset", "screens-reset", "dusk", ...L],
  ["145-screens-identify", "screens-identify", "dusk", ...L],
  ["146-screens-remote", "screens-remote", "dusk", ...L],
  ["147-screens-video-only", "screens-video-only", "dusk", ...L],
  ["148-screens-companion-episodes", "screens-companion-episodes", "dusk", ...L],
  ["149-screens-companion-info", "screens-companion-info", "dusk", ...L],
  ["150-screens-companion-settings", "screens-companion-settings", "dusk", ...L],
  ["151-screens-companion-clock", "screens-companion-clock", "dusk", ...L],
  ["152-screens-idle-continue", "screens-idle-continue", "dusk", ...L],
  ["153-screens-idle-airing", "screens-idle-airing", "dusk", ...L],
  ["154-screens-focus", "screens-focus", "dusk", ...L],
  ["155-torrents-idle", "torrents-idle", "dusk", ...L],
  ["156-torrents-empty", "torrents-empty", "dusk", ...L],
  ["157-torrents-light", "torrents", "daylight", ...L],
  ["160-partitions-files", "partitions-files", "dusk", ...L],
  ["161-partitions-storage", "partitions-storage", "dusk", ...L],
  ["162-partitions-warning", "partitions-warning", "dusk", ...L],
  ["163-partitions-manager", "partitions-manager", "dusk", ...L],
  ["164-partitions-create", "partitions-create", "dusk", ...L],
  ["165-partitions-resize", "partitions-resize", "dusk", ...L],
  ["166-partitions-delete", "partitions-delete", "dusk", ...L],
  ["167-partitions-busy", "partitions-busy", "dusk", ...L],
];

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".woff2": "font/woff2", ".ttf": "font/ttf", ".jpg": "image/jpeg", ".png": "image/png" };
const server = createServer(async (req, res) => {
  const path = decodeURIComponent(new URL(req.url, "http://x").pathname);
  const file = path.startsWith("/assets/") ? join(assets, path.slice(8)) : join(here, path === "/" ? "index.html" : path.slice(1));
  try {
    const body = await readFile(file);
    res.writeHead(200, { "Content-Type": TYPES[extname(file)] || "application/octet-stream" });
    res.end(body);
  } catch {
    res.writeHead(404);
    res.end();
  }
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const port = server.address().port;

const browser = process.env.MIO_BROWSER || [
  "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
  "C:/Program Files/Google/Chrome/Application/chrome.exe",
].find(existsSync);
if (!browser) throw new Error("no Edge or Chrome found: set MIO_BROWSER to a Chromium-based browser");
await mkdir(out, { recursive: true });
const profile = await mkdtemp(join(tmpdir(), "mockups-"));
const measuring = process.argv[2] === "--measure";
const filter = process.argv[measuring ? 3 : 2];
const measured = join(root, ".local", "measure");
if (measuring) await mkdir(measured, { recursive: true });

const run = (args) => new Promise((resolve) => execFile(browser, args, { timeout: 60000, maxBuffer: 64 << 20 }, (err, so, se) => resolve(err ? se || String(err) : measuring ? { dom: so } : null)));
const jobs = SHOTS.filter(([name]) => !filter || name.includes(filter));
for (let i = 0; i < jobs.length; i += 4) {
  await Promise.all(jobs.slice(i, i + 4).map(async ([name, screen, theme, w, h, scale], j) => {
    const res = await run([
      "--headless=new", "--disable-gpu", "--hide-scrollbars", "--no-first-run", "--no-default-browser-check",
      `--user-data-dir=${profile}-${j}`, `--force-device-scale-factor=${scale}`, `--window-size=${w},${h}`,
      "--virtual-time-budget=6000",
      measuring ? "--dump-dom" : `--screenshot=${join(out, name + ".png")}`,
      `http://127.0.0.1:${port}/index.html?screen=${screen}&theme=${theme}${measuring ? `&measure&w=${w}&h=${h}` : ""}`,
    ]);
    if (measuring && res && res.dom) {
      const m = [...res.dom.matchAll(/<pre id="measure">([\s\S]*?)<\/pre>/g)].pop();
      const text = m ? m[1].replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&amp;/g, "&").replace(/&quot;/g, '"') : "";
      await writeFile(join(measured, name + ".txt"), `${name}: screen=${screen} theme=${theme}, ${w}x${h} logical px at scale ${scale}
${text}
`);
      console.log(name, text ? "measured" : "FAILED no measure block");
    } else console.log(name, typeof res === "string" ? "FAILED " + res.slice(0, 200) : "ok");
  }));
}
server.close();
for (let j = 0; j < 4; j++) await rm(`${profile}-${j}`, { recursive: true, force: true }).catch(() => {});
await rm(profile, { recursive: true, force: true });
