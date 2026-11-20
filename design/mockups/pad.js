const PAD_ACTIONS = {
  south: ["Select", "Play or pause"], east: ["Back", "Hide"], west: ["More", "Subtitles"], north: ["Search", "Episodes"],
  lb: ["Previous section", "Previous episode"], rb: ["Next section", "Next episode"],
  lt: ["Page up", "Volume down"], rt: ["Page down", "Volume up"],
  start: ["Quick settings", ""], select: ["Home", ""],
  up: ["Up", "Volume up"], down: ["Down", "Volume down"], left: ["Left", "Back 5 s"], right: ["Right", "Forward 5 s"],
};

const PAD_LEFT = ["lt", "lb", "select", "up", "left", "right", "down"];
const PAD_RIGHT = ["rt", "rb", "start", "north", "west", "east", "south"];

const PAD_FAMILIES = {
  xbox: {
    name: "Xbox Wireless Controller",
    body: "M -130 -133 C -90 -145 -40 -141 0 -139 C 40 -141 90 -145 130 -133 C 174 -119 194 -75 204 -19 C 216 47 226 107 206 139 C 186 167 150 159 128 131 C 110 107 94 89 66 87 L -66 87 C -94 89 -110 107 -128 131 C -150 159 -186 167 -206 139 C -226 107 -216 47 -204 -19 C -194 -75 -174 -119 -130 -133 Z",
    bumper: (s) => `M ${s * 176} -122 C ${s * 156} -146 ${s * 116} -156 ${s * 80} -150`,
    trigger: [-170, -176, 70, 40],
    stickL: [-110, -58], dpad: [-58, 32], stickR: [58, 32], face: [112, -58], gap: 28,
    small: { select: [-36, -60], start: [36, -60] }, smallShape: "circle",
    deco: `<circle cx="0" cy="-98" r="16" class="pd-deco"/>`,
    glyph: { south: ["A", "#3fb950"], east: ["B", "#f85149"], west: ["X", "#388bfd"], north: ["Y", "#d29922"],
      lb: "LB", rb: "RB", lt: "LT", rt: "RT", start: "Menu", select: "View" },
  },
  playstation: {
    name: "DualSense Wireless Controller",
    body: "M -150 -128 L 150 -128 C 186 -126 204 -98 212 -48 C 222 22 236 100 222 140 C 210 172 170 172 150 140 C 132 110 118 96 92 92 L -92 92 C -118 96 -132 110 -150 140 C -170 172 -210 172 -222 140 C -236 100 -222 22 -212 -48 C -204 -98 -186 -126 -150 -128 Z",
    bumper: (s) => `M ${s * 178} -136 L ${s * 108} -136`,
    trigger: [-176, -174, 66, 40],
    stickL: [-62, 38], dpad: [-132, -46], stickR: [62, 38], face: [132, -46], gap: 30,
    small: { select: [-84, -104], start: [84, -104] }, smallShape: "pill",
    deco: `<rect x="-60" y="-124" width="120" height="70" rx="10" class="pd-deco"/><circle cx="0" cy="34" r="8" class="pd-deco"/>`,
    glyph: { south: ["cross", "#388bfd"], east: ["circle", "#f85149"], west: ["square", "#db61a2"], north: ["triangle", "#3fb950"],
      lb: "L1", rb: "R1", lt: "L2", rt: "R2", start: "Options", select: "Create" },
  },
  nintendo: {
    name: "Pro Controller",
    body: "M -120 -132 C -60 -142 60 -142 120 -132 C 170 -124 196 -84 206 -24 C 218 44 230 110 210 142 C 190 170 152 162 130 132 C 112 108 96 92 70 90 L -70 90 C -96 92 -112 108 -130 132 C -152 162 -190 170 -210 142 C -230 110 -218 44 -206 -24 C -196 -84 -170 -124 -120 -132 Z",
    bumper: (s) => `M ${s * 172} -120 C ${s * 150} -142 ${s * 112} -146 ${s * 78} -142`,
    trigger: [-166, -170, 66, 40],
    stickL: [-112, -56], dpad: [-58, 32], stickR: [58, 32], face: [112, -56], gap: 28,
    small: { select: [-36, -86], start: [36, -86] }, smallShape: "sign",
    deco: `<circle cx="22" cy="-52" r="8" class="pd-deco"/><rect x="-30" y="-60" width="16" height="16" rx="3" class="pd-deco"/>`,
    glyph: { south: ["B", ""], east: ["A", ""], west: ["Y", ""], north: ["X", ""],
      lb: "L", rb: "R", lt: "ZL", rt: "ZR", start: "+", select: "−" },
  },
};

