const popBox = (style, body) => `<div style="position:absolute;z-index:40;background:#101116f2;border:1px solid #ffffff1f;border-radius:24px;box-shadow:0 24px 60px #000000a0;color:#fff;${style}">${body}</div>`;
const withSpeed = (html, v) => html.replace(`<div class="speedtag">1×</div>`, `<div class="speedtag" style="background:#fff;color:#000;border-color:#fff">${v}</div>`);
const withMoon = (html, on) => html.replace(`<div class="pbtn">${ic("captions", "i28")}</div>`,
  `<div class="pbtn" ${on ? `style="background:#ffffff2e"` : ""}>${ic("moon", "i28")}</div><div class="pbtn">${ic("captions", "i28")}</div>`);
const SUB = "Even if I find a spell to fix it,<br>it won't bring back the time I lost.";

SCREENS["night-speed"] = () => {
  const preset = (v, on) => `<div style="flex:1;height:44px;border-radius:14px;display:grid;place-items:center;font-weight:700;font-size:15px;background:${on ? "#fff" : "#ffffff1a"};color:${on ? "#000" : "#fff"}">${v}</div>`;
  const round = (i) => `<div style="width:44px;height:44px;border-radius:22px;background:#ffffff1a;display:grid;place-items:center;flex:none">${ic(i, "i20")}</div>`;
  return over(withMoon(withSpeed(playerBase({ controls: true, hideCenter: true, sub: SUB, subRaised: true }), "1.25×")),
    popBox("right:196px;bottom:118px;width:400px;padding:22px", `
      <div style="text-align:center;font-size:34px;font-weight:800;letter-spacing:-.5px">1.25×</div>
      <div class="row gap12" style="margin-top:16px">${round("minus")}
        <div class="grow" style="position:relative;height:44px">
          <div style="position:absolute;left:0;right:0;top:19px;height:6px;border-radius:3px;background:#ffffff2e"></div>
          <div style="position:absolute;left:0;width:36%;top:19px;height:6px;border-radius:3px;background:#fff"></div>
          <div style="position:absolute;left:27.3%;top:14px;width:2px;height:16px;background:#ffffff70"></div>
          <div style="position:absolute;left:calc(36% - 12px);top:10px;width:24px;height:24px;border-radius:12px;background:#fff;box-shadow:0 2px 8px #0008"></div>
        </div>${round("plus")}</div>
      <div class="row" style="justify-content:space-between;margin:2px 58px 0;font-size:12px;font-weight:600;color:#ffffff80"><span>0.25×</span><span>3×</span></div>
      <div class="row gap8" style="margin-top:16px">${preset("1×")}${preset("1.25×", true)}${preset("1.5×")}${preset("1.75×")}${preset("2×")}</div>`));
};

SCREENS["night-sleep"] = () => {
  const mi = (t, on, r = "") => `<div style="height:48px;padding:0 14px;border-radius:14px;display:flex;align-items:center;gap:12px;font-weight:600;${on ? "background:#ffffff1f" : ""}">
    <span class="grow">${t}</span><span style="color:#ffffff90;font-size:14px">${r}</span>${on ? ic("check", "i20") : ""}</div>`;
  const base = withMoon(playerBase({ controls: true, hideCenter: true, sub: SUB, subRaised: true }), true)
    .replace(`<div class="s time">`, `<div class="s hl">${ic("moon")}28 min</div><div class="s time">`);
  return over(base, popBox("right:206px;bottom:118px;width:300px;padding:8px", `
    <div style="padding:10px 14px 8px;font-size:13px;font-weight:700;letter-spacing:.4px;color:#ffffff90">SLEEP TIMER</div>
    ${mi("Off")}${mi("15 minutes")}${mi("30 minutes", true, "28 min left")}${mi("45 minutes")}${mi("1 hour")}${mi("End of this episode", false, "11 min")}`));
};

