const PARTS = [
  { n: "Mio system", z: "1.6 GB", w: 1.6, c: "var(--surface-3)" },
  { n: "Saved data", z: "2 GB", w: 2, c: "var(--accent)", ink: "var(--on-accent)" },
  { n: "Files", z: "8 GB", w: 8, c: "var(--surface-3)" },
  { n: "Anime", z: "20 GB", w: 20, c: "var(--accent-soft)", line: "var(--accent)" },
  { n: "Free", z: "26.3 GB", w: 26.3, c: "transparent", line: "var(--line)", ink: "var(--faint)" },
];
const partBar = (parts = PARTS) => `<div class="row" style="gap:4px;height:84px">${parts.map((p, i) => `
  <div style="flex:${p.w} 0 0;min-width:124px;height:100%;padding:12px 14px;overflow:hidden;background:${p.c};color:${p.ink || "var(--text)"};box-shadow:${p.line ? `inset 0 0 0 1.5px ${p.line}` : "none"};border-radius:${i === 0 ? "14px 10px 10px 14px" : i === parts.length - 1 ? "10px 14px 14px 10px" : "10px"}">
    <div class="ell" style="font-weight:700">${p.n}</div><div class="ell" style="font-size:14px;opacity:.85;margin-top:3px">${p.z}</div></div>`).join("")}</div>`;
const small = (text, kind = "", icon = "") => `<div class="btn sm ${kind}">${icon ? ic(icon, "i20") : ""}${text}</div>`;

SCREENS["partitions-files"] = () => {
  const drive = (icon, name, sub, used, extra = "", on = false) => `<div class="panel row gap16" style="padding:18px;${on ? "border-color:var(--accent)" : ""}">
    <div class="ic" style="width:32px;display:grid;place-items:center;color:${on ? "var(--accent)" : "var(--dim)"}">${ic(icon, "i28")}</div>
    <div class="grow"><div class="row gap8"><h3 class="ell">${name}</h3>${extra}</div>${sub ? `<div class="dim" style="font-size:14px;margin-top:3px">${sub}</div>` : ""}
      ${used != null ? `<div class="bar" style="margin-top:10px;height:6px"><div style="width:${used}%"></div></div>` : ""}</div></div>`;
  return shell("files", `
    <div class="row gap16" style="height:56px"><h1>Files</h1></div>
    <div style="display:grid;grid-template-columns:repeat(3,1fr);gap:16px;margin-top:18px">
      ${drive("hard-drive", "Samsung T7", "412 GB free", 59, "", true)}
      ${drive("hard-drive", "Windows (C:)", "931 GB, BitLocker", null, `<span class="tag warn">${ic("lock", "i16")}Locked</span>`)}
      ${drive("usb", "Anime", "7.4 GB free", 63)}
      ${drive("server", "Home NAS", "SMB, nas.local/anime", 71)}
      ${drive("plus", "Add network share", "", null)}
    </div>
    <div class="row gap8" style="margin-top:30px;justify-content:flex-end">${small("Stick settings", "", "usb")}${small("Refresh drives", "", "refresh-cw")}</div>`, { status: { torrent: null } });
};

SCREENS["partitions-storage"] = () => settings("Storage & stick", `
  <h2>Mio stick</h2>
  <div class="panel" style="margin-top:14px">
    ${listRow("usb", "Space", "", `<div class="bar" style="width:160px;height:6px"><div style="width:18%"></div></div><span class="dim" style="font-weight:600">1.6 GB free</span>`)}
    ${listRow("hard-drive", "Manage partitions", "", chevron())}
    ${listRow("log-out", "Eject the stick", "", chevron())}
  </div>
  ${group("Library", `
    ${listRow("folder", "Library folders", "", valueChevron("3"))}
    ${listRow("eye-off", "Hidden shows", "", valueChevron("2"))}`)}
  ${group("Data", `
    ${listRow("save", "Saved data", "Saving to the stick", `<span class="dim" style="font-weight:600">18 MB</span>`)}
    ${listRow("trash-2", "Clear cache", "", `<span class="dim" style="font-weight:600">64 MB</span>`)}
    ${listRow("monitor", "Share show info with other PCs", "", toggle(true))}
    ${listRow("trash-2", "Forget this device")}`)}`);

