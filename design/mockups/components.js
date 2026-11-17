const A = (path) => (path ? `/assets/${path}` : "");
const SCREENS = {};
const over = (html, overlay) => html.replace(/<\/div>\s*$/, overlay + "</div>");

const SH = window.SHOWS;
const FRIEREN = SH[0], BAKE = SH[1], BEBOP = SH[2], STEINS = SH[3], DANDADAN = SH[4], APOTHECARY = SH[5],
  BOCCHI = SH[6], SPY = SH[7], CSM = SH[8], VINLAND = SH[9], VIOLET = SH[10], YOURNAME = SH[11], ABYSS = SH[12],
  MOB = SH[13], OSHI = SH[14], JJK = SH[15], MUSHOKU = SH[16], KAGUYA = SH[17], REZERO = SH[18], EUPH = SH[19];

const title = (s) => (s.title.english || s.title.romaji).replace("’", "'");
const ic = (name, cls = "") => `<i data-lucide="${name}" class="${cls}"></i>`;
const epThumb = (s, n) => A((s.thumbs[(n - 1) % Math.max(1, s.thumbs.length)] || {}).thumb || s.banner);
const epTitle = (s, n) => ((s.thumbs[n - 1] || {}).title || `Episode ${n}`).replace(/^Episode \d+ - /, "");
const studio = (s) => (s.studios.nodes[0] || {}).name || "";
const plain = (html) => (html || "").replace(/<[^>]+>/g, "").replace(/\(Source:.*?\)/g, "").replace(/\n+/g, " ").trim();
const fmt = (f) => ({ TV: "TV", MOVIE: "Movie", OVA: "OVA", ONA: "ONA", SPECIAL: "Special" })[f] || f;
const season = (s) => (s.season ? s.season[0] + s.season.slice(1).toLowerCase() + " " : "") + (s.seasonYear || "");

const NAV = [
  ["home", "house", "Home"],
  ["search", "search", "Search"],
  ["library", "library-big", "Library"],
  ["schedule", "calendar-days", "Schedule"],
  ["files", "hard-drive", "Files"],
  ["torrents", "magnet", "Torrents"],
];

function rail(active, { torrents = 1 } = {}) {
  const item = ([id, icon, label]) => `
    <div class="nav ${id === active ? "on" : ""}">
      <div class="pill">${ic(icon)}</div>${label}
      ${id === "torrents" && torrents ? `<div class="badge">${torrents}</div>` : ""}
    </div>`;
  return `<div class="rail">
    <div class="logo">澪</div>
    ${NAV.map(item).join("")}
    <div class="spacer"></div>
    ${item(["settings", "settings", "Settings"])}
  </div>`;
}

function status({ torrent = "8.4 MB/s", stick = "ok", battery = 78, charging = false, video = false, time = "21:42", audio = "volume-2", priv = false } = {}) {
  const bat = charging ? "battery-charging" : battery <= 15 ? "battery-low" : battery <= 60 ? "battery-medium" : "battery-full";
  return `<div class="status ${video ? "on-video" : ""}">
    ${torrent ? `<div class="s hl">${ic("arrow-down")}${torrent}</div>` : ""}
    ${stick === "gone" ? `<div class="s warn">${ic("usb")}Not saving</div>` : ""}
    ${priv ? `<div class="s hl">${ic("eye-off")}Private</div>` : ""}
    <div class="s">${ic(audio)}</div>
    <div class="s">${ic("wifi")}</div>
    <div class="s ${battery <= 15 && !charging ? "warn" : ""}">${ic(bat)}${battery}%</div>
    <div class="s time">${time}</div>
  </div>`;
}

function shell(active, content, opts = {}) {
  return `<div class="shell">${rail(active, opts)}
    <div class="main">
      <div class="scroll"><div class="page">${content}</div></div>
      ${opts.noStatus ? "" : status(opts.status)}
      ${opts.overlay || ""}
    </div></div>${opts.outer || ""}`;
}

const LIST = { watching: ["Watching", "var(--accent)"], rewatching: ["Rewatching", "var(--accent)"], planning: ["Planning", "var(--dim)"],
  completed: ["Completed", "var(--ok)"], paused: ["Paused", "var(--warn)"], dropped: ["Dropped", "var(--danger)"] };
