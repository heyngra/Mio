function hero(s, { ep = 5, left = "12 min left" } = {}) {
  return `<div class="hero"><img class="bg" src="${A(s.banner)}"><div class="fade"></div>
    <div class="body">
      <div class="title">${title(s)}</div>
      <div class="meta"><span class="score">${ic("star")}${(s.averageScore / 10).toFixed(1)}</span>
        <span>${fmt(s.format)}</span><span>${season(s)}</span><span>${s.episodes} episodes</span>
        <span>${studio(s)}</span></div>
      <div class="meta">${s.genres.slice(0, 4).map((g) => `<span class="tag">${g}</span>`).join("")}</div>
      <div class="desc clamp3">${plain(s.description)}</div>
      <div class="actions">
        <div class="btn primary">${ic("play", "i20")}Episode ${ep}, ${left}</div>
        <div class="btn">${ic("list-video", "i20")}Episodes</div>
        <div class="btn icon">${ic("ellipsis", "i20")}</div>
      </div>
    </div>
    <div class="dots"><div class="on"></div><div></div><div></div><div></div></div>
  </div>`;
}

SCREENS.home = (o = {}) => shell("home", `
  ${hero(FRIEREN)}
  ${sectionHead("Continue watching", "History")}
  <div class="shelf">
    ${wide(FRIEREN, 5, { left: "12 min left", progress: 48 })}
    ${wide(APOTHECARY, 14, { left: "3 min left", progress: 88 })}
    ${wide(DANDADAN, 3, { left: "20 min left", progress: 12 })}
    ${wide(SPY, 7, { left: "Next up", progress: null, sub: epTitle(SPY, 7) })}
    ${wide(MOB, 2, { left: "18 min left", progress: 22 })}
  </div>
  ${sectionHead("New episodes", "Schedule", "")}
  <div class="shelf">
    ${poster(DANDADAN, { isNew: true, count: 2, meta: "E5 aired 2 h ago" })}
    ${poster(APOTHECARY, { isNew: true, count: 1, meta: "E15 aired yesterday" })}
    ${poster(SPY, { count: 1, meta: "E8, Saturday" })}
    ${poster(JJK, { meta: "E9 in 3 days" })}
    ${poster(OSHI, { meta: "E4 in 5 days" })}
    ${poster(KAGUYA, { meta: "Finale on Sunday" })}
    ${poster(REZERO, { meta: "E6 in 6 days" })}
    ${poster(MUSHOKU, {})}
  </div>
  ${sectionHead("On Samsung T7", "Open drive", `<span class="tag">${ic("hard-drive", "i16")}Read-only</span>`)}
  <div class="shelf">
    ${poster(BAKE, { src: "hard-drive", count: 12 })}
    ${poster(BEBOP, { src: "hard-drive", count: 26 })}
    ${poster(STEINS, { src: "hard-drive", progress: 60, count: 9 })}
    ${poster(VIOLET, { src: "hard-drive" })}
    ${poster(ABYSS, { src: "hard-drive", count: 13 })}
    ${poster(EUPH, { src: "hard-drive" })}
    ${poster(VINLAND, { src: "hard-drive", count: 24 })}
  </div>
`, { status: o.status || {} });

const libFilters = (on = []) => {
  const chip = (t, icon, n) => `<div class="chip ${on.includes(t) ? "on" : ""}">${icon ? ic(on.includes(t) ? "check" : icon, "i16") : ""}${t}${n != null ? ` <span class="faint">${n}</span>` : ""}</div>`;
  const dot = (st, t, n) => `<div class="chip ${on.includes(t) ? "on" : ""}">${listDot(st)}${t} <span class="faint">${n}</span></div>`;
  return `<div class="row gap8" style="flex-wrap:wrap">
    ${chip("On this PC", "hard-drive", 38)}${chip("Streamed", "magnet", 4)}
    <div style="width:1px;height:24px;background:var(--line);margin:0 4px"></div>
    ${dot("watching", "Watching", 6)}${dot("planning", "Planning", 14)}${dot("completed", "Completed", 52)}${dot("rewatching", "Rewatching", 1)}${dot("paused", "Paused", 3)}${dot("dropped", "Dropped", 2)}
    <div style="width:1px;height:24px;background:var(--line);margin:0 4px"></div>
    ${chip("Movies")}<div class="chip">${ic("sliders-horizontal", "i16")}Genre</div>
    <div class="grow"></div>
    <div class="chip">${ic("arrow-up-down", "i16")}Last watched</div>
    <div class="seg"><div class="on">${ic("layout-grid", "i20")}</div><div>${ic("list", "i20")}</div></div>
  </div>`;
};

const libraryItems = () => [
  [FRIEREN, { count: 23, progress: 18, src: "hard-drive", list: ["watching", "4/28"] }], [APOTHECARY, { isNew: true, count: 1, progress: 92, src: "hard-drive", list: ["watching", "9/24"] }],
  [DANDADAN, { isNew: true, count: 2, progress: 20, list: ["watching", "5/12"] }], [SPY, { count: 5, progress: 55, src: "hard-drive", list: ["watching", "7/25"] }],
  [VINLAND, { src: "magnet", count: 24, list: ["completed", "24/24"] }], [MOB, { count: 10, progress: 15, src: "hard-drive" }], [BAKE, { src: "hard-drive", count: 12 }],
  [BEBOP, { src: "hard-drive", list: ["completed", "26/26"] }], [STEINS, { src: "hard-drive", count: 9, progress: 60, list: ["rewatching", "9/24"] }], [VIOLET, { src: "hard-drive" }],
  [ABYSS, { src: "hard-drive", count: 13 }], [EUPH, { src: "magnet" }], [JJK, { list: ["planning", ""] }], [CSM, { list: ["dropped", "3/12"] }],
];

SCREENS.library = (o = {}) => {
  return shell("library", `
    <div class="row gap16" style="height:56px"><h1>Library</h1></div>
    <div style="margin-top:18px">${libFilters(o.on || [])}</div>
    <div style="display:grid;grid-template-columns:repeat(7,minmax(0,1fr));gap:28px 20px;margin-top:24px">
      ${libraryItems().map(([s, x], i) => poster(s, { ...x, width: 0, focus: o.focus === i })).join("")}
    </div>`, { status: {} });
};

SCREENS["library-no-art"] = () => shell("library", `
    <div class="row gap16" style="height:56px"><h1>Library</h1></div>
    <div style="margin-top:18px">${libFilters([])}</div>
    <div style="display:grid;grid-template-columns:repeat(7,minmax(0,1fr));gap:28px 20px;margin-top:24px">
      ${libraryItems().map(([s, x], i) => poster(s, { ...x, width: 0, noArt: i < 2 })).join("")}
    </div>`, { status: {} });

SCREENS["library-filtered"] = () => {
  const items = libraryItems().filter(([, x]) => x.src === "hard-drive" && x.list && x.list[0] === "watching");
  return shell("library", `
    <div class="row gap16" style="height:56px"><h1>Library</h1></div>
    <div style="margin-top:18px">${libFilters(["On this PC", "Watching"])}</div>
    <div style="display:grid;grid-template-columns:repeat(7,minmax(0,1fr));gap:28px 20px;margin-top:24px">
      ${items.map(([s, x]) => poster(s, { ...x, width: 0 })).join("")}
    </div>`, { status: {} });
};

SCREENS["library-card-menu"] = () => over(SCREENS.library({ focus: 4 }), `<div class="menu" style="left:940px;top:300px">
  <div class="mi on">${ic("play", "i20")}<span class="grow">Open</span></div>
  <div class="mi">${ic("list", "i20")}<span class="grow">Episodes</span></div>
  <div class="mi">${ic("list-plus", "i20")}<span class="grow">Add to list</span></div>
  <div class="sepl"></div>
  <div class="mi" style="color:var(--danger)">${ic("trash-2", "i20")}Delete</div></div>`);

SCREENS["library-card-menu-drive"] = () => over(SCREENS.library({ focus: 0 }), `<div class="menu" style="left:150px;top:300px">
  <div class="mi on">${ic("play", "i20")}<span class="grow">Open</span></div>
  <div class="mi">${ic("list", "i20")}<span class="grow">Episodes</span></div>
  <div class="mi">${ic("list-plus", "i20")}<span class="grow">Add to list</span></div></div>`);

SCREENS["library-deleted"] = () => over(SCREENS.library({}), `<div class="toasts">${toast("trash-2", "info", "Deleted " + title(VINLAND), "", { action: "Undo", timer: 60 })}</div>`);