SCREENS["night-sleep-end"] = () => over(playerBase({ controls: false, sub: "" }), `
  <div style="position:absolute;inset:0;background:#000000a8;z-index:30"></div>
  ${popBox("left:50%;top:50%;transform:translate(-50%,-50%);width:460px;padding:30px;text-align:center", `
    <div style="width:72px;height:72px;border-radius:24px;background:#ffffff1a;display:grid;place-items:center;margin:0 auto">${ic("moon", "i36")}</div>
    <div style="font-size:24px;font-weight:800;margin-top:18px">Going to sleep</div>
    <div style="color:#ffffffb0;margin-top:8px">Paused at 12:36 · Episode 5</div>
    <div style="height:6px;border-radius:3px;background:#ffffff2e;margin-top:22px;overflow:hidden"><div style="width:72%;height:100%;background:#fff"></div></div>
    <div style="color:#ffffff90;font-size:14px;font-weight:600;margin-top:8px">43 s</div>
    <div class="row gap12" style="margin-top:22px"><div class="btn grow" style="background:#ffffff1a;color:#fff;border-color:transparent">Sleep now</div>
      <div class="btn grow" style="background:#fff;color:#000;border-color:transparent">Keep watching</div></div>`)}`);

const OB_STEPS = ["Keyboard", "Wi-Fi", "Time and titles", "Theme", "Accounts", "Sources", "Library", "Player"];
function ob2(step, body, { raised = false, width = 760 } = {}) {
  return `<div style="position:absolute;inset:0;background:var(--bg);overflow:hidden">
    <div class="col" style="position:absolute;left:50%;${raised ? "top:20px;transform:translateX(-50%)" : "top:50%;transform:translate(-50%,-50%)"};width:${width}px">
      <div class="row gap8" style="justify-content:center">${OB_STEPS.map((s, i) => `<div style="height:8px;width:${i === step ? 36 : 8}px;border-radius:4px;background:${i < step ? "var(--accent)" : i === step ? "var(--accent)" : "var(--surface-3)"};opacity:${i < step ? 0.55 : 1}"></div>`).join("")}</div>
      <div class="dim" style="text-align:center;font-weight:600;font-size:14px;margin-top:12px">${step + 1} of ${OB_STEPS.length} · ${OB_STEPS[step]}</div>
      <div class="panel" style="margin-top:20px;padding:36px;border-radius:32px;box-shadow:0 30px 80px var(--shadow)">${body}</div>
    </div>${status({ torrent: null })}</div>`;
}

SCREENS["night-welcome"] = () => `<div style="position:absolute;inset:0;background:radial-gradient(900px 600px at 50% 38%, color-mix(in srgb,var(--accent) 14%,var(--bg)), var(--bg));overflow:hidden">
  <div class="col" style="position:absolute;left:50%;top:50%;transform:translate(-50%,-54%);align-items:center;text-align:center;width:640px">
    ${bootLogo(120)}
    <div style="font-size:46px;font-weight:800;letter-spacing:-1.2px;margin-top:36px">Welcome to Mio</div>
    <div class="dim" style="font-size:18px;margin-top:12px">8 short steps · every one can be skipped</div>
    <div class="btn primary focus-ring" style="margin-top:40px;height:60px;padding:0 44px;font-size:18px;border-radius:30px">Get started${ic("chevron-right", "i20")}</div>
    <div class="row gap8 dim" style="margin-top:22px;font-weight:600;font-size:15px">${ic("keyboard", "i16")}English (US)<span class="faint">·</span>Change</div>
  </div></div>`;