const PAD_ARROWS = { up: "↑", down: "↓", left: "←", right: "→" };

function padAnchors(f) {
  const [fx, fy] = f.face, g = f.gap, [dx, dy] = f.dpad, [tx, ty, tw, th] = f.trigger;
  return {
    north: [fx, fy - g], west: [fx - g, fy], east: [fx + g, fy], south: [fx, fy + g],
    up: [dx, dy - 22], down: [dx, dy + 22], left: [dx - 22, dy], right: [dx + 22, dy],
    lb: [-128, f === PAD_FAMILIES.playstation ? -136 : -146], rb: [128, f === PAD_FAMILIES.playstation ? -136 : -146],
    lt: [tx + tw / 2, ty], rt: [-(tx + tw / 2), ty],
    select: f.small.select, start: f.small.start,
  };
}

function padShape(kind, x, y, r, color) {
  if (kind === "cross") return `<path d="M ${x - r} ${y - r} L ${x + r} ${y + r} M ${x + r} ${y - r} L ${x - r} ${y + r}" stroke="${color}" stroke-width="2.4" stroke-linecap="round" fill="none"/>`;
  if (kind === "circle") return `<circle cx="${x}" cy="${y}" r="${r}" stroke="${color}" stroke-width="2.4" fill="none"/>`;
  if (kind === "square") return `<rect x="${x - r}" y="${y - r}" width="${2 * r}" height="${2 * r}" rx="1.5" stroke="${color}" stroke-width="2.4" fill="none"/>`;
  return `<path d="M ${x} ${y - r * 1.1} L ${x + r * 1.05} ${y + r * 0.75} L ${x - r * 1.05} ${y + r * 0.75} Z" stroke="${color}" stroke-width="2.4" stroke-linejoin="round" fill="none"/>`;
}

function padChipWidth(f, key) {
  const gl = f.glyph[key];
  if (PAD_ARROWS[key]) return 30;
  if (typeof gl === "string") return Math.max(30, gl.length * 9 + 16);
  return 30;
}

function padChip(f, key, x, y, { pressed, focused } = {}) {
  const gl = f.glyph[key];
  if (PAD_ARROWS[key] || typeof gl === "string") {
    const t = PAD_ARROWS[key] || gl;
    const w = padChipWidth(f, key);
    return `<rect x="${x - w / 2}" y="${y - 15}" width="${w}" height="30" rx="8" class="pd-cap ${pressed ? "on" : ""} ${focused ? "focus" : ""}"/>
      <text x="${x}" y="${y + 5}" text-anchor="middle" class="pd-cap-t ${pressed ? "on" : ""}">${t}</text>`;
  }
  const [t, color] = gl;
  const fill = pressed ? "var(--accent)" : color || "var(--surface-3)";
  const ink = pressed ? "var(--on-accent)" : "#fff";
  const body = ["cross", "circle", "square", "triangle"].includes(t)
    ? padShape(t, x, y, 6, ink)
    : `<text x="${x}" y="${y + 5}" text-anchor="middle" class="pd-face-t" fill="${color || pressed ? ink : "var(--text)"}">${t}</text>`;
  return `<circle cx="${x}" cy="${y}" r="15" fill="${fill}" class="${focused ? "pd-chip-focus" : ""}"/>${body}`;
}