SCREENS.series = (o = {}) => {
  const s = FRIEREN;
  const kind = (n) => (o.filler ? { 5: "Mixed", 6: "Filler", 7: "Filler" }[n] : n === 6 ? "Filler" : undefined);
  const ep = (n, state) => {
    const watched = state === "w", cur = state === "c";
    return `<div class="row gap20" style="padding:14px;border-radius:16px;${cur ? "background:var(--accent-soft)" : ""}">
      <div style="width:220px;flex:none;aspect-ratio:16/9;border-radius:12px;overflow:hidden;position:relative;background:var(--surface-2)">
        <img src="${epThumb(s, n)}" style="width:100%;height:100%;object-fit:cover;${watched ? "opacity:.55" : ""}">
        ${cur ? `<div class="prog"><div style="width:48%"></div></div>` : ""}
        ${watched ? `<div style="position:absolute;inset:0;display:grid;place-items:center;color:#fff">${ic("circle-check", "i36")}</div>` : ""}
      </div>
      <div class="grow">
        <div class="row gap8"><span class="dim" style="font-weight:700">${n}</span><h3 class="ell">${epTitle(s, n)}</h3>
          ${kind(n) ? `<span class="tag ${kind(n) === "Filler" ? "warn" : ""}">${kind(n)}</span>` : ""}</div>
        <div class="dim clamp2" style="margin-top:6px;font-size:14px">${[
          "Frieren and Fern head north. A village asks the mage for a spell to remove a curse that has lasted eighty years.",
          "Stark is introduced, a warrior who trained under Eisen, but he refuses to fight the dragon that threatens his village.",
          "A town honours a statue of the hero Himmel. Frieren repairs it and recalls a promise she once made to him.",
          "The party reaches a frozen pass where an old acquaintance of Frieren has been waiting for decades.",
        ][n % 4]}</div>
        <div class="row gap8" style="margin-top:10px"><span class="tag">24 min</span><span class="tag">1080p, HEVC</span><span class="tag">JA, EN subs</span>
          ${cur ? `<span class="tag accent">12 min left</span>` : ""}</div>
      </div>
      <div class="btn sm icon ghost">${ic(watched ? "rotate-ccw" : "play", "i20")}</div>
    </div>`;
  };
  return shell("library", `
    <div class="hero" style="height:380px"><img class="bg" src="${A(s.banner)}"><div class="fade"></div>
      <div class="btn sm" style="position:absolute;left:40px;top:28px">${ic("chevron-left", "i20")}Back</div></div>
    <div class="row gap24" style="margin-top:-250px;position:relative;align-items:flex-end">
      <div class="poster" style="width:210px"><div class="art"><img src="${A(s.cover)}"></div></div>
      <div class="grow" style="padding-bottom:6px">
        <div class="faint" style="font-weight:600">${s.title.native}, ${s.title.romaji}</div>
        <div class="title" style="font-size:44px;font-weight:700;margin-top:4px">${title(s)}</div>
        <div class="row meta" style="margin-top:12px;color:var(--dim);font-weight:500;gap:5px">
          <span class="score">${ic("star")}${(s.averageScore / 10).toFixed(1)}</span>${o.list ? `<span class="tag accent">${ic("star", "i16")}Your score 4 / 5</span>` : ""}<span>TV, ${season(s)}</span>
          <span>${s.episodes} episodes, 24 min</span><span>${studio(s)}</span>
          ${s.genres.slice(0, 3).map((g) => `<span class="tag">${g}</span>`).join("")}
        </div>
      </div>
    </div>
    <div class="row gap24" style="margin-top:24px;align-items:flex-start">
      <div class="grow">
        <div class="dim clamp3" style="line-height:1.55;max-width:860px">${plain(s.description)}</div>
        <div class="row gap12" style="margin-top:22px">
          <div class="btn primary">${ic("play", "i20")}Continue episode 5</div>
          ${o.list ? `<div class="btn">${listDot("watching")}Watching 4/28${ic("chevron-down", "i20")}</div>
          <div class="btn">${ic("pencil", "i20")}Edit</div>
          <div class="btn icon" style="color:#ff5c8a">${ic("heart", "i20 fill")}</div>` : `<div class="btn">${ic("list-checks", "i20")}Watching 4/28</div>`}
          <div class="btn">${ic("magnet", "i20")}Find torrents</div>
          <div class="btn icon">${ic("ellipsis", "i20")}</div>
        </div>
      </div>
      <div class="panel" style="width:330px;padding:6px 0">
        ${listRow("hard-drive", "Samsung T7", "Anime/Frieren, 10 files", "", { accent: true })}
        ${o.noSources ? listRow("magnet", "No torrent sources", "Add one in Settings → Extensions", "") : listRow("magnet", "Torrent sources", "Source A, Source C, 28 episodes", "")}
      </div>
    </div>
    <div class="row gap12" style="margin-top:30px">
      <div class="seg"><div class="on">Episodes</div><div>Related</div><div>Characters</div><div>Files</div></div>
      <div class="grow"></div>
      <div class="seg"><div class="on">1-12</div><div>13-28</div></div>
      ${o.filler ? `<div class="chip on">${ic("skip-forward", "i16")}Skip filler</div>` : ""}
      <div class="chip">${ic("arrow-up-down", "i16")}Oldest first</div>
    </div>
    <div class="col gap4" style="margin-top:14px">${ep(3, "w")}${ep(4, "w")}${ep(5, "c")}${ep(6, "")}${ep(7, "")}${o.filler ? ep(8, "") : ""}</div>
  `, { status: { torrent: null } });
};

SCREENS["series-no-sources"] = () => SCREENS.series({ noSources: true });
SCREENS["series-filler"] = () => SCREENS.series({ filler: true });

function searchPage({ typing = false } = {}) {
  const results = [MUSHOKU, MOB, ABYSS, KAGUYA, REZERO, OSHI, BOCCHI];
  return `
    <div class="row gap16 topline"><div class="field grow focus" style="height:64px;font-size:20px">${ic("search")}
      <span style="color:var(--text)">${typing ? "mush" : "frieren"}</span><div class="caret"></div><div class="grow"></div>
      <span class="faint">${ic("x-circle", "i20")}</span></div>
      <div class="btn icon" style="height:64px;width:64px">${ic("sliders-horizontal")}</div></div>
    <div class="row gap12" style="margin-top:16px">
      <div class="seg"><div class="on">All</div><div>${ic("hard-drive", "i20")}This PC</div><div>${ic("globe", "i20")}AniList</div></div>
      <div class="chip">Genre</div><div class="chip">Year</div><div class="chip on">Fall 2026${ic("x", "i16")}</div><div class="chip">Format</div><div class="chip">Status</div>
    </div>
    ${typing ? `
    ${sectionHead("Results", null)}
    <div class="shelf">${results.map((s) => poster(s)).join("")}</div>` : `
    ${sectionHead("On this PC", null)}
    <div class="shelf">${wide(FRIEREN, 5, { progress: 48 })}<div class="wide" style="width:330px">
      <div class="art" style="display:grid;place-items:center;background:var(--surface)"><div class="col gap8" style="align-items:center;color:var(--dim)">${ic("folder-open", "i36")}<span>Frieren S2, 4 files</span></div></div>
      <div class="t">Anime/Frieren S2</div><div class="m">Samsung T7</div></div></div>
    ${sectionHead("AniList", "More results")}
    <div class="shelf">${[FRIEREN, ...results.slice(0, 6)].map((s, i) => poster(s, { meta: i ? undefined : "TV, 28 eps, In your list" })).join("")}</div>`}`;
}

SCREENS.search = () => shell("search", searchPage(), { status: { torrent: null } });
SCREENS["search-osk"] = () => shell("search", searchPage({ typing: true }),
  { status: { torrent: null }, overlay: osk({ suggestions: ["mushoku tensei", "mushishi", "mushi-shi zoku shou"] }) });

