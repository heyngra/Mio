const SCREEN_LIST = {
  laptop: { n: 1, name: "Built-in screen", mode: "1920 × 1080, 60 Hz" },
  tv: { n: 2, name: "Samsung TV", mode: "3840 × 2160, 60 Hz" },
  monitor: { n: 3, name: "Dell U2723", mode: "2560 × 1440, 144 Hz" },
};

const screenBox = (s, { x, y, w, h, on, main, role, drag }) => `<div style="position:absolute;left:${x}px;top:${y}px;width:${w}px;height:${h}px;border-radius:12px;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:4px;
  background:${on ? "var(--accent)" : "var(--surface-3)"};color:${on ? "var(--on-accent)" : "var(--text)"};${drag ? "box-shadow:0 18px 36px var(--shadow);outline:2px dashed var(--accent);outline-offset:6px" : ""}">
  <div style="font-size:${h < 70 ? 20 : 32}px;font-weight:700;line-height:1">${s.n}</div>
  <div style="font-size:14px;font-weight:600;opacity:.85">${main ? "Main" : role}</div></div>`;

const screenMap = (boxes) => `<div style="position:relative;height:236px">${boxes}
  <div class="btn sm" style="position:absolute;right:16px;bottom:14px">${ic("scan", "i20")}Identify</div></div>`;

const screenRows = (s, rows) => `<div style="border-top:1px solid var(--line)">
  <div class="list-row"><div class="ic">${ic("monitor", "i20")}</div><div class="grow"><div class="lt">${s.n}. ${s.name}</div><div class="ls">${s.mode}</div></div></div>${rows}</div>`;

const pair = (on, role) => screenBox(SCREEN_LIST.laptop, { x: 218, y: 62, w: 196, h: 112, on: on === 1, main: true })
  + screenBox(SCREEN_LIST.tv, { x: 418, y: 38, w: 240, h: 136, on: on === 2, role });

function screensPage(map, rows, extra = "") {
  return settings("Appearance", `
    <h2>Screens</h2>
    <div class="panel" style="margin-top:14px">${map}${rows}</div>
    <h2 style="margin-top:28px">Theme</h2>
    <div class="row gap16" style="margin-top:16px">${THEMES.map((t) => themeCard(t, t[0] === "dusk", 130)).join("")}</div>${extra}`);
}

const roleRows = (role) => screenRows(SCREEN_LIST.tv, `
  ${listRow("layout-panel-left", "Use this screen as", "", valueChevron(role))}
  ${listRow("star", "Main screen", "", toggle(false))}`);

SCREENS["screens-settings"] = () => screensPage(screenMap(pair(2, "Mirror")), roleRows("Mirror"));

SCREENS["screens-role-menu"] = () => screensPage(screenMap(pair(2, "Video only")), roleRows("Video only"),
  `<div class="menu" style="right:56px;top:372px;width:300px">
    ${[["copy", "Mirror"], ["film", "Video only", true], ["panel-right", "Companion"], ["monitor-off", "Off"]].map(([i, t, on]) => `<div class="mi ${on ? "on" : ""}">${ic(i, "i20")}<span class="grow">${t}</span>${on ? `<span style="color:var(--accent)">${ic("check", "i20")}</span>` : ""}</div>`).join("")}</div>`);

SCREENS["screens-three"] = () => screensPage(screenMap(
  screenBox(SCREEN_LIST.laptop, { x: 186, y: 100, w: 176, h: 100, main: true })
  + screenBox(SCREEN_LIST.tv, { x: 366, y: 76, w: 220, h: 124, role: "Video only" })
  + screenBox(SCREEN_LIST.monitor, { x: 392, y: 14, w: 168, h: 54, on: true, role: "Companion", drag: true })),
  screenRows(SCREEN_LIST.monitor, `
    ${listRow("layout-panel-left", "Use this screen as", "", valueChevron("Companion"))}
    ${listRow("star", "Main screen", "", toggle(false))}`));

SCREENS["screens-confirm"] = () => over(SCREENS["screens-settings"](), `<div class="scrim"></div><div class="modal">
  <h2>Keep these screens?</h2><p>Reverting in 12 seconds</p>
  <div class="actions"><div class="btn">Revert</div><div class="btn primary focus-ring">Keep</div></div></div>`);

