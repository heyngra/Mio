const CHAPTERS = [["Opening", 0.065], ["Part A", 0.43], ["Part B", 0.39], ["Ending", 0.065], ["Preview", 0.05]];
const DUR = 24 * 60 + 10;
const clock = (s) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;

function seekbar(pos, { buffered = pos + 0.08, big = false, ghost } = {}) {
  let start = 0;
  const segs = CHAPTERS.map(([, w]) => {
    const fill = Math.min(1, Math.max(0, (pos - start) / w)), buf = Math.min(1, Math.max(0, (buffered - start) / w));
    start += w;
    return `<div style="flex:${w}"><i style="width:${buf * 100}%"></i><b style="width:${fill * 100}%"></b></div>`;
  }).join("");
  return `<div class="seek ${big ? "big" : ""}"><div class="segs">${segs}</div>
    ${ghost != null ? `<div class="head" style="left:${ghost * 100}%;background:#ffffff70;box-shadow:none"></div>` : ""}
    <div class="head" style="left:${pos * 100}%"></div></div>`;
}

function playerBase({ sub = "", subRaised = false, controls = false, pos = 0.52, paused = false, extra = "", status: st = {}, chapter = "Part A", hideCenter = false, sheet = false } = {}) {
  const s = FRIEREN;
  return `<div class="player"><img class="frame" src="${epThumb(s, 5)}">
    ${sub ? `<div class="sub ${subRaised ? "raised" : ""}">${sub}</div>` : ""}
    ${sheet ? `<style>.player .status{right:500px}.player .controls{right:512px}.player .sub{right:480px}</style>` : ""}
    ${controls ? `
      <div class="top-shade"></div><div class="bottom-shade"></div>
      <div class="topbar"><div class="pbtn bg">${ic("chevron-left", "i28")}</div>
        <div class="grow"><div style="font-size:20px;font-weight:700" class="ell">${title(s)}</div>
          <div style="color:#ffffffb0;font-weight:500;margin-top:2px">Episode 5 · ${epTitle(s, 5)}</div></div></div>
      ${status({ video: true, torrent: null, ...st })}
      ${hideCenter ? "" : `<div class="center">
        <div class="jump">${ic("rotate-ccw")}<span>10</span></div>
        <div class="bigplay">${ic(paused ? "play" : "pause")}</div>
        <div class="jump">${ic("rotate-cw")}<span>10</span></div></div>`}
      <div class="controls">
        <div class="row" style="margin-bottom:6px"><span class="chapter-label">${chapter}</span><div class="grow"></div></div>
        ${seekbar(pos)}
        <div class="btnrow">
          <div class="pbtn">${ic(paused ? "play" : "pause", "i28")}</div>
          <div class="pbtn">${ic("skip-forward", "i28")}</div>
          <div class="pbtn">${ic("volume-2", "i28")}</div>
          <div class="time">${clock(pos * DUR)} <span class="faint">/ ${clock(DUR)}</span></div>
          <div class="grow"></div>
          <div class="pbtn"><div class="speedtag">1×</div></div>
          <div class="pbtn">${ic("captions", "i28")}</div>
          <div class="pbtn">${ic("audio-lines", "i28")}</div>
          <div class="pbtn">${ic("list-video", "i28")}</div>
          <div class="pbtn">${ic("settings", "i28")}</div>
        </div>
      </div>` : ""}
    ${extra}
  </div>`;
}

SCREENS["player-clean"] = () => playerBase({ sub: "Even if I find a spell to fix it,<br>it won't bring back the time I lost." });

SCREENS["player-controls"] = () => playerBase({ controls: true, paused: true, sub: "Even if I find a spell to fix it,<br>it won't bring back the time I lost.", subRaised: true });