SCREENS.schedule = () => {
  const days = ["Mon 26", "Tue 27", "Wed 28", "Thu 29", "Fri 30", "Sat 31", "Sun 1"];
  const base = Date.parse("2026-10-26T00:00:00+01:00") / 1000;
  const cols = days.map(() => []);
  for (const e of window.SCHEDULE) {
    const d = Math.floor((e.airingAt - base) / 86400);
    if (d >= 0 && d < 7 && cols[d].length < 4) cols[d].push(e);
  }
  const mine = new Set([0, 3, 5]);
  const card = (e, i, d) => {
    const t = new Date(e.airingAt * 1000);
    const hh = String(t.getUTCHours() + 1).padStart(2, "0") + ":" + String(t.getUTCMinutes()).padStart(2, "0");
    const aired = d === 0 && i < 2;
    return `<div class="row gap12" style="padding:10px;border-radius:16px;background:var(--surface);border:1px solid ${mine.has((i + d) % 7) ? "color-mix(in srgb,var(--accent) 50%,transparent)" : "var(--line)"}">
      <img src="${A(e.cover)}" style="width:52px;height:74px;border-radius:9px;object-fit:cover;flex:none">
      <div class="grow"><div class="ell" style="font-weight:600;font-size:14px">${e.title}</div>
        <div class="row gap8" style="margin-top:6px"><span class="tag ${aired ? "ok" : ""}">${aired ? "Aired" : hh}</span><span class="dim" style="font-size:14px">E${e.episode}</span></div></div></div>`;
  };
  return shell("schedule", `
    <div class="row gap16" style="height:56px"><h1>Schedule</h1><span class="dim" style="font-weight:600;margin-top:6px">Fall 2026, week 44</span></div>
    <div class="row gap12" style="margin-top:18px">
      <div class="seg"><div class="on">Week</div><div>Season</div></div>
      <div class="chip on">${ic("list-checks", "i16")}My list only</div><div class="chip">Hide aired</div>
      <div class="grow"></div><div class="btn sm icon">${ic("chevron-left", "i20")}</div><div class="btn sm">Today</div><div class="btn sm icon">${ic("chevron-right", "i20")}</div>
    </div>
    <div style="display:grid;grid-template-columns:repeat(7,minmax(0,1fr));gap:14px;margin-top:22px">
      ${days.map((d, i) => `<div class="col gap12">
        <div class="row gap8" style="height:40px;padding:0 12px;border-radius:12px;${i === 0 ? "background:var(--accent);color:var(--on-accent)" : "color:var(--dim)"};font-weight:700">${d}${i === 0 ? "<span style='margin-left:auto;font-size:14px'>Today</span>" : ""}</div>
        ${cols[i].map((e, j) => card(e, j, i)).join("")}</div>`).join("")}
    </div>`, { status: {} });
};

SCREENS.files = () => {
  const drive = (icon, name, sub, used, extra = "", on = false) => `<div class="panel row gap16" style="padding:18px;${on ? "border-color:var(--accent)" : ""}">
    <div class="ic" style="width:32px;display:grid;place-items:center;color:${on ? "var(--accent)" : "var(--dim)"}">${ic(icon, "i28")}</div>
    <div class="grow"><div class="row gap8"><h3 class="ell">${name}</h3>${extra}</div>${sub ? `<div class="dim" style="font-size:14px;margin-top:3px">${sub}</div>` : ""}
      ${used != null ? `<div class="bar" style="margin-top:10px;height:6px"><div style="width:${used}%"></div></div>` : ""}</div></div>`;
  const file = (name, meta, state) => `<div class="list-row"><div class="ic ${state === "w" ? "" : "accent"}">${ic(state === "dir" ? "folder" : "film", "i20")}</div>
    <div class="grow"><div class="lt ell">${name}</div><div class="ls">${meta}</div></div>
    ${state === "w" ? `<span class="tag ok">${ic("check", "i16")}Watched</span>` : state === "p" ? `<span class="tag accent">12 min left</span>` : ""}${chevron()}</div>`;
  return shell("files", `
    <div class="row gap16" style="height:56px"><h1>Files</h1></div>
    <div style="display:grid;grid-template-columns:repeat(3,1fr);gap:16px;margin-top:18px">
      ${drive("hard-drive", "Samsung T7", "412 GB free", 59, "", true)}
      ${drive("hard-drive", "Windows (C:)", "", null, `<span class="tag warn">${ic("lock", "i16")}Locked</span>`)}
      ${drive("server", "Home NAS", "SMB, nas.local/anime", 71)}
      ${drive("usb", "Mio stick", "18 MB used", 7, `<span class="tag ok">Saving</span>`)}
      ${drive("plus", "Add network share", "", null)}
    </div>
    <div class="row gap8" style="margin-top:30px;font-weight:600"><span class="dim">Samsung T7</span><span class="faint">${ic("chevron-right", "i16")}</span>
      <span class="dim">Anime</span><span class="faint">${ic("chevron-right", "i16")}</span><span>Sousou no Frieren</span>
      <div class="grow"></div><div class="btn sm">${ic("library-big", "i20")}Add folder to library</div></div>
    <div class="panel" style="margin-top:14px">
      ${file("Extras", "3 files", "dir")}
      ${file("[SubsPlease] Sousou no Frieren - 03 (1080p).mkv", "E3, 24:10, 1.4 GB", "w")}
      ${file("[SubsPlease] Sousou no Frieren - 04 (1080p).mkv", "E4, 24:10, 1.4 GB", "w")}
      ${file("[SubsPlease] Sousou no Frieren - 05 (1080p).mkv", "E5, 24:10, 1.4 GB", "p")}
      ${file("[SubsPlease] Sousou no Frieren - 06 (1080p).mkv", "E6, 24:10, 1.4 GB", "")}
    </div>`, { status: { torrent: null } });
};

const torrentTop = (vpn = true) => `<div class="row gap16 topline" style="height:56px"><h1>Torrents</h1><div class="grow"></div>
  ${vpn ? `<div class="chip on">${ic("shield-check", "i16")}VPN, WireGuard (NL)</div>` : ""}
  <div class="btn primary">${ic("plus", "i20")}Add torrent</div></div>`;

const torrentFact = (label, value, sub, extra = "") => `<div style="flex:1;min-width:0;padding:0 20px;border-left:1px solid var(--line)">
  <div class="dim" style="font-size:14px;font-weight:600">${label}</div>
  <div class="row gap12" style="margin-top:2px;height:28px"><span style="font-size:20px;font-weight:700;white-space:nowrap">${value}</span>${extra || `<span class="dim ell" style="font-size:14px">${sub}</span>`}</div></div>`;

const torrentRecent = [
  { s: DANDADAN, ep: 5, left: "9 min left", progress: 62, meta: "SubsPlease, 1.3 GB", date: "Yesterday" },
  { s: APOTHECARY, ep: 14, left: "Watched", progress: 100, meta: "Erai-raws, 1.4 GB", date: "Yesterday" },
  { s: SPY, ep: 7, left: "18 min left", progress: 24, meta: "Judas, batch of 12", date: "2 days ago" },
  { s: MOB, ep: 2, left: "20 min left", progress: 12, meta: "Batch of 12, 15 GB", date: "3 days ago" },
  { s: BOCCHI, ep: 3, left: "Watched", progress: 100, meta: "SubsPlease, 1.4 GB", date: "5 days ago" },
  { s: OSHI, ep: 6, left: "4 min left", progress: 82, meta: "SubsPlease, 1.4 GB", date: "6 days ago" },
  { s: BEBOP, ep: 1, left: "Watched", progress: 100, meta: "Batch of 26, 31 GB", date: "9 days ago" },
  { s: KAGUYA, ep: 4, left: "11 min left", progress: 54, meta: "Batch of 13, 15 GB", date: "12 days ago" },
];

