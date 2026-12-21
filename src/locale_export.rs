//! Per-locale game translation packs for Path of Building Redux:
//! proper nouns from localized DAT tables plus bidirectional stat-line
//! templates from `.csd` stat description files.

use crate::dat::csd::{parse_csd, CsdEntry, CsdFile, CsdSubEntry};
use crate::dat::relational::{FileSource, LoadedTable, RelationalReader};
use crate::dat::schema::Schema;
use crate::data_export::source::GameFiles;
use crate::data_export::DataExportOptions;
use crate::export::ExportStatus;
use crate::pob_export::text::{escape_ggg_string, sanitise_text};
use crate::settings::Game;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::Sender;

#[derive(Debug, Clone, Copy)]
pub struct LocaleSpec {
    pub code: &'static str,
    pub dat_folder: &'static str,
    pub csd_lang: &'static str,
}

pub const LOCALES: [LocaleSpec; 11] = [
    LocaleSpec { code: "de", dat_folder: "german", csd_lang: "German" },
    LocaleSpec { code: "es", dat_folder: "spanish", csd_lang: "Spanish" },
    LocaleSpec { code: "fr", dat_folder: "french", csd_lang: "French" },
    LocaleSpec { code: "ja", dat_folder: "japanese", csd_lang: "Japanese" },
    LocaleSpec { code: "ko", dat_folder: "korean", csd_lang: "Korean" },
    LocaleSpec { code: "pt-BR", dat_folder: "portuguese", csd_lang: "Portuguese" },
    LocaleSpec { code: "ru", dat_folder: "russian", csd_lang: "Russian" },
    LocaleSpec { code: "th", dat_folder: "thai", csd_lang: "Thai" },
    LocaleSpec { code: "tr", dat_folder: "turkish", csd_lang: "Turkish" },
    LocaleSpec { code: "zh-TW", dat_folder: "traditional chinese", csd_lang: "Traditional Chinese" },
    LocaleSpec { code: "zh-CN", dat_folder: "simplified chinese", csd_lang: "Simplified Chinese" },
];

pub fn locale_codes() -> Vec<&'static str> {
    LOCALES.iter().map(|l| l.code).collect()
}

