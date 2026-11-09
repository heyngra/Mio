const libTabs = (on) => `<div class="seg">${[["On this PC", 38, "hard-drive"], ["Watching", 6], ["Planning", 14], ["Completed", 52], ["Rewatching", 1], ["Paused", 3], ["Dropped", 2]]
  .map(([t, n, icon]) => `<div class="${t === on ? "on" : ""}">${icon ? ic(icon, "i20") : ""}${t} <span class="faint">${n}</span></div>`).join("")}</div>`;

SCREENS["library-lists"] = () => {
  const items = [
    [VINLAND, { src: "hard-drive" }], [MUSHOKU, {}], [KAGUYA, {}], [ABYSS, { src: "hard-drive" }], [REZERO, {}], [OSHI, {}], [BOCCHI, {}],
    [CSM, {}], [JJK, {}], [VIOLET, { src: "hard-drive" }], [EUPH, { src: "hard-drive" }], [YOURNAME, {}], [MOB, {}], [STEINS, { src: "hard-drive" }],
  ];
  return shell("library", `
    <div class="row gap16" style="height:56px"><h1>Library</h1></div>
    <div class="row gap12" style="margin-top:18px">${libTabs("Planning")}</div>
    <div class="row gap12" style="margin-top:16px">
      <div class="chip">Airing</div><div class="chip">Movies</div><div class="chip">${ic("hard-drive", "i16")}On this PC</div><div class="chip">${ic("sliders-horizontal", "i16")}Genre</div>
      <div class="grow"></div>
      <div class="chip">${ic("arrow-up-down", "i16")}Date added</div>
      <div class="seg"><div class="on">${ic("layout-grid", "i20")}</div><div>${ic("list", "i20")}</div></div>
    </div>
    <div style="display:grid;grid-template-columns:repeat(7,minmax(0,1fr));gap:28px 20px;margin-top:24px">
      ${items.map(([s, o]) => poster(s, { ...o, width: 0, list: ["planning"] })).join("")}
    </div>`, { status: {} });
};

SCREENS.badges = () => {
  const cards = [
    [FRIEREN, "watching", "4/28"], [DANDADAN, "watching", "5/12"], [MUSHOKU, "planning", ""], [BEBOP, "completed", "26/26"],
    [STEINS, "rewatching", "9/24"], [SPY, "paused", "7/25"], [CSM, "dropped", "3/12"],
  ];
  return shell("library", `
    <div class="row gap16" style="height:56px"><h1>List badges</h1></div>
    <div style="display:grid;grid-template-columns:repeat(7,minmax(0,1fr));gap:28px 20px;margin-top:24px">
      ${cards.map(([s, st, p]) => poster(s, { width: 0, list: [st, p], meta: LIST[st][0] })).join("")}
      ${cards.map(([s, st, p], i) => poster([MOB, OSHI, JJK, ABYSS, KAGUYA, REZERO, EUPH][i], { width: 0, list: [st, p], src: i % 2 ? "hard-drive" : "", isNew: i === 0, count: i === 0 ? 2 : 0, progress: i === 1 ? 40 : null, meta: LIST[st][0] })).join("")}
    </div>`, { status: {} });
};

SCREENS["series-list"] = () => SCREENS.series({ list: true });

SCREENS["status-menu"] = () => over(SCREENS["series-list"](), `<div class="menu" style="left:374px;bottom:312px">
  ${["watching", "planning", "completed", "rewatching", "paused", "dropped"].map((st) => `<div class="mi ${st === "watching" ? "on" : ""}">${listDot(st)}<span class="grow">${LIST[st][0]}</span>${st === "watching" ? `<span style="color:var(--accent)">${ic("check", "i20")}</span>` : ""}</div>`).join("")}
  <div class="sepl"></div>
  <div class="mi" style="color:var(--danger)">${ic("trash-2", "i20")}Remove from list</div></div>`);