SCREENS.torrents = () => {
  const s = FRIEREN, head = 46;
  const pieces = Array.from({ length: 120 }, (_, i) => {
    const c = i < 22 ? "var(--surface-3)" : i < head ? "color-mix(in srgb,var(--accent) 45%,transparent)"
      : i < 78 ? "var(--accent)" : i < 86 && i % 2 ? "var(--accent)" : "var(--surface-3)";
    return `<div style="flex:1;height:20px;border-radius:2px;background:${c}"></div>`;
  }).join("");
  const spark = Array.from({ length: 48 }, (_, i) => `${(i * 120) / 47},${28 - (12 + 6 * Math.sin(i / 4) + 4 * Math.sin(i / 1.7))}`).join(" ");
  const at = ((head + 0.5) / 120) * 100;
  const file = (n) => {
    const seen = n < 7, on = n === 7;
    return `<div class="list-row" style="${on ? "background:var(--accent-soft)" : ""}">
      <div style="width:80px;height:45px;border-radius:8px;overflow:hidden;flex:none;background:var(--surface-2)"><img src="${epThumb(s, n)}" style="width:100%;height:100%;object-fit:cover;${seen ? "opacity:.5" : ""}"></div>
      <span class="dim" style="width:20px;font-weight:700">${n}</span>
      <div class="grow lt ell ${seen ? "dim" : ""}">${epTitle(s, n)}</div>
      ${on ? `<span class="tag accent">14 min left</span>` : seen ? `<span class="dim">${ic("check", "i20")}</span>` : n === 8 ? `<span class="tag">Up next</span>` : ""}
      <span class="dim" style="width:64px;text-align:right;font-size:14px;font-weight:600">1.2 GB</span></div>`;
  };
  const recent = (r) => `<div class="list-row">
    <div style="width:80px;height:45px;border-radius:8px;overflow:hidden;flex:none;position:relative;background:var(--surface-2)"><img src="${epThumb(r.s, r.ep)}" style="width:100%;height:100%;object-fit:cover">
      ${r.progress < 100 ? `<div class="prog" style="height:4px"><div style="width:${r.progress}%"></div></div>` : ""}</div>
    <div class="grow"><div class="lt ell">${title(r.s)}</div><div class="ls ell">Episode ${r.ep}, ${r.left.toLowerCase()}</div></div></div>`;
  return shell("torrents", `${torrentTop()}
    <div class="panel" style="margin-top:20px">
      <div class="row gap20" style="padding:20px 20px 0">
        <div style="width:270px;height:152px;border-radius:12px;overflow:hidden;position:relative;flex:none"><img src="${epThumb(s, 7)}" style="width:100%;height:100%;object-fit:cover">
          <div class="prog"><div style="width:39%"></div></div></div>
        <div class="grow">
          <div class="row gap8"><span class="tag accent">${ic("arrow-down", "i16")}Downloading</span><span class="tag">Source A</span><span class="tag">1080p</span><span class="tag">HEVC</span></div>
          <div class="ell" style="font-size:24px;font-weight:700;margin-top:10px">${title(s)}</div>
          <div class="ell" style="font-weight:600;margin-top:2px">Episode 7, ${epTitle(s, 7)}</div>
          <div class="dim ell" style="font-size:14px;margin-top:6px">[Judas] Sousou no Frieren S1 (BD 1080p HEVC x265 10bit Dual-Audio), 34.2 GB</div>
        </div>
        <div class="col gap8" style="width:172px"><div class="btn sm primary">${ic("play", "i20")}Watch</div>
          <div class="btn sm">${ic("pause", "i20")}Pause</div><div class="btn sm danger">${ic("x", "i20")}Stop</div></div>
      </div>
      <div style="padding:20px 20px 0">
        <div style="position:relative"><div class="row" style="gap:2px">${pieces}</div>
          <div style="position:absolute;left:${at}%;top:-4px;width:4px;height:28px;margin-left:-2px;border-radius:2px;background:var(--text)"></div></div>
        <div style="position:relative;height:20px;margin-top:8px;font-size:14px;font-weight:600">
          <span class="dim" style="position:absolute;left:0">0:00</span><span style="position:absolute;left:${at}%;transform:translateX(-50%)">9:12</span>
          <span class="dim" style="position:absolute;right:0">23:40</span></div>
      </div>
      <div class="row" style="margin:14px 0 16px">
        <div style="display:contents">${torrentFact("Download", "8.4 MB/s", "", `<svg viewBox="0 0 120 28" preserveAspectRatio="none" style="flex:1;min-width:0;height:28px"><polyline points="${spark}" fill="none" stroke="var(--accent)" stroke-width="2" vector-effect="non-scaling-stroke"/></svg>`).replace("border-left:1px solid var(--line)", "")}</div>
        ${torrentFact("Upload", "320 kB/s", "210 MB sent")}
        ${torrentFact("Buffered", "6 min", "340 MB")}
        ${torrentFact("Peers", "42", "18 seeds")}
        ${torrentFact("Memory", "1.2 GB", "", `<div class="bar grow"><div style="width:35%"></div></div><span class="dim" style="font-size:14px;white-space:nowrap">of 3.4 GB</span>`)}
      </div>
    </div>
    <div class="row gap20" style="margin-top:20px;align-items:flex-start">
      <div class="grow"><div class="row" style="height:24px;margin-bottom:10px"><h3>28 episodes</h3><div class="grow"></div><span class="dim" style="font-size:14px;font-weight:600">6 watched</span></div>
        <div class="panel" style="overflow:hidden">${[6, 7, 8, 9, 10].map(file).join("")}</div></div>
      <div style="width:420px"><div class="row" style="height:24px;margin-bottom:10px"><h3>Recent</h3></div>
        <div class="panel" style="overflow:hidden">${torrentRecent.slice(0, 5).map(recent).join("")}</div></div>
    </div>`, { status: {} });
};

const torrentCard = (r, focus) => `<div style="min-width:0">
  <div class="wide" style="width:100%"><div class="art ${focus ? "focus-ring" : ""}"><img src="${epThumb(r.s, r.ep)}">
    ${r.progress < 100 ? `<div class="prog"><div style="width:${r.progress}%"></div></div>` : ""}</div>
  <div class="t ell">${title(r.s)}</div><div class="m ell">Episode ${r.ep}, ${r.left.toLowerCase()}</div>
  <div class="m ell">${r.meta}, ${r.date.toLowerCase()}</div></div></div>`;

SCREENS["torrents-idle"] = () => shell("torrents", `${torrentTop()}
  <div class="row" style="margin-top:24px;height:24px"><h3>Recent</h3></div>
  <div style="margin-top:14px;display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:28px 20px">${torrentRecent.map((r, i) => torrentCard(r, i === 0)).join("")}</div>`,
  { torrents: 0, status: { torrent: null } });

SCREENS["torrents-empty"] = () => shell("torrents", `<div class="row topline" style="height:56px"><h1>Torrents</h1></div>
  <div class="col" style="height:620px;align-items:center;justify-content:center;gap:16px">
    <span class="dim">${ic("magnet", "i44")}</span><h2>No torrents yet</h2>
    <div class="row gap12" style="margin-top:8px"><div class="btn primary">${ic("plus", "i20")}Add torrent</div><div class="btn">${ic("search", "i20")}Search anime</div></div></div>`,
  { torrents: 0, status: { torrent: null } });

SCREENS["torrent-add"] = () => {
  const modal = `<div class="scrim"></div><div class="modal" style="width:640px">
    <h2>Add torrent</h2>
    <div class="field focus" style="margin-top:22px">${ic("magnet", "i20")}<span style="color:var(--text)" class="ell">magnet:?xt=urn:btih:9f4c1e7d…&dn=%5BSubsPlease%5D+Dandadan+-+06</span></div>
    <div class="row gap12" style="margin-top:14px">
      <div class="btn grow">${ic("file", "i20")}.torrent from a drive</div>
    </div>
    <div class="actions" style="align-items:center"><span class="dim row gap8" style="font-size:14px">${ic("memory-stick", "i16")}3.4 GB RAM free</span><div class="grow"></div><div class="btn ghost">Cancel</div><div class="btn primary">${ic("play", "i20")}Play</div></div></div>`;
  return over(SCREENS.torrents(), modal);
};