const partModal = (base, body, actions, width = 520) => over(SCREENS[base](), `<div class="scrim"></div><div class="modal" style="width:${width}px">${body}<div class="actions">${actions}</div></div>`);
const FOCUS = "outline:3px solid var(--accent);outline-offset:3px";

SCREENS["partitions-warning"] = () => partModal("partitions-storage",
  `<div class="big-ic" style="color:var(--warn)">${ic("triangle-alert", "i36")}</div><h2>Change partitions on this stick?</h2>
   <p>Files on it can be lost if the power goes out or the stick is unplugged during a change.</p>`,
  `<div class="btn" style="${FOCUS}">Cancel</div><div class="btn danger">Continue</div>`);

SCREENS["partitions-manager"] = () => settings("Storage & stick", `
  <div class="row gap16" style="margin-top:-6px;margin-bottom:20px"><div class="btn sm icon">${ic("arrow-left", "i20")}</div><h2>USB partitions</h2><div class="grow"></div><span class="dim" style="font-weight:600">SanDisk Ultra, 57.9 GB</span></div>
  ${partBar()}
  <div class="panel" style="margin-top:20px">
    ${listRow("lock", "Mio system", "1.6 GB", `<span class="tag" style="background:var(--surface-3);color:var(--dim)">System</span>`)}
    ${listRow("save", "Saved data", "402 MB of 2 GB used", small("Resize"))}
    ${listRow("folder", "Files", "NTFS, 8 GB", small("Shrink"))}
    ${listRow("film", "Anime", "exFAT, 20 GB", `${small("Rename")}${small("Delete", "danger")}`, { accent: true })}
    ${listRow("plus", "Free space", "26.3 GB", small("Create anime partition"))}
  </div>`);

const sizeRow = (value, share, min, max) => `
  <div class="row" style="margin-top:24px"><span class="dim" style="font-weight:600">Size</span><div class="grow"></div><div class="row" style="width:132px;height:48px;padding:0 14px;border-radius:12px;background:var(--surface-2);border:1px solid var(--line);font-weight:700">${value.split(" ")[0]}<div class="grow"></div><span class="dim" style="font-weight:600">${value.split(" ")[1]}</span></div></div>
  <div class="row gap16" style="margin-top:12px"><div class="btn icon">${ic("minus", "i20")}</div><div class="slider"><div style="width:${share}%"></div></div><div class="btn icon">${ic("plus", "i20")}</div></div>
  <div class="row dim" style="font-size:14px;margin-top:8px;padding:0 68px"><span>${min}</span><div class="grow"></div><span>${max}</span></div>`;

SCREENS["partitions-create"] = () => partModal("partitions-manager",
  `<h2>Create anime partition</h2>
   <div class="dim" style="font-weight:600;margin-top:22px">Name</div>
   <div class="row" style="height:52px;margin-top:8px;padding:0 16px;border-radius:12px;background:var(--surface-2);box-shadow:inset 0 0 0 2px var(--accent);font-weight:600">Movies<span style="width:2px;height:22px;background:var(--accent);margin-left:2px"></span><div class="grow"></div><span class="faint" style="font-size:14px">6/11</span></div>
   ${sizeRow("16 GB", 61, "256 MB", "26.3 GB")}`,
  `<div class="btn">Cancel</div><div class="btn primary">Create</div>`, 600);

SCREENS["partitions-resize"] = () => partModal("partitions-manager",
  `<h2>Resize saved data</h2>${sizeRow("1 GB", 34, "512 MB", "2 GB")}`,
  `<div class="btn">Cancel</div><div class="btn primary">Resize</div>`, 600);

SCREENS["partitions-delete"] = () => partModal("partitions-manager",
  `<div class="big-ic" style="color:var(--danger)">${ic("trash-2", "i36")}</div><h2>Delete Anime?</h2><p>All 12.6 GB of files on it will be erased.</p>`,
  `<div class="btn" style="${FOCUS}">Cancel</div><div class="btn danger">Delete</div>`);

SCREENS["partitions-busy"] = () => over(SCREENS["partitions-manager"](), `<div class="scrim"></div><div class="modal">
  <div class="big-ic" style="color:var(--accent)">${ic("loader-circle", "i36")}</div><h2>Resizing saved data</h2><p>Keep the stick plugged in.</p></div>`);
