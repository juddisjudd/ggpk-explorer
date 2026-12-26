use crate::ggpk::reader::GgpkReader;
use crate::settings::{AppSettings, Game};

fn murmur_hash64a(key: &[u8], seed: u64) -> u64 {
    let m: u64 = 0xc6a4a7935bd1e995;
    let r: u8 = 47;
    let len = key.len() as u64;
    let mut h: u64 = seed ^ (len.wrapping_mul(m));
    let n_blocks = len / 8;
    let md = key;
    for i in 0..n_blocks {
        let idx = (i * 8) as usize;
        let mut k: u64 = u64::from_le_bytes(md[idx..idx+8].try_into().unwrap());
        k = k.wrapping_mul(m);
        k ^= k >> r;
        k = k.wrapping_mul(m);
        h ^= k;
        h = h.wrapping_mul(m);
    }
    let remainder_idx = (n_blocks * 8) as usize;
    let remaining_len = (len & 7) as usize;
    if remaining_len > 0 {
        let mut k: u64 = 0;
        for i in 0..remaining_len {
             k ^= (md[remainder_idx + i] as u64) << (8 * i);
        }
        h ^= k;
        h = h.wrapping_mul(m);
    }
    h ^= h >> r;
    h = h.wrapping_mul(m);
    h ^= h >> r;
    h
}

pub fn run_inspect() -> Result<(), Box<dyn std::error::Error>> {
    let settings = AppSettings::load();
    let ggpk_path = settings.ggpk_path.ok_or("No GGPK Path")?;

    println!("Opening GGPK at: {}", ggpk_path);
    let reader = GgpkReader::open(&ggpk_path)?;

    println!("--- GGPK INSPECTOR ---");


    if let Ok(Some(index_file_record)) = reader.read_file_by_path("Bundles2/_.index.bin") {
        println!("Found Bundles2/_.index.bin");
        let data = reader.get_data_slice(index_file_record.data_offset, index_file_record.data_length)?;
        let mut cursor = std::io::Cursor::new(data);

        if let Ok(bundle) = crate::bundles::bundle::Bundle::read_header(&mut cursor) {
             if let Ok(decomp) = bundle.decompress(&mut cursor) {
                 if let Ok(index) = crate::bundles::index::Index::read(&decomp) {
                     println!("Index Loaded: {} files", index.files.len());

                     let target = "data/balance/activeskills.datc64";
                     let hash = murmur_hash64a(target.to_lowercase().as_bytes(), 0x1337b33f);
                     if let Some(file) = index.files.get(&hash) {
                         println!("Verified Hash for '{}': {:016x}", target, hash);
                         println!("  Bundle Index: {}", file.bundle_index);
                     }
                 }
             }
        }
    }


    if let Ok(entries) = reader.list_files_in_directory("Bundles2") {
        println!("Bundles2 Children: {:?}", entries);
    }

    Ok(())
}

pub const USAGE: &str = "\
ggpk-explorer — Path of Exile asset explorer

USAGE:
    ggpk-explorer                          Launch the GUI
    ggpk-explorer inspect                  Print GGPK/bundle index diagnostics
    ggpk-explorer export <PATH> [OPTIONS]  Extract game files, e.g. Art/2DArt
    ggpk-explorer export-model <PATH> [OPTIONS]  Export a model (.ao, .sm, .smd, .fmt, .tgm, .ast) for Blender (.glb / .gltf)
    ggpk-explorer export-data [OPTIONS]    Write RePoE-style semantic JSON dumps
    ggpk-explorer export-pob [OPTIONS]     Write Path of Building's data files as pob-data JSON
    ggpk-explorer export-tree [OPTIONS]    Write Path of Building's passive tree folders (src/TreeData)
    ggpk-explorer export-atlas [OPTIONS]   Write the atlas tree in GGG's official atlastree-export layout
    ggpk-explorer export-tables [OPTIONS]  Write every DAT table whole, as JSON and/or CSV
    ggpk-explorer export-locales [OPTIONS] Write per-locale game translation packs (JSON or .json.zst)
    ggpk-explorer refit [OPTIONS]          Re-derive drifted table layouts from an earlier patch
    ggpk-explorer lint [OPTIONS]           Check the schema against the game files and the game client's own reading
    ggpk-explorer formulas [OPTIONS]       Read hit chance, armour and every derived stat's inputs out of the game client
    ggpk-explorer calc --class <NAME> [OPTIONS]  Work out a PoE 2 character's stats with the game client's own calculators
    ggpk-explorer patch-check [OPTIONS]    Check a patch, re-fit the tables it moved, compare exports