SCREENS["torrent-picker"] = (o = {}) => {
  const r = (best, group, name, res, size, se, le, age, tags, ext, flag = {}) => `<div class="row gap16" style="${flag.dim ? "opacity:.7;" : ""}padding:14px 18px;border-radius:16px;${best ? "background:var(--accent-soft);border:1px solid color-mix(in srgb,var(--accent) 45%,transparent)" : "border:1px solid transparent"}">
    <div class="grow"><div class="row gap8">${best ? `<span class="tag solid">Best match</span>` : ""}<span style="font-weight:700">${group}</span>${flag.warn ? `<span class="tag warn">May stutter</span>` : ""}${tags.map((t) => `<span class="tag">${t}</span>`).join("")}</div>
      <div class="dim ell" style="font-size:14px;margin-top:5px">${name}</div></div>
    <div style="width:70px;font-weight:700">${res}</div><div style="width:90px" class="dim">${size}</div>
    <div style="width:80px;color:var(--ok);font-weight:700" class="row gap4">${ic("arrow-up", "i16")}${se}</div>
    <div style="width:60px" class="dim">${le}</div><div style="width:90px" class="dim">${age}</div>
    <div style="width:100px"><span class="tag">${ext}</span></div></div>`;
  const body = `<div class="scrim"></div><div class="sheet" style="left:120px;right:120px;top:60px;bottom:60px;border-radius:16px;padding:28px">
    <div class="row gap16"><img src="${A(DANDADAN.cover)}" style="width:64px;height:90px;border-radius:10px;object-fit:cover">
      <div class="grow"><div class="dim" style="font-weight:600">Find torrents</div><h2 style="font-size:24px;margin-top:4px">${title(DANDADAN)}, Episode 6</h2>
      ${(o.sub ?? "14 releases from 3 extensions") ? `<div class="dim" style="margin-top:4px">${o.sub ?? "14 releases from 3 extensions"}</div>` : ""}</div><div class="btn icon">${ic("x")}</div></div>
    <div class="row gap12" style="margin-top:20px"><div class="seg"><div class="on">Episode 6</div><div>Batch</div></div>
      <div class="chip on">1080p</div><div class="chip">720p</div><div class="chip">4K</div><div class="chip">Dual audio</div><div class="chip">Hide fewer than 5 seeds</div>
      <div class="grow"></div><div class="chip">${ic("arrow-up-down", "i16")}Seeders</div></div>
    ${o.table || `<div class="row gap16 faint" style="padding:18px 18px 8px;font-size:14px;font-weight:700;">
      <div class="grow">Release</div><div style="width:70px">Quality</div><div style="width:90px">Size</div><div style="width:80px">Seeds</div><div style="width:60px">Peers</div><div style="width:90px">Age</div><div style="width:100px">Source</div></div>
    <div class="col gap4" style="max-height:calc(100% - 290px);overflow:hidden">
      ${r(true, "SubsPlease", "[SubsPlease] Dandadan - 06 (1080p) [A1B2C3D4].mkv", "1080p", "1.4 GB", "2.1k", "96", "2 h", ["Simulcast"], "Source C")}
      ${r(false, "Erai-raws", "[Erai-raws] Dandadan - 06 [1080p][Multiple Subtitle][HEVC].mkv", "1080p", "720 MB", "640", "41", "2 h", ["HEVC", "Multi-sub"], "Source A")}
      ${r(false, "ToonsHub", "Dandadan S01E06 1080p CR WEB-DL AAC2.0 H 264-ToonsHub", "1080p", "1.3 GB", "312", "22", "3 h", ["WEB-DL"], "Source A")}
      ${r(false, "Judas", "[Judas] Dandadan - S01E06 [1080p][HEVC x265 10bit][Dual-Audio]", "1080p", "480 MB", "188", "12", "5 h", ["Dual audio", "10-bit"], "Source B")}
      ${o.stutter ? r(false, "ASW", "[ASW] Dandadan - 06 [1080p AV1 Opus].mkv", "1080p", "310 MB", "950", "60", "2 h", ["AV1"], "Source A", { dim: true, warn: true }) : r(false, "SubsPlease", "[SubsPlease] Dandadan - 06 (720p) [E5F6A7B8].mkv", "720p", "720 MB", "820", "30", "2 h", [], "Source C")}
    </div>`}
    <div class="row gap12" style="position:absolute;left:28px;right:28px;bottom:24px">
      <span class="dim row gap8" style="font-size:14px">${ic("memory-stick", "i16")}3.4 GB RAM free</span><div class="grow"></div>
      ${o.footer || `<div class="row gap12" style="font-size:14px;font-weight:600">${toggle(false)}Always pick best</div><div class="btn primary">${ic("play", "i20")}Play SubsPlease 1080p</div>`}</div>
  </div>`;
  return over(SCREENS.series(), body);
};
SCREENS["picker-empty"] = () => SCREENS["torrent-picker"]({
  sub: "No releases from 3 extensions",
  table: `<div style="height:400px;display:flex;flex-direction:column;align-items:center;justify-content:center;text-align:center">
    <div style="color:var(--dim);display:grid;place-items:center">${ic("search-x", "i36")}</div>
    <h2 style="margin-top:20px">No releases for episode 6</h2>
    <div class="panel" style="width:480px;margin-top:26px;padding:6px 0">
      <div class="row gap12" style="height:52px;padding:0 18px"><span class="faint">${ic("circle-minus", "i20")}</span><span><b style="font-weight:600">Source A</b> <span class="dim">no results</span></span></div>
      <div class="row gap12" style="height:52px;padding:0 18px"><span class="faint">${ic("circle-minus", "i20")}</span><span><b style="font-weight:600">Source C</b> <span class="dim">no results</span></span></div>
      <div class="row gap12" style="height:52px;padding:0 18px;color:var(--warn)">${ic("triangle-alert", "i20")}<span><b style="font-weight:600">Source B</b> couldn't be reached</span><div class="grow"></div><span style="font-weight:700;color:var(--accent)">Retry</span></div>
    </div></div>`,
  footer: `<div class="row gap12" style="font-size:14px;font-weight:600">${toggle(false)}Always pick best</div>`,
});
SCREENS["picker-offline"] = () => SCREENS["torrent-picker"]({
  sub: "",
  table: `<div style="height:400px;display:flex;flex-direction:column;align-items:center;justify-content:center;text-align:center">
    <div style="color:var(--dim);display:grid;place-items:center">${ic("wifi-off", "i36")}</div>
    <h2 style="margin-top:20px">You're offline</h2></div>`,
  footer: `<div class="btn primary">${ic("wifi", "i20")}Wi-Fi settings</div>`,
});
SCREENS["picker-stutter"] = () => SCREENS["torrent-picker"]({ stutter: true });

SCREENS["torrent-files"] = () => {
  const fileRow = (n, size, sel, watched) => `<div class="row gap16" style="height:60px;padding:0 16px;border-radius:14px;${sel ? "background:var(--accent-soft);border:1px solid color-mix(in srgb,var(--accent) 45%,transparent)" : "border:1px solid transparent"}">
    <span style="width:40px;font-weight:700;color:${sel ? "var(--accent)" : "var(--dim)"}">E${n}</span>
    <div class="grow ell" style="font-weight:600">[Judas] Vinland Saga - ${String(n).padStart(2, "0")} (BD 1080p HEVC x265 10bit Dual-Audio).mkv</div>
    <span class="dim" style="width:70px;text-align:right;font-size:14px;font-weight:600">${size}</span>
    <span style="width:20px;color:var(--ok)">${watched ? ic("check", "i20") : ""}</span></div>`;
  const modal = `<div class="scrim"></div><div class="modal" style="width:640px">
    <h2>Choose an episode</h2>
    <div class="row dim" style="margin-top:6px;font-size:14px"><span class="ell" style="min-width:0">[Judas] Vinland Saga S1 (BD 1080p HEVC x265 10bit Dual-Audio)</span><span style="flex:none">, 24 files, 34.2 GB</span></div>
    <div class="col gap4" style="margin-top:20px">
      ${fileRow(5, "1.4 GB", false, false)}${fileRow(6, "1.3 GB", false, true)}${fileRow(7, "1.4 GB", true, false)}${fileRow(8, "1.5 GB", false, false)}
      ${fileRow(9, "1.4 GB", false, false)}${fileRow(10, "1.3 GB", false, false)}${fileRow(11, "1.4 GB", false, false)}</div>
    <div class="row gap12" style="margin-top:22px"><span class="dim row gap8" style="font-size:14px">${ic("memory-stick", "i16")}3.4 GB RAM free</span><div class="grow"></div>
      <div class="btn primary">${ic("play", "i20")}Play episode 7</div></div></div>`;
  return over(SCREENS.torrents(), modal);
};

const SETTINGS_CATS = [
  ["palette", "Appearance"], ["play", "Player"], ["captions", "Subtitles"], ["volume-2", "Sound"], ["wifi", "Network & VPN"],
  ["magnet", "Torrents"], ["puzzle", "Extensions"], ["user-round", "Accounts"], ["usb", "Storage & stick"], ["gamepad-2", "Input & gamepad"],
  ["download", "Updates"], ["info", "About this PC"],
];
function settings(active, body) {
  return shell("settings", `<div class="row gap24" style="align-items:flex-start">
    <div class="col gap4" style="width:270px;flex:none">
      <h1 style="margin-bottom:18px;height:56px;display:flex;align-items:center">Settings</h1>
      ${SETTINGS_CATS.map(([i, t]) => `<div class="row gap12" style="height:52px;padding:0 16px;border-radius:16px;font-weight:600;${t === active ? "background:var(--accent-soft);color:var(--accent)" : "color:var(--dim)"}">${ic(i, "i20")}${t}${t === "Updates" ? `<span class="tag solid" style="margin-left:auto">1</span>` : ""}</div>`).join("")}
    </div>
    <div class="grow" style="padding-top:74px;max-width:980px">${body}</div></div>`, { status: { torrent: null } });
}
const group = (t, rows) => `<div class="dim" style="font-weight:700;font-size:14px;margin:26px 4px 10px;">${t}</div><div class="panel">${rows}</div>`;