SCREENS["night-ob-time"] = () => ob2(2, `
  <h1>Time and titles</h1>
  <div class="panel" style="margin-top:22px;background:var(--surface-2)">
    ${listRow("globe", "Time zone", "Europe/Warsaw · 21:42", `<span class="tag ok">Found</span><div class="btn sm">Change</div>`, { accent: true })}
    ${listRow("clock", "24-hour clock", "", toggle(true))}
  </div>
  <div class="flabel" style="margin:24px 4px 10px">SHOW TITLES IN</div>
  <div class="row gap12">${[["Romaji", "Sousou no Frieren", true], ["English", "Frieren: Beyond Journey's End"], ["Native", "葬送のフリーレン"]].map(([t, ex, on]) => `<div class="grow" style="padding:16px;border-radius:18px;background:${on ? "var(--accent-soft)" : "var(--surface-2)"};border:2px solid ${on ? "var(--accent)" : "transparent"}">
    <div class="row"><span style="font-weight:700">${t}</span><div class="grow"></div>${pick(on)}</div><div class="dim ell" style="font-size:14px;margin-top:6px">${ex}</div></div>`).join("")}</div>
  ${obNav()}`);

SCREENS["night-ob-sources"] = () => ob2(5, `
  <h1>Sources</h1>
  <div class="flabel" style="margin:22px 4px 8px">EXTENSION REPOSITORY</div>
  <div class="row gap12"><div class="field focus grow"><span class="grow ell" style="color:var(--text)">https://<span style="display:inline-block;width:2px;height:24px;background:var(--accent);vertical-align:middle;margin-left:2px"></span></span></div>
    <div class="btn" style="height:56px">${ic("clipboard-paste", "i20")}Paste</div><div class="btn primary" style="height:56px;opacity:.45">Add</div></div>
  <div class="panel" style="margin-top:16px;background:var(--surface-2)">
    ${listRow("puzzle", "No repositories yet", "", "")}
    ${listRow("usb", "Load a repository file from a drive", "", chevron())}
  </div>
  ${obNav()}`, { raised: true });

SCREENS["night-ob-library"] = () => {
  const folder = (t, s, on, indent = 0) => `<div class="list-row" style="padding-left:${18 + indent * 34}px"><div class="ic ${on ? "accent" : ""}">${ic(indent ? "folder" : "hard-drive", "i20")}</div>
    <div class="grow"><div class="lt ell">${t}</div><div class="ls">${s}</div></div>
    <div style="width:28px;height:28px;border-radius:9px;display:grid;place-items:center;${on ? "background:var(--accent);color:var(--on-accent)" : "border:2px solid var(--faint)"}">${on ? ic("check", "i16") : ""}</div></div>`;
  return ob2(6, `
  <h1>Library</h1>
  <div class="row gap12" style="margin-top:20px"><div class="seg"><div>Everything</div><div class="on">Chosen folders</div></div><div class="grow"></div><span class="dim" style="font-weight:600;font-size:14px">214 videos in 2 folders</span></div>
  <div class="panel" style="margin-top:14px;background:var(--surface-2)">
    ${folder("Samsung T7", "exFAT · 1 TB · 3 folders with video", false)}
    ${folder("Anime", "186 videos · 31 shows", true, 1)}
    ${folder("Movies", "42 videos", false, 1)}
    ${folder("Data (D:)", "NTFS · 2 TB · 1 folder with video", false)}
    ${folder("Downloads/Anime", "28 videos · 4 shows", true, 1)}
    ${folder("Windows (C:)", "BitLocker · locked", false)}
  </div>
  ${obNav()}`);
};

SCREENS["night-ob-player"] = () => ob2(7, `
  <h1>Player</h1>
  <div class="panel" style="margin-top:22px;background:var(--surface-2)">
    ${listRow("audio-lines", "Audio language", "", valueChevron("Japanese"))}
    ${listRow("captions", "Subtitle language", "", valueChevron("English"))}
    ${listRow("chevrons-right", "Skip openings and endings", "", toggle(false))}
    ${listRow("skip-forward", "Play next episode automatically", "", toggle(true))}
  </div>
  ${obNav({ skip: false, next: "Done" })}`);