EXPORT OPTIONS:
    -o, --out <DIR>        Output folder (default: ./export)
        --textures <FMT>   dds (default), png or webp
        --audio <FMT>      ogg (default) or wav
        --data <FMT>       original (default) or json for .dat/.csd
        --psg <FMT>        original (default), json, or tree for the web-export layout
        --parsed <FMT>     original (default) or json for files with a parser (.ao, .mat, .fmt, .arm, ...),
                           written beside the path as <file>.json
        --dry-run          Count the files instead of writing them
        --poe1 / --poe2    Which game to read (default: the one the install's log names)
    Plus the source options below (--ggpk / --steam / --cdn / --schema).

EXPORT-MODEL OPTIONS:
    Exports a model (.ao, .aoc, .sm, .smd, .fmt, .tgm, .ast) to glTF 2.0
    (.glb or .gltf + PNG textures) with Blender-ready PBR materials (Base Color,
    OpenGL normal map, ORM roughness/AO/metallic, HDR emissive glow), rig, and
    animation clips.
    -o, --out <FILE>       Output file (.glb or .gltf; default: <name>.glb)
        --format <FMT>     glb or gltf (default: inferred from --out, else glb)
        --scale <N>        Unit scale from PoE cm (default: 0.01 for Blender metres)
        --clip <NAME>      Export only the named animation clip
        --no-animations    Skip animation clips (bind pose only)
        --include-hidden   Include shadow-only and other hidden game shapes
        --blender-nodes    Also write <name>_blender.py + raw PNG textures to rebuild PoE's
                           .fxgraph material graphs as native Blender Shader Node trees
    Plus --ggpk / --steam / --cdn / --schema / --poe1 / --poe2 as below.

EXPORT-DATA OPTIONS:
    -o, --out <DIR>        Output folder (default: ./data)
        --ggpk <FILE>      Content.ggpk to read (default: saved setting)
        --steam <DIR>      Bundles2 folder to read (default: saved setting)
        --cdn [<VERSION>]  Read from the patch CDN, no install needed (no version: the live one)
        --schema <FILE>    dat-schema JSON (default: the cached schema.min.json)
        --only <A,B,...>   Run only these modules
        --images           Also export item, skill and buff icons as png + webp
        --trade-stats      Add official trade site search ids to the stat text
        --flat             Write into <DIR> itself, not a patch-version subfolder
        --strip-null       Leave out keys with no value, shrinking every dump
        --version <VER>    Name the patch instead of reading it from the install
        --poe1 / --poe2    Which game to read (default: the one the install's log names, else PoE 2)

EXPORT-POB OPTIONS:
    Path of Building's src/Data files, built from the game files in the layout
    repoe-fork publishes as pob-data: Bases/, Skills/, StatDescriptions/,
    Mod*.json, Minions.json and so on, each as .json and .min.json.
    -o, --out <DIR>        Output folder (default: ./pob-data)
        --only <A,B,...>   Run only these modules
    -l, --list             List module names and exit
    Plus --ggpk / --steam / --cdn / --schema / --flat / --version / --poe1 / --poe2 as above.

EXPORT-TREE OPTIONS:
    Path of Building's src/TreeData/<version>/ folders, built from the game
    files: 0_X for PoE 2 (tree.lua, tree.json, .dds.zst sheets, orbit PNGs),
    3_X and 3_X_ruthless for PoE 1 (tree.lua, sprites.lua, sheet images), and
    beside them what PoB keeps outside those folders: legion/, the class
    backgrounds and jewel circles (PoE 1), and Assets/ with the jewel rings.
    Each version folder also gets keywords.json: the stat lines with the
    game's keyword links and the keyword popups they reach.
    -o, --out <DIR>        Output folder (default: ./pob-tree)
        --only <A,B,...>   Run only these modules (tree, ruthless, assets)
        --campaign-rewards Keep PoE 2's campaign reward passives on the tree (free nodes, choices as
                           options), as the game shows them; PoB's own tree leaves them to its config
    -l, --list             List module names and exit
    Plus --ggpk / --steam / --cdn / --schema / --flat / --version / --poe1 / --poe2 as above.

EXPORT-ATLAS OPTIONS:
    Official GGG atlas skill tree export (grindinggear/atlastree-export).
    For PoE 1, writes data.json, league.json, ruthless.json, ruthless-league.json,
    and all sprite sheets across five zoom levels under assets/. For PoE 2, writes
    data.json, sprite sheets, and an HTML viewer.
    -o, --out <DIR>        Output folder (default: ./atlas)
    Plus --ggpk / --steam / --cdn / --schema / --flat / --version / --poe1 / --poe2 as above.

EXPORT-TABLES OPTIONS:
    Every table in the install's data folder, one file per table. A foreign key
    is written as {TableName, Id}, naming the target row by its unique key,
    or {TableName, RowIndex} when the target has none. Tables whose layout
    no longer matches the schema are left out and listed in export_report.json.
    -o, --out <DIR>        Output folder (default: ./tables)
        --format <FMT>     json (default), csv or both
        --only <A,B,...>   Only these tables
        --strip-null       Leave out keys with no value
    Plus --ggpk / --steam / --cdn / --schema / --flat / --version / --poe1 / --poe2 as above.

LINT OPTIONS:
        --schema <FILE>    Schema to check (default: the cached schema.min.json)
        --suggest          Also rank target tables for references the schema leaves untargeted
        --ggpk / --steam   as above
        --poe1 / --poe2    Which game to read (default: the one the install's log names)

FORMULAS OPTIONS:
    Runs the client's own formula code on sample inputs, solves each named
    formula's numbers and checks them, then lists what moved since the newest
    earlier patch kept. The result is kept as client_formulas.json beside the
    patch's tables.
        --stat <TEXT>      Also list each derived stat whose id contains TEXT,
                           with the stats, constants and numbers its code reads
        --schema <FILE>    Schema that names the Stats and GameConstants rows
        --ggpk / --steam   as above
        --poe1 / --poe2    Which game to read (default: the one the install's log names)

CALC OPTIONS:
    Runs the PoE 2 client's derived-stat calculators on the base stats the game
    data gives a character: Character.ot, the class's row in Characters, the
    level, the passives, the items worn and the skill used. The same calculators
    run for the monster it is checked against. Nothing comes from Path of Building.
        --class <NAME>     The class, by name (Warrior) or Characters id end (StrFourb)
        --level <N>        Character level (default 1)
        --passive <ID>     An allocated passive, by PassiveSkills id or tree number; repeat for more
        --item <SLOT=BASE> Equip a base item type by name or id (main_hand, off_hand, body_armour,
                           helmet, gloves, boots, amulet, ring, ring2, belt, jewel); repeat for more
          --quality <N>    The item's quality
          --mod <ID[=V,..]> A Mods row on the item, with its rolled values (default: the top of each range)
          --item-stat <STAT=N> A stat on the item outright
          --no-implicits   Leave the base type's implicit mods off
        --skill <GEM>      The skill gem used, by name or GrantedEffects id
          --gem-level <N>  Its level (default 1)
          --gem-quality <N> Its quality
          --stat-set <N>   Which of its stat sets to work out (default: the one its tooltip shows)
          --support <GEM[=LEVEL]> A support gem on it (default level 1); repeat for more
        --enemy-level <N>  The monster the sheet and the skill are checked against (default: the
                           character's level, at most 82, as the client's sheet does)
        --enemy-stat <STAT=N> A stat on that monster on top of Monster.ot's; repeat for more
        --area-level <N>   The zone the character stands in, which sets its elemental resistance
                           penalty (default: the enemy's level)
        --set <STAT=N>     Give a stat outright, replacing what the data gave it; repeat for more
        --squire           Also work out the Squire Summon Squire raises: its monster's object types,
                           the client's default monster stats for it, and what the character passes
                           on to it through MinionStats
          --squire-item <SLOT=BASE> An item the Squire holds; --quality, --mod and the rest follow it
          --squire-skill <GEM> A skill the Squire uses; --gem-level and the rest follow it
          --squire-stat <STAT=N> A stat on the Squire on top; repeat for more
          --squire-why <STAT> As --why, for the Squire
          --summon-level <N> Summon Squire's level (default 1)
        --stat <STAT>      Also show this stat; repeat for more
        --why <STAT>       Show what the stat's calculator read, with each value and its source
        --all              Show every derived stat that is not 0
        --schema <FILE>    as for formulas
        --ggpk / --steam   as above

PATCH-CHECK OPTIONS:
    Keeps the patch's tables, retires earlier re-fits the community schema now
    reads correctly, checks every table, and re-fits the broken ones from the
    newest earlier patch kept.
        --cdn [<VERSION>]  Read the patch from the CDN (no version: the live one)
        --write            Store re-fits and retirements in schema_overrides.json
        --export <DIR>     Then export-data into DIR and compare each file's size
                           with the newest earlier patch's folder there
        --strict           Fail unless everything re-fits in full and no file moved
        --ggpk / --steam / --schema / --poe1 / --poe2 as above

REFIT OPTIONS:
        --old <VERSION>    The patch to carry column names from (default: the newest one kept)
        --cdn <VERSION>    Read the new patch from the CDN too, instead of an install
        --table <A,B,..>   Re-fit only these tables (default: the ones this patch broke)
        --all              Re-fit every table in the schema, not just the broken ones
        --write            Store the result in schema_overrides.json
        --strict           Fail unless every table re-fits cleanly with every column placed
        --old-dir <DIR>    Read the older patch's tables from a --save folder
        --save <DIR>       Only write this patch's tables to DIR, for a later --old-dir
        --poe1 / --poe2    Which game (default: the one --cdn or --old names)
        --ggpk / --steam / --schema as above
    Every run that reads an install or the CDN keeps that patch's tables in the
    app's tables/ folder; --old reads from there first, then from the CDN, which
    serves only the live patch.
    GGPK_EXPLORER_OVERRIDES=<FILE> keeps the overrides in that file instead of the app's.
    -l, --list             List module names and exit
        --ls <PREFIX>      List indexed game files under a path prefix and exit
        --cat <PATH>       Write one game file to stdout (text as UTF-8, binary as-is) and exit
";

/// Which set of files an export command writes.
#[derive(Clone, Copy, PartialEq)]
enum DataKind {
    /// RePoE-style dumps, one per game concept.
    Semantic,
    /// Path of Building's `src/Data` files, as pob-data JSON.
    Pob,
    /// Path of Building's `src/TreeData` folders.
    Tree,
    /// Official GGG atlas skill tree export (`grindinggear/atlastree-export`).
    Atlas,
    /// Every DAT table, whole.
    Tables,
    /// Per-locale game translation packs.
    Locales,
}

/// Parses `export-data` arguments and runs the export, reporting to stdout.
pub fn run_data_export(args: &[String]) -> Result<(), String> {
    run_export_command(args, DataKind::Semantic)
}

/// Parses `export-pob` arguments and writes Path of Building's data files.
pub fn run_pob_export(args: &[String]) -> Result<(), String> {
    run_export_command(args, DataKind::Pob)
}

/// Parses `export-tree` arguments and writes Path of Building's tree folders.
pub fn run_tree_export(args: &[String]) -> Result<(), String> {
    run_export_command(args, DataKind::Tree)
}

/// Parses `export-atlas` arguments and writes the official GGG atlas tree export.
pub fn run_atlas_export(args: &[String]) -> Result<(), String> {
    run_export_command(args, DataKind::Atlas)
}

pub fn run_table_export(args: &[String]) -> Result<(), String> {
    run_export_command(args, DataKind::Tables)
}

pub fn run_locale_export(args: &[String]) -> Result<(), String> {
    run_export_command(args, DataKind::Locales)
}

fn run_export_command(args: &[String], kind: DataKind) -> Result<(), String> {
    use crate::data_export::{source::GameFiles, DataExportOptions};
    use std::path::PathBuf;
    use std::sync::Arc;

    let mut out = PathBuf::from(match kind {
        DataKind::Semantic => "data",
        DataKind::Pob => "pob-data",
        DataKind::Tree => "pob-tree",
        DataKind::Atlas => "atlas",
        DataKind::Tables => "tables",
        DataKind::Locales => "locales",
    });
    let mut ggpk: Option<String> = None;
    let mut steam: Option<String> = None;
    let mut cdn_version: Option<Option<String>> = None;
    let mut schema_path: Option<String> = None;
    let mut options = DataExportOptions::default();
    let mut requested_game: Option<Game> = None;
    let mut ls: Option<String> = None;
    let mut cat: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        // Takes the next argument, or explains which flag was left dangling.
        let value = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| format!("{} needs a value", arg))
        };
        match arg {
            "-o" | "--out" => out = PathBuf::from(value(&mut i)?),
            "--ggpk" => ggpk = Some(value(&mut i)?),
            "--steam" => steam = Some(value(&mut i)?),
            "--schema" => schema_path = Some(value(&mut i)?),
            "--only" if kind == DataKind::Atlas => {
                return Err("export-atlas has no modules".to_string());
            }
            "--only" => {
                options.only = value(&mut i)?.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
            }
            "--cdn" => {
                let explicit = args.get(i + 1).filter(|v| !v.starts_with('-')).cloned();
                if explicit.is_some() {
                    i += 1;
                }
                cdn_version = Some(explicit);
            }
            "--ls" => ls = Some(value(&mut i)?),
            "--cat" => cat = Some(value(&mut i)?),
            "--images" | "--trade-stats" if kind != DataKind::Semantic => {
                return Err(format!("{} applies to export-data only", arg))
            }
            "--strip-null" if !matches!(kind, DataKind::Semantic | DataKind::Tables) => {
                return Err(format!("{} applies to export-data and export-tables only", arg))
            }
            "--format" if kind == DataKind::Tables => {
                options.table_formats = crate::table_export::Formats::parse(&value(&mut i)?)?
            }
            "--images" => options.images = true,
            "--trade-stats" => options.trade_stats = true,
            "--flat" => options.flat = true,
            "--campaign-rewards" if kind != DataKind::Tree => return Err(format!("{} applies to export-tree only", arg)),
            "--campaign-rewards" => options.campaign_rewards = true,
            "--zst" => options.zst = true,
            "--strip-null" => options.strip_null = true,
            "--version" => options.version = Some(value(&mut i)?),
            "--poe1" => requested_game = Some(Game::Poe1),
            "--poe2" => requested_game = Some(Game::Poe2),
            "-l" | "--list" => {
                let names = match kind {
                    DataKind::Semantic => crate::data_export::module_names(),
                    DataKind::Pob => crate::pob_export::module_names(),
                    DataKind::Tree => crate::pob_tree::module_names(),
                    DataKind::Atlas => return Err("export-atlas has no modules".to_string()),
                    DataKind::Tables => return Err("export-tables has no modules; --only takes table names".to_string()),
                    DataKind::Locales => crate::locale_export::locale_codes(),
                };
                for name in names {
                    println!("{}", name);
                }
                return Ok(());
            }
            "-h" | "--help" => {
                println!("{}", USAGE);
                return Ok(());
            }
            other => return Err(format!("Unknown option {}\n\n{}", other, USAGE)),
        }
        i += 1;
    }

    let settings = AppSettings::load();
    let schema = load_schema(schema_path.or_else(|| settings.schema_local_path.clone()))?;

    let defaults = requested_game.unwrap_or_default();
    let cdn_requested = cdn_version.is_some();
    let ggpk = ggpk.or_else(|| if steam.is_some() || cdn_requested { None } else { settings.ggpk_path_for(defaults).cloned() });
    let steam = steam.or_else(|| if ggpk.is_some() || cdn_requested { None } else { settings.steam_path_for(defaults).cloned() });
    let game = resolve_game(requested_game, ggpk.as_deref(), steam.as_deref(), cdn_version.as_ref().and_then(|v| v.as_deref()));
    println!("Reading {}", game.label());

    let cdn = cdn_version
        .map(|explicit| {
            let version = cdn_patch_version(explicit, &settings, game)?;
            println!("Using patch CDN version {}", version);
            Ok::<_, String>(crate::bundles::cdn::CdnBundleLoader::new(&AppSettings::file_cache_dir(game), Some(&version), game))
        })
        .transpose()?;

    // The patch names the output folder: taken from the CDN version when one
    // was asked for, otherwise from the install's own client log. A tree is
    // named after its patch even in a flat export.
    if options.version.is_none() && (!options.flat || matches!(kind, DataKind::Tree | DataKind::Locales)) {
        options.version = match &cdn {
            Some(cdn) => Some(cdn.patch_version().to_string()),
            None => install_root(ggpk.as_deref(), steam.as_deref())
                .as_deref()
                .and_then(crate::data_export::detect_version),
        };
        match &options.version {
            Some(version) => println!("Exporting patch {}", version),
            None => println!("Could not tell which patch this install is on; writing to {}", out.display()),
        }
    }

    let patch = match &cdn {
        Some(cdn) => Some(cdn.patch_version().to_string()),
        None => install_root(ggpk.as_deref(), steam.as_deref()).as_deref().and_then(crate::data_export::detect_version),
    };
    let (reader, steam_loader, index) = open_source(ggpk, steam, cdn.as_ref(), game)?;
    println!("Index loaded: {} files", index.files.len());

    let files = GameFiles::new(reader, Arc::new(index), steam_loader, cdn);

    if let Some(prefix) = ls {
        for path in files.list_dir(&prefix) {
            println!("{}", path);
        }
        return Ok(());
    }

    if let Some(path) = cat {
        use crate::dat::relational::FileSource;
        let bytes = files.fetch(&path).ok_or_else(|| {
            if files.exists(&path) {
                format!("{} is indexed but its bundle could not be read", path)
            } else {
                format!("{} is not in the index", path)
            }
        })?;
        std::io::Write::write_all(&mut std::io::stdout().lock(), &cat_bytes(&bytes))
            .map_err(|e| format!("Could not write {}: {}", path, e))?;
        return Ok(());
    }
    keep_tables(&files, game, patch.as_deref());
    drive_export(kind, files, schema, game, out, options)
}

/// What `--cat` writes: a text file as UTF-8, anything that does not decode as text byte for byte.
fn cat_bytes(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    let text = crate::parsers::utils::decode_text_lossy(bytes);
    match text.contains('\u{FFFD}') {
        true => std::borrow::Cow::Borrowed(bytes),
        false => std::borrow::Cow::Owned(text.into_bytes()),
    }
}

/// Runs an export on a worker thread and prints its progress.
fn drive_export(
    kind: DataKind,
    files: crate::data_export::source::GameFiles,
    schema: crate::dat::schema::Schema,
    game: Game,
    out: std::path::PathBuf,
    options: crate::data_export::DataExportOptions,
) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let out_display = match (&options.version, options.flat) {
        (Some(version), false) => out.join(options.folder_name(version)),
        _ => out.clone(),
    }
    .display()
    .to_string();
    std::thread::spawn(move || match kind {
        DataKind::Semantic => crate::data_export::run(files, schema, game.is_poe2(), out, options, tx),
        DataKind::Pob => crate::pob_export::run(files, schema, game.is_poe2(), out, options, tx),
        DataKind::Tree => crate::pob_tree::run(files, schema, game.is_poe2(), out, options, tx),
        DataKind::Atlas => {
            let target_dir = match (&options.version, options.flat) {
                (Some(version), false) => out.join(options.folder_name(version)),
                _ => out,
            };
            let source = crate::skill_tree_export::TreeExportSource::with_cdn(
                files.reader,
                files.index,
                files.steam,
                files.cdn,
                schema,
            );
            let psg_path = crate::skill_tree_export::ATLAS_PSG_PATH;
            let Some(bytes) = source.fetch(psg_path) else {
                let _ = tx.send(crate::export::ExportStatus::Error(format!("Could not read {}", psg_path)));
                return;
            };
            match crate::dat::psg::parse_psg(&bytes) {
                Ok(psg) => crate::skill_tree_export::run_tree_export(
                    source,
                    psg_path.to_string(),
                    psg,
                    None,
                    crate::skill_tree_export::TreeExportOptions::default(),
                    target_dir,
                    tx,
                ),
                Err(e) => {
                    let _ = tx.send(crate::export::ExportStatus::Error(format!("Could not parse {}: {}", psg_path, e)));
                }
            }
        }
        DataKind::Tables => crate::table_export::run(files, schema, game.is_poe2(), out, options, tx),
        DataKind::Locales => crate::locale_export::run(files, schema, game.is_poe2(), out, options, tx),
    });

    let mut failed = 0;
    for status in rx {
        match status {
            crate::export::ExportStatus::Progress { current, total, filename } => {
                println!("[{}/{}] {}", current, total, filename);
            }
            crate::export::ExportStatus::Complete { errors, message, .. } => {
                failed = errors;
                println!("{}", message);
            }
            crate::export::ExportStatus::Error(e) => return Err(e),
        }
    }
    if failed > 0 {
        let unit = if kind == DataKind::Tables { "table(s)" } else { "module(s)" };
        return Err(format!("{} {} failed — see {}/data_export_errors.log", failed, unit, out_display));
    }
    Ok(())
}