SCREENS["player-scrub"] = () => {
  const target = 0.68;
  const preview = `
    <div style="position:absolute;inset:0;background:#00000070"></div>
    <div style="position:absolute;left:calc(32px + (100% - 64px) * ${target});bottom:132px;transform:translateX(-50%);display:flex;flex-direction:column;align-items:center">
      <div style="width:400px;aspect-ratio:16/9;border-radius:16px;overflow:hidden;border:3px solid #fff;box-shadow:0 16px 40px #000c">
        <img src="${epThumb(FRIEREN, 6)}" style="width:100%;height:100%;object-fit:cover"></div>
      <div style="margin-top:12px;font-size:30px;font-weight:800;font-variant-numeric:tabular-nums">${clock(target * DUR)}</div>
      <div class="row gap8" style="margin-top:2px;font-weight:600;color:#ffffffc0"><span style="color:var(--accent)">+3:52</span>· Part B</div>
    </div>
    <div style="position:absolute;left:50%;top:40px;transform:translateX(-50%);height:44px;padding:0 18px;border-radius:22px;background:#000000a0;display:flex;align-items:center;gap:10px;font-weight:600;color:#ffffffd0">
      ${ic("move-vertical", "i20")}Slide up for fine seeking</div>`;
  return playerBase({ controls: false, extra: `<div class="bottom-shade"></div>` + preview + `<div class="controls">
      <div class="row" style="margin-bottom:6px"><span class="chapter-label">Part B</span></div>
      ${seekbar(target, { big: true, buffered: 0.6, ghost: 0.52 })}
      <div class="btnrow" style="height:56px"><div class="time">${clock(target * DUR)} <span class="faint">/ ${clock(DUR)}</span></div></div></div>` });
};

function sheetTabs(active) {
  return `<div class="seg" style="background:#ffffff14;border-color:#ffffff14;width:100%">${["Episodes", "Subtitles", "Audio", "Video"].map((t) =>
    `<div class="${t === active ? "on" : ""}" style="flex:1;justify-content:center;${t === active ? "background:#ffffff26;color:#fff" : "color:#ffffffa0"}">${t}</div>`).join("")}</div>`;
}
const darkSheet = (body) => `<div style="position:absolute;right:0;top:0;bottom:0;width:480px;background:#101116f2;border-left:1px solid #ffffff14;padding:24px;color:#fff;z-index:30">${body}</div>`;

SCREENS["player-episodes"] = () => {
  const ep = (n, st) => `<div class="row gap16" style="padding:10px;border-radius:16px;${st === "c" ? "background:color-mix(in srgb,var(--accent) 25%,transparent)" : ""}">
    <div style="width:150px;flex:none;aspect-ratio:16/9;border-radius:10px;overflow:hidden;position:relative">
      <img src="${epThumb(FRIEREN, n)}" style="width:100%;height:100%;object-fit:cover;${st === "w" ? "opacity:.5" : ""}">
      ${st === "c" ? `<div class="prog"><div style="width:52%"></div></div><div style="position:absolute;inset:0;display:grid;place-items:center">${ic("audio-lines", "i28")}</div>` : ""}
      ${st === "w" ? `<div style="position:absolute;inset:0;display:grid;place-items:center">${ic("circle-check", "i28")}</div>` : ""}</div>
    <div class="grow"><div style="color:#ffffff90;font-weight:700;font-size:13px">EPISODE ${n}${st === "c" ? " · PLAYING" : ""}</div>
      <div style="font-weight:600;margin-top:3px" class="clamp2">${epTitle(FRIEREN, n)}</div>
      <div style="color:#ffffff80;font-size:13px;margin-top:3px">24 min${n === 9 ? " · torrent" : ""}</div></div></div>`;
  return playerBase({ controls: true, hideCenter: true, sheet: true, extra: darkSheet(`
    ${sheetTabs("Episodes")}
    <div class="row" style="margin-top:18px"><h3>Season 1</h3><div class="grow"></div><span style="color:#ffffffa0;font-weight:600;font-size:14px">5 of 28 watched</span></div>
    <div class="col gap4" style="margin-top:10px">${ep(3, "w")}${ep(4, "w")}${ep(5, "c")}${ep(6, "")}${ep(7, "")}${ep(8, "")}</div>`) });
};