SCREENS["night-fix-match"] = () => {
  const r = (s, sub, state) => `<div class="row gap16" style="padding:10px 14px;border-radius:16px;${state === "focus" ? "background:var(--accent-soft);border:1px solid color-mix(in srgb,var(--accent) 45%,transparent)" : "border:1px solid transparent"}">
    <img src="${A(s.cover)}" style="width:54px;height:76px;border-radius:9px;object-fit:cover;flex:none">
    <div class="grow"><div class="ell" style="font-weight:700">${title(s)}</div><div class="dim ell" style="font-size:14px;margin-top:3px">${s.title.romaji}</div>
      <div class="row gap8" style="margin-top:8px"><span class="tag">${fmt(s.format)}</span><span class="tag">${season(s)}</span><span class="tag">${s.episodes || "?"} episodes</span>${sub ? `<span class="tag ok">${sub}</span>` : ""}</div></div>
    ${state === "current" ? `<span class="tag accent">Current match</span>` : state === "focus" ? `<div class="btn sm primary">Use this</div>` : ""}</div>`;
  return over(SCREENS.series(), `<div class="scrim"></div><div class="sheet" style="left:50%;transform:translateX(-50%);width:820px;top:60px;bottom:60px;border-radius:28px;padding:28px">
    <div class="row gap16"><div class="grow"><div class="dim" style="font-weight:600">Fix match</div><h2 style="font-size:26px;margin-top:4px">Sousou no Frieren</h2>
      <div class="dim row gap8" style="margin-top:6px;font-size:14px">${ic("hard-drive", "i16")}Samsung T7 · Anime/Frieren · 10 files</div></div><div class="btn icon">${ic("x")}</div></div>
    <div class="field focus" style="margin-top:20px;gap:12px"><span class="dim">${ic("search", "i20")}</span><span class="grow" style="color:var(--text)">frieren<span style="display:inline-block;width:2px;height:24px;background:var(--accent);vertical-align:middle;margin-left:2px"></span></span><span class="faint" style="font-size:14px;font-weight:600">or an AniList link</span></div>
    <div class="col gap4" style="margin-top:16px">
      ${r(FRIEREN, "10 files fit E1–10", "current")}
      ${r(MUSHOKU, "", "focus")}
      ${r(VIOLET, "", "")}
      ${r(ABYSS, "", "")}
    </div>
    <div class="row gap12" style="position:absolute;left:28px;right:28px;bottom:24px">
      <div class="btn">${ic("unlink", "i20")}Show as plain files</div><div class="grow"></div><div class="btn ghost">Cancel</div></div>
  </div>`);
};

SCREENS["night-sound-device"] = () => settings("Sound", `
  <div class="row gap12"><div class="btn sm icon">${ic("chevron-left", "i20")}</div><h2>Moondrop Space Travel</h2><span class="tag ok">Connected</span><div class="grow"></div>${battery(80)}</div>
  ${group("BUTTONS", `
    ${listRow("mouse-pointer-click", "Use its buttons", "", toggle(true), { accent: true })}
    ${listRow("play", "Play / pause", "", valueChevron("Play / pause"))}
    ${listRow("skip-forward", "Next", "", valueChevron("Next episode"))}
    ${listRow("skip-back", "Previous", "", valueChevron("Back 10 seconds"))}`)}
  ${group("SOUND", `
    ${listRow("timer", "Audio delay", "", valueChevron("180 ms"))}
    ${listRow("volume-2", "Volume", "", `<div class="slider" style="width:220px;flex:none"><div style="width:55%"></div></div>`)}`)}
  ${group("DEVICE", `
    ${listRow("unplug", "Disconnect", "", "")}
    <div class="list-row" style="color:var(--danger)"><div class="ic" style="color:var(--danger)">${ic("trash-2", "i20")}</div><div class="grow lt">Forget device</div></div>`)}
`);