/// Exports a single model asset (`.ao`, `.sm`, `.smd`, `.fmt`, `.tgm`, `.ast`) to glTF/GLB for Blender.
pub fn run_model_export(args: &[String]) -> Result<(), String> {
    use crate::model_export::{ExportFormat, ModelExportOptions};
    use std::path::PathBuf;
    use std::sync::Arc;

    let mut asset_path: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut format_override: Option<ExportFormat> = None;
    let mut ggpk: Option<String> = None;
    let mut steam: Option<String> = None;
    let mut cdn_version: Option<Option<String>> = None;
    let mut schema_path: Option<String> = None;
    let mut requested_game: Option<Game> = None;
    let mut options = ModelExportOptions::default();

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let value = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| format!("{} needs a value", arg))
        };
        match arg {
            "-o" | "--out" => out = Some(PathBuf::from(value(&mut i)?)),
            "--format" => {
                format_override = Some(match value(&mut i)?.to_ascii_lowercase().as_str() {
                    "glb" => ExportFormat::Glb,
                    "gltf" => ExportFormat::Gltf,
                    other => return Err(format!("--format takes glb or gltf, not {}", other)),
                });
            }
            "--scale" => {
                let raw = value(&mut i)?;
                let scale: f32 = raw.parse().map_err(|_| format!("--scale takes a number, not {}", raw))?;
                if !scale.is_finite() || scale <= 0.0 {
                    return Err("--scale must be a positive number".to_string());
                }
                options.scale = scale;
            }
            "--clip" => options.clip_filter = Some(value(&mut i)?),
            "--no-animations" => options.include_animations = false,
            "--include-hidden" => options.include_hidden = true,
            "--blender-nodes" => options.blender_nodes = true,
            "--ggpk" => ggpk = Some(value(&mut i)?),
            "--steam" => steam = Some(value(&mut i)?),
            "--schema" => schema_path = Some(value(&mut i)?),
            "--cdn" => {
                let explicit = args.get(i + 1).filter(|v| !v.starts_with('-')).cloned();
                if explicit.is_some() {
                    i += 1;
                }
                cdn_version = Some(explicit);
            }
            "--poe1" => requested_game = Some(Game::Poe1),
            "--poe2" => requested_game = Some(Game::Poe2),
            "-h" | "--help" => {
                println!("{}", USAGE);
                return Ok(());
            }
            other if other.starts_with('-') => return Err(format!("Unknown option {}\n\n{}", other, USAGE)),
            path => asset_path = Some(path.to_string()),
        }
        i += 1;
    }

    let asset_path = asset_path
        .ok_or_else(|| format!("Name a model path to export, e.g. Metadata/Monsters/...\n\n{}", USAGE))?;

    let saved = AppSettings::load();
    let schema = load_schema(schema_path.or_else(|| saved.schema_local_path.clone())).ok();

    let defaults = requested_game.unwrap_or_default();
    let cdn_requested = cdn_version.is_some();
    let ggpk = ggpk.or_else(|| if steam.is_some() || cdn_requested { None } else { saved.ggpk_path_for(defaults).cloned() });
    let steam = steam.or_else(|| if ggpk.is_some() || cdn_requested { None } else { saved.steam_path_for(defaults).cloned() });
    let game = resolve_game(requested_game, ggpk.as_deref(), steam.as_deref(), cdn_version.as_ref().and_then(|v| v.as_deref()));
    let cdn = cdn_version
        .map(|explicit| {
            let version = cdn_patch_version(explicit, &saved, game)?;
            Ok::<_, String>(crate::bundles::cdn::CdnBundleLoader::new(&AppSettings::file_cache_dir(game), Some(&version), game))
        })
        .transpose()?;
    let (reader, steam_loader, index) = open_source(ggpk, steam, cdn.as_ref(), game)?;
    let index = Arc::new(index);

    let stem = crate::model_export::materials::sanitize_stem(&asset_path);
    let target = match (out, format_override) {
        (Some(path), Some(fmt)) => {
            options.format = fmt;
            path
        }
        (Some(path), None) => {
            options.format = ExportFormat::from_path(&path);
            path
        }
        (None, Some(fmt)) => {
            options.format = fmt;
            PathBuf::from(format!("{stem}.{}", if fmt == ExportFormat::Gltf { "gltf" } else { "glb" }))
        }
        (None, None) => {
            options.format = ExportFormat::Glb;
            PathBuf::from(format!("{stem}.glb"))
        }
    };

    let report = crate::model_export::export_asset_path(
        &asset_path,
        &index,
        reader.as_deref(),
        steam_loader.as_ref(),
        cdn.as_ref(),
        schema.as_ref(),
        game.is_poe2(),
        &target,
        &options,
    )?;

    println!("{}", report.summary());
    println!("  Output: {}", report.output_path.display());
    if let Some(script) = &report.blender_script {
        println!(
            "  Blender shader script: {} ({} materials, {} graph layers, {} textures, {} translated / {} fallback nodes)",
            script.script_path.display(),
            script.materials,
            script.graph_layers,
            script.textures,
            script.translated_nodes,
            script.fallback_nodes,
        );
    }
    for warning in &report.warnings {
        println!("  Note: {}", warning);
    }
    Ok(())
}

/// Extracts raw game files under a path, converting textures, audio and DAT
/// tables on the way out — the same work the GUI's tree export does.
pub fn run_file_export(args: &[String]) -> Result<(), String> {
    use crate::export::{AudioFormat, DataFormat, ExportSettings, PsgFormat, TextureFormat};
    use std::path::PathBuf;
    use std::sync::Arc;

    let mut prefix: Option<String> = None;
    let mut out = PathBuf::from("export");
    let mut ggpk: Option<String> = None;
    let mut steam: Option<String> = None;
    let mut cdn_version: Option<Option<String>> = None;
    let mut schema_path: Option<String> = None;
    let mut settings = ExportSettings { psg_format: PsgFormat::Original, is_poe2: true, ..Default::default() };
    let mut dry_run = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let value = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| format!("{} needs a value", arg))
        };
        match arg {
            "-o" | "--out" => out = PathBuf::from(value(&mut i)?),
            "--ggpk" => ggpk = Some(value(&mut i)?),
            "--steam" => steam = Some(value(&mut i)?),
            "--schema" => schema_path = Some(value(&mut i)?),
            "--cdn" => {
                let explicit = args.get(i + 1).filter(|v| !v.starts_with('-')).cloned();
                if explicit.is_some() {
                    i += 1;
                }
                cdn_version = Some(explicit);
            }
            "--textures" => {
                settings.texture_format = match value(&mut i)?.to_ascii_lowercase().as_str() {
                    "dds" => TextureFormat::OriginalDds,
                    "png" => TextureFormat::Png,
                    "webp" => TextureFormat::WebP,
                    other => return Err(format!("--textures takes dds, png or webp, not {}", other)),
                }
            }
            "--audio" => {
                settings.audio_format = match value(&mut i)?.to_ascii_lowercase().as_str() {
                    "ogg" | "original" => AudioFormat::Original,
                    "wav" => AudioFormat::Wav,
                    other => return Err(format!("--audio takes ogg or wav, not {}", other)),
                }
            }
            "--data" => {
                settings.data_format = match value(&mut i)?.to_ascii_lowercase().as_str() {
                    "original" => DataFormat::Original,
                    "json" => DataFormat::Json,
                    other => return Err(format!("--data takes original or json, not {}", other)),
                }
            }
            "--parsed" => {
                settings.parsed_format = match value(&mut i)?.to_ascii_lowercase().as_str() {
                    "original" => DataFormat::Original,
                    "json" => DataFormat::Json,
                    other => return Err(format!("--parsed takes original or json, not {}", other)),
                }
            }
            "--psg" => {
                settings.psg_format = match value(&mut i)?.to_ascii_lowercase().as_str() {
                    "original" => PsgFormat::Original,
                    "json" => PsgFormat::Json,
                    "tree" => PsgFormat::Tree,
                    other => return Err(format!("--psg takes original, json or tree, not {}", other)),
                }
            }
            "--poe1" => settings.is_poe2 = false,
            "--poe2" => settings.is_poe2 = true,
            "--dry-run" => dry_run = true,
            "-h" | "--help" => {
                println!("{}", USAGE);
                return Ok(());
            }
            other if other.starts_with('-') => return Err(format!("Unknown option {}\n\n{}", other, USAGE)),
            path => prefix = Some(path.to_string()),
        }
        i += 1;
    }

    let prefix = prefix.ok_or_else(|| format!("Name a path to export, e.g. Art/2DArt\n\n{}", USAGE))?;
    let saved = AppSettings::load();
    let schema = load_schema(schema_path.or_else(|| saved.schema_local_path.clone())).ok();

    let requested_game = (!settings.is_poe2).then_some(Game::Poe1);
    let defaults = requested_game.unwrap_or_default();
    let cdn_requested = cdn_version.is_some();
    let ggpk = ggpk.or_else(|| if steam.is_some() || cdn_requested { None } else { saved.ggpk_path_for(defaults).cloned() });
    let steam = steam.or_else(|| if ggpk.is_some() || cdn_requested { None } else { saved.steam_path_for(defaults).cloned() });
    let game = resolve_game(requested_game, ggpk.as_deref(), steam.as_deref(), cdn_version.as_ref().and_then(|v| v.as_deref()));
    settings.is_poe2 = game.is_poe2();
    let cdn = cdn_version
        .map(|explicit| {
            let version = cdn_patch_version(explicit, &saved, game)?;
            Ok::<_, String>(crate::bundles::cdn::CdnBundleLoader::new(&AppSettings::file_cache_dir(game), Some(&version), game))
        })
        .transpose()?;
    let (reader, steam_loader, index) = open_source(ggpk, steam, cdn.as_ref(), game)?;

    // A path with no extension is a folder; everything under it comes along.
    // An empty one would otherwise match the entries whose path never resolved.
    let wanted = prefix.trim_end_matches('/').to_ascii_lowercase();
    if wanted.is_empty() {
        return Err(format!("Name a path to export, e.g. Art/2DArt\n\n{}", USAGE));
    }
    let hashes: Vec<u64> = index
        .files
        .iter()
        .filter(|(_, file)| {
            let path = file.path.to_ascii_lowercase();
            path == wanted || path.starts_with(&format!("{}/", wanted))
        })
        .map(|(hash, _)| *hash)
        .collect();

    if hashes.is_empty() {
        return Err(format!("Nothing in the index under {}", prefix));
    }
    println!("{} files under {}", hashes.len(), prefix);
    if dry_run {
        return Ok(());
    }

    let index = Arc::new(index);
    let (tx, rx) = std::sync::mpsc::channel();
    // One `.psg` asked for as a tree goes through the web-export builder.
    if settings.psg_format == PsgFormat::Tree && hashes.len() == 1 {
        let Some(schema) = schema else { return Err("A tree export needs a schema; pass --schema".to_string()) };
        let info = index.files.get(&hashes[0]).cloned().ok_or("that file is not in the index")?;
        let source = crate::skill_tree_export::TreeExportSource::with_cdn(reader, index, steam_loader, cdn.clone(), schema);
        let bytes = source.fetch(&info.path).ok_or_else(|| format!("Could not read {}", info.path))?;
        let psg = crate::dat::psg::parse_psg(&bytes).map_err(|e| format!("Could not parse {}: {}", info.path, e))?;
        std::thread::spawn(move || {
            crate::skill_tree_export::run_tree_export(
                source,
                info.path.clone(),
                psg,
                None,
                crate::skill_tree_export::TreeExportOptions::default(),
                out,
                tx,
            );
        });
        for status in rx {
            match status {
                crate::export::ExportStatus::Progress { current, total, filename } => println!("[{}/{}] {}", current, total, filename),
                crate::export::ExportStatus::Complete { message, .. } => println!("{}", message),
                crate::export::ExportStatus::Error(e) => return Err(e),
            }
        }
        return Ok(());
    }
    std::thread::spawn(move || {
        crate::export::run_export(hashes, reader, Some(index), settings, out, cdn, steam_loader, schema, tx, None);
    });

    let mut failed = 0;
    for status in rx {
        match status {
            crate::export::ExportStatus::Progress { current, total, filename } => {
                // Only the milestones; a texture folder can hold tens of thousands.
                if current == total || current % 500 == 0 {
                    println!("[{}/{}] {}", current, total, filename);
                }
            }
            crate::export::ExportStatus::Complete { errors, message, .. } => {
                failed = errors;
                println!("{}", message);
            }
            crate::export::ExportStatus::Error(e) => return Err(e),
        }
    }
    if failed > 0 {
        return Err(format!("{} file(s) failed; see export_errors.log", failed));
    }
    Ok(())
}

/// Keeps this patch's tables to re-fit the next patch against: the patch CDN
/// stops serving a patch as soon as the next one ships.
fn keep_tables(files: &crate::data_export::source::GameFiles, game: Game, version: Option<&str>) {
    let Some(version) = version else { return };
    match crate::dat::table_store::ensure_saved(files, game, version) {
        Ok(Some(n)) => println!("Kept {} table(s) of patch {} to re-fit the next patch against", n, version),
        Ok(None) => {}
        Err(e) => println!("Could not keep the tables of patch {}: {}", version, e),
    }
}

/// The game folder holding the logs: the one containing `Content.ggpk`, or the
/// parent of a Steam `Bundles2` directory.
/// Drops disk caches left over from an earlier patch before anything reads
/// them. The GUI does this when it notices the patch change; a CLI run may be
/// the first thing to touch the caches after an update.
fn sync_caches_to_install(ggpk: Option<&str>, steam: Option<&str>, game: crate::settings::Game) {
    let Some(version) = install_root(ggpk, steam).as_deref().and_then(crate::data_export::detect_version)
    else {
        return;
    };
    match AppSettings::sync_cache_to_patch(&version, game) {
        Ok(true) => println!("Patch {} — cleared caches built for an earlier patch", version),
        Ok(false) => {}
        Err(e) => println!("Could not clear the caches for patch {}: {}", version, e),
    }
}

/// The game to read: what was asked for, else what the CDN version (PoE 1
/// patches are 3.x) or the install's client log says, else PoE 2.
fn resolve_game(requested: Option<Game>, ggpk: Option<&str>, steam: Option<&str>, cdn_version: Option<&str>) -> Game {
    requested
        .or_else(|| cdn_version.map(|v| Game::from_is_poe2(!v.starts_with("3."))))
        .or_else(|| install_root(ggpk, steam).as_deref().and_then(crate::data_export::detect_game))
        .unwrap_or_default()
}

/// The patch `--cdn` reads: the one named, else the live one (the CDN drops older patches' bundles), else the saved one.
fn cdn_patch_version(explicit: Option<String>, settings: &AppSettings, game: Game) -> Result<String, String> {
    pick_cdn_version(explicit, settings.patch_version(game), || {
        crate::patch_server::live(game, settings.patch_protocol(game))
            .map(|patch| patch.version)
            .map_err(|e| format!("Could not ask which {} patch is live: {}", game.label(), e))
    })
}

fn pick_cdn_version(explicit: Option<String>, saved: &str, live: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    if let Some(version) = explicit {
        return Ok(version);
    }
    match live() {
        Ok(version) => Ok(version),
        Err(why) if !saved.is_empty() => {
            println!("{}; reading the saved patch {}", why, saved);
            Ok(saved.to_string())
        }
        Err(why) => Err(why),
    }
}