SCREENS["screens-connected"] = () => over(SCREENS.home(), `<div class="toasts">${toast("monitor", "", "Samsung TV connected", "Mirroring", { action: "Screen settings", timer: 70 })}</div>`);

SCREENS["screens-reset"] = () => over(SCREENS.home(), `<div class="toasts">${toast("rotate-ccw", "ok", "Screens reset to mirroring", "")}</div>`);

SCREENS["screens-identify"] = () => over(SCREENS["screens-settings"](), `<div style="position:absolute;left:40px;bottom:40px;z-index:50;width:220px;height:220px;border-radius:24px;background:var(--accent);color:var(--on-accent);display:flex;flex-direction:column;align-items:center;justify-content:center;box-shadow:0 24px 60px var(--shadow)">
  <div style="font-size:120px;font-weight:700;line-height:1">1</div><div style="font-weight:700">Built-in screen</div></div>`);

const seekBar = () => `<div class="row gap12" style="font-weight:600;font-variant-numeric:tabular-nums"><span>9:41</span>
  <div class="slider"><div style="width:41%"></div></div><span class="dim">23:40</span></div>`;

const transport = () => `<div class="row gap16" style="justify-content:center">
  <div class="btn icon">${ic("skip-back")}</div>
  <div class="btn icon">${ic("rotate-ccw")}</div>
  <div class="btn primary" style="width:112px;height:56px">${ic("pause", "i28")}</div>
  <div class="btn icon">${ic("rotate-cw")}</div>
  <div class="btn icon">${ic("skip-forward")}</div></div>`;

const episodeRow = (s, n, now) => `<div class="row gap16" style="height:84px;padding:0 12px;border-radius:14px;${now ? "background:var(--accent-soft)" : ""}">
  <img src="${epThumb(s, n)}" style="width:112px;height:63px;border-radius:8px;object-fit:cover">
  <div class="grow"><div style="font-weight:700;${now ? "color:var(--accent)" : ""}">Episode ${n}</div><div class="dim ell" style="font-size:14px">${epTitle(s, n)}</div></div>
  ${now ? `<span style="color:var(--accent)">${ic("volume-2", "i20")}</span>` : n < 5 ? `<span class="faint">${ic("check", "i20")}</span>` : ""}</div>`;

SCREENS["screens-remote"] = () => shell("home", `<div class="row gap24" style="align-items:flex-start;padding-top:56px">
  <div class="col gap20" style="flex:1">
    <div style="position:relative;border-radius:16px;overflow:hidden;aspect-ratio:16/9"><img src="${epThumb(FRIEREN, 5)}" style="width:100%;height:100%;object-fit:cover">
      <div class="tag" style="position:absolute;left:14px;top:14px">${ic("tv", "i16")}Playing on Samsung TV</div></div>
    <div><h1>${title(FRIEREN)}</h1><div class="dim" style="margin-top:4px">Episode 5, ${epTitle(FRIEREN, 5)}</div></div>
    ${seekBar()}${transport()}
    <div class="row gap12" style="justify-content:center"><div class="chip">${ic("captions", "i20")}English</div><div class="chip">${ic("audio-lines", "i20")}Japanese</div><div class="chip">${ic("volume-2", "i20")}72%</div><div class="chip">${ic("square", "i20")}Stop</div></div>
  </div>
  <div class="panel" style="width:460px;flex:none;padding:8px"><div class="col gap4">${[3, 4, 5, 6, 7, 8, 9].map((n) => episodeRow(FRIEREN, n, n === 5)).join("")}</div></div></div>`);

SCREENS["screens-video-only"] = () => `<div class="player"><img class="frame" src="${epThumb(FRIEREN, 5)}"><div class="sub">Even if I find a spell to fix it,<br>it won't bring back the time I lost.</div></div>`;

const companion = (tab, body) => `<div style="height:100vh;display:flex;flex-direction:column;padding:20px 40px 28px">
  <div class="row"><div class="seg">${[["list", "Episodes"], ["info", "Info"], ["settings", "Settings"], ["clock", "Clock"]].map(([i, t]) => `<div class="${t === tab ? "on" : ""}">${ic(i, "i20")}${t}</div>`).join("")}</div>
    <div class="grow"></div><div style="font-weight:700;font-size:20px">21:42</div></div>
  <div class="grow" style="min-height:0;padding-top:24px">${body}</div></div>`;