SCREENS["night-sound-button-menu"] = () => over(SCREENS["night-sound-device"](), `<div class="menu" style="right:60px;top:236px;width:300px">
  ${[["Play / pause"], ["Next episode", true], ["Previous episode"], ["Forward 10 seconds"], ["Back 10 seconds"], ["Skip opening"], ["Nothing"]].map(([t, on]) => `<div class="mi ${on ? "on" : ""}"><span class="grow">${t}</span>${on ? `<span style="color:var(--accent)">${ic("check", "i20")}</span>` : ""}</div>`).join("")}</div>`);

const updatesPage = (card, stick) => settings("Updates", `${card}${group("THIS STICK", stick)}`);
const notes = () => `<div style="margin-top:20px;line-height:1.7" class="dim">
  <div class="row gap8">${ic("dot", "i16")}Speed menu and sleep timer in the player</div>
  <div class="row gap8">${ic("dot", "i16")}SFTP shares in Files</div>
  <div class="row gap8">${ic("dot", "i16")}Gamepad support</div>
  <div class="row gap8" style="color:var(--accent);font-weight:600;margin-top:4px">All changes${ic("chevron-right", "i16")}</div></div>`;
const relCard = (state) => `<div class="panel" style="padding:26px">
  <div class="row gap20"><div style="width:64px;height:64px;border-radius:20px;background:var(--accent-soft);color:var(--accent);display:grid;place-items:center">${ic("download", "i28")}</div>
    <div class="grow"><div class="dim" style="font-weight:600">New version</div><h2 style="font-size:26px">Mio 0.5.0</h2><div class="dim" style="margin-top:2px">412 MB · released 12 Nov 2026</div></div>
    ${state === "found" ? `<div class="btn primary">${ic("download", "i20")}Download</div>` : state === "loading" ? `<div class="btn">${ic("pause", "i20")}Pause</div>` : `<div class="btn">Tonight, after watching</div><div class="btn primary">${ic("rotate-cw", "i20")}Restart to update</div>`}</div>
  ${state === "found" ? "" : `<div class="bar" style="margin-top:22px;height:10px"><div style="width:${state === "loading" ? 41 : 100}%;${state === "ready" ? "background:var(--ok)" : ""}"></div></div>
  <div class="row" style="margin-top:8px;font-size:14px;font-weight:600">${state === "loading" ? `<span class="dim">169 of 412 MB · 6.1 MB/s · 40 s left</span>` : `<span style="color:var(--ok)" class="row gap8">${ic("circle-check", "i16")}Downloaded and checked</span>`}<div class="grow"></div></div>`}
  ${notes()}</div>`;
const stickRows = (o = {}) => `
  ${listRow("info", "Mio version", o.checked || "Checked 5 minutes ago", `<span class="dim" style="font-weight:600">0.4.2</span><div class="btn sm">${ic("refresh-cw", "i20")}Check now</div>`)}
  ${listRow("refresh-cw", "Check automatically", "", toggle(true))}
  ${listRow("download", "Download automatically", "", toggle(true))}
  ${listRow("history", "Previous version", "0.4.1 · installed 2 Nov", `<div class="btn sm">Roll back</div>`)}`;
SCREENS["night-updates-downloading"] = () => updatesPage(relCard("loading"), stickRows());
SCREENS["night-updates-ready"] = () => updatesPage(relCard("ready"), stickRows());
SCREENS["night-updates-none"] = () => settings("Updates", `
  <div class="panel row gap20" style="padding:26px"><div style="width:64px;height:64px;border-radius:20px;background:color-mix(in srgb,var(--ok) 18%,transparent);color:var(--ok);display:grid;place-items:center">${ic("circle-check", "i28")}</div>
    <div class="grow"><h2 style="font-size:26px">Mio is up to date</h2><div class="dim" style="margin-top:2px">0.5.0 · released 12 Nov 2026</div></div><div class="btn">What's new</div></div>
  ${group("THIS STICK", stickRows({ checked: "Checked just now" }).replace("0.4.2", "0.5.0").replace("0.4.1 · installed 2 Nov", "0.4.2 · kept for 14 days"))}`)
  .replace(`<span class="tag solid" style="margin-left:auto">1</span>`, "");