const THEMES = [
  ["dusk", "Dusk", "#0e0f14", "#171920", "#8aa4ff"], ["midnight", "Midnight", "#04060b", "#0b101c", "#4cc2ff"],
  ["amethyst", "Amethyst", "#120d1b", "#1e1730", "#b994ff"], ["sakura", "Sakura", "#170e13", "#26171f", "#ff8fb8"],
  ["daylight", "Daylight", "#f3f4f8", "#ffffff", "#3f5ff0"], ["pastel", "Pastel", "#f7f3fa", "#fffdfd", "#8f7cf0"],
];
const themeCard = ([id, name, bg, sf, ac], on, w = 150) => `<div class="col gap8" style="width:${w}px">
  <div style="height:${Math.round(w * 0.62)}px;border-radius:16px;background:${bg};border:${on ? "3px solid var(--accent)" : "1px solid var(--line)"};padding:10px;display:flex;gap:7px">
    <div style="width:16%;border-radius:6px;background:${sf}"></div>
    <div class="col gap4" style="flex:1"><div style="height:38%;border-radius:6px;background:${sf}"></div>
      <div class="row gap4" style="flex:1"><div style="flex:1;border-radius:5px;background:${sf}"></div><div style="flex:1;border-radius:5px;background:${sf}"></div><div style="flex:1;border-radius:5px;background:${ac}"></div></div></div></div>
  <div class="row gap8" style="font-weight:600;justify-content:center">${on ? `<span style="color:var(--accent)">${ic("circle-check", "i16")}</span>` : ""}${name}</div></div>`;

SCREENS["settings-appearance"] = () => settings("Appearance", `
  <h2>Theme</h2>
  <div class="row gap16" style="margin-top:16px;flex-wrap:wrap">${THEMES.map((t) => themeCard(t, t[0] === (document.documentElement.dataset.theme || "dusk"), 144)).join("")}</div>
  ${group("Display", `
    ${listRow("scaling", "Interface size", "", valueChevron("Auto (125%)"))}
    ${listRow("languages", "Show titles in", "", valueChevron("English"))}
    ${listRow("sparkles", "Reduce motion", "", toggle(false))}
    ${listRow("moon", "Dim when idle", "", toggle(true))}`)}
  ${group("", listRow("globe", "Language", "", valueChevron("English")))}
`);

SCREENS["settings-network"] = () => settings("Network & VPN", `
  <div class="row"><h2>Wi-Fi</h2><div class="grow"></div>${toggle(true)}</div>
  <div class="panel" style="margin-top:14px">
    ${listRow("wifi", "HomeNet", "", `<span class="tag ok">Connected</span>${chevron()}`, { accent: true })}
    ${listRow("wifi", "HomeNet-2.4", "Saved", `${ic("lock", "i16")}`)}
    ${listRow("wifi-low", "UPC Wi-Free", "Open network", "")}
    ${listRow("wifi-low", "DIRECT-roku-447", "Secured", `${ic("lock", "i16")}`)}
    ${listRow("plus", "Join hidden network", "", chevron())}
  </div>
  ${group("VPN", `
    ${listRow("shield-check", "WireGuard, Mullvad NL", "Connected", toggle(true), { accent: true })}
    ${listRow("route", "Use VPN for", "", valueChevron("Torrents only"))}
    ${listRow("octagon-pause", "Kill switch", "", toggle(true))}
    ${listRow("file-plus", "Import configuration", "", chevron())}`)}
  ${group("Ethernet", listRow("cable", "Wired", "Cable not connected", ""))}
`);

SCREENS["settings-extensions"] = () => settings("Extensions", `
  <div class="row gap12"><h2>Extensions</h2><div class="grow"></div><div class="btn sm">${ic("refresh-cw", "i20")}Check updates</div><div class="btn sm primary">${ic("plus", "i20")}Add repository</div></div>
  ${group("Torrent sources", `
    ${listRow("puzzle", "Source A", "Sub, All languages", `<span class="tag">Medium accuracy</span>${toggle(true)}`, { accent: true })}
    ${listRow("puzzle", "Source C", "Sub, English", `<span class="tag ok">High accuracy</span>${toggle(true)}`, { accent: true })}
    ${listRow("puzzle", "Source B", "", `<span class="tag">Medium accuracy</span>${toggle(false)}`)}`)}
  ${group("Repositories", `
    ${listRow("link", "Hayase-Extensions", "example.org/u/Hayase-Extensions, 4 extensions", `<div class="btn sm icon ghost">${ic("trash-2", "i20")}</div>`)}
    ${listRow("link", "shiru-extensions", "github.com/…/shiru-extensions, 6 extensions", `<div class="btn sm icon ghost">${ic("trash-2", "i20")}</div>`)}`)}
`);

const repoModal = ({ url = "", error = false, keys = true } = {}) => `<div class="scrim"></div><div class="modal" style="width:720px;${keys ? "top:64px;transform:translateX(-50%)" : ""}">
  <h2>Add repository</h2>
  <div class="field focus" style="margin-top:22px;${error ? "border-color:var(--danger)" : ""}"><span class="grow ell" style="color:var(--text)">${url}<span style="display:inline-block;width:2px;height:24px;background:var(--accent);vertical-align:middle;margin-left:2px"></span></span></div>
  <div class="actions"><div class="btn ghost">Cancel</div><div class="btn primary"${error ? ' style="opacity:.45"' : ""}>Add</div></div></div>`;
SCREENS["extension-add"] = () => over(SCREENS["settings-extensions"](), repoModal({ url: "…u/Hayase-Extensions/raw/branch/main/index.json" }) + osk({ go: "Add" }));
SCREENS["extension-add-error"] = () => over(SCREENS["settings-extensions"](), repoModal({ url: "https://example.org/anime", error: true, keys: false }));

SCREENS["extension-settings"] = () => settings("Extensions", `
  <div class="btn sm">${ic("chevron-left", "i20")}Back</div>
  <div class="row gap20" style="margin-top:22px">
    <div style="color:var(--accent);display:grid;place-items:center">${ic("puzzle", "i28")}</div>
    <div class="grow"><h2 style="font-size:24px">Source B</h2></div>
  </div>
  <div class="row gap8" style="margin-top:18px"><span class="tag">Medium accuracy</span><span class="tag">Moderate speed</span><span class="tag warn">${ic("triangle-alert", "i16")}Unregulated</span></div>
  <div class="row gap12" style="margin-top:12px;font-size:14px"><span style="color:var(--warn)">${ic("triangle-alert", "i16")}</span><span class="dim">Anyone can upload to this source without an account. Releases may be mislabelled.</span></div>
  ${group("Source", listRow("power", "Enabled", "", toggle(true), { accent: true }))}
  ${group("Settings", `
    ${listRow("key-round", "API key", "", `<span class="dim" style="font-weight:600;letter-spacing:2px">••••••••</span><span class="faint">${ic("pencil", "i20")}</span>`)}
    ${listRow("file-video", "Include raw releases", "", toggle(false))}
    ${listRow("languages", "Preferred language", "", valueChevron("English"))}
    ${listRow("list-filter", "Release types", "", valueChevron("Sub, Dual audio"))}`)}
`);

SCREENS["settings-extensions-empty"] = () => settings("Extensions", `
  <div class="row gap12"><h2>Extensions</h2><div class="grow"></div><div class="btn sm">${ic("refresh-cw", "i20")}Check updates</div><div class="btn sm primary">${ic("plus", "i20")}Add repository</div></div>
  <div class="panel col" style="margin-top:24px;padding:56px 40px;align-items:center;text-align:center">
    <div style="color:var(--dim);display:grid;place-items:center">${ic("puzzle", "i36")}</div>
    <h2 style="margin-top:22px">No extensions yet</h2>
  </div>`);

SCREENS["settings-torrents"] = () => settings("Torrents", `
  <h2>Torrents</h2>
  ${group("", `
    ${listRow("memory-stick", "Memory for torrents", "", valueChevron("Automatic (3.4 GB)"))}
    ${listRow("rewind", "Keep for seeking back", "", valueChevron("10%"))}`)}
  ${group("", `
    ${listRow("upload", "Upload while watching", "", toggle(true))}
    ${listRow("gauge", "Upload limit", "", valueChevron("No limit"))}`)}
  ${group("", `
    ${listRow("history", "Torrent history", "", valueChevron("Last 50 shows"))}
    ${listRow("trash-2", `<span style="color:var(--danger)">Clear torrent history</span>`, "", "")}`)}
`);