fn install_root(ggpk: Option<&str>, steam: Option<&str>) -> Option<std::path::PathBuf> {
    let path = ggpk.or(steam)?;
    std::path::Path::new(path).parent().map(|p| p.to_path_buf())
}

/// Refuses to read an install as the other game, which would clear that game's caches for a patch they never held.
fn check_game(ggpk: Option<&str>, steam: Option<&str>, game: Game) -> Result<(), String> {
    match install_root(ggpk, steam).as_deref().and_then(crate::data_export::detect_game) {
        Some(found) if found != game => {
            let flag = if found.is_poe2() { "--poe2" } else { "--poe1" };
            Err(format!("This install's client log names {}, but it is being read as {}. Pass {}.", found.label(), game.label(), flag))
        }
        _ => Ok(()),
    }
}

fn load_schema(path: Option<String>) -> Result<crate::dat::schema::Schema, String> {
    let mut schema = load_community_schema(path)?;

    // Hand-edited and re-fitted layouts win over the community schema, the same
    // way they do in the viewer — otherwise a table put right after a patch
    // would still be read the broken way here.
    let overrides = crate::dat::overrides::Overrides::load(&crate::dat::overrides::Overrides::default_path());
    if !overrides.is_empty() {
        println!("Applying {} schema override(s)", overrides.tables.len());
        schema.apply_overrides(&overrides.tables);
    }
    Ok(schema)
}

/// The schema file alone, without the user's overrides.
fn load_community_schema(path: Option<String>) -> Result<crate::dat::schema::Schema, String> {
    let path = path
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| AppSettings::get_app_data_dir().join("schema.min.json"));
    if !path.exists() {
        return Err(format!(
            "No schema at {}. Download it from \
             https://github.com/poe-tool-dev/dat-schema/releases/latest/download/schema.min.json \
             or run the GUI once, then pass --schema.",
            path.display()
        ));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {}", path.display(), e))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {}", path.display(), e))
}

type OpenedSource = (
    Option<std::sync::Arc<GgpkReader>>,
    Option<crate::bundles::steam::SteamBundleLoader>,
    crate::bundles::index::Index,
);

/// Opens whichever source was named and reads its bundle index, reusing the
/// GUI's cached index when it matches the GGPK being opened.
fn open_source(
    ggpk: Option<String>,
    steam: Option<String>,
    cdn: Option<&crate::bundles::cdn::CdnBundleLoader>,
    game: Game,
) -> Result<OpenedSource, String> {
    use std::sync::Arc;

    if let Some(path) = ggpk {
        println!("Opening GGPK at {}", path);
        let reader = Arc::new(GgpkReader::open(&path).map_err(|e| format!("Failed to open GGPK: {}", e))?);
        // The caches describe the bundled install beside it, not an old GGPK.
        if !reader.has_bundle_index() {
            println!("No bundle index: reading the GGPK's own file records");
            let index = crate::bundles::index::Index::from_ggpk_records(&reader);
            return Ok((Some(reader), None, index));
        }
        check_game(Some(&path), None, game)?;
        sync_caches_to_install(Some(&path), None, game);
        let cache = AppSettings::index_cache_path(game);
        if let Ok(mut index) = crate::bundles::index::Index::load_from_cache(&cache) {
            println!("Index loaded from cache");
            index.add_ggpk_loose_files(&reader);
            return Ok((Some(reader), None, index));
        }
        let record = reader
            .read_file_by_path("Bundles2/_.index.bin")
            .map_err(|e| format!("Failed to find the bundle index: {}", e))?
            .ok_or("Bundles2/_.index.bin not found — this GGPK has no bundle index")?;
        let data = reader
            .get_data_slice(record.data_offset, record.data_length)
            .map_err(|e| format!("Failed to read the bundle index: {}", e))?;
        let mut index = read_index_bundle(data)?;
        index.add_ggpk_streamed_textures(&reader);
        // PoE 1 keeps its UI art beside the bundles rather than inside them.
        index.add_ggpk_loose_files(&reader);
        return Ok((Some(reader), None, index));
    }

    if let Some(dir) = steam {
        println!("Opening Steam bundles at {}", dir);
        check_game(None, Some(&dir), game)?;
        sync_caches_to_install(None, Some(&dir), game);
        let loader = crate::bundles::steam::SteamBundleLoader::new(std::path::PathBuf::from(&dir));
        let bytes = loader.load_index_bytes().map_err(|e| format!("Failed to read _.index.bin: {}", e))?;
        let mut index = read_index_bundle(&bytes)?;
        loader.add_streamed_textures_to_index(&mut index);
        return Ok((None, Some(loader), index));
    }

    if let Some(cdn) = cdn {
        println!("Fetching the bundle index from the patch CDN");
        let index = cdn.fetch_index().map_err(|e| format!("Failed to fetch the CDN index: {}", e))?;
        return Ok((None, None, index));
    }

    Err("No data source. Pass --ggpk, --steam or --cdn, or set one in the GUI first.".to_string())
}

pub(crate) fn read_index_bundle(data: &[u8]) -> Result<crate::bundles::index::Index, String> {
    let mut cursor = std::io::Cursor::new(data);
    let bundle = crate::bundles::bundle::Bundle::read_header(&mut cursor)
        .map_err(|e| format!("Bundle header error: {}", e))?;
    let decompressed = bundle.decompress(&mut cursor).map_err(|e| format!("Decompress error: {}", e))?;
    crate::bundles::index::Index::read(&decompressed).map_err(|e| format!("Index parse error: {}", e))
}

/// Parses `refit` arguments: re-derives drifted table layouts from the patch
/// before them and, on request, stores the result as a schema override.
pub fn run_refit(args: &[String]) -> Result<(), String> {
    use crate::data_export::source::GameFiles;
    use crate::dat::relational::FileSource;
    use std::sync::Arc;

    let mut old_version: Option<String> = None;
    let mut only: Vec<String> = Vec::new();
    let mut write = false;
    let mut all = false;
    let mut ggpk: Option<String> = None;
    let mut steam: Option<String> = None;
    let mut schema_path: Option<String> = None;
    let mut cdn_version: Option<String> = None;
    let mut requested_game: Option<Game> = None;
    let mut strict = false;
    let mut save_dir: Option<std::path::PathBuf> = None;
    let mut old_dir: Option<std::path::PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let value = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| format!("{} needs a value", arg))
        };
        match arg {
            "--old" => old_version = Some(value(&mut i)?),
            "--cdn" => cdn_version = Some(value(&mut i)?),
            "--poe1" => requested_game = Some(Game::Poe1),
            "--poe2" => requested_game = Some(Game::Poe2),
            "--strict" => strict = true,
            "--save" => save_dir = Some(value(&mut i)?.into()),
            "--old-dir" => old_dir = Some(value(&mut i)?.into()),
            "--table" => only.extend(value(&mut i)?.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty())),
            "--ggpk" => ggpk = Some(value(&mut i)?),
            "--steam" => steam = Some(value(&mut i)?),
            "--schema" => schema_path = Some(value(&mut i)?),
            "--write" => write = true,
            "--all" => all = true,
            "-h" | "--help" => {
                println!("{}", USAGE);
                return Ok(());
            }
            other => return Err(format!("Unknown option {}\n\n{}", other, USAGE)),
        }
        i += 1;
    }

    let settings = AppSettings::load();
    let schema = load_schema(schema_path.or_else(|| settings.schema_local_path.clone()))?;

    let game = resolve_game(requested_game, None, None, cdn_version.as_deref().or(old_version.as_deref()));
    let (dir, is_poe2) = match game {
        Game::Poe2 => ("data/balance/", true),
        Game::Poe1 => ("data/", false),
    };
    let from_install = cdn_version.is_none();
    let ggpk = ggpk.or_else(|| if steam.is_some() || !from_install { None } else { settings.ggpk_path_for(game).cloned() });
    let steam = steam.or_else(|| if ggpk.is_some() || !from_install { None } else { settings.steam_path_for(game).cloned() });
    let new_version = cdn_version
        .clone()
        .or_else(|| install_root(ggpk.as_deref(), steam.as_deref()).as_deref().and_then(crate::data_export::detect_version));
    let new_cdn = cdn_version.map(|v| crate::bundles::cdn::CdnBundleLoader::new(&AppSettings::file_cache_dir(game), Some(&v), game));
    let (reader, steam_loader, index) = open_source(ggpk, steam, new_cdn.as_ref(), game)?;
    let new_files = GameFiles::new(reader, Arc::new(index), steam_loader, new_cdn);
    keep_tables(&new_files, game, new_version.as_deref());

    // The CDN drops a patch once the next one ships, so an unattended run
    // keeps each patch's tables to refit the next one against.
    if let Some(save) = save_dir {
        let paths: Vec<String> = new_files
            .list_dir(dir)
            .into_iter()
            .filter(|p| {
                let rest = &p.to_ascii_lowercase()[dir.len()..];
                !rest.contains('/') && rest.ends_with(".datc64")
            })
            .collect();
        let tables = new_files.fetch_many(&paths);
        std::fs::create_dir_all(&save).map_err(|e| format!("{}: {}", save.display(), e))?;
        for (path, bytes) in &tables {
            let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
            std::fs::write(save.join(&name), bytes).map_err(|e| format!("{}: {}", name, e))?;
        }
        println!("Saved {} table(s) to {}", tables.len(), save.display());
        return Ok(());
    }
    let old_version = match old_version {
        Some(version) => version,
        None => new_version
            .as_deref()
            .and_then(|v| crate::dat::table_store::previous(game, v))
            .ok_or("refit needs --old <VERSION>: no earlier patch's tables are stored yet")?,
    };

    let stored = crate::dat::table_store::StoredTables::open(game, &old_version);
    let old_files: Box<dyn FileSource> = match (old_dir, stored) {
        (Some(dir), _) => {
            println!("Reading patch {} from {} to compare against", old_version, dir.display());
            Box::new(SavedTables(dir))
        }
        (None, Some(stored)) => {
            println!("Reading patch {} from {} to compare against", old_version, stored.dir().display());
            Box::new(stored)
        }
        (None, None) => {
            println!("Reading patch {} from the CDN to compare against", old_version);
            let cdn = crate::bundles::cdn::CdnBundleLoader::new(&AppSettings::file_cache_dir(game), Some(&old_version), game);
            let old_index = cdn.fetch_index().map_err(|e| format!("Failed to fetch the CDN index: {}", e))?;
            Box::new(GameFiles::new(None, Arc::new(old_index), None, Some(cdn)))
        }
    };

    // Which tables to work on: the ones this patch broke, unless told otherwise.
    let mut names: Vec<String> = Vec::new();
    if !only.is_empty() {
        names = only;
    } else {
        for path in new_files.list_dir(dir) {
            let lower = path.to_ascii_lowercase();
            let Some(rest) = lower.strip_prefix(dir) else { continue };
            if rest.contains('/') || !rest.ends_with(".datc64") {
                continue;
            }
            let stem = rest.trim_end_matches(".datc64");
            let Some(def) = schema.find_table(stem, is_poe2) else { continue };
            let Some(bytes) = new_files.fetch(&lower) else { continue };
            let Ok(dat) = crate::dat::reader::DatReader::new(bytes, &lower) else { continue };
            if dat.row_count < 4 {
                continue;
            }
            if all || crate::dat::analysis::check_fit(&dat, def, 40).is_broken() {
                names.push(def.name.clone());
            }
        }
        names.sort();
    }

    if names.is_empty() {
        println!("Nothing to re-fit: every table still matches the schema.");
        return Ok(());
    }
    println!("Re-fitting {} table(s): {}\n", names.len(), names.join(", "));
    let client = match new_version.as_deref().map(|v| crate::dat::exe_layout::for_patch(&new_files, game, v)) {
        Some(Ok(layouts)) => Some(layouts),
        Some(Err(why)) => {
            println!("No table layouts from the game client, so values alone place the columns: {}\n", why);
            None
        }
        None => None,
    };

    let mut overrides = crate::dat::overrides::Overrides::load(&crate::dat::overrides::Overrides::default_path());
    let mut written = 0;
    // Tables left as broken as they were, or with columns no longer placed.
    let mut unresolved: Vec<&str> = Vec::new();
    for name in &names {
        let Some(def) = schema.find_table(name, is_poe2) else {
            println!("{}: not in the schema, so there are no names to carry", name);
            unresolved.push(name);
            continue;
        };
        let file = format!("{}{}.datc64", dir, name.to_ascii_lowercase());
        let (Some(old_bytes), Some(new_bytes)) = (old_files.fetch(&file), new_files.fetch(&file)) else {
            println!("{}: not in both patches", name);
            unresolved.push(name);
            continue;
        };
        use crate::dat::refit::{refit_file, repair_from_client, RefitError, Refitted};
        let refitted = match refit_file(old_bytes, new_bytes.clone(), &file, def, client.as_ref()) {
            // A layout neither patch reads right has nothing to carry, so the client's own reading is what is left.
            Err(RefitError::OldDoesNotFit) => match client.as_ref().map(|client| repair_from_client(new_bytes, &file, def, client)) {
                Some(Ok(repaired)) if !repaired.after.is_broken() => {
                    println!("{}: the schema does not fit patch {} either, so its columns were lined up with the game client's reading", name, old_version);
                    Ok(repaired)
                }
                _ => Err(RefitError::OldDoesNotFit),
            },
            other => other,
        };
        if let Err(RefitError::OldDoesNotFit) = refitted {
            let overridden = overrides.tables.iter().any(|t| t.name.eq_ignore_ascii_case(name));
            println!(
                "{}: the schema does not fit patch {} either — nothing to carry{}",
                name,
                old_version,
                match overridden {
                    true => " (this table already has a re-fitted override; delete it to derive one afresh)",
                    false => "",
                }
            );
            unresolved.push(name);
            continue;
        }
        match refitted {
            Ok(Refitted { report, after }) => {
                println!("{}", report.summary());
                let by_value = report.carried.iter().filter(|c| !c.by_position).count();
                println!(
                    "  {} matched on their values, {} placed by the bytes their neighbours left over",
                    by_value,
                    report.carried.len() - by_value
                );
                for column in &report.carried {
                    if column.old_offset == column.new_offset && !column.by_position {
                        continue;
                    }
                    let how = match column.by_position {
                        true => "by position".to_string(),
                        false => format!(
                            "{:.0}% of rows agree, {} distinct values",
                            column.agreement * 100.0, column.distinct
                        ),
                    };
                    println!(
                        "  {:>4} → {:<4} {:<40} ({})",
                        column.old_offset, column.new_offset, column.name, how
                    );
                }
                if after.is_broken() || !report.lost.is_empty() {
                    unresolved.push(name);
                }
                match after.is_broken() {
                    true => println!("  ! the re-fitted layout still reads impossible values: {}", after.summary()),
                    false => {
                        println!("  the re-fitted layout reads cleanly");
                        if write {
                            overrides.upsert(crate::dat::schema::Table { valid_for: Some(crate::dat::schema::game_mask(is_poe2)), ..report.table.clone() });
                            written += 1;
                        }
                    }
                }
                println!();
            }
            Err(RefitError::Failed(e)) => {
                println!("{}: {}\n", name, e);
                unresolved.push(name);
            }
            Err(RefitError::OldDoesNotFit) => {}
        }
    }

    if write && written > 0 {
        let path = crate::dat::overrides::Overrides::default_path();
        overrides.save(&path).map_err(|e| format!("{}: {}", path.display(), e))?;
        println!("Wrote {} table(s) to {}", written, path.display());
    } else if write {
        println!("Nothing was written: no table re-fitted cleanly.");
    } else if written == 0 {
        println!("Re-run with --write to store these layouts as schema overrides.");
    }
    if strict && !unresolved.is_empty() {
        return Err(format!("{} table(s) could not be re-fitted in full: {}", unresolved.len(), unresolved.join(", ")));
    }
    Ok(())
}