const stepper = (v) => `<div class="row gap8"><div class="btn sm icon">${ic("minus", "i20")}</div>
  <div class="field grow" style="justify-content:center;font-weight:700;font-size:18px;color:var(--text)">${v}</div><div class="btn sm icon">${ic("plus", "i20")}</div></div>`;
const fieldBox = (inner, icon) => `<div class="field" style="gap:12px;color:var(--text)">${icon ? `<span class="dim">${ic(icon, "i20")}</span>` : ""}${inner}</div>`;
const labeled = (label, body) => `<div><div class="flabel">${label}</div>${body}</div>`;

const scoreInputs = {
  stars: (v = 4) => `<div class="row gap8" style="height:56px">${[1, 2, 3, 4, 5].map((i) => `<span style="color:${i <= v ? "var(--warn)" : "var(--faint)"}">${ic("star", "i36" + (i <= v ? " fill" : ""))}</span>`).join("")}</div>`,
  ten: (v = 8) => `<div class="seg" style="display:flex">${[1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map((i) => `<div class="${i === v ? "on" : ""}" style="flex:1;justify-content:center;padding:0">${i}</div>`).join("")}</div>`,
  hundred: (v = 82) => `<div class="row gap16" style="height:56px"><div class="slider grow"><div style="width:${v}%"></div></div><div class="field" style="width:84px;justify-content:center;font-weight:700;font-size:18px;color:var(--text)">${v}</div></div>`,
  decimal: (v = "8.5") => stepper(v),
  smileys: (v = 2) => `<div class="row gap12" style="height:56px">${["frown", "meh", "smile"].map((f, i) => `<div class="btn icon" style="${i === v ? "background:var(--accent-soft);color:var(--accent);border-color:var(--accent)" : ""}">${ic(f, "i28")}</div>`).join("")}</div>`,
};

function editSheet(acct) {
  const al = acct === "anilist";
  return `<div class="scrim"></div><div class="modal" style="width:860px;padding:28px 32px">
    <div class="row gap16">
      <img src="${A(FRIEREN.cover)}" style="width:52px;height:74px;border-radius:10px;object-fit:cover;flex:none">
      <div class="grow" style="min-width:0"><h2 class="ell" style="margin:0">${title(FRIEREN)}</h2><div class="dim" style="margin-top:4px">TV · 28 episodes</div></div>
      <div class="seg"><div class="${al ? "on" : ""}">${trackerLogo("anilist", 26)}AniList</div><div class="${al ? "" : "on"}">${trackerLogo("mal", 26)}MyAnimeList</div></div>
    </div>
    <div style="display:grid;grid-template-columns:1fr 1fr;gap:18px 24px;margin-top:24px">
      ${labeled("STATUS", fieldBox(`${listDot("watching")}<span class="grow">Watching</span>${ic("chevron-down", "i20")}`))}
      ${labeled("EPISODES", stepper("4 / 28"))}
      ${labeled("SCORE", al ? scoreInputs.stars() : scoreInputs.ten())}
      ${labeled("REWATCHES", stepper("0"))}
      ${labeled("STARTED", fieldBox("12 Oct 2026", "calendar"))}
      ${labeled("FINISHED", fieldBox(`<span class="faint">Not set</span>`, "calendar"))}
    </div>
    <div style="margin-top:18px">${labeled(al ? "NOTES" : "COMMENTS", fieldBox(`<span class="faint">Add ${al ? "a note" : "a comment"}</span>`))}</div>
    <div class="row gap24" style="margin-top:18px">
      ${al ? `<div class="row gap12 grow" style="font-weight:600">${toggle(false)}Private</div>` : ""}
      <div class="row gap12 grow" style="font-weight:600">${toggle(true)}Same on all accounts</div>
    </div>
    <div class="actions" style="margin-top:24px"><div class="btn ghost" style="color:var(--danger)">${ic("trash-2", "i20")}Remove from list</div><div class="grow"></div>
      <div class="btn ghost">Cancel</div><div class="btn primary">Save</div></div></div>`;
}
SCREENS["edit-anilist"] = () => over(SCREENS["series-list"](), editSheet("anilist"));
SCREENS["edit-mal"] = () => over(SCREENS["series-list"](), editSheet("mal"));
SCREENS["edit-scores"] = () => over(SCREENS["series-list"](), `<div class="scrim"></div><div class="modal" style="width:860px">
  <h2>Score formats</h2>
  <div class="col gap20" style="margin-top:20px">
    ${labeled("100 POINT", scoreInputs.hundred())}
    ${labeled("10 POINT DECIMAL", scoreInputs.decimal())}
    ${labeled("10 POINT", scoreInputs.ten())}
    ${labeled("5 STAR", scoreInputs.stars())}
    ${labeled("3 POINT", scoreInputs.smileys())}
  </div></div>`);