#[derive(Serialize)]
struct KeywordEntry {
    term: String,
    definition: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalePack {
    version: String,
    game: &'static str,
    locale: &'static str,
    has_dat: bool,
    classes: BTreeMap<String, String>,
    item_classes: BTreeMap<String, String>,
    bases: BTreeMap<String, String>,
    uniques: BTreeMap<String, String>,
    gems: BTreeMap<String, String>,
    gem_tags: BTreeMap<String, String>,
    passives: BTreeMap<String, String>,
    passive_flavours: BTreeMap<String, String>,
    descriptions: BTreeMap<String, String>,
    keywords: BTreeMap<String, KeywordEntry>,
    client_strings: BTreeMap<String, String>,
    client_labels: BTreeMap<String, String>,
    stat_exact: BTreeMap<String, String>,
    stat_templates: BTreeMap<String, String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ManifestEntry {
    locale: &'static str,
    has_dat: bool,
    classes: usize,
    bases: usize,
    uniques: usize,
    gems: usize,
    passives: usize,
    keywords: usize,
    client_labels: usize,
    stat_exact: usize,
    stat_templates: usize,
    bytes: usize,
}

#[derive(Serialize)]
struct Manifest {
    version: String,
    game: &'static str,
    compressed: bool,
    locales: Vec<ManifestEntry>,
}

pub fn run(
    files: GameFiles,
    schema: Schema,
    is_poe2: bool,
    out: PathBuf,
    options: DataExportOptions,
    tx: Sender<ExportStatus>,
) {
    let game = Game::from_is_poe2(is_poe2);
    let out = match (&options.version, options.flat) {
        (Some(version), false) => out.join(options.folder_name(version)),
        _ => out,
    };
    if let Err(e) = crate::data_export::create_out_dir(&out) {
        let _ = tx.send(ExportStatus::Error(e));
        return;
    }

    let wanted: HashSet<String> = options.only.iter().map(|s| s.to_ascii_lowercase()).collect();
    let specs: Vec<LocaleSpec> = LOCALES
        .iter()
        .copied()
        .filter(|s| {
            wanted.is_empty()
                || wanted.contains(&s.code.to_ascii_lowercase())
                || wanted.contains(&s.dat_folder.to_ascii_lowercase())
        })
        .collect();
    if specs.is_empty() {
        let _ = tx.send(ExportStatus::Error(format!(
            "No locales matched {:?}. Known locales: {}",
            options.only,
            locale_codes().join(", ")
        )));
        return;
    }

    let rr = RelationalReader::new(&files, &schema, is_poe2);
    let version = options.version.clone().unwrap_or_default();
    let game_id = if is_poe2 { "poe2" } else { "poe1" };

    let _ = tx.send(ExportStatus::Progress {
        current: 0,
        total: specs.len() + 1,
        filename: "parsing stat descriptions".to_string(),
    });
    let csds = load_all_csds(&files, is_poe2);

    let mut manifest_entries = Vec::new();
    let mut written = 0usize;
    for (idx, spec) in specs.iter().enumerate() {
        let _ = tx.send(ExportStatus::Progress {
            current: idx + 1,
            total: specs.len() + 1,
            filename: spec.code.to_string(),
        });
        let pack = build_pack(&rr, &csds, game, game_id, &version, *spec);
        if !pack.has_dat && pack.stat_exact.is_empty() && pack.stat_templates.is_empty() {
            continue;
        }
        let json = match serde_json::to_string(&pack) {
            Ok(s) => s,
            Err(e) => {
                let _ = tx.send(ExportStatus::Error(format!("{}: {}", spec.code, e)));
                return;
            }
        };
        let (file_name, payload) = if options.zst {
            match zstd::bulk::compress(json.as_bytes(), 15) {
                Ok(packed) => (format!("{}.json.zst", spec.code), packed),
                Err(e) => {
                    let _ = tx.send(ExportStatus::Error(format!("{}: {}", spec.code, e)));
                    return;
                }
            }
        } else {
            (format!("{}.json", spec.code), json.into_bytes())
        };
        let dest = out.join(&file_name);
        if let Err(e) = std::fs::write(&dest, &payload) {
            let _ = tx.send(ExportStatus::Error(format!("{}: {}", dest.display(), e)));
            return;
        }
        manifest_entries.push(ManifestEntry {
            locale: spec.code,
            has_dat: pack.has_dat,
            classes: pack.classes.len(),
            bases: pack.bases.len(),
            uniques: pack.uniques.len(),
            gems: pack.gems.len(),
            passives: pack.passives.len(),
            keywords: pack.keywords.len(),
            client_labels: pack.client_labels.len(),
            stat_exact: pack.stat_exact.len(),
            stat_templates: pack.stat_templates.len(),
            bytes: payload.len(),
        });
        written += 1;
    }

    let manifest = Manifest { version, game: game_id, compressed: options.zst, locales: manifest_entries };
    if let Ok(text) = serde_json::to_string_pretty(&manifest) {
        let _ = std::fs::write(out.join("manifest.json"), format!("{text}\n"));
    }

    let _ = tx.send(ExportStatus::Complete {
        count: written,
        errors: 0,
        message: format!("Wrote {} locale packs to {}", written, out.display()),
    });
}

fn description_dir(files: &GameFiles, is_poe2: bool) -> (&'static str, &'static str) {
    const POE1_DIR: &str = "Metadata/StatDescriptions/";
    if is_poe2 {
        ("Data/StatDescriptions/", ".csd")
    } else if files.exists(&format!("{}stat_descriptions.csd", POE1_DIR)) {
        (POE1_DIR, ".csd")
    } else {
        (POE1_DIR, ".txt")
    }
}

fn load_all_csds(files: &GameFiles, is_poe2: bool) -> Vec<CsdFile> {
    let (dir, ext) = description_dir(files, is_poe2);
    let mut paths: Vec<String> = files
        .list_dir(dir)
        .into_iter()
        .filter(|p| p.to_ascii_lowercase().ends_with(ext))
        .collect();
    // Base stat_descriptions first so general wording takes precedence over niche skill overrides.
    paths.sort_by(|a, b| {
        let a_core = a.to_ascii_lowercase().ends_with("/stat_descriptions.csd")
            || a.to_ascii_lowercase().ends_with("/stat_descriptions.txt");
        let b_core = b.to_ascii_lowercase().ends_with("/stat_descriptions.csd")
            || b.to_ascii_lowercase().ends_with("/stat_descriptions.txt");
        b_core.cmp(&a_core).then_with(|| a.cmp(b))
    });
    let mut out = Vec::new();
    for path in paths {
        let Some(bytes) = FileSource::fetch(files, &path) else { continue };
        if let Ok(file) = parse_csd(&bytes, &path) {
            if !file.entries.is_empty() {
                out.push(file);
            }
        }
    }
    out
}

fn build_pack(
    rr: &RelationalReader<'_>,
    csds: &[CsdFile],
    game: Game,
    game_id: &'static str,
    version: &str,
    spec: LocaleSpec,
) -> LocalePack {
    let mut classes = BTreeMap::new();
    let mut item_classes = BTreeMap::new();
    let mut bases = BTreeMap::new();
    let mut uniques = BTreeMap::new();
    let mut gems = BTreeMap::new();
    let mut gem_tags = BTreeMap::new();
    let mut passives = BTreeMap::new();
    let mut passive_flavours = BTreeMap::new();
    let mut descriptions = BTreeMap::new();
    let mut keywords = BTreeMap::new();
    let mut client_strings = BTreeMap::new();
    let mut client_labels = BTreeMap::new();
    let mut client_templates = BTreeMap::new();

    let has_dat = rr.table_lang("BaseItemTypes", spec.dat_folder).is_some();

    if has_dat {
        extract_pairs(rr, "Characters", &["Name"], spec.dat_folder, game, &mut classes);
        extract_pairs(rr, "Ascendancy", &["Name"], spec.dat_folder, game, &mut classes);
        extract_pairs(rr, "ItemClasses", &["Name"], spec.dat_folder, game, &mut item_classes);
        extract_bases_and_gem_bases(rr, spec.dat_folder, game, &mut bases, &mut gems);
        extract_uniques(rr, spec.dat_folder, game, &mut uniques);
        extract_pairs(rr, "ActiveSkills", &["DisplayedName"], spec.dat_folder, game, &mut gems);
        extract_pairs(rr, "GemEffects", &["Name"], spec.dat_folder, game, &mut gems);
        extract_pairs(rr, "GrantedEffectLabels", &["Text"], spec.dat_folder, game, &mut gems);
        extract_pairs(rr, "GrantedEffects", &["Name"], spec.dat_folder, game, &mut gems);
        extract_pairs(rr, "BuffDefinitions", &["Name"], spec.dat_folder, game, &mut gems);
        extract_pairs(rr, "GemTags", &["Name", "Tag"], spec.dat_folder, game, &mut gem_tags);
        extract_pairs(rr, "PassiveSkills", &["Name"], spec.dat_folder, game, &mut passives);
        extract_pairs(rr, "PassiveSkills", &["FlavourText"], spec.dat_folder, game, &mut passive_flavours);
        extract_descriptions(rr, "ActiveSkills", &["Description"], spec.dat_folder, game, &mut descriptions);
        extract_descriptions(rr, "GemEffects", &["SupportText"], spec.dat_folder, game, &mut descriptions);
        extract_descriptions(rr, "SkillGemInfo", &["Description"], spec.dat_folder, game, &mut descriptions);
        extract_descriptions(rr, "FlavourText", &["Text"], spec.dat_folder, game, &mut descriptions);
        extract_keywords(rr, spec.dat_folder, &mut keywords);
        extract_client_strings(
            rr,
            "ClientStrings",
            spec.dat_folder,
            game,
            &mut client_strings,
            &mut client_labels,
            &mut client_templates,
        );
        extract_client_strings(
            rr,
            "ClientStrings2",
            spec.dat_folder,
            game,
            &mut client_strings,
            &mut client_labels,
            &mut client_templates,
        );
        extract_pairs(rr, "CharacterPanelStats", &["Text"], spec.dat_folder, game, &mut client_labels);
        extract_pairs(rr, "AlternateQualityTypes", &["Description"], spec.dat_folder, game, &mut client_labels);
    }

    let (stat_exact, mut stat_templates) = extract_stat_rules(csds, spec.csd_lang, game);
    for (en, loc) in client_templates {
        stat_templates.entry(en).or_insert(loc);
    }

    LocalePack {
        version: version.to_string(),
        game: game_id,
        locale: spec.code,
        has_dat,
        classes,
        item_classes,
        bases,
        uniques,
        gems,
        gem_tags,
        passives,
        passive_flavours,
        descriptions,
        keywords,
        client_strings,
        client_labels,
        stat_exact,
        stat_templates,
    }
}

fn paired_tables(rr: &RelationalReader<'_>, name: &str, folder: &str) -> Option<(Rc<LoadedTable>, Rc<LoadedTable>)> {
    let en = rr.table(name)?;
    let loc = rr.table_lang(name, folder)?;
    if en.len() != loc.len() {
        return None;
    }
    Some((en, loc))
}

fn insert_pair(map: &mut BTreeMap<String, String>, en: &str, loc: &str, game: Game) {
    let en_clean = clean_text(en);
    let loc_clean = clean_text(loc);
    if is_skip(&en_clean) || loc_clean.is_empty() || untranslated(&en_clean, &loc_clean) {
        return;
    }
    map.entry(en_clean.clone()).or_insert_with(|| loc_clean.clone());
    let ascii = sanitise_text(&en_clean, game);
    if ascii != en_clean && !ascii.contains('?') && !ascii.is_empty() {
        map.entry(ascii).or_insert(loc_clean);
    }
}

fn extract_pairs(
    rr: &RelationalReader<'_>,
    table_name: &str,
    columns: &[&str],
    folder: &str,
    game: Game,
    out: &mut BTreeMap<String, String>,
) {
    let Some((en_t, loc_t)) = paired_tables(rr, table_name, folder) else { return };
    let Some(col) = en_t.pick(columns) else { return };
    for (en_row, loc_row) in en_t.rows().zip(loc_t.rows()) {
        insert_pair(out, en_row.str(col), loc_row.str(col), game);
    }
}

fn extract_bases_and_gem_bases(
    rr: &RelationalReader<'_>,
    folder: &str,
    game: Game,
    bases: &mut BTreeMap<String, String>,
    gems: &mut BTreeMap<String, String>,
) {
    let Some((en_t, loc_t)) = paired_tables(rr, "BaseItemTypes", folder) else { return };
    for (en_row, loc_row) in en_t.rows().zip(loc_t.rows()) {
        let id = en_row.id();
        let en = en_row.str("Name");
        let loc = loc_row.str("Name");
        if id.contains("/Gems/") {
            insert_pair(gems, en, loc, game);
        } else {
            insert_pair(bases, en, loc, game);
        }
    }
}

fn extract_uniques(
    rr: &RelationalReader<'_>,
    folder: &str,
    game: Game,
    out: &mut BTreeMap<String, String>,
) {
    let Some((en_words, loc_words)) = paired_tables(rr, "Words", folder) else { return };
    let Some(col) = en_words.pick(&["Text2", "Text"]) else { return };

    // Every unique in UniqueStashLayout, plus Wordlist == 6 (UniqueItem) for unlisted uniques.
    if let Some(layout) = rr.table("UniqueStashLayout") {
        for row in layout.rows() {
            if let Some(idx) = row.key("WordsKey") {
                if let (Some(er), Some(lr)) = (en_words.row(idx), loc_words.row(idx)) {
                    insert_pair(out, er.str(col), lr.str(col), game);
                }
            }
        }
    }
    if let Some(wl_col) = en_words.pick(&["Wordlist", "WordlistsKey"]) {
        for (er, lr) in en_words.rows().zip(loc_words.rows()) {
            if er.int(wl_col) == 6 {
                insert_pair(out, er.str(col), lr.str(col), game);
            }
        }
    }
}

fn extract_keywords(rr: &RelationalReader<'_>, folder: &str, out: &mut BTreeMap<String, KeywordEntry>) {
    let Some(loc_t) = rr.table_lang("KeywordPopups", folder) else { return };
    for row in loc_t.rows() {
        let id = row.id();
        let term = clean_text(row.str("Term"));
        let definition = clean_keyword_def(row.str("Definition"));
        if !id.is_empty() && !term.is_empty() && !definition.is_empty() {
            out.insert(id.to_string(), KeywordEntry { term, definition });
        }
    }
}

fn is_relevant_client_string(id: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "ItemDisplay",
        "ItemPopup",
        "Rarity",
        "GemPopup",
        "CharacterPanel",
        "Modifier",
        "ItemClass",
        "Attribute",
    ];
    const EXACT: &[&str] = &[
        "Corrupted",
        "Unidentified",
        "Mirrored",
        "Split",
        "Quality",
        "Requirements",
        "Level",
        "Sockets",
        "Note",
        "Strength",
        "Dexterity",
        "Intelligence",
        "StrengthShort",
        "DexterityShort",
        "IntelligenceShort",
        "Armour",
        "Evasion",
        "EnergyShield",
        "Spirit",
        "PhysicalDamage",
        "ElementalDamage",
        "ChaosDamage",
        "CriticalStrikeChance",
        "AttacksPerSecond",
        "WeaponRange",
        "ItemLevel",
        "Unmodifiable",
        "FoilUnique",
    ];
    PREFIXES.iter().any(|p| id.starts_with(p)) || EXACT.contains(&id)
}

fn extract_descriptions(
    rr: &RelationalReader<'_>,
    table_name: &str,
    columns: &[&str],
    folder: &str,
    game: Game,
    out: &mut BTreeMap<String, String>,
) {
    let Some((en_t, loc_t)) = paired_tables(rr, table_name, folder) else { return };
    let Some(col) = en_t.pick(columns) else { return };
    for (en_row, loc_row) in en_t.rows().zip(loc_t.rows()) {
        let en = clean_text(en_row.str(col));
        let loc = clean_text(loc_row.str(col));
        if is_skip(&en) || loc.is_empty() || untranslated(&en, &loc) {
            continue;
        }
        insert_pair(out, &en, &loc, game);
        if en.contains('\n') && loc.contains('\n') {
            let en_lines: Vec<&str> = en.split('\n').map(str::trim).filter(|s| !s.is_empty()).collect();
            let loc_lines: Vec<&str> = loc.split('\n').map(str::trim).filter(|s| !s.is_empty()).collect();
            if en_lines.len() == loc_lines.len() {
                for (el, ll) in en_lines.into_iter().zip(loc_lines) {
                    insert_pair(out, el, ll, game);
                }
            }
        }
    }
}

fn extract_client_strings(
    rr: &RelationalReader<'_>,
    table_name: &str,
    folder: &str,
    game: Game,
    by_id: &mut BTreeMap<String, String>,
    by_en: &mut BTreeMap<String, String>,
    templates: &mut BTreeMap<String, String>,
) {
    let Some((en_t, loc_t)) = paired_tables(rr, table_name, folder) else { return };
    let Some(col) = en_t.pick(&["Text"]) else { return };
    // Authoritative item/character/gem UI strings first so they take precedence over generic strings.
    for (er, lr) in en_t.rows().zip(loc_t.rows()) {
        let id = er.id();
        if !is_relevant_client_string(id) {
            continue;
        }
        let en = clean_text(er.str(col));
        let loc = clean_text(lr.str(col));
        if en.is_empty() || loc.is_empty() {
            continue;
        }
        if loc.len() <= 120 {
            by_id.entry(id.to_string()).or_insert_with(|| loc.clone());
        }
        if !en.contains('\n') && !loc.contains('\n') && !untranslated(&en, &loc) {
            if !en.contains('{') && !loc.contains('{') {
                insert_pair(by_en, &en, &loc, game);
            } else if !en.contains("{{") && has_placeholder(&en) && same_placeholder_set(&en, &loc) {
                insert_pair(templates, &en, &loc, game);
            }
        }
    }
    // Second pass: short single-line client strings cover gem tooltip labels, units, and stat names.
    for (er, lr) in en_t.rows().zip(loc_t.rows()) {
        let en = clean_text(er.str(col));
        let loc = clean_text(lr.str(col));
        if en.is_empty() || loc.is_empty() || untranslated(&en, &loc) || en.len() > 80 {
            continue;
        }
        if !en.contains('\n') && !loc.contains('\n') {
            if !en.contains('{') && !loc.contains('{') && en.len() <= 60 {
                insert_pair(by_en, &en, &loc, game);
            } else if !en.contains("{{") && has_placeholder(&en) && same_placeholder_set(&en, &loc) {
                insert_pair(templates, &en, &loc, game);
            }
        }
    }
}

fn extract_stat_rules(
    csds: &[CsdFile],
    csd_lang: &str,
    game: Game,
) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    let mut exact = BTreeMap::new();
    let mut templates = BTreeMap::new();
    let mut single_line_fallbacks: Vec<(String, String)> = Vec::new();