const listDot = (st) => `<span class="ldot ${st === "rewatching" ? "ring" : ""}" style="--c:${LIST[st][1]}"></span>`;
const listBadge = ([st, prog]) => `<div class="lstat">${listDot(st)}${prog || ""}</div>`;

function poster(s, { meta, count, progress, width, focus, list, noArt } = {}) {
  return `<div class="poster ${focus ? "" : ""}" ${width ? `style="width:${width}px"` : ""}>
    <div class="art ${focus ? "focus-ring" : ""}">${noArt ? `<div class="noart">${title(s)}</div>` : `<img src="${A(s.cover)}">`}
      <div class="corner">${count ? `<div class="count">${count}</div>` : ""}</div>
      ${list ? listBadge(list) : ""}
      ${progress != null && !list ? `<div class="prog"><div style="width:${progress}%"></div></div>` : ""}
    </div>
    <div class="t ell">${title(s)}</div>
    <div class="m ell">${meta ?? `${fmt(s.format)}, ${s.episodes || "?"} eps`}</div>
  </div>`;
}

function wide(s, ep, { left = "12 min left", progress = 45, width, sub } = {}) {
  return `<div class="wide" ${width ? `style="width:${width}px"` : ""}>
    <div class="art"><img src="${epThumb(s, ep)}"><div class="shade"></div>
      <div class="playbtn">${ic("play", "i20")}</div>
      <div class="on-art row">${left === "Next up" ? `Next: E${ep}` : `E${ep}, ${left}`}</div>
      ${progress != null ? `<div class="prog"><div style="width:${progress}%"></div></div>` : ""}
    </div>
    <div class="t ell">${title(s)}</div>
    <div class="m ell">${sub ?? epTitle(s, ep)}</div>
  </div>`;
}

const sectionHead = (text, more = "See all", extra = "") =>
  `<div class="section-head"><h2>${text}</h2>${extra}${more ? `<div class="more">${more}${ic("chevron-right", "i20")}</div>` : ""}</div>`;

function listRow(icon, t, s = "", trailing = "", { accent = false } = {}) {
  return `<div class="list-row"><div class="ic ${accent ? "accent" : ""}">${ic(icon, "i20")}</div>
    <div class="grow"><div class="lt ell">${t}</div>${s ? `<div class="ls">${s}</div>` : ""}</div>${trailing}</div>`;
}

const toggle = (on) => `<div class="toggle ${on ? "on" : ""}"></div>`;
const chevron = () => `<span class="faint">${ic("chevron-right", "i20")}</span>`;
const valueChevron = (v) => `<span class="dim" style="font-weight:600">${v}</span>${chevron()}`;

function toast(icon, kind, t, b, { action, timer } = {}) {
  return `<div class="toast${b || action || timer != null ? "" : " solo"}"><div class="ic ${kind}">${ic(icon, "i20")}</div>
    <div class="grow"><div class="tt">${t}</div>${b ? `<div class="tb">${b}</div>` : ""}
      ${action ? `<div style="margin-top:10px"><div class="btn sm">${action}</div></div>` : ""}
      ${timer != null ? `<div class="timer"><div style="width:${timer}%"></div></div>` : ""}
    </div><div class="x">${ic("x", "i20")}</div></div>`;
}

function osk({ suggestions = [], go = "Search" } = {}) {
  const rows = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];
  const key = (k, cls = "", w) => `<div class="k ${cls}" ${w ? `style="flex-basis:${w}px"` : ""}>${k}</div>`;
  return `<div class="osk">
    <div class="sugg">${suggestions.map((s, i) => `<div class="chip ${i === 0 ? "on" : ""}">${s}</div>`).join("")}
      <div class="grow"></div><div class="chip">${ic("keyboard", "i20")}Hide</div></div>
    <div class="krow">${[..."1234567890"].map((k) => key(k, "mod", 94)).join("")}</div>
    <div class="krow">${[...rows[0]].map((k) => key(k)).join("")}${key(ic("delete"), "mod", 120)}</div>
    <div class="krow">${key(ic("arrow-big-up"), "mod", 80)}${[...rows[1]].map((k) => key(k)).join("")}${key(go, "go", 170)}</div>
    <div class="krow">${key("?123", "mod", 120)}${[...rows[2]].map((k) => key(k)).join("")}${key("-", "", 94)}${key(";", "", 94)}${key(ic("globe"), "mod", 94)}</div>
    <div class="krow">${key("", "", 640)}</div>
  </div>`;
}