SCREENS["night-sftp"] = () => {
  const f = (label, v, icon, w, focus) => `<div style="${w ? `width:${w}px;flex:none` : "flex:1"}"><div class="flabel">${label}</div><div class="field ${focus ? "focus" : ""}" style="gap:12px;color:var(--text)">${icon ? `<span class="dim">${ic(icon, "i20")}</span>` : ""}<span class="grow ell">${v}</span></div></div>`;
  return over(SCREENS.files().replace("SMB · nas.local/anime", "SFTP · nas.local/anime").replace("SMB, SFTP, FTP or WebDAV", "SFTP (SSH)"),
    `<div class="scrim"></div><div class="modal" style="width:720px">
    <h2>Add network share</h2>
    <div class="row gap12" style="margin-top:22px">${f("ADDRESS", "seedbox.example.net", "server")}${f("PORT", "22", "", 110)}</div>
    <div class="row gap12" style="margin-top:16px">${f("USER", "heyn", "user-round")}${f("PASSWORD", "••••••••••<span style=\"display:inline-block;width:2px;height:24px;background:var(--accent);vertical-align:middle;margin-left:2px\"></span>", "lock", 0, true)}</div>
    <div class="row gap12" style="margin-top:16px">${f("FOLDER", "/home/heyn/anime", "folder")}</div>
    <div class="row gap12" style="margin-top:16px"><div class="chip">${ic("key-round", "i16")}Use a key file from a drive</div><div class="chip on">${ic("save", "i16")}Remember on this stick</div></div>
    <div class="actions"><div class="btn ghost">Cancel</div><div class="btn primary">Connect</div></div></div>`);
};

SCREENS["night-sftp-error"] = () => SCREENS["night-sftp"]()
  .replace(`<div class="actions">`, `<div class="row gap8" style="margin-top:16px;color:var(--danger);font-weight:600">${ic("circle-alert", "i20")}Wrong user or password</div><div class="actions">`);

SCREENS["night-bitlocker"] = () => over(SCREENS.files(), `<div class="scrim"></div><div class="modal" style="width:640px">
  <div class="big-ic" style="background:color-mix(in srgb,var(--warn) 18%,transparent);color:var(--warn)">${ic("lock", "i36")}</div>
  <h2>Unlock Windows (C:)</h2>
  <p>BitLocker · NTFS · 512 GB · opened read-only</p>
  <div class="row gap12" style="margin-top:20px"><div class="seg"><div>Password</div><div class="on">Recovery key</div></div></div>
  <div class="field focus" style="margin-top:14px;gap:12px"><span class="dim">${ic("key-round", "i20")}</span><span class="grow" style="color:var(--text);font-variant-numeric:tabular-nums;letter-spacing:.5px">231044-618255-090871-55<span style="display:inline-block;width:2px;height:24px;background:var(--accent);vertical-align:middle;margin-left:2px"></span></span><span class="faint" style="font-size:14px;font-weight:600">20 of 48</span></div>
  <div class="row gap12" style="margin-top:14px"><div class="chip on">${ic("save", "i16")}Remember on this stick</div></div>
  <div class="actions"><div class="btn ghost">Cancel</div><div class="btn primary" style="opacity:.45">Unlock</div></div></div>`);