/// Parses `patch-check` arguments: keeps a patch's tables, re-fits what it
/// moved, and optionally exports it and compares the files with the last patch's.
pub fn run_patch_check(args: &[String]) -> Result<(), String> {
    use crate::data_export::{source::GameFiles, DataExportOptions};
    use std::sync::Arc;

    let mut ggpk: Option<String> = None;
    let mut steam: Option<String> = None;
    let mut cdn_version: Option<Option<String>> = None;
    let mut schema_path: Option<String> = None;
    let mut requested_game: Option<Game> = None;
    let mut write = false;
    let mut strict = false;
    let mut export_dir: Option<std::path::PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let value = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| format!("{} needs a value", arg))
        };
        match arg {
            "--ggpk" => ggpk = Some(value(&mut i)?),
            "--steam" => steam = Some(value(&mut i)?),
            "--schema" => schema_path = Some(value(&mut i)?),
            "--cdn" => {
                let explicit = args.get(i + 1).filter(|v| !v.starts_with('-')).cloned();
                if explicit.is_some() {
                    i += 1;
                }
                cdn_version = Some(explicit);
            }
            "--poe1" => requested_game = Some(Game::Poe1),
            "--poe2" => requested_game = Some(Game::Poe2),
            "--write" => write = true,
            "--strict" => strict = true,
            "--export" => export_dir = Some(value(&mut i)?.into()),
            "-h" | "--help" => {
                println!("{}", USAGE);
                return Ok(());
            }
            other => return Err(format!("Unknown option {}\n\n{}", other, USAGE)),
        }
        i += 1;
    }

    let settings = AppSettings::load();
    let schema_path = schema_path.or_else(|| settings.schema_local_path.clone());
    let community = load_community_schema(schema_path.clone())?;

    // `--cdn` alone means the patch that is live right now.
    let cdn_version = match cdn_version {
        Some(None) => {
            let game = requested_game.unwrap_or_default();
            let live = crate::patch_server::live(game, settings.patch_protocol(game)).map_err(|e| format!("Could not ask which {} patch is live: {}", game.label(), e))?;
            Some(Some(live.version))
        }
        other => other,
    };
    let cdn_version = cdn_version.flatten();
    let defaults = requested_game.unwrap_or_default();
    let from_cdn = cdn_version.is_some();
    let ggpk = ggpk.or_else(|| if steam.is_some() || from_cdn { None } else { settings.ggpk_path_for(defaults).cloned() });
    let steam = steam.or_else(|| if ggpk.is_some() || from_cdn { None } else { settings.steam_path_for(defaults).cloned() });
    let game = resolve_game(requested_game, ggpk.as_deref(), steam.as_deref(), cdn_version.as_deref());
    let version = cdn_version
        .clone()
        .or_else(|| install_root(ggpk.as_deref(), steam.as_deref()).as_deref().and_then(crate::data_export::detect_version))
        .ok_or("Could not tell which patch this install is on; pass --cdn <VERSION>")?;
    println!("Checking {} patch {}", game.label(), version);

    let cdn = cdn_version.map(|v| crate::bundles::cdn::CdnBundleLoader::new(&AppSettings::file_cache_dir(game), Some(&v), game));
    let (reader, steam_loader, index) = open_source(ggpk, steam, cdn.as_ref(), game)?;
    let files = GameFiles::new(reader, Arc::new(index), steam_loader, cdn);

    let overrides_path = crate::dat::overrides::Overrides::default_path();
    let report = crate::patch_check::run(&files, game, &version, &community, &overrides_path, write)?;
    for line in report.lines() {
        println!("{}", line);
    }
    if !write && !report.refitted.is_empty() {
        println!("Re-run with --write to store the re-fits in {}", overrides_path.display());
    }

    let mut moved = Vec::new();
    if let Some(dir) = export_dir {
        let schema = load_schema(schema_path)?;
        let options = DataExportOptions { version: Some(version.clone()), ..Default::default() };
        let folder = options.folder_name(&version);
        drive_export(DataKind::Semantic, files, schema, game, dir.clone(), options)?;
        let earlier = std::fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok())
                    .filter(|e| e.path().is_dir())
                    .filter_map(|e| e.file_name().to_str().map(str::to_string))
                    .filter(|v| crate::dat::table_store::compare_versions(game, v, &version).is_lt())
                    .max_by(|a, b| crate::dat::table_store::compare_versions(game, a, b))
            })
            .ok()
            .flatten();
        match earlier {
            None => println!("No earlier patch's export in {} to compare with", dir.display()),
            Some(earlier) => {
                moved = crate::patch_check::compare_exports(&dir.join(&earlier), &dir.join(&folder));
                match moved.is_empty() {
                    true => println!("Every export file is within 50% of its size in {}", earlier),
                    false => {
                        println!("{} export file(s) changed size far more than a patch should, against {}:", moved.len(), earlier);
                        for change in &moved {
                            match change.after {
                                Some(after) => println!("  {}  {} → {} bytes", change.file, change.before, after),
                                None => println!("  {}  {} bytes → missing", change.file, change.before),
                            }
                        }
                    }
                }
            }
        }
    }

    if strict && (!report.is_clean() || !moved.is_empty()) {
        return Err("patch-check: something still needs a hand (see above)".to_string());
    }
    Ok(())
}

/// Tables a `refit --save` wrote, read back as the older patch.
struct SavedTables(std::path::PathBuf);

impl crate::dat::relational::FileSource for SavedTables {
    fn fetch(&self, path: &str) -> Option<Vec<u8>> {
        let name = path.rsplit('/').next()?.to_ascii_lowercase();
        std::fs::read(self.0.join(name)).ok()
    }
}

/// The stats a character sheet shows, in its order.
const SHEET: [&str; 18] = [
    "strength",
    "dexterity",
    "intelligence",
    "maximum_life",
    "maximum_mana",
    "maximum_energy_shield",
    "spirit",
    "armour",
    "display_estimated_physical_damage_reduction_%",
    "evasion_rating",
    "fire_damage_resistance_%",
    "cold_damage_resistance_%",
    "lightning_damage_resistance_%",
    "chaos_damage_resistance_%",
    "block_%",
    "total_life_recovery_per_minute_from_regeneration",
    "total_mana_recovery_per_minute_from_regeneration",
    "main_hand_accuracy_rating",
];

const MONSTER_LEVEL: &str = "character_sheet_monster_level";
/// The stat that puts the character sheet's reference monster at a level other than the character's; the typo is the game's.
const MONSTER_LEVEL_OVERRIDE: &str = "character_sheet_monster_level_oveerride_from_parent";
const ARMOUR_FORMULA: &str = "Armour damage reduction";

/// What an attack's damage is worked out into after each hand's own numbers, in order.
const ATTACK_SHEET: [&str; 4] = [
    "hundred_times_attacks_per_second",
    "hundred_times_average_damage_per_hit",
    "hundred_times_average_damage_per_skill_use",
    "hundred_times_damage_per_second",
];

/// What a spell's damage is worked out into, in order.
const SPELL_SHEET: [&str; 8] = [
    "spell_minimum_total_damage",
    "spell_maximum_total_damage",
    "spell_critical_strike_chance",
    "spell_cast_time_ms",
    "hundred_times_casts_per_second",
    "hundred_times_average_damage_per_hit",
    "hundred_times_average_damage_per_skill_use",
    "hundred_times_damage_per_second",
];

/// What each item holds, as the item code works it out.
fn item_lines(items: &[crate::calc::items::Equipped]) -> Vec<String> {
    let mut lines = Vec::new();
    for item in items {
        lines.push(String::new());
        let slot = item.slot.map_or("?", |s| s.name());
        lines.push(format!("{}: {} ({})", slot, item.name, item.class));
        if let Some(w) = &item.weapon {
            let damage: Vec<String> = ["physical", "fire", "cold", "lightning", "chaos"]
                .iter()
                .zip(w.damage)
                .filter(|(_, (low, high))| *low != 0 || *high != 0)
                .map(|(kind, (low, high))| format!("{} {}-{}", kind, low, high))
                .collect();
            lines.push(format!("    {}; attack time {} ms; crit {:.2}%", if damage.is_empty() { "no damage".to_string() } else { damage.join(", ") }, w.attack_time, w.crit as f64 / 100.0));
        }
        if let Some(d) = &item.defences {
            lines.push(format!("    armour {}, evasion {}, energy shield {}, block {}%", d.armour, d.evasion, d.energy_shield, d.block));
        }
        if item.weapon.is_none() && item.defences.is_none() {
            lines.extend(item.stats.iter().map(|(stat, v, _)| format!("    {} {}", stat, v)));
        }
    }
    lines
}

/// A skill's damage as its calculators work it out: each hand's numbers for an attack, then the sheet and any ailment.
fn skill_lines(engine: &mut crate::calc::Engine<'_, '_>, number: &std::collections::HashMap<&str, u32>, base: &crate::calc::character::BaseStats) -> Vec<String> {
    let Some(skill) = &base.skill else { return Vec::new() };
    let mut lines = Vec::new();
    lines.push(String::new());
    let set = skill.stat_sets.get(skill.stat_set).map_or("?", |s| s.as_str());
    lines.push(format!("{} ({}), stat set {} of {} ({}); types {}", skill.name, skill.granted_effect, skill.stat_set, skill.stat_sets.len(), set, skill.types.join(", ")));
    let sheet: &[&str] = if skill.is_attack() { &ATTACK_SHEET } else { &SPELL_SHEET };
    let hands: Vec<&str> = if skill.is_attack() { ["main_hand", "off_hand"].into_iter().filter(|h| base.values.get(&format!("skill_uses_{}", h)).is_some_and(|v| *v != 0)).collect() } else { vec!["spell"] };
    if skill.is_attack() {
        for hand in &hands {
            let mut value = |stat: String| number.get(stat.as_str()).map_or(0, |n| engine.value(*n) as i64);
            let ranges: Vec<String> = ["total", "physical", "fire", "cold", "lightning", "chaos"]
                .iter()
                .filter_map(|kind| {
                    let (low, high) = (value(format!("{}_minimum_{}_damage", hand, kind)), value(format!("{}_maximum_{}_damage", hand, kind)));
                    (high > 0 || *kind == "total").then(|| format!("{} {}-{}", kind, low, high))
                })
                .collect();
            let hit: Vec<String> = ["min", "mid", "max"].iter().map(|r| value(format!("display_{}_chance_to_hit_%_at_{}_range", hand, r)).to_string()).collect();
            lines.push(format!("    {}: {}", hand.replace('_', " "), ranges.join(", ")));
            lines.push(format!(
                "        crit {:.2}%, crit damage bonus +{}%, attack time {} ms, accuracy {}, hit chance {}% near, {}% mid, {}% far",
                value(format!("{}_critical_strike_chance", hand)) as f64 / 100.0,
                value(format!("{}_critical_hit_damage_bonus", hand)),
                value(format!("{}_attack_duration_ms", hand)),
                value(format!("{}_accuracy_rating", hand)),
                hit[0],
                hit[1],
                hit[2]
            ));
        }
    }
    let ailments: Vec<String> = hands.iter().flat_map(|hand| ["ignite", "bleeding", "poison"].into_iter().flat_map(move |a| ["minimum", "maximum"].map(|end| format!("display_{}_roll_{}_{}_damage_per_minute", end, hand, a)))).collect();
    let width = sheet.iter().map(|s| s.len()).chain(ailments.iter().map(|s| s.len())).max().unwrap_or(0);
    for stat in sheet.iter().filter(|s| number.contains_key(*s)) {
        lines.push(format!("    {:width$}  {}", stat, engine.value(number[stat]), width = width));
    }
    for stat in ailments.iter().filter(|s| number.contains_key(s.as_str())) {
        let v = engine.value(number[stat.as_str()]);
        if v != 0 {
            lines.push(format!("    {:width$}  {}", stat, v, width = width));
        }
    }
    lines
}

