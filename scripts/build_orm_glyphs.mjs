#!/usr/bin/env node
// Builds the SDF glyph PBFs for the ORM styles' fontstacks from pinned Noto fonts.
//
// Writes two trees of `<fontstack>/<start>-<end>.pbf`:
//   --bundled <dir>  every range the non-CJK fonts cover, embedded in the app
//                    (crates/turnout-backend/resources/orm/glyphs)
//   --server <dir>   every one of the 256 ranges of every fontstack, CJK included,
//                    empty where no font has glyphs; served at orm.sorlie.io/glyphs/
//
// fontnik is a dev-time tool, not a project dependency. Install it outside the repo
// and point NODE_PATH at it:
//   npm install --prefix /tmp/fontnik fontnik@0.7.7
//   NODE_PATH=/tmp/fontnik/node_modules node scripts/build_orm_glyphs.mjs \
//     --bundled crates/turnout-backend/resources/orm/glyphs --server /tmp/orm-font
//
// Fonts are downloaded once into --fonts (default: a cache dir in the system temp).

import { createRequire } from 'node:module';
import { promisify } from 'node:util';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const require = createRequire(import.meta.url);
const fontnik = require('fontnik');
const load = promisify(fontnik.load);
const range = promisify(fontnik.range);
const composite = promisify(fontnik.composite);

const NOTO_REV = 'd14cc173a70dc57962ed2d4ad278fc9df83bf9f3';
const NOTO_CJK_REV = 'f8d157532fbfaeda587e826d4cd5b21a49186f7c';
const NOTO = `https://raw.githubusercontent.com/notofonts/notofonts.github.io/${NOTO_REV}/fonts`;
const NOTO_CJK = `https://raw.githubusercontent.com/notofonts/noto-cjk/${NOTO_CJK_REV}/Sans/OTF/Japanese`;
const RANGE_SIZE = 256;
const RANGE_LIMIT = 0x10000;

/** Noto script families merged after Noto Sans, in priority order. */
const SCRIPTS = [
  'Armenian', 'Hebrew', 'Arabic', 'Syriac', 'Thaana', 'NKo', 'Devanagari', 'Bengali',
  'Gurmukhi', 'Gujarati', 'Oriya', 'Tamil', 'Telugu', 'Kannada', 'Malayalam', 'Sinhala',
  'Thai', 'Lao', 'Myanmar', 'Georgian', 'Ethiopic', 'Cherokee', 'CanadianAboriginal',
  'Khmer', 'Mongolian', 'Tifinagh', 'Javanese', 'Balinese', 'Sundanese',
];

/** Each fontstack's Noto Sans face, the weight of its script and CJK faces, and
 * whether it gets them at all. The styles use Italic for nothing that carries
 * names, so it stays Noto Sans only. */
const STACKS = {
  'OpenRailwayMap-Regular': { latin: 'NotoSans-Regular', weight: 'Regular', scripts: true },
  'OpenRailwayMap-Bold': { latin: 'NotoSans-Bold', weight: 'Bold', scripts: true },
  'OpenRailwayMap-Italic': { latin: 'NotoSans-Italic', weight: 'Regular', scripts: false },
};

function args() {
  const out = { fonts: path.join(os.tmpdir(), 'orm-glyph-fonts') };
  const argv = process.argv.slice(2);
  for (let i = 0; i < argv.length; i += 2) out[argv[i].replace(/^--/, '')] = argv[i + 1];
  if (!out.bundled || !out.server) {
    console.error('usage: build_orm_glyphs.mjs --bundled <dir> --server <dir> [--fonts <dir>]');
    process.exit(2);
  }
  return out;
}

/** Downloads `url` into `dir` once; returns the bytes, or null on a 404. */
async function fetchFont(dir, name, url) {
  const file = path.join(dir, name);
  if (fs.existsSync(file)) return fs.readFileSync(file);
  const res = await fetch(url);
  if (res.status === 404) return null;
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
  const bytes = Buffer.from(await res.arrayBuffer());
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(file, bytes);
  return bytes;
}

/** A loaded font: its bytes and the set of code points it has glyphs for. */
async function font(dir, name, url) {
  const bytes = await fetchFont(dir, name, url);
  if (!bytes) return null;
  const [face] = await load(bytes);
  return { name, bytes, points: new Set(face.points) };
}