    for file in csds {
        for entry in &file.entries {
            collect_entry_rules(entry, csd_lang, game, &mut exact, &mut templates, &mut single_line_fallbacks);
        }
    }
    for (en_line, loc_line) in single_line_fallbacks {
        insert_stat_pair(&en_line, &loc_line, game, &mut exact, &mut templates);
    }
    (exact, templates)
}

fn collect_entry_rules(
    entry: &CsdEntry,
    csd_lang: &str,
    game: Game,
    exact: &mut BTreeMap<String, String>,
    templates: &mut BTreeMap<String, String>,
    single_line_fallbacks: &mut Vec<(String, String)>,
) {
    let en_subs: Vec<&CsdSubEntry> = entry.descriptions.iter().filter(|s| s.language.is_none()).collect();
    let loc_subs: Vec<&CsdSubEntry> =
        entry.descriptions.iter().filter(|s| s.language.as_deref() == Some(csd_lang)).collect();
    if en_subs.is_empty() || loc_subs.is_empty() {
        return;
    }

    // Group localized entries by operator so repeated operators pair in order.
    let mut loc_by_op: HashMap<&str, Vec<&CsdSubEntry>> = HashMap::new();
    for sub in &loc_subs {
        loc_by_op.entry(sub.operator.as_str()).or_default().push(*sub);
    }
    let mut used_per_op: HashMap<&str, usize> = HashMap::new();

    for (pos, en_sub) in en_subs.iter().enumerate() {
        let loc_sub = loc_by_op
            .get(en_sub.operator.as_str())
            .and_then(|list| {
                let idx = used_per_op.entry(en_sub.operator.as_str()).or_insert(0);
                let hit = list.get(*idx).copied();
                *idx += 1;
                hit
            })
            .or_else(|| (en_subs.len() == loc_subs.len()).then(|| loc_subs[pos]));

        let Some(loc_sub) = loc_sub else { continue };
        let en_tpl = normalize_stat_template(&en_sub.description);
        let loc_tpl = normalize_stat_template(&loc_sub.description);
        if en_tpl.is_empty() || loc_tpl.is_empty() || untranslated(&en_tpl, &loc_tpl) {
            continue;
        }
        insert_stat_pair(&en_tpl, &loc_tpl, game, exact, templates);

        // PoB sometimes splits multi-line stat descriptions into individual tooltip lines.
        if en_tpl.contains('\n') && loc_tpl.contains('\n') {
            let en_lines: Vec<&str> = en_tpl.split('\n').collect();
            let loc_lines: Vec<&str> = loc_tpl.split('\n').collect();
            if en_lines.len() == loc_lines.len() {
                for (el, ll) in en_lines.into_iter().zip(loc_lines) {
                    let el = el.trim();
                    let ll = ll.trim();
                    if !el.is_empty() && !ll.is_empty() && !untranslated(el, ll) && same_placeholder_set(el, ll) {
                        single_line_fallbacks.push((el.to_string(), ll.to_string()));
                    }
                }
            }
        }
    }
}