/// What a stat's calculator read the last time it ran, and where each base value came from.
fn why_lines(engine: &mut crate::calc::Engine<'_, '_>, number: &std::collections::HashMap<&str, u32>, stats: &[String], base: &crate::calc::character::BaseStats, stat: &str) -> Vec<String> {
    let name = |n: u32| (n as usize).checked_sub(1).and_then(|i| stats.get(i)).map_or("?", |s| s.as_str());
    let mut lines = Vec::new();
    let n = number[stat];
    let v = engine.value(n);
    lines.push(String::new());
    match engine.reads(n) {
        Some(reads) => {
            lines.push(format!("{} = {}, from:", stat, v));
            for read in reads.clone() {
                let source = if engine.is_derived(read) {
                    "derived".to_string()
                } else {
                    base.sources.get(name(read)).map_or("not given".to_string(), |s| s.join(", "))
                };
                let value = engine.value(read);
                if value != 0 || base.values.contains_key(name(read)) {
                    lines.push(format!("    {} = {} ({})", name(read), value, source));
                }
            }
        }
        None => lines.push(format!("{} = {}: not derived; {}", stat, v, base.sources.get(stat).map_or("not given".to_string(), |s| s.join(", ")))),
    }
    lines
}

/// Reads `NAME=V1,V2` into the name and its whole-number values.
fn name_and_values(given: &str, flag: &str) -> Result<(String, Vec<i64>), String> {
    let (name, values) = given.split_once('=').unwrap_or((given, ""));
    let values = values
        .split(',')
        .filter(|v| !v.trim().is_empty())
        .map(|v| v.trim().parse().map_err(|_| format!("{} {}: {} is not a whole number", flag, name, v)))
        .collect::<Result<Vec<i64>, String>>()?;
    Ok((name.trim().to_string(), values))
}

pub fn run_calc(args: &[String]) -> Result<(), String> {
    use crate::calc::character::{self, Build};
    use crate::calc::enemy::{self, EnemySpec};
    use crate::calc::items::{ItemSpec, Slot};
    use crate::calc::minion::{self, MinionSpec};
    use crate::calc::skills::SkillSpec;
    use crate::calc::{Engine, Rule};
    use crate::dat::client_image::Image;
    use crate::dat::exe_formulas;
    use crate::dat::relational::RelationalReader;
    use crate::data_export::source::GameFiles;
    use std::collections::HashMap;
    use std::sync::Arc;

    let (mut ggpk, mut steam, mut schema_path): (Option<String>, Option<String>, Option<String>) = (None, None, None);
    let mut build = Build { level: 1, ..Build::default() };
    let mut enemy = EnemySpec::default();
    let (mut shown, mut why, mut all): (Vec<String>, Vec<String>, bool) = (Vec::new(), Vec::new(), false);
    let (mut squire, mut squire_why, mut summon_level): (Option<MinionSpec>, Vec<String>, Option<i64>) = (None, Vec::new(), None);
    let (mut item_for_squire, mut skill_for_squire) = (false, false);
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let value = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| format!("{} needs a value", arg))
        };
        match arg {
            "--ggpk" => ggpk = Some(value(&mut i)?),
            "--steam" => steam = Some(value(&mut i)?),
            "--schema" => schema_path = Some(value(&mut i)?),
            "--class" => build.class = value(&mut i)?,
            "--level" => build.level = value(&mut i)?.parse().map_err(|_| "--level needs a whole number".to_string())?,
            "--passive" => build.passives.push(value(&mut i)?),
            "--set" => {
                let given = value(&mut i)?;
                let (stat, n) = given.split_once('=').ok_or_else(|| format!("--set needs STAT=N, not {}", given))?;
                build.set.push((stat.trim().to_string(), n.trim().parse().map_err(|_| format!("--set {}: {} is not a whole number", stat, n))?));
            }
            "--item" => {
                let given = value(&mut i)?;
                let (slot, base) = given.split_once('=').ok_or_else(|| format!("--item needs SLOT=BASE, not {}", given))?;
                build.items.push(ItemSpec::new(Slot::parse(slot)?, base.trim()));
                item_for_squire = false;
            }
            "--squire-item" => {
                let given = value(&mut i)?;
                let (slot, base) = given.split_once('=').ok_or_else(|| format!("--squire-item needs SLOT=BASE, not {}", given))?;
                squire.get_or_insert_with(MinionSpec::default).items.push(ItemSpec::new(Slot::parse(slot)?, base.trim()));
                item_for_squire = true;
            }
            "--quality" | "--mod" | "--item-stat" | "--no-implicits" => {
                let flag = arg;
                let last = if item_for_squire { squire.as_mut().and_then(|s| s.items.last_mut()) } else { build.items.last_mut() };
                let item = last.ok_or_else(|| format!("{} belongs to an item: give --item or --squire-item first", flag))?;
                match flag {
                    "--quality" => item.quality = value(&mut i)?.parse().map_err(|_| "--quality needs a whole number".to_string())?,
                    "--mod" => item.mods.push(name_and_values(&value(&mut i)?, flag)?),
                    "--item-stat" => {
                        let (stat, values) = name_and_values(&value(&mut i)?, flag)?;
                        item.stats.push((stat, values.first().copied().ok_or("--item-stat needs STAT=N")?));
                    }
                    _ => item.no_implicits = true,
                }
            }
            "--skill" => {
                build.skill = Some(SkillSpec { gem: value(&mut i)?, level: 1, ..SkillSpec::default() });
                skill_for_squire = false;
            }
            "--squire-skill" => {
                squire.get_or_insert_with(MinionSpec::default).skill = Some(SkillSpec { gem: value(&mut i)?, level: 1, ..SkillSpec::default() });
                skill_for_squire = true;
            }
            "--gem-level" | "--gem-quality" | "--stat-set" | "--support" => {
                let flag = arg;
                let last = if skill_for_squire { squire.as_mut().and_then(|s| s.skill.as_mut()) } else { build.skill.as_mut() };
                let skill = last.ok_or_else(|| format!("{} belongs to a skill: give --skill or --squire-skill first", flag))?;
                let given = value(&mut i)?;
                let number = |s: &str| s.trim().parse::<i64>().map_err(|_| format!("{} needs a whole number, not {}", flag, s));
                match flag {
                    "--gem-level" => skill.level = number(&given)?,
                    "--gem-quality" => skill.quality = number(&given)?,
                    "--stat-set" => {
                        let idx = number(&given)?;
                        if idx < 0 {
                            return Err(format!("--stat-set needs a non-negative whole number, not {}", given));
                        }
                        skill.stat_set = Some(idx as usize);
                    }
                    _ => {
                        let (name, level) = given.rsplit_once('=').map_or(Ok((given.as_str(), 1)), |(n, l)| number(l).map(|l| (n, l)))?;
                        skill.supports.push((name.trim().to_string(), level));
                    }
                }
            }
            "--enemy-level" => enemy.level = Some(value(&mut i)?.parse().map_err(|_| "--enemy-level needs a whole number".to_string())?),
            "--area-level" => build.area_level = Some(value(&mut i)?.parse().map_err(|_| "--area-level needs a whole number".to_string())?),
            "--enemy-stat" => {
                let (stat, values) = name_and_values(&value(&mut i)?, arg)?;
                enemy.stats.push((stat, values.first().copied().ok_or("--enemy-stat needs STAT=N")?));
            }
            "--squire" => {
                squire.get_or_insert_with(MinionSpec::default);
            }
            "--squire-stat" => {
                let (stat, values) = name_and_values(&value(&mut i)?, arg)?;
                squire.get_or_insert_with(MinionSpec::default).stats.push((stat, values.first().copied().ok_or("--squire-stat needs STAT=N")?));
            }
            "--summon-level" => {
                summon_level = Some(value(&mut i)?.parse().map_err(|_| "--summon-level needs a whole number".to_string())?);
                squire.get_or_insert_with(MinionSpec::default);
            }
            "--squire-why" => {
                squire_why.push(value(&mut i)?);
                squire.get_or_insert_with(MinionSpec::default);
            }
            "--stat" => shown.push(value(&mut i)?),
            "--why" => why.push(value(&mut i)?),
            "--all" => all = true,
            "--poe2" => {}
            "--poe1" => return Err("calc reads the PoE 2 client only: PoE 1's calculators read their stats another way".to_string()),
            "-h" | "--help" => {
                println!("{}", USAGE);
                return Ok(());
            }
            other => return Err(format!("Unknown option {}\n\n{}", other, USAGE)),
        }
        i += 1;
    }
    if build.class.is_empty() {
        return Err(format!("calc needs --class\n\n{}", USAGE));
    }

    let settings = AppSettings::load();
    let schema = load_schema(schema_path.or_else(|| settings.schema_local_path.clone()))?;
    let ggpk = ggpk.or_else(|| if steam.is_some() { None } else { settings.ggpk_path_for(Game::Poe2).cloned() });
    let steam = steam.or_else(|| if ggpk.is_some() { None } else { settings.steam_path_for(Game::Poe2).cloned() });
    let game = resolve_game(Some(Game::Poe2), ggpk.as_deref(), steam.as_deref(), None);
    if !game.is_poe2() {
        return Err("calc reads the PoE 2 client only".to_string());
    }
    let patch = install_root(ggpk.as_deref(), steam.as_deref()).as_deref().and_then(crate::data_export::detect_version);
    let (reader, steam_loader, index) = open_source(ggpk, steam, None, game)?;
    let files = GameFiles::new(reader, Arc::new(index), steam_loader, None);
    keep_tables(&files, game, patch.as_deref());

    let tables = RelationalReader::new(&files, &schema, true);
    let ids = |name: &str| tables.table(name).map(|t| t.rows().map(|r| r.id().to_string()).collect::<Vec<_>>()).ok_or_else(|| format!("no {} table", name));
    let stats = ids("Stats")?;
    let constants_table = tables.table("GameConstants").ok_or("no GameConstants table")?;
    let constant_ids: Vec<String> = constants_table.rows().map(|r| r.id().to_string()).collect();
    let constants: HashMap<String, (i64, i64)> = constants_table.rows().map(|r| (r.id().to_string(), (r.int("Value"), r.int("Divisor")))).collect();
    let ot = crate::dat::relational::FileSource::fetch(&files, character::CHARACTER_OT).ok_or_else(|| format!("no {} in the install", character::CHARACTER_OT))?;
    if let Some(level) = enemy.level {
        build.set.push((MONSTER_LEVEL_OVERRIDE.to_string(), level));
    }
    build.area_level = build.area_level.or(enemy.level).or(Some(build.level.min(82) as i64));
    let character_ot = crate::parsers::utils::decode_text_lossy(&ot);
    let base = character::base_stats(&tables, &character_ot, &build)?;
    let squire = match &squire {
        Some(spec) => {
            let summon = SkillSpec { gem: minion::SUMMON_SQUIRE.to_string(), level: summon_level.unwrap_or(1), ..SkillSpec::default() };
            let owner = character::base_stats(&tables, &character_ot, &Build { skill: Some(summon), ..build.clone() })?;
            let squire = minion::squire(&tables, &files, build.level as i64, spec)?;
            let passed = minion::passed_on(&tables, minion::SQUIRE_TYPE, squire.companion);
            let granted = owner.skill.as_ref().map(|s| minion::granted(&tables, s)).unwrap_or_default();
            Some((owner, squire, passed, granted))
        }
        None => None,
    };
    let monster_ot = crate::dat::relational::FileSource::fetch(&files, enemy::MONSTER_OT).map(|b| crate::parsers::utils::decode_text_lossy(&b));
    let number: HashMap<&str, u32> = stats.iter().enumerate().map(|(i, id)| (id.as_str(), i as u32 + 1)).collect();
    let unknown: Vec<&String> = base.values.keys().filter(|k| !number.contains_key(k.as_str())).collect();
    for stat in shown.iter().chain(&why).chain(&squire_why) {
        if !number.contains_key(stat.as_str()) {
            return Err(format!("no stat {:?} in Stats", stat));
        }
    }
    let inputs: HashMap<u32, i32> = base.values.iter().filter_map(|(k, v)| Some((*number.get(k.as_str())?, *v as i32))).collect();
    let client = crate::dat::exe_layout::ClientFile::new(&files);
    let exe = client.bytes()?;

    let started = std::time::Instant::now();
    let image = Image::parse(exe)?;
    let anchors = exe_formulas::anchors(&image, &constant_ids, &stats)?;
    let (table_calls, table_paths) = crate::calc::table_calls(&image, &anchors);
    let (served, table_notes) = crate::calc::load_tables(&files, &table_paths);
    let (rules, mut rule_notes) = crate::calc::rules::table_rules(&image, &anchors.calculators, &number, &tables);
    let (enemy_rules, _) = crate::calc::rules::table_rules(&image, &anchors.calculators, &number, &tables);
    let squire_rules = squire.as_ref().map(|_| {
        let rules = || crate::calc::rules::table_rules(&image, &anchors.calculators, &number, &tables).0;
        (rules(), rules())
    });
    if table_calls.is_none() {
        rule_notes.push("the client's table calls were not found, so calculators that read a table stop".to_string());
    }
    rule_notes.extend(table_notes);
    let pinned = |given: &[(String, i64)]| -> Vec<(u32, i32)> {
        given.iter().filter_map(|(s, v)| number.get(s.as_str()).filter(|n| anchors.calculators.contains_key(n)).map(|n| (*n, *v as i32))).collect()
    };
    let (pinned_character, pinned_enemy) = (pinned(&build.set), pinned(&enemy.stats));
    let armour_at = match (&base.skill, &monster_ot) {
        (Some(_), Some(_)) => {
            let formulas = match patch.as_deref() {
                Some(version) => exe_formulas::for_patch(&client, &schema, game, version),
                None => exe_formulas::read_from(&client, &schema, game),
            };
            formulas.ok().and_then(|f| f.formula(ARMOUR_FORMULA).and_then(|f| f.at))
        }
        _ => None,
    };
    let report = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn_scoped(scope, || -> Result<Vec<String>, String> {
                let mut engine = Engine::new(&image, &anchors, &constants)?;
                if let Some(calls) = table_calls {
                    engine.serve_tables(calls, &served)?;
                }
                for (stat, rule) in rules {
                    engine.rule(stat, rule);
                }
                for &(stat, value) in &pinned_character {
                    engine.rule(stat, Rule { reads: Vec::new(), work: Box::new(move |_| value) });
                }
                engine.set_inputs(inputs.clone());
                let name = |n: u32| (n as usize).checked_sub(1).and_then(|i| stats.get(i)).map_or("?", |s| s.as_str());
                let mut lines = vec![format!("{} level {} in a level {} area on PoE 2 {}", base.class, build.level, build.area_level.unwrap_or(0), patch.as_deref().unwrap_or("(patch unknown)"))];
                lines.push(String::new());
                let wanted: Vec<&str> = SHEET.iter().copied().filter(|s| number.contains_key(s)).chain(shown.iter().map(|s| s.as_str())).collect();
                let width = wanted.iter().map(|s| s.len()).max().unwrap_or(0);
                for stat in wanted {
                    lines.push(format!("    {:width$}  {}", stat, engine.value(number[stat]), width = width));
                }
                lines.extend(item_lines(&base.items));
                lines.extend(skill_lines(&mut engine, &number, &base));
                if let Some(ot) = &monster_ot {
                    let level = enemy.level.unwrap_or_else(|| number.get(MONSTER_LEVEL).map_or(build.level as i64, |&n| engine.value(n) as i64));
                    let (values, _) = enemy::base_stats(ot, level, &enemy);
                    let mut foe = Engine::new(&image, &anchors, &constants)?;
                    if let Some(calls) = table_calls {
                        foe.serve_tables(calls, &served)?;
                    }
                    for (stat, rule) in enemy_rules {
                        foe.rule(stat, rule);
                    }
                    for &(stat, value) in &pinned_enemy {
                        foe.rule(stat, Rule { reads: Vec::new(), work: Box::new(move |_| value) });
                    }
                    foe.set_inputs(values.iter().filter_map(|(k, v)| Some((*number.get(k.as_str())?, *v as i32))).collect());
                    let mut of = |stat: &str| number.get(stat).map_or(0, |n| foe.value(*n) as i64);
                    lines.push(String::new());
                    lines.push(format!("Enemy: a level {} monster ({} with default monster stats)", level, enemy::MONSTER_OT));
                    let width = enemy::SHEET.iter().map(|s| s.len()).max().unwrap_or(0);
                    for stat in enemy::SHEET {
                        lines.push(format!("    {:width$}  {}", stat, of(stat), width = width));
                    }
                    let defences = enemy::Defences {
                        armour: of("armour"),
                        additional_reduction: of("additional_physical_damage_reduction_%_against_hits"),
                        maximum_reduction: of("virtual_maximum_physical_damage_reduction_%"),
                        resistances: ["fire", "cold", "lightning", "chaos"].map(|t| of(&format!("{}_damage_resistance_%", t))),
                    };
                    let foe_evasion = of("evasion_rating");
                    let foe_failures: Vec<String> = foe.failures().iter().map(|(n, why)| format!("{}: {}", name(*n), why)).collect();
                    if let Some(skill) = &base.skill {
                        let attack = skill.is_attack();
                        let prefix = if attack { "main_hand" } else { "spell" };
                        let mut mine = |stat: &str| number.get(stat).map_or(0, |n| engine.value(*n) as i64);
                        let average: Vec<f64> = enemy::DAMAGE_TYPES.iter().map(|t| (mine(&format!("{}_minimum_{}_damage", prefix, t)) + mine(&format!("{}_maximum_{}_damage", prefix, t))) as f64 / 2.0).collect();
                        let total: f64 = average.iter().sum();
                        let penetration = ["fire", "cold", "lightning", "chaos"].map(|t| {
                            if attack { mine(&format!("main_hand_attack_damage_penetrates_{}_resist_%", t)) } else { mine(&format!("reduce_enemy_{}_resistance_%", t)) }
                        });
                        if total > 0.0 {
                            let kept = enemy::mitigation(&image, armour_at, &defences, average[0].round() as i64, penetration);
                            let factor: f64 = average.iter().zip(kept.kept).map(|(a, k)| a * k).sum::<f64>() / total;
                            let hit_chance = if attack { mine("display_main_hand_chance_to_hit_%_at_min_range") as f64 / 100.0 } else { 1.0 };
                            let reference = mine("character_sheet_reference_evasion");
                            lines.push(String::new());
                            lines.push(format!("{} against this enemy:", skill.name));
                            for (i, t) in enemy::DAMAGE_TYPES.iter().enumerate() {
                                if average[i] > 0.0 {
                                    lines.push(format!("    {} ({:.1} on average): {:.0}% gets through, by {}", t, average[i], kept.kept[i] * 100.0, kept.how[i]));
                                }
                            }
                            if attack {
                                let against = if reference == foe_evasion { format!("its {} evasion", foe_evasion) } else { format!("the reference monster's {} evasion, not this one's {}", reference, foe_evasion) };
                                lines.push(format!("    hit chance {:.0}%, the character sheet's figure against {}", hit_chance * 100.0, against));
                            }
                            let per_hit = mine("hundred_times_average_damage_per_hit") as f64 / 100.0;
                            lines.push(format!("    average hit {:.1}, after defences and hit chance {:.1}", per_hit, per_hit * factor * hit_chance));
                            let dps = mine("hundred_times_damage_per_second") as f64 / 100.0;
                            if dps > 0.0 {
                                lines.push(format!("    damage per second {:.1}, after defences and hit chance {:.1}", dps, dps * factor * hit_chance));
                            }
                        }
                    }
                    if !foe_failures.is_empty() {
                        lines.push(format!("    {} of the enemy's calculators stopped and count as 0:", foe_failures.len()));
                        lines.extend(foe_failures.iter().take(5).map(|f| format!("        {}", f)));
                    }
                }
                if let (Some((owner_base, squire, passed, granted)), Some((owner_rules, squire_rules))) = (&squire, squire_rules) {
                    let inputs_of = |values: &std::collections::BTreeMap<String, i64>| -> HashMap<u32, i32> { values.iter().filter_map(|(k, v)| Some((*number.get(k.as_str())?, *v as i32))).collect() };
                    let mut owner = Engine::new(&image, &anchors, &constants)?;
                    let mut minion = Engine::new(&image, &anchors, &constants)?;
                    if let Some(calls) = table_calls {
                        owner.serve_tables(calls, &served)?;
                        minion.serve_tables(calls, &served)?;
                    }
                    for (stat, rule) in owner_rules {
                        owner.rule(stat, rule);
                    }
                    for &(stat, value) in &pinned_character {
                        owner.rule(stat, Rule { reads: Vec::new(), work: Box::new(move |_| value) });
                    }
                    for (stat, rule) in squire_rules {
                        minion.rule(stat, rule);
                    }
                    owner.set_inputs(inputs_of(&owner_base.values));
                    let mut squire_base = squire.base.clone();
                    for (stat, value, source) in granted {
                        squire_base.add(stat, *value, &format!("{}, granted to the minion", source));
                    }
                    let mut reached = Vec::new();
                    for (from, to) in passed {
                        let Some(&n) = number.get(from.as_str()) else { continue };
                        let v = owner.value(n) as i64;
                        if v == 0 {
                            continue;
                        }
                        for stat in to {
                            squire_base.add(stat, v, &format!("its owner's {}", from));
                        }
                        reached.push(format!("{} {} as {}", from, v, to.join(", ")));
                    }
                    minion.set_inputs(inputs_of(&squire_base.values));
                    lines.push(String::new());
                    let summon = match summon_level {
                        Some(level) => format!("Summon Squire level {}", level),
                        None => "Summon Squire level 1, since the tables do not say what level Esteemed Mentor grants it at: give --summon-level".to_string(),
                    };
                    lines.push(format!("{} level {} ({}), from {}", squire_base.class, squire_base.values.get("level").copied().unwrap_or(0), squire.variety, summon));
                    let width = SHEET.iter().map(|s| s.len()).max().unwrap_or(0);
                    for stat in SHEET.iter().filter(|s| number.contains_key(*s)) {
                        lines.push(format!("    {:width$}  {}", stat, minion.value(number[stat]), width = width));
                    }
                    lines.extend(item_lines(&squire_base.items));
                    lines.extend(skill_lines(&mut minion, &number, &squire_base));
                    lines.push(String::new());
                    lines.push(format!("What its owner passes on (MinionStats), {} stat(s):", reached.len()));
                    lines.extend(reached.iter().map(|r| format!("    {}", r)));
                    lines.push(format!("What Summon Squire grants the Squire itself, {} stat(s):", granted.len()));
                    lines.extend(granted.iter().map(|(stat, value, _)| format!("    {} {}", stat, value)));
                    for stat in &squire_why {
                        lines.extend(why_lines(&mut minion, &number, &stats, &squire_base, stat));
                    }
                    let notes: Vec<&String> = squire_base.notes.iter().collect();
                    if !notes.is_empty() {
                        lines.push(String::new());
                        lines.extend(notes.iter().map(|n| format!("Squire: {}", n)));
                    }
                    let failures: Vec<String> = minion.failures().iter().chain(owner.failures()).map(|(n, why)| format!("{}: {}", name(*n), why)).collect();
                    if !failures.is_empty() {
                        lines.push(format!("{} of the Squire's and its owner's calculators stopped and count as 0:", failures.len()));
                        lines.extend(failures.iter().take(5).map(|f| format!("    {}", f)));
                    }
                }
                if all {
                    let mut derived: Vec<u32> = engine.derived().collect();
                    derived.sort_by_key(|n| name(*n));
                    lines.push(String::new());
                    lines.push("Every derived stat that is not 0:".to_string());
                    for n in derived {
                        let v = engine.value(n);
                        if v != 0 {
                            lines.push(format!("    {}  {}", name(n), v));
                        }
                    }
                }
                for stat in &why {
                    lines.extend(why_lines(&mut engine, &number, &stats, &base, stat));
                }
                let failures = engine.failures();
                if !failures.is_empty() {
                    lines.push(String::new());
                    lines.push(format!("{} calculator(s) stopped and count as 0:", failures.len()));
                    for (n, why) in failures.iter().take(5) {
                        lines.push(format!("    {}: {}", name(*n), why));
                    }
                }
                Ok(lines)
            })
            .map_err(|e| e.to_string())?
            .join()
            .map_err(|_| "the calculation thread panicked".to_string())?
    })?;
    for line in report {
        println!("{}", line);
    }
    if !unknown.is_empty() {
        println!("\nNot in Stats, so left out: {}", unknown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "));
    }
    for note in &base.notes {
        println!("{}", note);
    }
    for note in rule_notes {
        println!("{}", note);
    }
    println!("\nWorked out in {:.1?}", started.elapsed());
    Ok(())
}

