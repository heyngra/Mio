import { mkdir, writeFile } from "node:fs/promises";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const out = join(root, ".local", "mockup-assets");
const art = join(out, "art");

const SEARCHES = [
  "Sousou no Frieren", "Bakemonogatari", "Cowboy Bebop", "Steins;Gate", "Dandadan", "Kusuriya no Hitorigoto",
  "Bocchi the Rock", "Spy x Family", "Chainsaw Man", "Vinland Saga", "Violet Evergarden", "Kimi no Na wa.",
  "Made in Abyss", "Mob Psycho 100", "Oshi no Ko", "Jujutsu Kaisen", "Mushoku Tensei", "Kaguya-sama wa Kokurasetai",
  "Re:Zero kara Hajimeru Isekai Seikatsu", "Hibike! Euphonium",
];

const FIELDS = `id idMal title { romaji english native } format episodes duration status season seasonYear
  averageScore genres description(asHtml: false) coverImage { extraLarge color } bannerImage
  studios(isMain: true) { nodes { name } } nextAiringEpisode { episode airingAt }
  streamingEpisodes { title thumbnail }`;

async function gql(query, variables) {
  for (let attempt = 0; attempt < 8; attempt++) {
    await new Promise((r) => setTimeout(r, 800));
    const res = await fetch("https://graphql.anilist.co", {
      method: "POST",
      headers: { "Content-Type": "application/json", Accept: "application/json" },
      body: JSON.stringify({ query, variables }),
    });
    if (res.status === 429) {
      await new Promise((r) => setTimeout(r, 1000 * Number(res.headers.get("retry-after") || 30)));
      continue;
    }
    const json = await res.json();
    if (json.errors) throw new Error(JSON.stringify(json.errors));
    return json.data;
  }
  throw new Error("rate limited");
}

async function download(url, name) {
  if (!url) return null;
  const res = await fetch(url);
  if (!res.ok) return null;
  const ext = url.split("?")[0].split(".").pop().slice(0, 4);
  const file = `${name}.${ext}`;
  await writeFile(join(art, file), Buffer.from(await res.arrayBuffer()));
  return `art/${file}`;
}

await mkdir(art, { recursive: true });
const shows = [];
for (const search of SEARCHES) {
  const { Media: m } = await gql(`query ($s: String) { Media(search: $s, type: ANIME) { ${FIELDS} } }`, { s: search });
  const cover = await download(m.coverImage.extraLarge, `${m.id}-cover`);
  const banner = await download(m.bannerImage, `${m.id}-banner`);
  const thumbs = [];
  for (const [i, ep] of (m.streamingEpisodes || []).slice(0, 8).entries()) {
    thumbs.push({ title: ep.title, thumb: await download(ep.thumbnail, `${m.id}-ep${i + 1}`) });
  }
  shows.push({ ...m, cover, banner, thumbs });
  console.log(m.title.romaji, cover ? "cover" : "-", banner ? "banner" : "-", thumbs.length, "thumbs");
}

const start = Math.floor(Date.parse("2026-10-26T00:00:00Z") / 1000);
const { Page } = await gql(
  `query ($a: Int, $b: Int) { Page(perPage: 50) { airingSchedules(airingAt_greater: $a, airingAt_lesser: $b, sort: TIME) {
    episode airingAt media { id title { romaji english } coverImage { large } isAdult popularity } } } }`,
  { a: start, b: start + 7 * 86400 },
);
const schedule = [];
for (const s of Page.airingSchedules.filter((s) => !s.media.isAdult).sort((a, b) => b.media.popularity - a.media.popularity).slice(0, 28)) {
  const cover = await download(s.media.coverImage.large, `${s.media.id}-sched`);
  schedule.push({ episode: s.episode, airingAt: s.airingAt, title: s.media.title.english || s.media.title.romaji, cover });
}
schedule.sort((a, b) => a.airingAt - b.airingAt);

await writeFile(join(out, "data.js"), `window.SHOWS = ${JSON.stringify(shows, null, 1)};\nwindow.SCHEDULE = ${JSON.stringify(schedule, null, 1)};\n`);
console.log(`wrote ${shows.length} shows, ${schedule.length} schedule entries`);
