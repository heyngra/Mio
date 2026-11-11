const btIcon = (kind) => ({ buds: "headphones", headset: "headset", speaker: "speaker", tv: "monitor-speaker" })[kind] || "bluetooth";
const battery = (v) => `<span class="row gap4 dim" style="font-weight:600;font-size:14px">${ic(v <= 20 ? "battery-low" : v <= 60 ? "battery-medium" : "battery-full", "i16")}${v}%</span>`;
const iconBtn = (icon) => `<div class="btn sm icon ghost">${ic(icon, "i20")}</div>`;
const spinner = () => `<span class="faint">${ic("loader-circle", "i20")}</span>`;

function outputsPanel(active, { bt = true } = {}) {
  const check = (id) => (id === active ? `<span style="color:var(--accent)">${ic("circle-check", "i20")}</span>` : "");
  const row = (icon, t, s, id, extra = "") => listRow(icon, t, s, `${extra}${check(id)}`, { accent: id === active });
  return `<div class="panel">
    ${bt ? row("headphones", "Moondrop Space Travel", "Bluetooth · AAC", "bt", `${battery(80)}${iconBtn("trash-2")}`) : ""}
    ${row("speaker", "Speakers", "Built-in", "speakers")}
    ${row("headphones", "Headphones", "Jack · unplugged", "jack")}
    ${row("monitor-speaker", "LG TV", "HDMI", "hdmi")}</div>`;
}

function soundPage({ radio = "on", active = "bt", mine, found, adapter = "Intel Wireless-AC 8265", scanning = true } = {}) {
  const heading = `<div class="row gap12" style="margin-top:34px"><h2>Bluetooth</h2>${radio === "on" ? `<span class="dim" style="font-weight:600;font-size:14px">${adapter}</span>` : ""}<div class="grow"></div>${radio === "none" ? "" : toggle(radio === "on")}</div>`;
  let bt;
  if (radio === "none") {
    bt = `<div class="panel" style="margin-top:14px">${listRow("bluetooth-off", "Bluetooth firmware missing for this adapter", "Broadcom BCM4350 · 0a5c:6412", "")}</div>`;
  } else if (radio === "off") {
    bt = `<div class="panel" style="margin-top:14px">${listRow("bluetooth-off", "Off", "", "")}</div>`;
  } else {
    bt = `${mine ? group("PAIRED", mine) : ""}
      <div class="row gap8 dim" style="font-weight:700;font-size:14px;margin:26px 4px 10px;letter-spacing:.3px">AVAILABLE<div class="grow"></div>${scanning ? `<span class="row gap8" style="font-weight:600;letter-spacing:0">${ic("loader-circle", "i16")}Searching</span>` : ""}</div>
      <div class="panel">${found}</div>`;
  }
  return settings("Sound", `
    <h2>Output</h2>
    <div style="margin-top:14px">${outputsPanel(active, { bt: radio === "on" && active === "bt" })}</div>
    ${heading}${bt}
    ${group("PLAYBACK", `
      ${listRow("circle-pause", "Pause when output disconnects", "", toggle(true))}
      ${listRow("volume-x", "Volume boost", "", valueChevron("Off"))}
      ${listRow("audio-waveform", "Audio evener", "", toggle(false))}`)}
  `);
}

const MY_CONNECTED = `
  ${listRow("speaker", "JBL Flip 6", "Not connected", iconBtn("trash-2"))}`;
const FOUND = `
  ${listRow("headphones", "WH-1000XM5", "", chevron())}
  ${listRow("speaker", "Soundcore Motion 300", "", chevron())}
  ${listRow("monitor-speaker", "[TV] Samsung Q60", "", chevron())}`;

SCREENS["settings-sound"] = () => soundPage({ mine: MY_CONNECTED, found: FOUND });