pub fn run_formulas(args: &[String]) -> Result<(), String> {
    use crate::dat::exe_formulas;
    use crate::data_export::source::GameFiles;
    use std::sync::Arc;

    let mut ggpk: Option<String> = None;
    let mut steam: Option<String> = None;
    let mut schema_path: Option<String> = None;
    let mut requested_game: Option<Game> = None;
    let mut stat: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let value = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| format!("{} needs a value", arg))
        };
        match arg {
            "--ggpk" => ggpk = Some(value(&mut i)?),
            "--steam" => steam = Some(value(&mut i)?),
            "--schema" => schema_path = Some(value(&mut i)?),
            "--stat" => stat = Some(value(&mut i)?),
            "--poe1" => requested_game = Some(Game::Poe1),
            "--poe2" => requested_game = Some(Game::Poe2),
            "-h" | "--help" => {
                println!("{}", USAGE);
                return Ok(());
            }
            other => return Err(format!("Unknown option {}\n\n{}", other, USAGE)),
        }
        i += 1;
    }

    let settings = AppSettings::load();
    let schema = load_schema(schema_path.or_else(|| settings.schema_local_path.clone()))?;
    let defaults = requested_game.unwrap_or_default();
    let ggpk = ggpk.or_else(|| if steam.is_some() { None } else { settings.ggpk_path_for(defaults).cloned() });
    let steam = steam.or_else(|| if ggpk.is_some() { None } else { settings.steam_path_for(defaults).cloned() });
    let game = resolve_game(requested_game, ggpk.as_deref(), steam.as_deref(), None);
    let patch = install_root(ggpk.as_deref(), steam.as_deref()).as_deref().and_then(crate::data_export::detect_version);
    let (reader, steam_loader, index) = open_source(ggpk, steam, None, game)?;
    let files = GameFiles::new(reader, Arc::new(index), steam_loader, None);
    keep_tables(&files, game, patch.as_deref());

    let found = exe_formulas::read_from(&crate::dat::exe_layout::ClientFile::new(&files), &schema, game)?;
    println!("{} {}: {} derived stats, {} GameConstants located", game.label(), patch.as_deref().unwrap_or("(patch unknown)"), found.derived.len(), found.constants);
    for f in &found.formulas {
        println!("\n{}", f.name);
        match &f.problem {
            Some(problem) => println!("    Not read: {}", problem),
            None => {
                println!("    {}", f.text());
                let cases: Vec<String> = f.cases.iter().map(|(when, value)| format!("with {}: {}", when, value)).collect();
                let cases = if cases.is_empty() { String::new() } else { format!("; {}", cases.join("; ")) };
                println!("    Checked on {} inputs, at RVA {:#x}{}", f.checked, f.at.unwrap_or(0), cases);
            }
        }
    }
    if let Some(text) = stat {
        let matches: Vec<_> = found.derived.iter().filter(|(id, _)| id.contains(&text)).collect();
        println!("\n{} derived stat(s) matching {:?}", matches.len(), text);
        for (id, calc) in matches {
            println!("    {} (RVA {:#x})", id, calc.at);
            if !calc.reads.is_empty() {
                println!("        reads {}", calc.reads.join(", "));
            }
            if !calc.constants.is_empty() {
                println!("        constants {}", calc.constants.join(", "));
            }
            if !calc.literals.is_empty() {
                println!("        numbers {}", calc.literals.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", "));
            }
        }
    }
    let Some(version) = patch else { return Ok(()) };
    match crate::dat::table_store::previous(game, &version).and_then(|old| exe_formulas::kept(game, &old).map(|f| (old, f))) {
        Some((old, before)) => {
            let moved = exe_formulas::changes(&before, &found);
            println!("\nSince {}: {}", old, if moved.is_empty() { "no change" } else { "" });
            for line in moved {
                println!("    {}", line);
            }
        }
        None => println!("\nNo earlier patch's formulas are kept to compare with"),
    }
    match exe_formulas::keep(game, &version, &found) {
        Ok(path) => println!("Kept in {}", path.display()),
        Err(e) => println!("Could not keep the formulas: {}", e),
    }
    Ok(())
}