const askToast = (t, b) => `<div class="toast"><div class="ic">${ic("list-plus", "i20")}</div>
  <div class="grow"><div class="tt">${t}</div>${b ? `<div class="tb">${b}</div>` : ""}
    <div class="row gap8" style="margin-top:10px"><div class="btn sm primary">Yes</div><div class="btn sm">No</div></div>
    <div class="timer"><div style="width:60%"></div></div></div><div class="x">${ic("x", "i20")}</div></div>`;
SCREENS["toast-move"] = () => over(SCREENS["player-next"](), `<div class="toasts">${askToast("Move to Watching?", `${title(FRIEREN)} · Planning`)}</div>`);

SCREENS["private-chip"] = () => SCREENS.home({ status: { priv: true } });

SCREENS["search-facet"] = () => {
  const html = shell("search", searchPage().replace(`<div class="chip">Status</div>`, `<div class="chip on">Airing · Planning${ic("x", "i16")}</div>`), { status: { torrent: null } });
  const grp = (name, items, on) => `<div class="flabel" style="margin-top:20px">${name}</div><div class="row gap8" style="flex-wrap:wrap">
    ${items.map(([t, st]) => `<div class="chip ${t === on ? "on" : ""}">${st ? listDot(st) : ""}${t}${t === on ? ic("check", "i16") : ""}</div>`).join("")}</div>`;
  return over(html, `<div class="scrim"></div><div class="modal" style="width:640px">
    <h2>Status</h2>
    ${grp("AIRING", [["Airing"], ["Finished"], ["Not yet aired"]], "Airing")}
    ${grp("MY LIST", [["Watching", "watching"], ["Planning", "planning"], ["Completed", "completed"], ["Rewatching", "rewatching"], ["Paused", "paused"], ["Dropped", "dropped"], ["Not on my list"]], "Planning")}
    <div class="actions"><div class="btn ghost">Clear</div><div class="grow"></div><div class="btn primary">Show 23 results</div></div></div>`);
};

SCREENS["accounts-signin-again"] = () => {
  const html = SCREENS["settings-accounts"]().replace(
    /<div class="dim" style="margin-top:3px">yuki_watches · synced 2 min ago<\/div><\/div>[\s\S]*?<div class="btn sm">Sign out<\/div>/,
    `<div class="row gap8" style="margin-top:3px;color:var(--warn);font-weight:600">${ic("triangle-alert", "i16")}yuki_watches · signed out</div></div>
      <div class="btn sm primary">${ic("log-in", "i20")}Sign in again</div>`);
  return over(html, `<div class="toasts">${toast("log-out", "warn", "AniList signed out", "", { action: "Sign in" })}</div>`);
};

const signinModal = (body, actions = `<div class="btn ghost">Cancel</div>`) => over(SCREENS["settings-accounts"]({ malOut: true }), `<div class="scrim"></div><div class="modal" style="width:600px">
  <div class="row gap16">${trackerLogo("mal", 48)}<h2 style="margin:0">Sign in to MyAnimeList</h2></div>
  ${body}<div class="actions">${actions}</div></div>`);