fn insert_stat_pair(
    en_tpl: &str,
    loc_tpl: &str,
    game: Game,
    exact: &mut BTreeMap<String, String>,
    templates: &mut BTreeMap<String, String>,
) {
    let target = if has_placeholder(en_tpl) { templates } else { exact };
    target.entry(en_tpl.to_string()).or_insert_with(|| loc_tpl.to_string());
    let ascii = sanitise_text(en_tpl, game);
    if ascii != en_tpl && !ascii.contains('?') && !ascii.is_empty() {
        target.entry(ascii).or_insert_with(|| loc_tpl.to_string());
    }
}

fn has_placeholder(s: &str) -> bool {
    let b = s.as_bytes();
    for i in 0..b.len().saturating_sub(2) {
        if b[i] == b'{' && b[i + 1].is_ascii_digit() {
            if let Some(rel) = b[i + 1..].iter().position(|&c| c == b'}') {
                if b[i + 1..i + 1 + rel].iter().all(|c| c.is_ascii_digit()) {
                    return true;
                }
            }
        }
    }
    false
}

fn same_placeholder_set(a: &str, b: &str) -> bool {
    placeholder_indices(a) == placeholder_indices(b)
}

fn placeholder_indices(s: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            if let Some(rel) = bytes[i + 1..].iter().position(|&c| c == b'}') {
                if let Ok(n) = std::str::from_utf8(&bytes[i + 1..i + 1 + rel]).unwrap_or("").parse::<usize>() {
                    out.push(n);
                    i += rel + 2;
                    continue;
                }
            }
        }
        i += 1;
    }
    out.sort_unstable();
    out.dedup();
    out
}