SCREENS["screens-companion-episodes"] = () => companion("Episodes", `<div class="col" style="height:100%">
  <h1>${title(FRIEREN)}</h1>
  <div class="grow" style="margin-top:16px;overflow:hidden;display:grid;grid-template-columns:1fr 1fr;column-gap:24px;align-content:start">${Array.from({ length: 10 }, (_, i) => episodeRow(FRIEREN, i + 1, i + 1 === 5)).join("")}</div>
  <div class="col gap16">${seekBar()}${transport()}</div></div>`);

SCREENS["screens-companion-info"] = () => companion("Info", `<div class="row gap24" style="align-items:flex-start">
  <img src="${A(FRIEREN.cover)}" style="width:320px;border-radius:16px">
  <div class="grow"><h1 style="font-size:44px">${title(FRIEREN)}</h1>
    <div class="row gap12" style="margin-top:14px"><span class="score">${ic("star")}${FRIEREN.averageScore}%</span><span class="dim">${season(FRIEREN)}</span><span class="dim">${studio(FRIEREN)}</span><span class="tag accent">${listDot("watching")}Watching, 5 of ${FRIEREN.episodes}</span></div>
    <div class="row gap8" style="margin-top:16px">${FRIEREN.genres.map((g) => `<div class="chip">${g}</div>`).join("")}</div>
    <p class="dim" style="margin-top:20px;line-height:1.6;font-size:20px;max-width:800px">${plain(FRIEREN.description)}</p></div></div>`);

SCREENS["screens-companion-settings"] = () => companion("Settings", `<div style="max-width:980px;margin:0 auto">
  ${group("Playback", `
    ${listRow("captions", "Subtitles", "", valueChevron("English"))}
    ${listRow("audio-lines", "Audio", "", valueChevron("Japanese"))}
    ${listRow("gauge", "Speed", "", valueChevron("1×"))}
    ${listRow("chevrons-right", "Skip openings and endings", "", toggle(true))}`)}
  ${group("", `
    ${listRow("volume-2", "Volume", "", `<div class="slider" style="width:360px;flex:none"><div style="width:72%"></div></div>`)}
    ${listRow("sun", "Brightness", "", `<div class="slider" style="width:360px;flex:none"><div style="width:55%"></div></div>`)}
    ${listRow("settings", "All settings", "", chevron())}`)}</div>`);

const bigClock = () => `<div style="font-size:128px;font-weight:700;line-height:1;font-variant-numeric:tabular-nums">21:42</div>
  <div style="font-size:24px;font-weight:600;opacity:.75;margin-top:6px">Tuesday 22 December</div>`;

SCREENS["screens-companion-clock"] = () => companion("Clock", `<div class="col" style="height:100%;align-items:center;justify-content:center">${bigClock()}</div>`);

const slide = (art, kicker, heading, detail, dot) => `<div class="player"><img class="frame" src="${art}">
  <div style="position:absolute;inset:0;background:linear-gradient(0deg,#000000e0,#00000030 60%,#00000080)"></div>
  <div style="position:absolute;inset:0;background:radial-gradient(520px 320px at 100% 0,#000000b0,transparent)"></div>
  <div style="position:absolute;right:48px;top:40px;text-align:right">${bigClock()}</div>
  <div style="position:absolute;left:48px;bottom:48px">
    <div style="font-weight:700;color:var(--accent)">${kicker}</div>
    <div style="font-size:44px;font-weight:700;margin-top:6px">${heading}</div>
    <div style="font-size:20px;opacity:.75;margin-top:4px">${detail}</div></div>
  <div class="dots">${[0, 1, 2, 3].map((i) => `<div class="${i === dot ? "on" : ""}" style="background:${i === dot ? "var(--accent)" : "#fff"}"></div>`).join("")}</div></div>`;

SCREENS["screens-idle-continue"] = () => slide(A(FRIEREN.banner), "Continue watching", title(FRIEREN), `Episode 6, ${epTitle(FRIEREN, 6)}`, 0);
SCREENS["screens-idle-airing"] = () => slide(A(DANDADAN.banner), "Airing soon", title(DANDADAN), "Thursday 17:30, episode 9", 2);

SCREENS["screens-focus"] = () => `${SCREENS["screens-companion-episodes"]()}<div style="position:fixed;inset:0;border:5px solid var(--accent);z-index:80"></div>`;