/// Parses `lint` arguments: checks the schema's own claims against the game
/// files and reports the ones the data contradicts.
pub fn run_lint(args: &[String]) -> Result<(), String> {
    use crate::data_export::source::GameFiles;
    use crate::dat::relational::FileSource;
    use std::collections::HashMap;
    use std::sync::Arc;

    let mut ggpk: Option<String> = None;
    let mut steam: Option<String> = None;
    let mut schema_path: Option<String> = None;
    let mut requested_game: Option<Game> = None;
    let mut suggest = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let value = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| format!("{} needs a value", arg))
        };
        match arg {
            "--ggpk" => ggpk = Some(value(&mut i)?),
            "--steam" => steam = Some(value(&mut i)?),
            "--schema" => schema_path = Some(value(&mut i)?),
            "--poe1" => requested_game = Some(Game::Poe1),
            "--poe2" => requested_game = Some(Game::Poe2),
            "--suggest" => suggest = true,
            "-h" | "--help" => {
                println!("{}", USAGE);
                return Ok(());
            }
            other => return Err(format!("Unknown option {}\n\n{}", other, USAGE)),
        }
        i += 1;
    }

    let settings = AppSettings::load();
    let schema = load_schema(schema_path.or_else(|| settings.schema_local_path.clone()))?;
    let defaults = requested_game.unwrap_or_default();
    let ggpk = ggpk.or_else(|| if steam.is_some() { None } else { settings.ggpk_path_for(defaults).cloned() });
    let steam = steam.or_else(|| if ggpk.is_some() { None } else { settings.steam_path_for(defaults).cloned() });
    let game = resolve_game(requested_game, ggpk.as_deref(), steam.as_deref(), None);
    let (is_poe2, dir) = (game.is_poe2(), crate::dat::table_store::table_dir(game));
    let patch = install_root(ggpk.as_deref(), steam.as_deref()).as_deref().and_then(crate::data_export::detect_version);
    let (reader, steam_loader, index) = open_source(ggpk, steam, None, game)?;
    let files = GameFiles::new(reader, Arc::new(index), steam_loader, None);
    keep_tables(&files, game, patch.as_deref());
    let client = patch.as_deref().map(|v| crate::dat::exe_layout::for_patch(&files, game, v));

    // Every base-language table, read once and kept for the row counts that
    // the reference checks measure against.
    let mut readers: Vec<(String, crate::dat::reader::DatReader)> = Vec::new();
    let mut row_counts: HashMap<String, u32> = HashMap::new();
    for path in files.list_dir(dir) {
        let lower = path.to_ascii_lowercase();
        let Some(rest) = lower.strip_prefix(dir) else { continue };
        if rest.contains('/') || !rest.ends_with(".datc64") {
            continue;
        }
        let Some(bytes) = files.fetch(&lower) else { continue };
        let Ok(dat) = crate::dat::reader::DatReader::new(bytes, &lower) else { continue };
        let name = rest.trim_end_matches(".datc64").to_string();
        row_counts.insert(name.clone(), dat.row_count);
        readers.push((name, dat));
    }
    readers.sort_by(|a, b| a.0.cmp(&b.0));
    println!("Checking {} {} tables", readers.len(), game.label());

    let mut findings = Vec::new();
    let mut disputed: Vec<(String, Vec<String>)> = Vec::new();
    let mut skipped = 0;
    for (name, dat) in &readers {
        let Some(def) = schema.find_table(name, is_poe2) else { continue };
        // A schema that no longer fits the file misreads every column past the
        // drift, which would bury the real findings in noise.
        if crate::dat::analysis::check_fit(dat, def, 40).is_broken() {
            skipped += 1;
            continue;
        }
        findings.extend(crate::dat::analysis::lint_table(dat, def, &schema, &row_counts, is_poe2, 60));
        if let Some(Ok(client)) = &client {
            let layout = client.find(&def.name).filter(|l| dat.row_count > 0 && dat.row_length == Some(l.row_size));
            if let Some(found) = layout.map(|l| client.disagreements(def, l)).filter(|found| !found.is_empty()) {
                disputed.push((def.name.clone(), found));
            }
        }
    }
    if suggest {
        use crate::dat::analysis::{foreign_key_stats, has_unresolved_foreign, is_foreign, rank_targets, TableStats};
        let tables: Vec<TableStats> = readers
            .iter()
            .map(|(n, d)| TableStats { path: format!("{}{}.datc64", dir, n), row_count: d.row_count })
            .collect();
        let mut lines: Vec<(f32, String)> = Vec::new();
        for (name, dat) in &readers {
            let Some(def) = schema.find_table(name, is_poe2) else { continue };
            if dat.row_count == 0 || !has_unresolved_foreign(def) || crate::dat::analysis::check_fit(dat, def, 40).is_broken() {
                continue;
            }
            let path = format!("{}{}.datc64", dir, name);
            let stats = foreign_key_stats(dat, def);
            for (ci, col) in def.columns.iter().enumerate() {
                if !is_foreign(col) || col.references.is_some() {
                    continue;
                }
                let Some(st) = stats[ci] else { continue };
                if st.non_null == 0 {
                    continue;
                }
                let ranked = rank_targets(&st, &tables, dir.trim_end_matches('/'), "datc64", &path, 8, col.name.as_deref());
                let Some(best) = ranked.first() else { continue };
                let candidates: Vec<String> =
                    ranked.iter().map(|c| format!("{} ({} rows, fit {:.2})", c.stem, c.row_count, c.fit)).collect();
                lines.push((
                    best.fit,
                    format!(
                        "{:>3.0}%  {}.{}  {} values, {} distinct, max {} => {}",
                        best.fit * 100.0,
                        def.name,
                        col.name.clone().unwrap_or_else(|| format!("column {}", ci)),
                        st.non_null,
                        st.distinct,
                        st.max_index,
                        candidates.join(" | ")
                    ),
                ));
            }
        }
        lines.sort_by(|a, b| b.0.total_cmp(&a.0));
        println!("\n{} untargeted foreignrow column(s) hold values; tightest-fitting tables by row count:\n", lines.len());
        for (_, line) in &lines {
            println!("{}", line);
        }
    }

    findings.sort_by(|a, b| {
        (b.violations * 100 / b.sampled.max(1))
            .cmp(&(a.violations * 100 / a.sampled.max(1)))
            .then(b.violations.cmp(&a.violations))
    });

    if skipped > 0 {
        println!("Skipped {} table(s) whose layout no longer matches the schema (see `refit`)", skipped);
    }
    match findings.is_empty() {
        true => println!("\nNothing to report: every reference and enum index the schema declares holds up."),
        false => {
            println!("\n{} finding(s):\n", findings.len());
            for f in &findings {
                println!(
                    "{:>3}% ({}/{})  {}.{}  {}\n      {}",
                    f.violations * 100 / f.sampled.max(1),
                    f.violations,
                    f.sampled,
                    f.table,
                    f.column,
                    f.kind,
                    f.detail
                );
            }
        }
    }
    match &client {
        None => println!("\nThe install's log names no patch, so the game client's layouts were not read."),
        Some(Err(why)) => println!("\nNo table layouts from the game client: {}", why),
        Some(Ok(_)) if disputed.is_empty() => println!("\nThe game client reads every table the way the schema describes it."),
        Some(Ok(_)) => {
            println!("\n{} table(s) the game client reads differently:\n", disputed.len());
            for (name, found) in &disputed {
                println!("  {}", name);
                for line in found {
                    println!("      {}", line);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ggpk_name(name: &str) -> (u32, Vec<u8>) {
        let units: Vec<u16> = name.encode_utf16().chain([0]).collect();
        (units.len() as u32, units.iter().flat_map(|u| u.to_le_bytes()).collect())
    }

    fn ggpk_file(name: &str, data: &[u8]) -> Vec<u8> {
        let (chars, name) = ggpk_name(name);
        let len = (8 + 4 + 32 + name.len() + data.len()) as u32;
        [&len.to_le_bytes()[..], b"FILE", &chars.to_le_bytes(), &[0; 32], &name, data].concat()
    }

    fn ggpk_dir(name: &str, children: &[u64]) -> Vec<u8> {
        let (chars, name) = ggpk_name(name);
        let len = (8 + 4 + 4 + 32 + name.len() + 12 * children.len()) as u32;
        let entries: Vec<u8> = children.iter().flat_map(|o| [&0u32.to_le_bytes()[..], &o.to_le_bytes()].concat()).collect();
        [&len.to_le_bytes()[..], b"PDIR", &chars.to_le_bytes(), &(children.len() as u32).to_le_bytes(), &[0; 32], &name, &entries].concat()
    }

    /// A GGPK laid out the way PoE 1 shipped before bundles: every file a record of its own.
    fn pre_bundle_ggpk() -> Vec<u8> {
        let mut body = Vec::new();
        let mut place = |record: Vec<u8>| {
            let at = 28 + body.len() as u64;
            body.extend(record);
            at
        };
        let mods = place(ggpk_file("Mods.dat", b"rows"));
        let dds = place(ggpk_file("x.dds", b"DDS "));
        let readme = place(ggpk_file("README.txt", b"hi"));
        let data = place(ggpk_dir("Data", &[mods]));
        let art = place(ggpk_dir("Art", &[dds]));
        let root = place(ggpk_dir("", &[data, art, readme]));
        [&28u32.to_le_bytes()[..], b"GGPK", &3u32.to_le_bytes(), &root.to_le_bytes(), &0u64.to_le_bytes(), &body].concat()
    }

    #[test]
    fn opens_a_ggpk_with_no_bundles() {
        let path = std::env::temp_dir().join(format!("ggpk-explorer-pre-bundle-{}.ggpk", std::process::id()));
        std::fs::write(&path, pre_bundle_ggpk()).unwrap();
        let (reader, _, index) = open_source(Some(path.to_string_lossy().into_owned()), None, None, Game::Poe1).unwrap();
        assert!(index.is_pre_bundle());
        let files = crate::data_export::source::GameFiles::new(reader, std::sync::Arc::new(index), None, None);
        assert_eq!(files.list_dir(""), vec!["Art/x.dds", "Data/Mods.dat", "README.txt"]);
        assert_eq!(crate::dat::relational::FileSource::fetch(&files, "data/mods.dat"), Some(b"rows".to_vec()));
        drop(files);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn cat_decodes_text_and_passes_binary_through() {
        let utf16: Vec<u8> = "version 5".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(&*cat_bytes(&utf16), b"version 5");
        let dds = [0x44, 0x44, 0x53, 0x20, 0x7C, 0x00, 0x00, 0x00, 0x07, 0x10, 0x0A, 0x00, 0xFF, 0x80];
        assert_eq!(&*cat_bytes(&dds), &dds);
    }

    #[test]
    fn cdn_version_picks_the_game() {
        assert_eq!(resolve_game(None, None, None, Some("3.29.3.3")), Game::Poe1);
        assert_eq!(resolve_game(None, None, None, Some("4.5.5.4")), Game::Poe2);
        assert_eq!(resolve_game(None, None, None, Some("0.5.5.4")), Game::Poe2);
        assert_eq!(resolve_game(None, None, None, Some("1.0.0.1")), Game::Poe2);
    }

    #[test]
    fn bare_cdn_reads_the_live_patch_before_the_saved_one() {
        let live = || Ok("3.30.0.3".to_string());
        let offline = || Err("no answer".to_string());
        assert_eq!(pick_cdn_version(Some("3.29.3.3".into()), "3.30.0.1.2", live), Ok("3.29.3.3".into()));
        assert_eq!(pick_cdn_version(None, "3.30.0.1.2", live), Ok("3.30.0.3".into()));
        assert_eq!(pick_cdn_version(None, "3.30.0.1.2", offline), Ok("3.30.0.1.2".into()));
        assert_eq!(pick_cdn_version(None, "", offline), Err("no answer".into()));
    }
}