SCREENS["settings-updates"] = () => settings("Updates", `
  <div class="panel" style="padding:26px">
    <div class="row gap20"><div style="color:var(--accent);display:grid;place-items:center">${ic("download", "i28")}</div>
      <div class="grow"><h2 style="font-size:24px">Mio 0.5.0</h2><div class="dim" style="margin-top:2px">412 MB, released 24 Oct 2026</div></div>
      <div class="btn primary">${ic("rotate-cw", "i20")}Restart to update</div></div>
    <div class="bar" style="margin-top:22px;height:10px"><div style="width:100%;background:var(--ok)"></div></div>
    <div class="row" style="margin-top:8px;font-size:14px;font-weight:600"><span style="color:var(--ok)" class="row gap8">${ic("circle-check", "i16")}Downloaded</span><div class="grow"></div></div>
    <div style="margin-top:20px;line-height:1.7" class="dim">
      <div class="row gap8">${ic("dot", "i16")}Torrent streaming with the RAM buffer view</div>
      <div class="row gap8">${ic("dot", "i16")}Seek previews while dragging</div>
      <div class="row gap8">${ic("dot", "i16")}Six themes, including Daylight and Pastel</div></div>
  </div>
  ${group("This stick", `
    ${listRow("refresh-cw", "Check automatically", "", toggle(true))}
    ${listRow("history", "Previous version", "0.4.2", `<div class="btn sm" style="opacity:.45">Roll back</div>`)}`)}
`);

const TRACKERS = { anilist: ["AniList", "#02a9ff", "AL"], mal: ["MyAnimeList", "#2e51a2", "MAL"] };
const trackerLogo = (id, size = 56) => `<div style="width:${size}px;height:${size}px;border-radius:${size / 4}px;flex:none;display:grid;place-items:center;background:${TRACKERS[id][1]};color:#fff;font-weight:900;font-size:${size / 3.2}px;">${TRACKERS[id][2]}</div>`;
function account(id, { user, synced, eps, days, primary } = {}) {
  return `<div class="panel row gap20" style="padding:22px">
    ${trackerLogo(id)}
    <div class="grow"><div class="row gap8"><h3>${TRACKERS[id][0]}</h3>${primary ? `<span class="tag accent">Primary</span>` : ""}</div>
      <div class="dim" style="margin-top:3px">${user ? `${user}, synced ${synced}` : "Not signed in"}</div></div>
    ${user ? `<div class="col" style="align-items:flex-end;margin-right:8px"><div style="font-weight:700;font-size:20px">${eps} episodes</div><span class="dim" style="font-size:14px">${days} days</span></div>
      <div class="btn sm">Sign out</div>` : `<div class="btn sm primary">${ic("log-in", "i20")}Sign in</div>`}</div>`;
}
SCREENS["settings-accounts"] = (o = {}) => settings("Accounts", `
  <h2>Accounts</h2>
  <div class="col gap12" style="margin-top:16px">
    ${account("anilist", { user: "yuki_watches", synced: "2 min ago", eps: 412, days: 8.2, primary: true })}
    ${o.malOut ? account("mal") : account("mal", { user: "yuki_w", synced: "2 min ago", eps: 409, days: 8.1 })}
  </div>
  ${group("Sync", `
    ${listRow("list", "Lists and scores from", "", valueChevron("AniList"))}
    ${listRow("list-checks", "Mark watched at", "", valueChevron("80%"))}
    ${listRow("eye-off", "Private mode", "", toggle(false))}
    ${listRow("bell", "New episode notifications", "", toggle(true))}`)}
`);

function fakeQr(n = 25, px = 9) {
  let seed = 7, cells = "";
  const rnd = () => ((seed = (seed * 16807) % 2147483647) / 2147483647);
  const finder = (x, y) => [[0, 0], [n - 7, 0], [0, n - 7]].some(([fx, fy]) => {
    const dx = x - fx, dy = y - fy;
    if (dx < 0 || dy < 0 || dx > 6 || dy > 6) return null;
    return dx === 0 || dy === 0 || dx === 6 || dy === 6 || (dx >= 2 && dx <= 4 && dy >= 2 && dy <= 4);
  });
  const inFinder = (x, y) => [[0, 0], [n - 7, 0], [0, n - 7]].some(([fx, fy]) => x - fx >= -1 && y - fy >= -1 && x - fx <= 7 && y - fy <= 7);
  for (let y = 0; y < n; y++) for (let x = 0; x < n; x++) {
    const on = inFinder(x, y) ? finder(x, y) : rnd() > 0.52;
    if (on) cells += `<rect x="${x * px}" y="${y * px}" width="${px}" height="${px}"/>`;
  }
  return `<svg width="${n * px}" height="${n * px}" viewBox="0 0 ${n * px} ${n * px}" fill="#000">${cells}</svg>`;
}
SCREENS["account-signin"] = () => over(SCREENS["settings-accounts"]({ malOut: true }), `<div class="scrim"></div><div class="modal" style="width:560px">
  <div class="row gap16">${trackerLogo("mal", 48)}<h2 style="margin:0">Sign in to MyAnimeList</h2></div>
  <div class="row gap24" style="margin-top:24px;align-items:center">
    <div style="padding:14px;background:#fff;border-radius:16px;flex:none">${fakeQr()}</div>
    <div class="col gap12"><div style="font-weight:700;font-size:20px">Scan with your phone</div>
      <div class="row gap8 dim" style="margin-top:6px">${ic("loader", "i20")}Waiting</div></div></div>
  <div class="actions"><div class="btn ghost">Cancel</div></div></div>`);


function quickSettings() {
  const tile = (icon, t, s, on) => `<div class="row gap12" style="height:72px;padding:0 16px;border-radius:14px;background:${on ? "var(--accent)" : "var(--surface-2)"};color:${on ? "var(--on-accent)" : "var(--text)"}">
    ${ic(icon, "i20")}<div class="grow"><div style="font-weight:700;font-size:16px" class="ell">${t}</div><div style="font-size:14px;opacity:.75" class="ell">${s}</div></div></div>`;
  const slider = (icon, v, label) => `<div class="row gap16" style="height:56px">${ic(icon, "i20")}<div class="slider"><div style="width:${v}%"></div></div>
    <span style="width:120px;font-weight:600;font-size:14px" class="dim row gap4 ell">${label}</span></div>`;
  return `<div class="sheet" style="right:20px;top:72px;width:440px;border-radius:16px;padding:20px">
    <div class="row gap12"><div class="grow"><div style="font-size:32px;font-weight:700">21:42</div><div class="dim" style="font-weight:600">Monday, 26 October</div></div>
      <div class="col" style="align-items:flex-end"><div class="row gap8" style="font-weight:700">${ic("battery-medium", "i20")}78%</div><div class="dim" style="font-size:14px">3 h 10 min left</div></div></div>
    <div style="display:grid;grid-template-columns:1fr 1fr;gap:10px;margin-top:18px">
      ${tile("wifi", "Wi-Fi", "HomeNet", true)}${tile("shield-check", "VPN", "Mullvad NL", true)}
      ${tile("bell-off", "Do not disturb", "Off", false)}${tile("coffee", "Keep awake", "Off", false)}</div>
    <div class="col" style="margin-top:12px">${slider("sun", 70, "70%")}${slider("volume-2", 55, "Speakers " + ic("chevron-right", "i16"))}</div>
    <div class="row gap12" style="margin-top:10px;padding:14px 16px;border-radius:16px;background:var(--surface-2)">
      <span style="color:var(--ok)">${ic("usb", "i20")}</span><div class="grow"><div style="font-weight:700;font-size:16px">Mio stick</div><div class="dim" style="font-size:14px">Saving</div></div>
      <div class="btn sm">${ic("log-out", "i20")}Eject</div></div>
    <div class="row gap10" style="margin-top:14px;gap:10px">
      <div class="btn sm grow">${ic("moon", "i20")}Sleep</div><div class="btn sm grow">${ic("rotate-ccw", "i20")}Restart</div><div class="btn sm grow danger">${ic("power", "i20")}Power off</div></div>
    <div class="row" style="margin-top:22px"><h3>Notifications</h3><div class="grow"></div><span class="dim" style="font-weight:600;font-size:14px">Clear all</span></div>
    <div class="col gap8" style="margin-top:10px">
      ${toast("download", "", "Update ready", "Mio 0.5.0")}
      ${toast("tv", "ok", "Dandadan episode 6 is out", "2 hours ago")}
    </div></div>`;
}
SCREENS["quick-settings"] = () => over(SCREENS.home(), `<div class="scrim" style="background:color-mix(in srgb,var(--scrim) 55%,transparent)"></div>${quickSettings()}`);