function padDiagram(fam, { map = {}, focus, listening, pressed, s = 0.9 } = {}) {
  const f = PAD_FAMILIES[fam];
  const W = 840, H = 430, cx = 420, cy = 252;
  const anchors = padAnchors(f);
  const at = (k) => [cx + anchors[k][0] * s, cy + anchors[k][1] * s];
  const hot = (k) => k === pressed;
  const ring = (k) => k === focus;
  const btnCls = (k) => `pd-btn${hot(k) ? " on" : ""}${ring(k) ? " focus" : ""}`;
  const [fx, fy] = f.face, g = f.gap, [dx, dy] = f.dpad, [tx, ty, tw, th] = f.trigger;
  const faceBtn = (k, x, y) => {
    const gl = f.glyph[k][0];
    const ink = hot(k) ? "var(--on-accent)" : "var(--dim)";
    const mark = ["cross", "circle", "square", "triangle"].includes(gl) ? padShape(gl, x, y, 5.5, ink)
      : `<text x="${x}" y="${y + 5}" text-anchor="middle" class="pd-btn-t" fill="${ink}">${gl}</text>`;
    return `<circle cx="${x}" cy="${y}" r="15" class="${btnCls(k)}"/>${mark}`;
  };
  const small = (k) => {
    const [x, y] = f.small[k];
    if (f.smallShape === "pill") return `<rect x="${x - 5}" y="${y - 11}" width="10" height="22" rx="5" class="${btnCls(k)}"/>`;
    if (f.smallShape === "sign") return `<circle cx="${x}" cy="${y}" r="9" class="${btnCls(k)}"/><text x="${x}" y="${y + 4.5}" text-anchor="middle" class="pd-btn-t" style="font-size:13px" fill="${hot(k) ? "var(--on-accent)" : "var(--dim)"}">${f.glyph[k]}</text>`;
    return `<circle cx="${x}" cy="${y}" r="9" class="${btnCls(k)}"/>`;
  };
  const arm = (k, x, y, w, h) => `<rect x="${x}" y="${y}" width="${w}" height="${h}" rx="4" class="${btnCls(k)}"/>`;
  const stick = ([x, y]) => `<circle cx="${x}" cy="${y}" r="31" class="pd-deco"/><circle cx="${x}" cy="${y}" r="21" class="pd-deco"/>`;
  const art = `<g transform="translate(${cx} ${cy}) scale(${s})">
    <rect x="${tx}" y="${ty}" width="${tw}" height="${th}" rx="14" class="${btnCls("lt")}"/>
    <rect x="${-tx - tw}" y="${ty}" width="${tw}" height="${th}" rx="14" class="${btnCls("rt")}"/>
    <path d="${f.body}" class="pd-body"/>
    <path d="${f.bumper(-1)}" class="pd-bumper${hot("lb") ? " on" : ""}${ring("lb") ? " focus" : ""}"/>
    <path d="${f.bumper(1)}" class="pd-bumper${hot("rb") ? " on" : ""}${ring("rb") ? " focus" : ""}"/>
    ${f.deco}
    ${stick(f.stickL)}${stick(f.stickR)}
  </g>`;
  const front = `<g transform="translate(${cx} ${cy}) scale(${s})">
    ${arm("up", dx - 11, dy - 33, 22, 24)}${arm("down", dx - 11, dy + 9, 22, 24)}
    ${arm("left", dx - 33, dy - 11, 24, 22)}${arm("right", dx + 9, dy - 11, 24, 22)}
    <rect x="${dx - 9}" y="${dy - 9}" width="18" height="18" class="pd-hub"/>
    ${faceBtn("north", fx, fy - g)}${faceBtn("west", fx - g, fy)}${faceBtn("east", fx + g, fy)}${faceBtn("south", fx, fy + g)}
    ${small("select")}${small("start")}
  </g>`;
  const rowY = (i) => 34 + i * 60;
  const lines = [], rows = [];
  const column = (keys, left) => keys.forEach((k, i) => {
    const y = rowY(i), [ax, ay] = at(k);
    const x0 = left ? 196 : W - 196, xe = left ? 214 : W - 214;
    const on = ring(k), dim = listening && !on;
    lines.push(`<path d="M ${x0} ${y} L ${xe} ${y} L ${ax} ${ay}" class="pd-line${on ? " focus" : ""}${dim ? " dim" : ""}"/>`);
    const logical = map[k] || k;
    const [main, sub] = PAD_ACTIONS[logical];
    const moved = logical !== k;
    const cw = padChipWidth(f, k);
    const chipX = left ? 190 - cw / 2 : W - 190 + cw / 2, tx2 = left ? 190 - cw - 10 : W - 190 + cw + 10, anchor = left ? "end" : "start";
    const label = on && listening ? "Press a button" : main;
    const bx = left ? 6 : W - 206;
    rows.push(`<g opacity="${dim ? 0.45 : 1}">
      ${on ? `<rect x="${bx}" y="${y - 25}" width="200" height="50" rx="14" class="pd-row-focus"/>` : ""}
      ${padChip(f, k, chipX, y, { pressed: hot(k) })}
      <text x="${tx2}" y="${sub && !(on && listening) ? y - 2 : y + 5}" text-anchor="${anchor}" class="pd-label${moved || (on && listening) ? " moved" : ""}">${label}</text>
      ${sub && !(on && listening) ? `<text x="${tx2}" y="${y + 16}" text-anchor="${anchor}" class="pd-sub">${sub}</text>` : ""}
    </g>`);
  });
  column(PAD_LEFT, true);
  column(PAD_RIGHT, false);
  return `<svg class="pd" viewBox="0 0 ${W} ${H}" width="100%">${art}${lines.join("")}${front}${rows.join("")}</svg>`;
}

