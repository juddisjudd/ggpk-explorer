# GGPK Explorer

A Path of Exile asset explorer for the standalone (GGPK) and Steam (Bundles2) installs, written in Rust.

[![GitHub Downloads (all assets, latest release)](https://img.shields.io/github/downloads/juddisjudd/ggpk-explorer/latest/total)](https://github.com/juddisjudd/ggpk-explorer/releases) [![GitHub Release](https://img.shields.io/github/v/release/juddisjudd/ggpk-explorer)](https://github.com/juddisjudd/ggpk-explorer/releases) [![Release](https://github.com/juddisjudd/ggpk-explorer/actions/workflows/release.yml/badge.svg)](https://github.com/juddisjudd/ggpk-explorer/actions/workflows/release.yml)

<img width="1280" alt="A Maraketh acolyte mid-attack in the model viewer, with its staff trail, fire and sparks" src="assets/screenshots/model-viewer.png" />

## Install

- **Windows**: Run [`ggpk-explorer-win-Setup.exe`](https://github.com/juddisjudd/ggpk-explorer/releases/latest/download/ggpk-explorer-win-Setup.exe). It installs for your user only, with no admin prompt, and adds shortcuts to the Start menu and the Desktop. The app checks for updates when it starts. When one is out, **About → Install Update** downloads it and **Restart to Update** applies it. The installer is not code-signed yet, so Windows SmartScreen may warn: choose **More info → Run anyway**. Prefer no installer? Download `ggpk-explorer-vX.Y.Z-windows-x64.exe` from the [releases](https://github.com/juddisjudd/ggpk-explorer/releases). That copy shows a link when an update is out, but does not update itself.
- **Linux**: Download the `.deb` or the AppImage from the [releases](https://github.com/juddisjudd/ggpk-explorer/releases).

## Features

### Data Sources
- **Standalone (GGPK)**: Open `content.ggpk` from the GGG standalone launcher install.
- **Old GGPKs**: A PoE 1 `content.ggpk` from before bundles (before 3.11.2) opens too. Its files are read straight from their GGPK records, and the caches of your current install are left alone.
- **Steam**: Point directly at the `Bundles2/` directory from your Steam install, with no GGPK required. Loose files (e.g. `Art/Videos/`) are discovered and merged automatically.
- **CDN Fallback**: Bundles not found locally are fetched automatically from the official CDN. You can also read a patch you do not have installed.
- **Session Memory**: The last-used data source (GGPK path or Steam directory) is remembered and reopened on launch.
- **Patch-aware caches**: The index and tree caches record which patch they were built for, and any run clears them once the game updates. A patch rewrites bundle contents under unchanged names, so a cache kept across one reads back wrong data rather than merely stale data.
- **Both games**: PoE 1 and PoE 2 each keep their own install paths and caches. The **PoE 1 / PoE 2** switch in the title bar opens the other game's saved install.

### Finding Files
- **Tree**: The full bundle or GGPK structure. Its filter box takes words, `*.ext`, `folder/`, and `!word` to leave matches out.
- **File kinds**: Every file belongs to one of nine kinds (data tables, game objects, materials and effects, textures, models, rooms and terrain, audio, video, text), each with its own colour. Click a kind on the Home page to show only those files in the tree.
- **Command palette** (Ctrl+K): Jump to any file in the index. File names rank above folders, and files you opened this session come first. When nothing matches as typed, one wrong letter per word is forgiven.
- **Search page** (Ctrl+Shift+F): Find text inside the game's files, as UTF-8 and UTF-16. Limit the search to folders or file types. Click a match to open its file at that line; a match in a table opens the table filtered to it.

### Viewers
Every file reference inside any viewer is a link that opens that file: a `.dds` in a material, an `.ao` in an object definition, an `.et` in a dungeon graph.

- **DAT / DATC64**: Schema-driven table view for PoE 1 & 2 (correct per-game table pick) with sortable columns, row filter, enum names, foreign keys resolved to the target row's `Id` (click to jump), `@file` paths that open the referenced asset, a row-detail panel, column hiding, and JSON/CSV export.
- **Schema discovery**: Tables missing from the community schema get their column types guessed from the data. When a table *is* in the schema but the game changed its layout, the schema is re-fitted onto the file automatically, so names and references carry over and new columns show by offset. Foreign-key columns without a target get likely targets suggested from row counts and column names (right-click the header to set one). **Edit columns** lets you rename, retype, reference, insert or delete columns and save the result as a custom layout (`schema_overrides.json`, in dat-schema format so it can go straight into a poe-tool-dev pull request).
- **Carrying names across a patch**: A patch that moves a table's columns makes the community schema read the wrong bytes, and nothing about that fails loudly. Click **Carry names from &lt;version&gt;** on the drift warning: the app reads that patch from the CDN, matches rows by `Id`, and moves each column's name to wherever its values went. Columns it cannot place are reported rather than guessed at, because bytes never say what a column is called.
- **Textures**: DDS (all BC/DXT variants), PNG, JPG and WebP, with zoom, pan and fit-to-window controls.
- **Audio**: Built-in OGG/WAV/MP3 player with volume control.
- **FMOD Banks**: `.bank` files (`FMOD/` folder) open with a full stream listing. Play any stream in-app, save individual streams as WAV, or export the whole bank at once.
- **Video (BK2)**: Header metadata display (codec, resolution, FPS, duration, audio tracks). Playback via RAD Video Tools `binkplay.exe`, `ffplay`, or your system default.
- **CSD (stat descriptions)**: Searchable table of every description line (stat ids, value condition, text with placeholders highlighted, value functions), language switch, `include` links, and a detail panel that renders the line for values you type in.
- **Object definitions** (`.ao`, `.ot`, `.it`, `.act`, `.epk`): Components as collapsible sections with key/value grids, the `extends` chain resolved as links, and an **Inherited** toggle that merges every ancestor's components into the view. An `.ao` with a model opens on its model; the components are on its **Inspector** tab.
- **Animated objects** (`.ao`): A monster or object opens on its model: its skeleton, skins and fixed meshes, the objects it hangs on itself, and the weapons, back item and helmet its monster variety gives it. Pick a clip, then play it at any speed or scrub through it. Its particles and trails play on its bones and on what it holds, including particles drawn as models; a list says which effect files were drawn and why any were left out. A bare `.ast` plays on its bones.
- **Materials** (`.mat`): The textures a material samples as thumbnails, its fxgraph instances with their parameters (curves plotted, colours as swatches), and the full document.
- **Timelines** (`.atl`): Each animation's events on a time strip and in a table, with the effect packs and sounds they trigger as links.
- **Particles & trails** (`.pet`, `.trl`): Every keyframe and sampled curve plotted per emitter or trail block. On an animated object they also play on the model.
- **Dungeon graphs** (`.dgr`): The room grid drawn with its nodes and connections; click a node for its details and room sets.
- **Rooms** (`.arm`): The slot grid with ground types, doodads, decals, zones and points of interest; click a doodad or decal to open its file, or a slot for its edge and ground files.
- **Hideouts** (`.hideout`, `.tdt`): A hideout opens on its ground in 3D: its room's slots filled with the tiles of their tag and size, each turned or mirrored so its edges meet its neighbours'. Beside it are the room, the tiles used and what was left out. The **JSON** tab shows the file as written. A `.tdt` opens as its tile alone.
- **Skinned meshes** (`.sm`): The `.smd` it wraps in the 3D preview, drawn with the material for each run of shapes (click a shape to isolate it), beside the bounding box and the bone groups.
- **PSG (skill trees)**: Renders the character, atlas, Chayula and Royale skill graphs the way the game lays them out, with every asset taken from the GGPK: centre ring and class illustration, class-start plates, ascendancy plates relocated onto the outer ring (with a class/ascendancy picker that dims the others), textured orbit arcs and connectors from the game's sprite sheets, per-context node frames (character/ascendancy/atlas/Breach, plus per-node overrides), group backgrounds, atlas subtree art and blockers. Hover any node for its name, stats and flavour text.
- **JSON**: Interactive, collapsible tree viewer (`.json`, `.env`, JSON-bodied `.pet`, and a `.hideout`'s **JSON** tab) with file links, colour swatches and inline plots for `points` curves.
- **Shaders**: Syntax-highlighted view for `.hlsl`, `.fx`, `.vshader`, `.pshader`.
- **Text / Config**: Every other PoE text format (`.tst`, `.rs`, `.mtd`, `.tsi`, `.amd`, `.ui`, …) in a filterable view with file references as links and a Raw toggle for the plain editor; UTF-16 with or without a BOM.
- **Models**: `.fmt` / `.tgm` meshes and `.smd` skinned meshes in a 3D preview with Blender-style controls (see [3D Controls](#3d-controls)), wireframe and per-shape selection, drawn the right way up with each shape's colour texture where its material is known. The preview draws with OpenGL 3.3 when the computer has it and in software when it does not; the **GPU** toggle switches by hand. The **Lit** view adds the material's normal, gloss and occlusion maps, a key light you move with Shift+drag, and a shadow on the model and on a flat ground that runs to a level horizon. `.ast` skeletons show as bone lines. There is also a structured summary with geometry stats and full JSON export.
- **DDS headers**: PoE 2 `.dds.header` streaming stubs render as thumbnails.
- **Files with no viewer**: A short note says why the file cannot be shown. **Show bytes** opens it in the hex viewer.

### 3D Controls
The model preview moves like Blender's viewport. Keys work while the pointer is over the model.

| Action | Mouse | Keys |
|---|---|---|
| Orbit | Left-drag or middle-drag | 2, 4, 6, 8 step around |
| Pan | Right-drag or Shift+middle-drag | Ctrl+2, 4, 6, 8 |
| Zoom | Wheel (toward the pointer) or Ctrl+middle-drag | + and - |
| Orbit around a point | Double-click that point on the model | |
| Front, right, top view | | 1, 3, 7 |
| Back, left, bottom view | | Ctrl+1, Ctrl+3, Ctrl+7 |
| Opposite side | | 9 |
| Frame the model | | Home or . |
| Move the light (**Lit** view) | Shift+left-drag | |

The gizmo in the top-right corner does the same by mouse. Click an axis ball for the view from that side, or drag its circle to orbit. The buttons below it zoom, pan and frame the model. **Reset view** returns to the starting view.

### Patch Day
When you open an install on a patch the app has not checked yet, it checks every DAT table against the schema. It keeps a copy of the patch's tables, re-fits the tables the patch moved using the last patch it kept, and reads the game client's own table layouts to find where the client disagrees with the schema. The Home page and the status bar show the result. The **Patch** page lists what moved, what was re-fitted, what is still broken and where the client disagrees, each table with a link into the table viewer. At start the app also asks the game's own patch server which patch is live, and checks a new patch before your install is on it.

### Comparing Patches
The **Diff** button records a snapshot of the current bundle index and compares any saved snapshot against the live one. It lists the files a patch added, removed, resized, and repacked. The app snapshots on its own when it notices a new patch, so you can still diff across an update you did not plan for.

### Export
- Right-click any file or folder in the tree to export it, or press **Export...** above an open file.
- A single file can go two ways: **Save As...** writes just that file where you choose, and **Export to Folder...** keeps its game path inside the folder you pick.
- Convert while exporting: textures to PNG or WebP, audio to WAV, DAT tables and stat descriptions to JSON, and any file with a parser (`.ao`, `.mat`, `.fmt`, `.dgr`, `.pet`, ...) to JSON beside its path as `<file>.json`.
- Progress tracking with per-file status for large folder exports.
- **Skill trees**: The PSG viewer's **Export tree…** button (and **File → Export Atlas Tree…** for the atlas) writes a tree in GGG's official web export layout: `data.json`, WebP sprite sheets, and a standalone `index.html` viewer. PoE 1's atlas comes out the way GGG's atlastree-export lays it out: `data.json` and `league.json`, their Ruthless versions, and the `atlas-*` sheets at all five zoom levels.
- **Game data**: **File → Export Game Data…** writes RePoE-style JSON, one file per game concept rather than one per DAT table: `mods.json`, `skills.json`, `base_items.json`, `unique_details.json`, `stat_translations/`, and 27 others. A table whose layout no longer matches the schema is refused instead of exported wrong, and the run reports what it left out.
- **DAT tables**: **File → Export DAT Tables…** (or `export-tables`) writes every table whole, one file each, as JSON, CSV or both. A foreign key names its target row by that row's unique key (`{"TableName": "Stats", "Id": "additional_strength"}`), so a reference still reads right after a patch reorders the target. Tables whose layout no longer matches the schema are left out and listed in `export_report.json`.
- **Path of Building data**: **File → Export PoB Data…** writes Path of Building's data files — bases, skills and gems, mods, minions and spectres, stat descriptions and the rest — as the JSON repoe-fork publishes as pob-data, for either game. They are built from the installed patch by ports of PoB's own export scripts, so they do not wait for a PoB release. Files PoB writes by hand (ModCache, SkillStatMap, uniques, trade data) are listed in the report instead.
- **Path of Building trees**: **File → Export PoB Tree…** (or `export-tree`) writes PoB's `src/TreeData` folders for either game: PoE 2's `0_X` through a port of PoB-PoE2's tree exporter (its `tree.lua`, `tree.json` and `.dds.zst` sheets come out byte-identical to PoB's), PoE 1's `3_X` and `3_X_ruthless` through the steps PoB runs on GGG's web export. Beside them go the files PoB keeps outside those folders: the timeless jewel `legion/` sheets, class backgrounds and jewel circles (PoE 1), and the `Assets/` jewel rings. Each version folder also gets `keywords.json`, the stat lines that carry the game's keyword links (`[Fire]`) with the keyword popups they reach, for viewers that show the game's definitions; PoB ignores it. See `docs/PoB-Tree-Export.md`.

### Command Line
The same binary runs without the GUI:

| Command | What it does |
|---------|--------------|
| `ggpk-explorer inspect` | Print GGPK and bundle index diagnostics. |
| `ggpk-explorer export Art/2DArt -o out --textures png` | Extract a file or folder, converting as it goes. |
| `ggpk-explorer export-data -o data` | Write the RePoE-style JSON dumps. |
| `ggpk-explorer export-pob -o pob-data` | Write Path of Building's data files as pob-data JSON. |
| `ggpk-explorer export-tree -o pob-tree` | Write Path of Building's passive tree folders (`src/TreeData`). |
| `ggpk-explorer export-atlas --poe1 --cdn --flat -o atlas` | Write PoE 1's atlas tree as GGG's atlastree-export does. |
| `ggpk-explorer export-tables -o tables --format both` | Write every DAT table whole as JSON and CSV, each foreign key named by the key of the row it points at. |
| `ggpk-explorer export-locales -o locales` | Write a translation pack for each game language: names, descriptions and flavour text from the translated tables, and the templates of stat lines and client strings. |
| `ggpk-explorer patch-check --write` | Keep this patch's tables, re-fit the ones it moved, and save the new layouts. |
| `ggpk-explorer refit --old 4.5.4.11 --write` | Rebuild the table layouts a patch broke, using the patch before it. |
| `ggpk-explorer lint` | Check the schema's foreign keys and enum indices against the game files. |

`lint --schema <file>` checks a candidate schema, which is the way to test a dat-schema change before proposing it. `refit` runs without an install too: `--cdn <patch>` reads the new patch from the CDN, and since the CDN only serves recent patches, `--save <dir>` keeps a patch's tables for `--old-dir <dir>` to refit the next one against. `--strict` fails unless every table re-fits with every column placed, and `GGPK_EXPLORER_OVERRIDES=<file>` keeps the result out of the app's own overrides. `export-data --ls <prefix>` lists indexed paths and `--cat <path>` prints one file (text decoded, binary byte for byte), which is the quickest way to check a format by hand. `export <path> --parsed json` writes every file that has a parser as JSON. In `export-tables`, a foreign key is `{"TableName", "Id"}` when the target table has a unique key and `{"TableName", "RowIndex"}` when it does not; the shape matches poe_data_tools' `dump-tables`. Pass `--help` to any subcommand for its full options.

### UI
- **Home** page with the open patch's health, file search, the exports and the patch diff.
- Collapsible sidebar, resizable panels.
- Dark and light themes, or follow the system setting.
- Font fallback for CJK (Chinese, Japanese, Korean) and Thai characters, on Windows.
- **Settings** page: a card per game with its install paths, patch and cache, plus schema updates, network options, and whether the ~2.8M `shadercache*/` entries are hidden (default: hidden).

## Requirements

### Graphics
The 3D preview and the effects draw with OpenGL 3.3. Without it, models draw in software and effects do not show.

### Playback (optional)
`.bk2` video playback requires an external player. The app checks in this order:

| Platform | Players tried |
|----------|--------------|
| Windows  | RAD Video Tools `binkplay.exe` (`Program Files\RADVideo\` etc.) → game-dir `binkplay.exe` → `ffplay` → system default |
| Linux / macOS | `ffplay` → `mpv` → `vlc` → system default (`xdg-open` / `open`) |

[RAD Video Tools](https://www.radgametools.com/bnkdown.htm), a free download from RAD Game Tools.  
[FFmpeg](https://ffmpeg.org/download.html), which includes `ffplay`, free and open source.

## Troubleshooting

### Where are the logs?

| Log | Location | Contents |
|-----|----------|----------|
| `crash.log` | Windows: `%APPDATA%\ggpk-explorer\crash.log`<br>Linux: the directory the app was launched from | Appended on every crash (panic) with version, location, message, and a backtrace. Attach this when reporting a crash. |
| `export_errors.log` | The destination folder you exported to | Written incrementally during an export: one line per file that failed, plus a summary. |

Release builds hide the console window, so errors never reach a terminal. The files above are the only place they land. If the app dies with no new `crash.log` entry, it was likely killed by the OS (e.g. out of memory); please report what you were doing along with your `crash.log` anyway.

## Building

This project uses Oodle for decompression via the `ooz` native library.

1. Clone with submodules:
   ```bash
   git clone --recursive https://github.com/juddisjudd/ggpk-explorer.git
   ```
   Or if already cloned:
   ```bash
   git submodule update --init --recursive
   ```
2. Build and run:
   ```bash
   cargo run --release
   ```

## Credits

- **[ooz](https://github.com/zao/ooz)**: Oodle decompression.
- **[dat-schema](https://github.com/poe-tool-dev/dat-schema)**: Community-maintained DAT schemas.
- **[poe-dat-viewer](https://github.com/SnosMe/poe-dat-viewer)**: DAT file structure reference.
- **[LibGGPK3](https://github.com/aianlinb/LibGGPK3)**: GGPK format reference.

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/P5P57KRR9)