/** The script face for `family` at `weight`, falling back to Regular. */
async function scriptFont(dir, family, weight) {
  const base = `${NOTO}/NotoSans${family}/hinted/ttf/NotoSans${family}`;
  return (await font(dir, `NotoSans${family}-${weight}.ttf`, `${base}-${weight}.ttf`))
    ?? (await font(dir, `NotoSans${family}-Regular.ttf`, `${base}-Regular.ttf`));
}

function covers(f, start) {
  for (let c = start; c < start + RANGE_SIZE; c++) if (f.points.has(c)) return true;
  return false;
}

/** The PBF for `start` merged from every font in `fonts` with glyphs in it, or null. */
async function mergedRange(fonts, start) {
  const parts = [];
  for (const f of fonts.filter((f) => covers(f, start))) {
    parts.push(await range({ font: f.bytes, start, end: start + RANGE_SIZE - 1 }));
  }
  if (parts.length === 0) return null;
  return parts.length === 1 ? parts[0] : composite(parts);
}

/** `glyphs { stacks { name range } }`: a range with no glyphs (see turnout_core::orm_glyphs). */
function emptyRange(stack, name) {
  const field = (tag, bytes) => Buffer.concat([Buffer.from([tag]), varint(bytes.length), bytes]);
  const inner = Buffer.concat([field(0x0a, Buffer.from(stack)), field(0x12, Buffer.from(name))]);
  return field(0x0a, inner);
}

function varint(n) {
  const out = [];
  while (n > 0x7f) { out.push((n & 0x7f) | 0x80); n >>>= 7; }
  out.push(n);
  return Buffer.from(out);
}

function write(root, stack, name, bytes) {
  const dir = path.join(root, stack);
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, `${name}.pbf`), bytes);
}

async function buildStack(opts, stack, { latin, weight, scripts: withScripts }) {
  const latinFont = await font(opts.fonts, `${latin}.ttf`, `${NOTO}/NotoSans/hinted/ttf/${latin}.ttf`);
  const scripts = withScripts
    ? (await Promise.all(SCRIPTS.map((s) => scriptFont(opts.fonts, s, weight)))).filter(Boolean)
    : [];
  const cjk = withScripts
    ? await font(opts.fonts, `NotoSansCJKjp-${weight}.otf`, `${NOTO_CJK}/NotoSansCJKjp-${weight}.otf`)
    : null;
  const local = [latinFont, ...scripts];
  const stats = { bundled: 0, bundledBytes: 0, server: 0, serverBytes: 0 };
  for (let start = 0; start < RANGE_LIMIT; start += RANGE_SIZE) {
    const name = `${start}-${start + RANGE_SIZE - 1}`;
    // A range the local fonts touch is bundled whole, CJK glyphs included: kana
    // (U+3040-30FF) and fullwidth forms share ranges with a few Noto Sans glyphs,
    // and the app never fetches a range it bundles.
    const bundled = local.some((f) => covers(f, start))
      ? await mergedRange(cjk ? [...local, cjk] : local, start)
      : null;
    if (bundled) {
      write(opts.bundled, stack, name, bundled);
      stats.bundled++;
      stats.bundledBytes += bundled.length;
    }
    const served = bundled ?? (cjk && (await mergedRange([cjk], start))) ?? emptyRange(stack, name);
    write(opts.server, stack, name, served);
    stats.server++;
    stats.serverBytes += served.length;
  }
  console.log(JSON.stringify({ stack, scripts: scripts.map((s) => s.name), ...stats }));
}

/** FiraCode-Bold (km numbers) keeps its bundled ranges; the server set gets those
 * plus an empty file for every other range. */
function copyFiraCode(opts) {
  const stack = 'FiraCode-Bold';
  for (let start = 0; start < RANGE_LIMIT; start += RANGE_SIZE) {
    const name = `${start}-${start + RANGE_SIZE - 1}`;
    const file = path.join(opts.bundled, stack, `${name}.pbf`);
    write(opts.server, stack, name, fs.existsSync(file) ? fs.readFileSync(file) : emptyRange(stack, name));
  }
}

const opts = args();
for (const [stack, faces] of Object.entries(STACKS)) await buildStack(opts, stack, faces);
copyFiraCode(opts);