function mixer() {
  const out = (icon, t, s, on) => `<div class="row gap12" style="height:64px;padding:0 14px;border-radius:16px;${on ? "background:var(--accent-soft);color:var(--accent)" : ""}">
    ${ic(icon, "i20")}<div class="grow"><div style="font-weight:700;font-size:16px;color:var(--text)">${t}</div><div class="dim" style="font-size:14px">${s}</div></div>${on ? ic("circle-check", "i20") : ""}</div>`;
  return `<div class="sheet" style="right:20px;top:72px;width:440px;border-radius:16px;padding:20px">
    <h3>Sound</h3>
    <div class="row gap16" style="height:64px;margin-top:6px">${ic("volume-2", "i20")}<div class="slider"><div style="width:55%"></div></div><span style="font-weight:700;width:48px">55%</span></div>
    <div class="dim" style="font-weight:700;font-size:14px;margin:10px 4px 6px;">Output</div>
    ${out("speaker", "Speakers", "Built-in", true)}${out("headphones", "Headphones", "Unplugged", false)}${out("monitor-speaker", "LG TV", "HDMI", false)}
    <div class="dim" style="font-weight:700;font-size:14px;margin:14px 4px 6px;">Player</div>
    <div class="list-row" style="padding:8px 4px;border:none"><div class="grow"><div class="lt">Volume boost</div></div>${toggle(false)}</div>
    <div class="list-row" style="padding:8px 4px;border:none"><div class="grow"><div class="lt">Audio evener</div></div>${toggle(true)}</div>
  </div>`;
}
SCREENS.mixer = () => over(SCREENS.home(), mixer());

SCREENS.toasts = () => over(SCREENS.home(), `<div class="toasts">
  ${toast("wifi", "ok", "Connected to HomeNet", "", { timer: 70 })}
  ${toast("battery-low", "warn", "Battery at 15%", "", { timer: 35 })}
  ${toast("usb", "danger", "USB stick removed", "")}
</div>`);

SCREENS["modal-usb"] = () => over(SCREENS.home({ status: { stick: "gone", torrent: null } }), `<div class="scrim"></div><div class="modal">
  <div class="big-ic" style="color:var(--warn)">${ic("usb", "i36")}</div>
  <h2>The USB stick was removed</h2>
  <div class="actions"><div class="btn primary">Keep watching</div></div></div>`);

SCREENS.gamepad = () => {
  const html = SCREENS.home();
  return over(html.replace(`<div class="art"><img src="${epThumb(APOTHECARY, 14)}`, `<div class="art focus-ring" style="transform:scale(1.04)"><img src="${epThumb(APOTHECARY, 14)}`),
    `<div class="hints">
      <span class="row"><span class="gb" style="background:#3fb950">A</span>Play</span>
      <span class="row"><span class="gb" style="background:#f85149">B</span>Back</span>
      <span class="row"><span class="gb" style="background:#d29922">Y</span>Search</span>
      <span class="row"><span class="gb" style="background:#388bfd">X</span>Details</span>
      <span class="row"><span class="gb wide">LB</span><span class="gb wide">RB</span>Switch section</span>
      </div>`);
};

const OB_DOT_OF = [0, 0, 1, 3, 4];
function onboarding(step, body, opts) {
  return ob2(OB_DOT_OF[step], body, opts);
}
const pick = (on) => (on ? `<span style="color:var(--accent)">${ic("check", "i20")}</span>` : "");
const obNav = ({ back = true, skip = true, next = "Next" } = {}) => `<div class="row gap12" style="margin-top:26px">${back ? `<div class="btn ghost">${ic("chevron-left", "i20")}Back</div>` : ""}<div class="grow"></div>${skip ? `<div class="btn">Skip</div>` : ""}<div class="btn primary">${next}${next === "Next" ? ic("chevron-right", "i20") : ""}</div></div>`;
SCREENS["onboarding-language"] = () => onboarding(0, `
  <h1>Welcome</h1>
  <div class="panel" style="margin-top:22px;background:var(--surface-2)">
    ${[["English", true], ["Polski"], ["Deutsch"], ["Español"], ["日本語"]].map(([l, on]) => listRow("languages", l, "", pick(on), { accent: on })).join("")}
  </div>${obNav({ back: false, skip: false })}`);
SCREENS["onboarding-keyboard"] = () => onboarding(1, `
  <h1>Keyboard layout</h1>
  <div class="panel" style="margin-top:22px;background:var(--surface-2)">
    ${[["English (US)", true], ["English (UK)"], ["Polish"], ["German"]].map(([l, on]) => listRow("keyboard", l, "", pick(on), { accent: on })).join("")}
  </div>
  <div class="row gap12" style="margin-top:16px;height:56px;padding:0 18px;border-radius:16px;background:var(--surface-2);border:2px solid var(--accent)">
    <span style="font-size:16px">Zażółć gęślą jaźń<span style="display:inline-block;width:2px;height:22px;background:var(--accent);vertical-align:middle;margin-left:2px"></span></span></div>
  ${obNav()}`);
SCREENS["onboarding-wifi"] = () => onboarding(2, `
  <h1>Connect to the internet</h1>
  <div class="panel" style="margin-top:22px;background:var(--surface-2)">
    ${listRow("wifi", "HomeNet", "Secured, strong", ic("lock", "i16"), { accent: true })}
    ${listRow("wifi", "HomeNet-2.4", "Secured", ic("lock", "i16"))}
    ${listRow("wifi-low", "UPC Wi-Free", "Open", "")}
  </div>
  ${obNav()}`);
SCREENS["onboarding-wifi-password"] = ({ error = "" } = {}) => `${onboarding(2, `
  <h1>Join HomeNet</h1>
  <div class="dim" style="margin-top:6px;font-size:16px">Secured, strong signal</div>
  <div class="row gap12" style="margin-top:22px;height:56px;padding:0 18px;border-radius:16px;background:var(--surface-2);border:2px solid var(--accent)">
    <span style="color:var(--dim)">${ic("lock", "i20")}</span>
    <span class="grow" style="font-size:16px;letter-spacing:2px">••••••••<span style="display:inline-block;width:2px;height:22px;background:var(--accent);vertical-align:middle;margin-left:2px"></span></span>
    <span class="row gap8" style="color:var(--dim);font-weight:600">${ic("eye", "i20")}Show</span></div>
  <div style="margin-top:10px;height:21.6px;color:var(--danger);font-size:16px">${error}</div>
  ${obNav({ skip: false, next: "Join" })}`, { raised: true })}${osk({ go: "Join" })}`;
SCREENS["onboarding-theme"] = () => onboarding(3, `
  <h1>Pick a look</h1>
  <div class="row" style="margin-top:24px;gap:14px;flex-wrap:wrap">${THEMES.map((t) => themeCard(t, t[0] === document.documentElement.dataset.theme, 218)).join("")}</div>
  ${obNav()}`);
SCREENS["onboarding-accounts"] = () => onboarding(4, `
  <h1>Sign in</h1>
  <div class="panel" style="margin-top:22px;background:var(--surface-2)">
    ${["anilist", "mal"].map((id) => `<div class="list-row">${trackerLogo(id, 44)}<div class="grow lt">${TRACKERS[id][0]}</div><div class="btn">${ic("log-in", "i20")}Sign in</div></div>`).join("")}
  </div>${obNav()}`);

const bootLogo = (size = 120) => `<div class="logo" style="width:${size}px;height:${size}px;border-radius:${size * 0.3}px;font-size:${size * 0.38}px;margin:0">澪</div>`;
function boot(inner) {
  return `<div style="position:absolute;inset:0;background:#000;display:grid;place-items:center"><div class="col" style="align-items:center">${inner}</div></div>`;
}
const bootBar = (v, paused) => `<div style="width:220px;height:4px;border-radius:2px;background:#ffffff1f;margin-top:56px;overflow:hidden"><div style="width:${v}%;height:100%;border-radius:2px;background:${paused ? "#ffffff59" : "var(--accent)"}"></div></div>`;
SCREENS["boot-splash"] = () => boot(`${bootLogo()}${bootBar(62)}`);
SCREENS["boot-unplugged"] = () => boot(`${bootLogo(72)}
  <div style="margin-top:48px;font-size:24px;font-weight:700;color:#e8e9f0">Plug the USB stick back in</div>${bootBar(62, true)}`);
SCREENS["boot-error"] = () => boot(`${bootLogo(72)}
  <div style="margin-top:48px;font-size:24px;font-weight:700;color:#e8e9f0">Mio can't start</div>
  <div style="margin-top:12px;font-size:20px;color:#9a9cb0">The USB stick is damaged. Flash it again.</div>
  <div class="row gap24" style="margin-top:56px;font-size:16px;color:#9a9cb0;font-weight:600">
    <span class="row gap8"><span style="height:32px;min-width:32px;padding:0 10px;border-radius:8px;display:inline-grid;place-items:center;font-weight:700;background:#ffffff1a;color:#e8e9f0">Any key</span>Restart</span>
    <span class="row gap8"><span style="height:32px;min-width:32px;padding:0 10px;border-radius:8px;display:inline-grid;place-items:center;font-weight:700;background:#ffffff1a;color:#e8e9f0">D</span>Details</span></div>`);
