# Bundled ORM SDF glyphs

SDF glyph PBFs for the ORM styles. OpenRailwayMap stopped serving glyph PBFs (it
moved to client-side TTF `font-faces`), and maplibre-native needs SDF glyphs, so
the styles load glyphs from `https://orm.sorlie.io/glyphs/{fontstack}/{range}.pbf`
and `orm_net` answers each request (`crates/turnout-backend/src/orm_glyphs.rs`):

- a range in this directory is served from the app (`build.rs` embeds every file);
- any other range (CJK ideographs, Hangul) is fetched from orm.sorlie.io and kept
  in maplibre-native's disk cache;
- a range that can't be fetched gets an empty glyph PBF, so the tile still renders
  without those characters.

## Coverage

- `OpenRailwayMap-Regular` / `-Bold`: Noto Sans plus the Noto script fonts
  (Armenian, Hebrew, Arabic, Syriac, Thaana, NKo, the Indic scripts, Sinhala,
  Thai, Lao, Myanmar, Georgian, Ethiopic, Cherokee, Canadian Aboriginal, Khmer,
  Mongolian, Tifinagh, Javanese, Balinese, Sundanese), merged per range. Ranges
  they share with Noto Sans CJK (kana, fullwidth forms, CJK punctuation) include
  the CJK glyphs too.
- `OpenRailwayMap-Italic`: Noto Sans Italic only; no style label that carries
  names uses it.
- `FiraCode-Bold`: Fira Code Bold, for the km labels.

## Provenance and license

Generated from Noto Sans, the Noto script fonts, Noto Sans CJK and Fira Code, all
under the SIL Open Font License 1.1 (see `OFL.txt`). The directory names are the
fontstack names the styles reference.

## Regenerating

`scripts/build_orm_glyphs.mjs` downloads the pinned Noto fonts and writes both this
directory and the full orm.sorlie.io tree (every range of every fontstack, CJK
included). fontnik is a dev-time tool, installed outside the repo:

```
npm install --prefix /tmp/fontnik fontnik@0.7.7
NODE_PATH=/tmp/fontnik/node_modules node scripts/build_orm_glyphs.mjs \
  --bundled crates/turnout-backend/resources/orm/glyphs --server /tmp/orm-glyphs
```

Copy the server tree to `/opt/openrailwaymap/glyphs` on the orm.sorlie.io host,
which the ORM proxy serves at `/glyphs`. `orm-bench glyphs` renders rail labels in
26 cities across the world's scripts and lists any range the bundle still lacks.