SCREENS["settings-sound-pairing"] = () => soundPage({
  active: "speakers",
  mine: `
    ${listRow("speaker", "JBL Flip 6", "Couldn't connect · device off or out of range", `<div class="btn sm">Retry</div>${iconBtn("trash-2")}`)}`,
  found: `
    ${listRow("headphones", "Moondrop Space Travel", "Pairing", spinner(), { accent: true })}
    ${listRow("headphones", "WH-1000XM5", "Pairing failed · put the device in pairing mode", `<div class="btn sm">Retry</div>`)}
    ${listRow("speaker", "Soundcore Motion 300", "", chevron())}`,
});

SCREENS["settings-sound-off"] = () => soundPage({ radio: "off", active: "speakers" });
SCREENS["settings-sound-missing"] = () => soundPage({ radio: "none", active: "speakers" });

function mixerBt({ boost = 180 } = {}) {
  const out = (icon, t, s, on, extra = "") => `<div class="row gap12" style="height:64px;padding:0 14px;border-radius:16px;${on ? "background:var(--accent-soft);color:var(--accent)" : ""}">
    ${ic(icon, "i20")}<div class="grow"><div style="font-weight:700;font-size:15px;color:var(--text)">${t}</div><div class="dim" style="font-size:13px">${s}</div></div>${extra}${on ? ic("circle-check", "i20") : ""}</div>`;
  const label = (t) => `<div class="dim" style="font-weight:700;font-size:13px;margin:14px 4px 6px;letter-spacing:.3px">${t}</div>`;
  return `<div class="sheet" style="right:20px;top:72px;width:440px;border-radius:28px;padding:20px">
    <h3>Sound</h3>
    <div class="row gap16" style="height:64px;margin-top:6px">${ic("headphones", "i20")}<div class="slider"><div style="width:40%"></div></div><span style="font-weight:700;width:48px">40%</span></div>
    ${label("OUTPUT")}
    ${out("headphones", "Moondrop Space Travel", "Bluetooth · AAC", true, battery(80))}
    ${out("speaker", "Speakers", "Built-in", false)}${out("monitor-speaker", "LG TV", "HDMI", false)}
    <div class="row gap12" style="height:56px;padding:0 14px;border-radius:16px;color:var(--dim)">${ic("bluetooth", "i20")}<span class="grow" style="font-weight:600;color:var(--text)">Bluetooth devices</span>${chevron()}</div>
    ${label("PLAYER")}
    <div class="list-row" style="padding:8px 4px;border:none"><div class="grow"><div class="lt">Volume boost</div></div>${toggle(boost > 100)}</div>
    ${boost > 100 ? `<div class="row gap16" style="height:48px;padding:0 4px">${ic("volume-2", "i20")}<div class="slider"><div style="width:${((boost - 100) / 200) * 100}%"></div></div><span style="font-weight:700;width:56px">${boost}%</span></div>` : ""}
    <div class="list-row" style="padding:8px 4px;border:none"><div class="grow"><div class="lt">Audio evener</div></div>${toggle(false)}</div>
  </div>`;
}
SCREENS["mixer-bluetooth"] = () => over(SCREENS.home({ status: { torrent: null, audio: "headphones" } }), mixerBt());