SCREENS["player-settings"] = () => {
  const opt = (t, s, on) => `<div class="row gap12" style="height:60px;padding:0 14px;border-radius:14px;${on ? "background:color-mix(in srgb,var(--accent) 25%,transparent)" : ""}">
    <div class="grow"><div style="font-weight:600">${t}</div><div style="font-size:13px;color:#ffffff90">${s}</div></div>${on ? `<span style="color:var(--accent)">${ic("check", "i20")}</span>` : ""}</div>`;
  const stepper = (label, v) => `<div class="row gap12" style="height:60px"><div class="grow" style="font-weight:600">${label}</div>
    <div class="pbtn sm bg">${ic("minus", "i20")}</div><div style="width:84px;text-align:center;font-weight:700;font-variant-numeric:tabular-nums">${v}</div><div class="pbtn sm bg">${ic("plus", "i20")}</div></div>`;
  return playerBase({ controls: true, hideCenter: true, sub: "Even if I find a spell to fix it,<br>it won't bring back the time I lost.", subRaised: true, sheet: true, extra: darkSheet(`
    ${sheetTabs("Subtitles")}
    <div class="col gap4" style="margin-top:18px">
      ${opt("English · SubsPlease", "ASS, styled · default", true)}${opt("English · Signs & songs", "ASS", false)}${opt("Off", "", false)}
      <div class="row gap12" style="height:60px;padding:0 14px;border-radius:14px;color:#ffffffb0">${ic("folder-open", "i20")}<span style="font-weight:600">Load from a drive…</span></div></div>
    <div style="height:1px;background:#ffffff18;margin:14px 0"></div>
    ${stepper("Delay", "+0.20 s")}${stepper("Size", "100%")}
    <div class="row gap12" style="height:60px"><div class="grow" style="font-weight:600">Position</div>
      <div class="seg" style="background:#ffffff14;border-color:#ffffff14"><div style="color:#ffffffa0">Lower</div><div class="on" style="background:#ffffff26;color:#fff">Default</div><div style="color:#ffffffa0">Higher</div></div></div>
    <div class="row gap12" style="height:60px"><div class="grow" style="font-weight:600">Override styling</div>${toggle(false)}</div>`) });
};

SCREENS["player-skip"] = () => playerBase({ controls: false, sub: "", extra: `
  <div class="skip">Skip opening${ic("chevrons-right", "i20")}</div>
  <div style="position:absolute;left:32px;right:32px;bottom:24px">${seekbar(0.03, { buffered: 0.2 })}</div>` });

SCREENS["player-next"] = ({ release = false } = {}) => playerBase({ controls: false, extra: `
  <div style="position:absolute;inset:0;background:linear-gradient(90deg,transparent 30%,#000000e0 72%)"></div>
  <div style="position:absolute;right:40px;bottom:60px;width:460px">
    <div style="color:#ffffffb0;font-weight:700;letter-spacing:1px;font-size:14px">UP NEXT</div>
    <div style="margin-top:10px;width:460px;aspect-ratio:16/9;border-radius:18px;overflow:hidden;position:relative;box-shadow:0 20px 50px #000c">
      <img src="${epThumb(FRIEREN, 6)}" style="width:100%;height:100%;object-fit:cover">
      <div style="position:absolute;inset:0;display:grid;place-items:center;background:#00000050">
        <svg width="104" height="104" viewBox="0 0 104 104"><circle cx="52" cy="52" r="46" stroke="#ffffff40" stroke-width="6" fill="#00000060"/>
          <circle cx="52" cy="52" r="46" stroke="var(--accent)" stroke-width="6" fill="none" stroke-dasharray="289" stroke-dashoffset="100" stroke-linecap="round" transform="rotate(-90 52 52)"/>
          <text x="52" y="62" text-anchor="middle" fill="#fff" font-size="30" font-weight="800" font-family="Inter">7</text></svg></div></div>
    <div style="font-size:22px;font-weight:700;margin-top:14px">Episode 6 · ${epTitle(FRIEREN, 6)}</div>
    ${release ? `<div class="row gap12" style="margin-top:10px;font-size:15px;font-weight:600;color:#ffffffd0">
      <span class="grow ell">SubsPlease · 1080p · 1.4 GB</span><span style="color:var(--accent);font-weight:700;flex:none">Change</span></div>
    <div class="row gap12" style="margin-top:12px">
      <div style="flex:1;height:5px;border-radius:3px;background:#ffffff26;overflow:hidden"><div style="width:100%;height:100%;background:var(--accent)"></div></div>
      <span style="font-size:14px;font-weight:600;color:#ffffffb0">Ready</span></div>` : ""}
    <div class="row gap12" style="margin-top:18px"><div class="btn primary grow">${ic("play", "i20")}Play now</div><div class="btn" style="background:#ffffff1f;color:#fff;border-color:#ffffff1f">Cancel</div></div>
  </div>
  <div style="position:absolute;left:32px;right:32px;bottom:24px;opacity:.6">${seekbar(0.955, { buffered: 1 })}</div>` });