SCREENS["signin-unreachable"] = () => signinModal(`<div class="col" style="align-items:center;text-align:center;padding:28px 0 8px">
    <div class="big-ic" style="background:color-mix(in srgb,var(--warn) 18%,transparent);color:var(--warn)">${ic("cloud-off", "i36")}</div>
    <div style="font-weight:700;font-size:18px">Can't reach the sign-in server</div></div>`,
  `<div class="btn ghost">Cancel</div><div class="btn primary">${ic("rotate-cw", "i20")}Retry</div>`);

SCREENS["signin-scanned"] = () => signinModal(`<div class="row gap24" style="margin-top:24px;align-items:center">
    <div style="padding:14px;background:#fff;border-radius:16px;flex:none;position:relative">${fakeQr(29, 8)}
      <div style="position:absolute;inset:0;border-radius:16px;background:#ffffffd0;display:grid;place-items:center;color:#0b1020">${ic("smartphone", "i44")}</div></div>
    <div class="col gap12"><div style="font-weight:700;font-size:18px">Continue on your phone</div>
      <div class="dim">Code</div><div style="font-weight:800;font-size:30px;letter-spacing:3px;font-variant-numeric:tabular-nums">ABCD-2345</div></div></div>`);

SCREENS["home-lists"] = ({ lower = false } = {}) => shell("home", `
  ${lower ? "" : `${sectionHead("Continue watching", "History")}
  <div class="shelf">
    ${wide(FRIEREN, 5, { left: "12 min left", progress: 48 })}
    ${wide(SPY, 8, { left: "Next up", progress: null, sub: "Next up · " + epTitle(SPY, 8) })}
    ${wide(DANDADAN, 6, { left: "Next up", progress: null, sub: "Next up · " + epTitle(DANDADAN, 6) })}
    ${wide(MOB, 2, { left: "18 min left", progress: 22 })}
    ${wide(APOTHECARY, 15, { left: "Next up", progress: null })}
  </div>`}
  ${lower ? "" : `${sectionHead("New episodes", "Schedule", `<span class="tag accent">From your list</span>`)}
  <div class="shelf">
    ${poster(DANDADAN, { isNew: true, count: 2, meta: "E7 aired 2 h ago", list: ["watching", "5/12"] })}
    ${poster(APOTHECARY, { isNew: true, count: 1, meta: "E15 aired yesterday", list: ["watching", "14/24"] })}
    ${poster(SPY, { count: 1, meta: "E8 · Saturday", list: ["watching", "7/25"] })}
    ${poster(JJK, { meta: "E9 in 3 days", list: ["watching", "8/23"] })}
    ${poster(OSHI, { meta: "E4 in 5 days", list: ["watching", "3/11"] })}
    ${poster(KAGUYA, { meta: "Finale on Sunday", list: ["rewatching", "2/13"] })}
    ${poster(REZERO, { meta: "E6 in 6 days", list: ["watching", "5/16"] })}
  </div>`}
  ${lower ? `${sectionHead("Planning", "Library")}
  <div class="shelf">
    ${[MUSHOKU, VINLAND, ABYSS, CSM, BOCCHI, VIOLET, YOURNAME].map((s, i) => poster(s, { list: ["planning"], src: i % 3 === 1 ? "hard-drive" : "" })).join("")}
  </div>
  ${sectionHead("Sequels you missed", null)}
  <div class="shelf">
    ${[STEINS, BAKE, EUPH, BEBOP, MOB, VINLAND, ABYSS].map((s) => poster(s, { meta: "Sequel · " + fmt(s.format) })).join("")}
  </div>` : ""}
`, { status: {} });
SCREENS["home-lists-lower"] = () => SCREENS["home-lists"]({ lower: true });