function quickSettingsBt() {
  const tile = (icon, t, s, on, span) => `<div class="row gap12" style="height:72px;padding:0 16px;border-radius:20px;${span ? "grid-column:span 2;" : ""}background:${on ? "var(--accent)" : "var(--surface-2)"};color:${on ? "var(--on-accent)" : "var(--text)"}">
    ${ic(icon, "i20")}<div class="grow" style="min-width:0"><div style="font-weight:700;font-size:15px" class="ell">${t}</div><div style="font-size:13px;opacity:.75" class="ell">${s}</div></div></div>`;
  const slider = (icon, v, label) => `<div class="row gap16" style="height:56px">${ic(icon, "i20")}<div class="slider"><div style="width:${v}%"></div></div>
    <span style="width:150px;font-weight:600;font-size:14px" class="dim row gap4 ell">${label}</span></div>`;
  return `<div class="sheet" style="right:20px;top:72px;width:440px;border-radius:28px;padding:20px">
    <div class="row gap12"><div class="grow"><div style="font-size:30px;font-weight:800">21:42</div><div class="dim" style="font-weight:600">Monday, 26 October</div></div>
      <div class="col" style="align-items:flex-end"><div class="row gap8" style="font-weight:700">${ic("battery-medium", "i20")}78%</div><div class="dim" style="font-size:14px">3 h 10 min left</div></div></div>
    <div style="display:grid;grid-template-columns:minmax(0,1fr) minmax(0,1fr);gap:10px;margin-top:18px">
      ${tile("wifi", "Wi-Fi", "HomeNet", true)}${tile("bluetooth-connected", "Bluetooth", "Moondrop Space Travel", true)}
      ${tile("shield-check", "VPN", "Mullvad NL", true)}${tile("bell-off", "Do not disturb", "Off", false)}
      ${tile("coffee", "Keep awake", "Off", false, true)}</div>
    <div class="col" style="margin-top:12px">${slider("sun", 70, "70%")}${slider("headphones", 40, `<span class="ell">Moondrop Space Travel</span>${ic("chevron-right", "i16")}`)}</div>
    <div class="row gap12" style="margin-top:10px;padding:14px 16px;border-radius:18px;background:var(--surface-2)">
      <span style="color:var(--ok)">${ic("usb", "i20")}</span><div class="grow"><div style="font-weight:700;font-size:15px">Mio stick</div><div class="dim" style="font-size:13px">Saving</div></div>
      <div class="btn sm">${ic("log-out", "i20")}Eject</div></div>
    <div class="row gap10" style="margin-top:14px;gap:10px">
      <div class="btn sm grow">${ic("moon", "i20")}Sleep</div><div class="btn sm grow">${ic("rotate-ccw", "i20")}Restart</div><div class="btn sm grow danger">${ic("power", "i20")}Power off</div></div>
  </div>`;
}
SCREENS["quick-settings-bluetooth"] = () => over(SCREENS.home({ status: { torrent: null, audio: "headphones" } }),
  `<div class="scrim" style="background:color-mix(in srgb,var(--scrim) 55%,transparent)"></div>${quickSettingsBt()}`);

SCREENS["toasts-output"] = () => over(playerBase({ controls: true, paused: true, sub: "Even if I find a spell to fix it,<br>it won't bring back the time I lost.", subRaised: true }), `<div class="toasts">
  ${toast("headphones", "ok", "Now playing on Moondrop Space Travel", "", { action: "Switch back", timer: 60 })}
  ${toast("headphones", "warn", "Moondrop Space Travel disconnected", "Paused · Speakers")}
</div>`);

SCREENS["player-audio-delay"] = () => {
  const opt = (t, s, on) => `<div class="row gap12" style="height:60px;padding:0 14px;border-radius:14px;${on ? "background:color-mix(in srgb,var(--accent) 25%,transparent)" : ""}">
    <div class="grow"><div style="font-weight:600">${t}</div><div style="font-size:13px;color:#ffffff90">${s}</div></div>${on ? `<span style="color:var(--accent)">${ic("check", "i20")}</span>` : ""}</div>`;
  return playerBase({ controls: true, hideCenter: true, sheet: true, status: { audio: "headphones" }, extra: darkSheet(`
    ${sheetTabs("Audio")}
    <div class="col gap4" style="margin-top:18px">${opt("Japanese", "AAC 2.0 · default", true)}${opt("English", "AAC 2.0", false)}</div>
    <div style="height:1px;background:#ffffff18;margin:14px 0"></div>
    <div class="row gap12" style="height:68px"><div class="grow"><div style="font-weight:600">Delay</div><div style="font-size:13px;color:#ffffff90">Moondrop Space Travel</div></div>
      <div class="pbtn sm bg">${ic("rotate-ccw", "i20")}</div>
      <div class="pbtn sm bg">${ic("minus", "i20")}</div><div style="width:84px;text-align:center;font-weight:700;font-variant-numeric:tabular-nums">+0.12 s</div><div class="pbtn sm bg">${ic("plus", "i20")}</div></div>`) });
};