const PAD_STYLE = `<style>
  .pd { display:block; margin-top:18px; font-family: Inter, sans-serif; }
  .pd-body { fill: var(--surface); stroke: color-mix(in srgb, var(--text) 30%, transparent); stroke-width: 2.5; }
  .pd-deco { fill: none; stroke: color-mix(in srgb, var(--text) 18%, transparent); stroke-width: 2.5; }
  .pd-btn { fill: var(--surface-2); stroke: color-mix(in srgb, var(--text) 34%, transparent); stroke-width: 2.5; }
  .pd-btn.on { fill: var(--accent); stroke: var(--accent); }
  .pd-btn.focus { stroke: var(--accent); stroke-width: 4; }
  .pd-hub { fill: var(--surface-2); }
  .pd-btn-t { font-size: 16px; font-weight: 700; }
  .pd-bumper { fill: none; stroke: color-mix(in srgb, var(--text) 34%, transparent); stroke-width: 9; stroke-linecap: round; }
  .pd-bumper.on, .pd-bumper.focus { stroke: var(--accent); }
  .pd-line { fill: none; stroke: color-mix(in srgb, var(--text) 26%, transparent); stroke-width: 1.5; }
  .pd-line.focus { stroke: var(--accent); stroke-width: 2; }
  .pd-dot { fill: color-mix(in srgb, var(--text) 40%, transparent); }
  .pd-dot.focus { fill: var(--accent); }
  .pd-line.dim, .pd-dot.dim { opacity: .45; }
  .pd-row-focus { fill: var(--accent-soft); stroke: var(--accent); stroke-width: 2; }
  .pd-cap { fill: var(--surface-3); }
  .pd-cap.on { fill: var(--accent); }
  .pd-cap-t { font-size: 13px; font-weight: 700; fill: var(--text); }
  .pd-cap-t.on { fill: var(--on-accent); }
  .pd-face-t { font-size: 14px; font-weight: 700; }
  .pd-label { font-size: 16px; font-weight: 600; fill: var(--text); }
  .pd-label.moved { fill: var(--accent); }
  .pd-sub { font-size: 13px; font-weight: 500; fill: var(--dim); }
</style>`;

function padPage(fam, opts = {}) {
  const f = PAD_FAMILIES[fam];
  const changed = Object.keys(opts.map || {}).length > 0;
  return settings("Input & gamepad", `${PAD_STYLE}
  <div class="row gap12"><div class="btn sm icon">${ic("chevron-left", "i20")}</div><h2>${f.name}</h2><span class="tag ok">Connected</span><div class="grow"></div>${opts.battery ? battery(opts.battery) : ""}</div>
  ${padDiagram(fam, opts)}
  <div class="panel" style="margin-top:10px">${changed ? listRow("rotate-ccw", "Reset to default", "", "") : `<div style="opacity:.45">${listRow("rotate-ccw", "Reset to default", "", "")}</div>`}</div>`);
}

SCREENS["pad-map-xbox"] = () => padPage("xbox", { focus: "south", battery: 70 });
SCREENS["pad-map-swapped"] = () => padPage("xbox", { focus: "north", map: { north: "west", west: "north" }, battery: 70 });
SCREENS["pad-map-listening"] = () => padPage("xbox", { focus: "east", listening: true, battery: 70 });
SCREENS["pad-map-pressed"] = () => padPage("playstation", { focus: "lb", pressed: "south" });
SCREENS["pad-map-nintendo"] = () => padPage("nintendo", { focus: "up", pressed: "rt", map: { south: "east", east: "south" } });