SCREENS["night-picker-all"] = () => {
  const html = SCREENS["torrent-picker"]({ sub: "3 extensions searched · 14 episode releases · 5 batches" });
  const row = `<div class="row gap16" style="padding:14px 18px;border-radius:16px;border:1px solid transparent">
    <div class="grow"><div class="row gap8"><span class="tag accent">${ic("layers", "i16")}Batch · 1–12</span><span style="font-weight:700">Judas</span><span class="tag">Dual audio</span><span class="tag">10-bit</span></div>
      <div class="dim ell" style="font-size:14px;margin-top:5px">[Judas] Dandadan (Season 1) [1080p][HEVC x265 10bit][Dual-Audio]</div></div>
    <div style="width:70px;font-weight:700">1080p</div><div style="width:90px" class="dim">5.8 GB</div>
    <div style="width:80px;color:var(--ok);font-weight:700" class="row gap4">${ic("arrow-up", "i16")}1.4k</div>
    <div style="width:60px" class="dim">73</div><div style="width:90px" class="dim">3 d</div><div style="width:100px"><span class="tag">Nyaa</span></div></div>`;
  const marker = `<div class="row gap16" style="padding:14px 18px;border-radius:16px;border:1px solid transparent">`;
  const at = html.indexOf(marker, html.indexOf(marker) + 10);
  return (html.slice(0, at) + row + html.slice(at))
    .replace(`<div class="seg"><div class="on">Episode 6</div><div>Batch</div></div>`, `<div class="seg"><div class="on">All</div><div>Episode 6</div><div>Batch</div></div>`);
};

SCREENS["night-related"] = () => {
  const html = SCREENS.series();
  const marker = `<div class="col gap4" style="margin-top:14px">`;
  const at = html.indexOf(marker), st = html.indexOf(`<div class="status`, at);
  const rel = (s, kind, o = {}) => `<div class="poster" style="width:150px"><div class="art"><img src="${A(s.cover)}">${o.list ? listBadge(o.list) : ""}</div>
    <div class="t ell">${title(s)}</div><div class="m ell" style="color:${o.hl ? "var(--accent)" : "var(--dim)"};font-weight:${o.hl ? 700 : 500}">${kind}</div></div>`;
  const body = `
    <div class="flabel" style="margin:22px 4px 12px">THIS SERIES</div>
    <div class="row gap16" style="align-items:flex-start">${rel(FRIEREN, "Sequel · Winter 2026", { hl: true })}${rel(VIOLET, "Side story · 11 eps")}${rel(YOURNAME, "Movie · 2025")}${rel(ABYSS, "Source · Manga")}</div>
    <div class="flabel" style="margin:26px 4px 12px">IF YOU LIKED THIS</div>
    <div class="row gap16" style="align-items:flex-start">${rel(MUSHOKU, "TV · 23 eps", { list: ["completed", ""] })}${rel(VINLAND, "TV · 24 eps")}${rel(APOTHECARY, "TV · 24 eps", { list: ["watching", "7"] })}${rel(MOB, "TV · 12 eps")}${rel(SPY, "TV · 25 eps")}${rel(BOCCHI, "TV · 12 eps")}${rel(STEINS, "TV · 24 eps")}</div>`;
  return (html.slice(0, at) + body + "</div></div>" + html.slice(st))
    .replace(`<div class="seg"><div class="on">Episodes</div><div>Related</div>`, `<div class="seg"><div>Episodes</div><div class="on">Related</div>`)
    .replace(/<div class="seg"><div class="on">1–12<\/div><div>13–28<\/div><\/div>\s*<div class="chip">[\s\S]*?<\/div>/, "");
};

SCREENS["night-quick"] = () => over(SCREENS.home(), `<div class="scrim" style="background:color-mix(in srgb,var(--scrim) 55%,transparent)"></div>${quickSettings()
  .replace(/<div class="row gap12" style="height:72px[^>]*>\s*<i data-lucide="bell-off"[\s\S]*?<\/div><\/div><\/div>/, "__NL__")
  .replace("__NL__", `<div class="row gap12" style="height:72px;padding:0 16px;border-radius:20px;background:var(--accent);color:var(--on-accent)">${ic("sunset", "i20")}<div class="grow"><div style="font-weight:700;font-size:15px" class="ell">Night light</div><div style="font-size:13px;opacity:.75" class="ell">Until 07:00</div></div></div>`)}
  <div style="position:absolute;inset:0;background:#ff8a1f;mix-blend-mode:multiply;opacity:.22;z-index:90;pointer-events:none"></div>`);