SCREENS["player-next-release"] = () => SCREENS["player-next"]({ release: true });

SCREENS["player-gestures"] = () => playerBase({ controls: false, sub: "Even if I find a spell to fix it,<br>it won't bring back the time I lost.", extra: `
  <div style="position:absolute;left:0;top:0;bottom:0;width:36%;background:radial-gradient(ellipse at 0% 50%,#ffffff38,transparent 70%);border-radius:0 50% 50% 0"></div>
  <div class="col" style="position:absolute;left:12%;top:50%;transform:translateY(-50%);align-items:center;gap:6px">
    <div class="row" style="gap:0">${ic("chevron-left", "i36")}${ic("chevron-left", "i36")}${ic("chevron-left", "i36")}</div><div style="font-weight:800;font-size:20px">10 seconds</div></div>
  <div class="col" style="position:absolute;right:48px;top:50%;transform:translateY(-50%);align-items:center;gap:12px">
    ${ic("volume-2", "i28")}
    <div style="width:12px;height:260px;border-radius:6px;background:#ffffff38;position:relative;overflow:hidden"><div style="position:absolute;left:0;right:0;bottom:0;height:64%;background:#fff"></div></div>
    <div style="font-weight:800">64%</div></div>
  <div style="position:absolute;left:50%;top:40px;transform:translateX(-50%);height:44px;padding:0 20px;border-radius:22px;background:#000000a0;display:flex;align-items:center;gap:10px;font-weight:700">
    ${ic("sun", "i20")}<div style="width:160px;height:6px;border-radius:3px;background:#ffffff38;overflow:hidden"><div style="width:70%;height:100%;background:#fff"></div></div>70%</div>` });

SCREENS["player-buffering"] = ({ lowRam = false } = {}) => playerBase({ controls: true, paused: false, pos: 0.31, hideCenter: true, status: { torrent: "6.2 MB/s" }, extra: `
  <div class="col" style="position:absolute;left:50%;top:50%;transform:translate(-50%,-50%);align-items:center;gap:14px;padding:28px 32px 24px;border-radius:24px;background:#000000b8">
    <svg width="88" height="88" viewBox="0 0 88 88"><circle cx="44" cy="44" r="38" stroke="#ffffff30" stroke-width="7" fill="none"/>
      <circle cx="44" cy="44" r="38" stroke="var(--accent)" stroke-width="7" fill="none" stroke-dasharray="239" stroke-dashoffset="160" stroke-linecap="round" transform="rotate(-90 44 44)"/></svg>
    <div style="font-weight:700;font-size:18px">Buffering 34%</div>
    <div style="height:40px;padding:0 16px;border-radius:20px;background:#000000a0;display:flex;align-items:center;gap:16px;font-weight:600;font-size:14px;color:#ffffffd0">
      <span class="row gap4">${ic("arrow-down", "i16")}6.2 MB/s</span><span class="row gap4">${ic("users", "i16")}38 peers</span>${lowRam ? "" : `<span class="row gap4">${ic("shield-check", "i16")}VPN</span>`}</div>${lowRam ? `<div style="font-size:14px;font-weight:600;color:#ffffffa0">Low memory: seeking back may download again</div>` : ""}</div>` });

SCREENS["player-buffering-lowram"] = () => SCREENS["player-buffering"]({ lowRam: true });

SCREENS["player-battery"] = () => over(playerBase({ controls: true, paused: true, hideCenter: true, status: { battery: 6 } }), `
  <div class="scrim" style="background:#000000a8"></div><div class="modal">
    <div class="big-ic" style="background:color-mix(in srgb,var(--danger) 18%,transparent);color:var(--danger)">${ic("battery-warning", "i36")}</div>
    <h2>Battery at 6%</h2>
    <p>Sleeps at 3%.</p>
    <div class="actions"><div class="btn">${ic("moon", "i20")}Sleep now</div><div class="btn primary">Keep watching</div></div></div>`);