// GGG fills an untranslated line with the English text, sometimes with a full stop added.
fn untranslated(en: &str, loc: &str) -> bool {
    loc == en || loc.strip_suffix('.') == Some(en)
}

fn is_skip(s: &str) -> bool {
    s.is_empty() || s.contains("[DNT") || s.contains("UNUSED") || s.contains("???")
}

/// Strips GGG client markup (`<<...>>`, `<if:..>{..}`, `<tag>{..}`, `[Id|Label]`).
pub fn clean_text(raw: &str) -> String {
    let s = strip_double_angle(raw);
    let s = strip_conditional_markup(&s);
    escape_ggg_string(&s).replace("\r\n", "\n").trim().to_string()
}

/// Cleans a keyword definition while preserving `[Id]` / `[Id|Label]` links.
pub fn clean_keyword_def(raw: &str) -> String {
    let s = strip_double_angle(raw).replace("\r\n", "\n");
    let chars: Vec<char> = s.chars().collect();
    walk_keyword(&chars)
}

fn walk_keyword(chars: &[char]) -> String {
    let mut out = String::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '[' {
            if let Some((id, label, next)) = parse_link(chars, i) {
                match label {
                    Some(l) => {
                        let clean_l = escape_ggg_string(&l);
                        if clean_l != id {
                            out.push_str(&format!("[{}|{}]", id, clean_l));
                        } else {
                            out.push_str(&format!("[{}]", id));
                        }
                    }
                    None => out.push_str(&format!("[{}]", id)),
                }
                i = next;
                continue;
            }
        } else if chars[i] == '<' {
            if let Some((inner, next)) = parse_tagged(chars, i) {
                out.push_str(&walk_keyword(&inner.chars().collect::<Vec<_>>()));
                i = next;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out.trim().to_string()
}

fn parse_link(chars: &[char], start: usize) -> Option<(String, Option<String>, usize)> {
    let mut params = 0usize;
    let mut bar = None;
    for (i, &c) in chars.iter().enumerate().skip(start + 1) {
        match c {
            '<' => params += 1,
            '>' if params > 0 => params -= 1,
            _ if params > 0 => {}
            '[' => return None,
            '|' if bar.is_none() => bar = Some(i),
            ']' => {
                let id_slice = &chars[start + 1..bar.unwrap_or(i)];
                let mut id = String::new();
                let mut p = 0usize;
                for &ch in id_slice {
                    match ch {
                        '<' => p += 1,
                        '>' if p > 0 => p -= 1,
                        ':' if p == 0 => break,
                        _ if p == 0 => id.push(ch),
                        _ => {}
                    }
                }
                if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    return None;
                }
                let label = bar.map(|b| chars[b + 1..i].iter().collect());
                return Some((id, label, i + 1));
            }
            _ => {}
        }
    }
    None
}

fn parse_tagged(chars: &[char], start: usize) -> Option<(String, usize)> {
    let close = chars[start + 1..].iter().position(|&c| c == '>')? + start + 1;
    if close == start + 1 || chars.get(close + 1) != Some(&'{') {
        return None;
    }
    let mut depth = 0usize;
    for (i, &c) in chars.iter().enumerate().skip(close + 1) {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((chars[close + 2..i].iter().collect(), i + 1));
                }
            }
            _ => {}
        }
    }
    None
}