SCREENS["night-appearance"] = () => settings("Appearance", `
  <div class="row"><h2>Night light</h2><div class="grow"></div>${toggle(true)}</div>
  <div class="panel" style="margin-top:14px">
    ${listRow("thermometer-sun", "Warmth", "", `<div class="slider" style="width:300px;flex:none"><div style="width:60%"></div></div>`)}
    ${listRow("clock", "Schedule", "", valueChevron("Sunset to sunrise"))}
    ${listRow("film", "Off while a video plays", "", toggle(false))}
  </div>
  <div class="menu" style="right:60px;top:236px;width:300px">
    ${[["Always on"], ["Sunset to sunrise", true], ["22:00 to 07:00"], ["Custom hours"]].map(([t, on]) => `<div class="mi ${on ? "on" : ""}"><span class="grow">${t}</span>${on ? `<span style="color:var(--accent)">${ic("check", "i20")}</span>` : ""}</div>`).join("")}</div>
  <div style="position:fixed;inset:0;background:#ff8a1f;mix-blend-mode:multiply;opacity:.22;z-index:90;pointer-events:none"></div>`);

SCREENS["night-settings-player"] = () => settings("Player", `
  ${group("PLAYBACK", `
    ${listRow("gauge", "Default speed", "", valueChevron("1×"))}
    ${listRow("history", "When opening an episode", "", valueChevron("Resume where I stopped"))}
    ${listRow("skip-forward", "Play next episode automatically", "", toggle(true))}
    ${listRow("timer", "Up next countdown", "", valueChevron("10 seconds"))}`).replace(`margin:26px 4px 10px`, `margin:0 4px 10px`)}
  ${group("LANGUAGE", `
    ${listRow("audio-lines", "Audio language", "", valueChevron("Japanese"))}
    ${listRow("captions", "Subtitle language", "", valueChevron("English"))}`)}
  ${group("SKIPPING", `
    ${listRow("chevrons-right", "Skip openings and endings", "", toggle(true))}
    ${listRow("cloud-download", "Skip times from AniSkip", "", toggle(true))}
    ${listRow("wand-sparkles", "Guess from unnamed chapters", "", toggle(false))}`)}
  ${group("BATTERY", listRow("image", "Seek previews on low battery", "", toggle(false)))}`);

SCREENS["night-settings-subtitles"] = () => settings("Subtitles", `
  <div style="height:190px;border-radius:18px;overflow:hidden;position:relative;border:1px solid var(--line)"><img src="${epThumb(FRIEREN, 5)}" style="width:100%;height:100%;object-fit:cover">
    <div style="position:absolute;left:0;right:0;bottom:18px;text-align:center;color:#fff;font-size:26px;font-weight:700;text-shadow:0 0 4px #000,0 2px 6px #000">Even if I find a spell to fix it,<br>it won't bring back the time I lost.</div></div>
  ${group("DEFAULTS", `
    ${listRow("captions", "Show subtitles by default", "", toggle(true))}
    ${listRow("a-large-small", "Size", "", `<div class="slider" style="width:300px;flex:none"><div style="width:55%"></div></div>`)}
    ${listRow("move-vertical", "Position", "", `<div class="slider" style="width:300px;flex:none"><div style="width:18%"></div></div>`)}
    ${listRow("palette", "Colour", "", `<div class="row gap8">${["#ffffff", "#ffe066", "#8aa4ff", "#9be8a0"].map((c, i) => `<div style="width:30px;height:30px;border-radius:15px;background:${c};${i === 0 ? "outline:3px solid var(--accent);outline-offset:2px" : ""}"></div>`).join("")}</div>`)}
    ${listRow("square", "Background", "", valueChevron("Outline"))}
    ${listRow("type", "Keep the release's own styling", "", toggle(true))}`)}`);