fn strip_double_angle(raw: &str) -> String {
    let mut text = raw.to_string();
    while let Some(start) = text.find("<<") {
        let Some(end) = text[start + 2..].find(">>") else { break };
        text.replace_range(start..start + end + 4, "");
    }
    text
}

/// Keeps the first `<if:...>{...}` branch and drops trailing `<elif:...>{...}` / `<else>{...}` branches.
fn strip_conditional_markup(raw: &str) -> String {
    if !raw.contains("<if:") && !raw.contains("<elif:") && !raw.contains("<else>") {
        return raw.to_string();
    }
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '<' {
            if let Some(gt) = chars[i + 1..].iter().position(|&c| c == '>') {
                let tag: String = chars[i + 1..i + 1 + gt].iter().collect();
                if tag.starts_with("if:") || tag.starts_with("elif:") || tag == "else" {
                    let after = i + 2 + gt;
                    if chars.get(after) == Some(&'{') {
                        if let Some((inner, next)) = parse_tagged(&chars, i) {
                            if tag.starts_with("if:") {
                                out.push_str(&inner);
                            }
                            i = next;
                            continue;
                        }
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Normalizes a `.csd` description string into a clean template with `{0}`, `{1}`, `+{0}`.
pub fn normalize_stat_template(raw: &str) -> String {
    let cleaned = clean_text(raw);
    let chars: Vec<char> = cleaned.chars().collect();
    let mut out = String::with_capacity(cleaned.len());
    let mut anonymous = 0usize;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            if chars.get(i + 1) == Some(&'{') {
                out.push('{');
                i += 2;
                continue;
            }
            if let Some(rel) = chars[i + 1..].iter().position(|&c| c == '}') {
                let token: String = chars[i + 1..i + 1 + rel].iter().collect();
                let (idx_part, spec_part) = token.split_once(':').unwrap_or((&token, ""));
                let idx = if idx_part.is_empty() {
                    let n = anonymous;
                    anonymous += 1;
                    Some(n)
                } else {
                    idx_part.parse::<usize>().ok()
                };
                if let Some(n) = idx {
                    if spec_part == "+d" || spec_part == "+f" || spec_part == "+g" {
                        out.push('+');
                    }
                    out.push_str(&format!("{{{n}}}"));
                    i += rel + 2;
                    continue;
                }
            }
        } else if chars[i] == '}' && chars.get(i + 1) == Some(&'}') {
            out.push('}');
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn treats_english_with_a_full_stop_as_untranslated() {
        assert!(untranslated("Charms applied to you have {0}% reduced Effect", "Charms applied to you have {0}% reduced Effect."));
        assert!(untranslated("Stealth", "Stealth"));
        assert!(!untranslated("Stealth", "Gizlilik"));
        assert!(!untranslated("Stealth.", "Stealth"));
    }

    #[test]
    fn cleans_ggg_gender_and_link_markup() {
        assert_eq!(clean_text("<<MS>>Schleifstein"), "Schleifstein");
        assert_eq!(clean_text("<if:MS>{Grässlicher }<elif:FS>{Grässliche }"), "Grässlicher");
        assert_eq!(clean_text("[Resistances|Feuerwiderstand]"), "Feuerwiderstand");
        assert_eq!(clean_text("<default>{Chaos Orb}"), "Chaos Orb");
    }

    #[test]
    fn normalizes_csd_placeholders_and_signs() {
        assert_eq!(normalize_stat_template("{0:+d} to maximum Life"), "+{0} to maximum Life");
        assert_eq!(normalize_stat_template("Adds {} to {} Fire Damage"), "Adds {0} to {1} Fire Damage");
        assert_eq!(normalize_stat_template("{0}% increased [Attack|Attack] Speed"), "{0}% increased Attack Speed");
        assert_eq!(normalize_stat_template("{1} bis {0} Schaden"), "{1} bis {0} Schaden");
    }

    #[test]
    fn preserves_keyword_links_in_localized_definitions() {
        assert_eq!(
            clean_keyword_def("<<MS>><default>{Verursacht [Ignite|Entzünden] Schaden}"),
            "Verursacht [Ignite|Entzünden] Schaden"
        );
    }
}
