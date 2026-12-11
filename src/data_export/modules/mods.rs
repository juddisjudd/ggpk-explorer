//! `mods.json` — every modifier with its stats, spawn weights and rendered
//! text — and `mods_by_base.json`, which inverts that into "what can roll on
//! this base item".

use crate::data_export::json::{self, int, text, Obj, J};
use crate::data_export::Ctx;
use crate::dat::table_store::compare_versions;
use crate::dat::relational::{LoadedTable, Row};
use crate::pob_export::modules::mods::{granted_effect_lines, granted_lines};
use crate::settings::Game;
use std::collections::{BTreeMap, HashMap, HashSet};

/// How many `StatN` columns a mod can carry. The schema currently declares
/// eight; reading them all costs nothing when the later ones are empty.
const MAX_STATS: usize = 8;

/// Mod domain names, as the published files spell them, by the domain number PoE 2 1.0 stores on the mod.
const DOMAINS: [(i64, &str); 36] = [
    (1, "item"),
    (2, "flask"),
    (3, "monster"),
    (4, "chest"),
    (5, "strongbox"),
    (6, "area"),
    (8, "sanctum_relic"),
    (10, "crafted"),
    (11, "misc"),
    (12, "atlas"),
    (13, "leaguestone"),
    (15, "map_device"),
    (16, "dummy"),
    (18, "delve_area"),
    (19, "synthesis_a"),
    (20, "synthesis_globals"),
    (21, "synthesis_bonus"),
    (22, "affliction_jewel"),
    (23, "heist_area"),
    (24, "heist_npc"),
    (25, "heist_trinket"),
    (26, "watchstone"),
    (27, "veiled"),
    (28, "desecrated"),
    (29, "reforged"),
    (30, "conquerors"),
    (31, "expedition_relic"),
    (33, "sentinel"),
    (34, "memory_line"),
    (35, "sanctified_relic"),
    (36, "tablet"),
    (37, "ultimatum_key"),
    (38, "vault_key"),
    (39, "incursion_limb"),
    (40, "assassin_coin"),
    (41, "mods_disallowed"),
];

const GENERATION_TYPES: [(i64, &str); 21] = [
    (1, "prefix"),
    (2, "suffix"),
    (3, "unique"),
    (4, "nemesis"),
    (5, "corrupted"),
    (6, "bloodlines"),
    (7, "torment"),
    (8, "tempest"),
    (9, "talisman"),
    (11, "essence"),
    (13, "bestiary"),
    (14, "delve_area"),
    (15, "synthesis_a"),
    (16, "synthesis_globals"),
    (17, "synthesis_bonus"),
    (18, "blight"),
    (20, "monster_affliction"),
    (23, "expedition_logbook"),
    (26, "scourge_gimmick"),
    (33, "instilled"),
    (34, "azmeri_empowered_monster"),
];

/// Which description file renders a domain's mods; anything unlisted uses the
/// general one.
fn translation_file(domain: i64) -> &'static str {
    match domain {
        3 => "monster_stat_descriptions",
        4 | 5 => "chest_stat_descriptions",
        6 | 10 | 15 | 18 => "map_stat_descriptions",
        8 => "sanctum_relic_stat_descriptions",
        12 => "atlas_stat_descriptions",
        13 => "leaguestone_stat_descriptions",
        24 => "heist_equipment_stat_descriptions",
        33 => "sentinel_stat_descriptions",
        36 => "tablet_stat_descriptions",
        _ => "stat_descriptions",
    }
}

/// PoE 1 numbers its domains differently, so its description file is chosen by
/// the enum name instead.
fn poe1_translation_file(domain: &str) -> &'static str {
    match domain {
        "monster" | "necropolis_monster" => "monster_stat_descriptions",
        "chest" => "chest_stat_descriptions",
        "area" | "map_device" | "delve_area" | "crucible_map" => "map_stat_descriptions",
        "sanctum_relic" | "sanctum_special" => "sanctum_relic_stat_descriptions",
        "atlas" => "atlas_stat_descriptions",
        "leaguestone" => "leaguestone_stat_descriptions",
        "heist_npc" => "heist_equipment_stat_descriptions",
        "expedition_relic" => "expedition_relic_stat_descriptions",
        "sentinel" => "sentinel_stat_descriptions",
        "tincture" => "tincture_stat_descriptions",
        "graft" => "graft_stat_descriptions",
        _ => "stat_descriptions",
    }
}

fn name_of(table: &[(i64, &'static str)], value: i64) -> Option<&'static str> {
    table.iter().find(|(v, _)| *v == value).map(|(_, name)| *name)
}

/// A PoE 2 mod or base item's domain, numbered as 1.0 numbers them.
pub fn poe2_domain(ctx: &Ctx, row: Row<'_>, column: &str) -> i64 {
    renumber_domain(ctx.patch.as_deref(), row.int(column))
}

// 1.0 inserted domains 29, 30 and 40, so earlier patches number the ones after them lower.
fn renumber_domain(patch: Option<&str>, number: i64) -> i64 {
    let before_1_0 = patch.is_some_and(|p| compare_versions(Game::Poe2, p, "1.0.0.0").is_lt());
    match (before_1_0, number) {
        (true, 29..=37) => number + 2,
        (true, 38) => 41,
        _ => number,
    }
}

/// Name of a mod's domain. PoE 2 uses the published spellings above; PoE 1
/// reads its own `ModDomains` enum, whose numbers differ.
pub fn domain_label(ctx: &Ctx, row: Row<'_>) -> Option<String> {
    domain_label_in(ctx, row, "Domain")
}

/// The same for a domain stored under another column, such as a base item's `ModDomain`.
pub fn domain_label_in(ctx: &Ctx, row: Row<'_>, column: &str) -> Option<String> {
    match ctx.rr.is_poe2 {
        true => name_of(&DOMAINS, poe2_domain(ctx, row, column)).map(str::to_string),
        false => ctx.rr.enum_label(row, column).map(|l| l.to_ascii_lowercase()),
    }
}

fn generation_label(ctx: &Ctx, row: Row<'_>) -> Option<String> {
    match ctx.rr.is_poe2 {
        true => name_of(&GENERATION_TYPES, row.int("GenerationType")).map(str::to_string),
        false => ctx.rr.enum_label(row, "GenerationType").map(|l| l.to_ascii_lowercase()),
    }
}

fn mod_type_name(ctx: &Ctx, row: Row<'_>) -> String {
    let column = row.table.pick(&["ModType", "ModTypeKey"]).unwrap_or("ModType");
    ctx.rr.deref(row, column).map(|m| m.row().string("Name")).unwrap_or_default()
}

/// A column that PoE 1 names with a `Keys` suffix.
fn column<'n>(row: Row<'_>, names: &[&'n str]) -> &'n str {
    row.table.pick(names).unwrap_or(names[0])
}

/// Where one mod stat's id and value live: PoE 2 stores the value as an
/// interval, PoE 1 as separate min and max columns.
enum StatColumns {
    Interval { key: String, value: String },
    Range { key: String, min: String, max: String },
}

/// Renders a mod's stat lines. Held apart from `mods` because `base_items`
/// reports the same text for the implicits it names.
pub struct ModText {
    stat_columns: Vec<StatColumns>,
}

impl ModText {
    pub fn new(table: &LoadedTable) -> Self {
        Self {
            stat_columns: (1..=MAX_STATS)
                .filter_map(|i| {
                    if table.has_col(&format!("Stat{}", i)) {
                        Some(StatColumns::Interval { key: format!("Stat{}", i), value: format!("Stat{}Value", i) })
                    } else if table.has_col(&format!("StatsKey{}", i)) {
                        Some(StatColumns::Range {
                            key: format!("StatsKey{}", i),
                            min: format!("Stat{}Min", i),
                            max: format!("Stat{}Max", i),
                        })
                    } else {
                        None
                    }
                })
                .collect(),
        }
    }

    fn stats(&self, ctx: &Ctx, row: Row<'_>) -> Vec<Stat> {
        read_stats(ctx, row, &self.stat_columns)
    }

    fn describe(ctx: &Ctx, row: Row<'_>, stats: &[Stat]) -> Vec<String> {
        // PoE 2 keeps RePoE's text, which also shows the stats a mod's aura buff applies.
        let aura_stats = match ctx.rr.is_poe2 {
            true => Vec::new(),
            false => buff_template_stats(ctx, row),
        };
        // A stat pinned to zero grants nothing, so it contributes no line.
        let described: Vec<(usize, &Stat)> =
            stats.iter().enumerate().filter(|(_, s)| (s.min != 0 || s.max != 0) && !aura_stats.contains(&s.id)).collect();
        let ids: Vec<String> = described.iter().map(|(_, s)| s.id.clone()).collect();
        let ranges: Vec<(i32, i32)> = described.iter().map(|(_, s)| (s.min as i32, s.max as i32)).collect();
        let file = match ctx.rr.is_poe2 {
            true => translation_file(poe2_domain(ctx, row, "Domain")),
            false => poe1_translation_file(&domain_label(ctx, row).unwrap_or_default()),
        };
        let mut lines: Vec<(usize, String)> = ctx
            .translations(file)
            .translate_ranges_at(&ids, &ranges)
            .into_iter()
            .map(|(at, line)| (described.get(at).map_or(usize::MAX, |(i, _)| *i), line))
            .collect();
        if !ctx.rr.is_poe2 {
            // 3.30 draws these where the zeroed display stat stood.
            let at = stats.iter().position(|s| s.id.starts_with("local_display_") && s.min == 0 && s.max == 0).unwrap_or(0);
            let insert = lines.iter().position(|(i, _)| *i > at).unwrap_or(lines.len());
            lines.splice(insert..insert, granted_lines(ctx, row).into_iter().map(|g| (at, g.text)));
        }
        lines.into_iter().map(|(_, line)| line).collect()
    }

    /// The lines one mod shows, as the client draws them.
    pub fn lines(&self, ctx: &Ctx, row: Row<'_>) -> Vec<String> {
        Self::describe(ctx, row, &self.stats(ctx, row))
    }
}

/// Stats a mod applies through its buff templates. The client draws them
/// through the mod's `local_display_*` stat instead.
fn buff_template_stats(ctx: &Ctx, row: Row<'_>) -> Vec<String> {
    ["BuffTemplate1", "BuffTemplate", "BuffTemplate2"]
        .into_iter()
        .filter(|c| row.table.has_col(c))
        .filter_map(|c| ctx.rr.deref(row, c))
        .flat_map(|template| {
            let column = template.table.pick(&["StatsKey", "Stats"]).unwrap_or("Stats");
            ctx.rr.deref_list_ids(template.row(), column)
        })
        .collect()
}

/// Stat text keeps the client's link markup: `[Resistances|Fire Resistance]`
/// draws the part after the bar, `[Resistances]` the whole token.
pub fn display_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find(']').map(|i| open + i) else { break };
        out.push_str(&rest[..open]);
        let token = &rest[open + 1..close];
        out.push_str(token.rsplit('|').next().unwrap_or(token));
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

pub fn mods(ctx: &Ctx) -> Result<(), String> {
    let table = ctx.table("Mods")?;
    let renderer = ModText::new(&table);

    let prices = gold_prices(ctx);
    let skills = granted_skills(ctx);
    let unscalable = table.pick(&["IsUnscalable", "IsEssenceOnlyModifier"]).unwrap_or("IsEssenceOnlyModifier");
    let essence_only = table.pick(&["IsEssenceOnlyModifier", "IsUnscalable"]).unwrap_or("IsEssenceOnlyModifier");

    let mut root: Vec<(String, J)> = Vec::new();
    let mut seen = HashSet::new();
    for row in table.rows() {
        let id = row.id().to_string();
        if id.is_empty() || !seen.insert(id.clone()) {
            continue; // first definition wins, as RePoE reports duplicates
        }
        let stats = renderer.stats(ctx, row);
        let lines = ModText::describe(ctx, row, &stats);

        let entry = Obj::new()
            .set("adds_tags", json::strings(ctx.rr.deref_list_ids(row, column(row, &["Tags", "TagsKeys"]))))
            .set("domain", text(domain_label(ctx, row).as_deref().unwrap_or("<unknown>")))
            .set("generation_type", text(generation_label(ctx, row).as_deref().unwrap_or("<unknown>")))
            .set(
                "generation_weights",
                weights(ctx, row, column(row, &["GenerationWeight_Tags", "GenerationWeight_TagsKeys"]), "GenerationWeight_Values"),
            )
            .set("grants_effects", granted_effects(ctx, row))
            .set("groups", json::strings(ctx.rr.deref_list_ids(row, "Families")))
            .set("implicit_tags", json::strings(ctx.rr.deref_list_ids(row, column(row, &["ImplicitTags", "ImplicitTagsKeys"]))))
            .set("is_essence_only", J::Bool(row.bool(essence_only)))
            // PoE 2 has one column for both, marking mods that cannot be scaled, few of which are essence mods.
            .set("is_unscalable", J::Bool(row.bool(unscalable)))
            .or_null("radius_jewel_type", table.pick(&["RadiusJewelType"]).map(|c| int(row.int(c))))
            .set("name", text(row.str("Name")))
            .set("required_level", int(row.int("Level")))
            .set("spawn_weights", weights(ctx, row, column(row, &["SpawnWeight_Tags", "SpawnWeight_TagsKeys"]), "SpawnWeight_Values"))
            .set("stats", J::Arr(stats.iter().map(Stat::to_json).collect()))
            .or_null("text", (!lines.is_empty()).then(|| text(lines.join("\n"))))
            .set("type", text(mod_type_name(ctx, row)))
            .or_null("gold_value", prices.get(&row.index).map(|v| int(*v)))
            .or_null("granted_skills", skills.get(&row.index).map(|s| J::Arr(s.clone())))
            .build();
        root.push((id, entry));
    }

    ctx.write("mods", &J::Obj(root))
}

struct Stat {
    id: String,
    min: i64,
    max: i64,
}

impl Stat {
    fn to_json(&self) -> J {
        Obj::new().set("id", text(&self.id)).set("max", int(self.max)).set("min", int(self.min)).build()
    }
}

fn read_stats(ctx: &Ctx, row: Row<'_>, columns: &[StatColumns]) -> Vec<Stat> {
    columns
        .iter()
        .filter_map(|columns| match columns {
            StatColumns::Interval { key, value } => {
                let id = ctx.rr.deref_id(row, key)?;
                let (min, max) = row.interval(value).unwrap_or((0, 0));
                Some(Stat { id, min, max })
            }
            StatColumns::Range { key, min, max } => {
                Some(Stat { id: ctx.rr.deref_id(row, key)?, min: row.int(min), max: row.int(max) })
            }
        })
        .collect()
}

fn weights(ctx: &Ctx, row: Row<'_>, tags: &str, values: &str) -> J {
    let weights = row.list_int(values);
    let entries = ctx.rr.deref_list(row, tags).into_iter().enumerate().map(|(i, tag)| {
        Obj::new()
            .set("tag", text(tag.id()))
            .set("weight", int(weights.get(i).copied().unwrap_or(0)))
            .build()
    });
    J::Arr(entries.collect())
}

fn granted_effects(ctx: &Ctx, row: Row<'_>) -> J {
    let column = column(row, &["GrantedEffectsPerLevel", "GrantedEffectsPerLevelKeys"]);
    let mut lines = match ctx.rr.is_poe2 {
        true => Vec::new(),
        false => granted_effect_lines(ctx, row),
    }
    .into_iter();
    let entries = ctx.rr.deref_list(row, column).into_iter().filter_map(|per_level| {
        let line = lines.next().flatten();
        let level_row = per_level.row();
        let effect = ctx.rr.deref_id(level_row, "GrantedEffect")?;
        Some(
            Obj::new()
                .set("granted_effect_id", text(effect))
                .set("level", int(level_row.int("Level")))
                .or_null("text", line.map(|(_, line)| text(line.text)))
                .build(),
        )
    });
    J::Arr(entries.collect())
}

/// `ModGrantedSkills` keyed by mod row: the gem whose skill the mod grants, and
/// the effect and name the client's `Grants Skill` line is built from.
fn granted_skills(ctx: &Ctx) -> HashMap<usize, Vec<J>> {
    let Some(table) = ctx.optional_table("ModGrantedSkills") else { return HashMap::new() };
    let Some(gem_column) = table.pick(&["Skill", "SkillGem"]) else { return HashMap::new() };
    let mut out: HashMap<usize, Vec<J>> = HashMap::new();
    for row in table.rows() {
        let (Some(mod_row), Some(gem)) = (row.key("Mod"), ctx.rr.deref(row, gem_column)) else { continue };
        let effect = ctx.rr.deref_list(gem.row(), "GemEffects").into_iter().next();
        let granted = effect.as_ref().and_then(|e| ctx.rr.deref(e.row(), "GrantedEffect"));
        let name = granted
            .as_ref()
            .and_then(|g| ctx.rr.deref(g.row(), "ActiveSkill"))
            .and_then(|a| json::opt_text(a.row().str("DisplayedName")));
        let entry = Obj::new()
            .or_null("skill_gem", ctx.rr.deref_id(gem.row(), "BaseItemType").map(text))
            .or_null("granted_effect", granted.map(|g| text(g.id())))
            .or_null("display_name", name)
            .build();
        out.entry(mod_row).or_default().push(entry);
    }
    out
}

/// `GoldModPrices` keyed by the mod row it prices.
fn gold_prices(ctx: &Ctx) -> HashMap<usize, i64> {
    let Some(table) = ctx.optional_table("GoldModPrices") else { return HashMap::new() };
    let mut out = HashMap::new();
    for row in table.rows() {
        if let Some(target) = row.key("Mod") {
            out.entry(target).or_insert_with(|| row.int("Value"));
        }
    }
    out
}

/// `mods_by_base.json`: for every base item, the mods that can roll on it,
/// grouped by item class, then by the base's tag set, then generation type and
/// mod group.
/// `enchantments.json`: every mod the client generates as an enchantment,
/// grouped by family, with the active skills its stats belong to. Heist and
/// Harvest enchantments are ordinary unique mods that no table marks, so they
/// stay in `mods.json` only.
pub fn enchantments(ctx: &Ctx) -> Result<(), String> {
    let table = ctx.table("Mods")?;
    let stats_table = ctx.table("Stats")?;
    let renderer = ModText::new(&table);
    let skills_by_stat: HashMap<String, Vec<String>> = stats_table
        .rows()
        .filter_map(|row| {
            let skills = row.list_str("BelongsActiveSkillsKey");
            (!skills.is_empty()).then(|| (row.id().to_string(), skills))
        })
        .collect();

    let mut families: Vec<(String, Vec<J>)> = Vec::new();
    for row in table.rows() {
        let Some(generation) = generation_label(ctx, row).filter(|g| g.contains("enchantment")) else { continue };
        let stats = renderer.stats(ctx, row);
        let lines = ModText::describe(ctx, row, &stats);
        let mut skills: Vec<String> = Vec::new();
        for skill in stats.iter().filter_map(|s| skills_by_stat.get(&s.id)).flatten() {
            if !skills.contains(skill) {
                skills.push(skill.clone());
            }
        }
        let entry = Obj::new()
            .set("id", text(row.id()))
            .set("level", int(row.int("Level")))
            .set("generation_type", text(&generation))
            .set("domain", text(domain_label(ctx, row).as_deref().unwrap_or("<unknown>")))
            .set("stats", J::Arr(stats.iter().map(Stat::to_json).collect()))
            .or_null("text", (!lines.is_empty()).then(|| text(lines.join("\n"))))
            .set("spawn_weights", weights(ctx, row, column(row, &["SpawnWeight_Tags", "SpawnWeight_TagsKeys"]), "SpawnWeight_Values"))
            .set("skills", json::strings(&skills))
            .build();
        let family = ctx.rr.deref_list_ids(row, "Families").into_iter().next().unwrap_or_default();
        match families.iter_mut().find(|(f, _)| *f == family) {
            Some(slot) => slot.1.push(entry),
            None => families.push((family, vec![entry])),
        }
    }
    ctx.write("enchantments", &J::Obj(families.into_iter().map(|(family, entries)| (family, J::Arr(entries))).collect()))
}

pub fn mods_by_base(ctx: &Ctx) -> Result<(), String> {
    let bases = super::items::collect_bases(ctx)?;
    let classes = ctx.table("ItemClasses")?;
    let mods = ctx.table("Mods")?;
    let by_domain = mods_by_domain(ctx, &mods);

    // class name -> joined tags -> the mods that set can roll
    let mut root: Vec<(String, Vec<(String, TagSet)>)> = Vec::new();
    for base in &bases {
        let Some(class) = classes.by_id(&base.item_class) else { continue };
        let class_name = class.string("Name");
        let by_class = match root.iter_mut().find(|(name, _)| *name == class_name) {
            Some((_, sets)) => sets,
            None => {
                root.push((class_name.clone(), Vec::new()));
                &mut root.last_mut().unwrap().1
            }
        };
        let key = base.tags.join(",");
        let set = match by_class.iter_mut().find(|(k, _)| *k == key) {
            Some((_, set)) => set,
            None => {
                by_class.push((key.clone(), TagSet::default()));
                &mut by_class.last_mut().unwrap().1
            }
        };
        set.bases.push(base.id.clone());
        set.absorb(by_domain.get(base.domain.as_str()).map(Vec::as_slice).unwrap_or_default(), &base.tags);
    }

    let fields = root
        .into_iter()
        .map(|(class_name, sets)| {
            let by_tags =
                sets.into_iter().map(|(tags, set)| (tags, set.to_json())).collect::<Vec<_>>();
            (class_name, J::Obj(by_tags))
        })
        .collect();
    ctx.write("mods_by_base", &J::Obj(fields))
}

/// One base-item tag set: which bases share it and what can roll on them.
#[derive(Default)]
struct TagSet {
    bases: Vec<String>,
    /// generation type -> mod group -> mod id -> required level
    mods: BTreeMap<String, BTreeMap<String, BTreeMap<String, i64>>>,
    /// Mods that only become available once another mod adds a tag.
    conditional: HashSet<String>,
}

impl TagSet {
    /// Adds every mod the tag set can roll. A mod that adds tags can unlock
    /// further mods, so the tag set grows until it stops changing — those
    /// second-order mods are recorded as conditional.
    fn absorb(&mut self, candidates: &[ModEntry], base_tags: &[String]) {
        let direct: HashSet<&str> = base_tags.iter().map(String::as_str).collect();
        let mut reachable = direct.clone();
        loop {
            let mut added = false;
            for entry in candidates {
                let weight = entry.weight_for(&direct);
                let conditional_weight = entry.weight_for(&reachable);
                if weight != conditional_weight {
                    self.conditional.insert(entry.id.clone());
                }
                // A tag matched at weight zero says the mod cannot roll here.
                let can_roll = |w: Option<i64>| matches!(w, Some(v) if v != 0);
                if !can_roll(weight) && !can_roll(conditional_weight) {
                    continue;
                }
                self.mods
                    .entry(entry.generation_type.clone())
                    .or_default()
                    .entry(entry.mod_type.clone())
                    .or_default()
                    .insert(entry.id.clone(), entry.level);
                for tag in &entry.adds_tags {
                    if reachable.insert(tag.as_str()) {
                        added = true;
                    }
                }
            }
            if !added {
                break;
            }
        }
    }

    fn to_json(self) -> J {
        let mods = self
            .mods
            .into_iter()
            .map(|(generation, groups)| {
                let groups = groups
                    .into_iter()
                    .map(|(group, entries)| {
                        (group, J::Obj(entries.into_iter().map(|(id, lvl)| (id, int(lvl))).collect()))
                    })
                    .collect();
                (generation, J::Obj(groups))
            })
            .collect();
        let mut conditional: Vec<String> = self.conditional.into_iter().collect();
        conditional.sort();
        Obj::new()
            .set("bases", json::strings(&self.bases))
            .set("mods", J::Obj(mods))
            .or_null("conditional_mods", (!conditional.is_empty()).then(|| json::strings(&conditional)))
            .build()
    }
}

/// The parts of a mod `mods_by_base` needs, kept out of the JSON layer.
struct ModEntry {
    id: String,
    level: i64,
    generation_type: String,
    mod_type: String,
    adds_tags: Vec<String>,
    spawn_weights: Vec<(String, i64)>,
}

impl ModEntry {
    /// Weight of the first spawn tag the item actually has.
    fn weight_for(&self, tags: &HashSet<&str>) -> Option<i64> {
        self.spawn_weights.iter().find(|(tag, _)| tags.contains(tag.as_str())).map(|(_, w)| *w)
    }
}

fn mods_by_domain(ctx: &Ctx, table: &LoadedTable) -> HashMap<String, Vec<ModEntry>> {
    let mut out: HashMap<String, Vec<ModEntry>> = HashMap::new();
    for row in table.rows() {
        let id = row.id().to_string();
        if id.is_empty() {
            continue;
        }
        let weights = row.list_int("SpawnWeight_Values");
        let spawn_weights = ctx
            .rr
            .deref_list(row, column(row, &["SpawnWeight_Tags", "SpawnWeight_TagsKeys"]))
            .into_iter()
            .enumerate()
            .map(|(i, tag)| (tag.id(), weights.get(i).copied().unwrap_or(0)))
            .collect();
        let domain = domain_label(ctx, row).unwrap_or_else(|| "undefined".to_string());
        out.entry(domain).or_default().push(ModEntry {
            id,
            level: row.int("Level"),
            generation_type: generation_label(ctx, row).unwrap_or_else(|| "<unknown>".to_string()),
            mod_type: mod_type_name(ctx, row),
            adds_tags: ctx.rr.deref_list_ids(row, column(row, &["Tags", "TagsKeys"])),
            spawn_weights,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_and_generation_names_are_looked_up_by_value() {
        assert_eq!(name_of(&DOMAINS, 1), Some("item"));
        assert_eq!(name_of(&DOMAINS, 36), Some("tablet"));
        assert_eq!(name_of(&DOMAINS, 7), None);
        assert_eq!(name_of(&GENERATION_TYPES, 2), Some("suffix"));
        assert_eq!(translation_file(4), "chest_stat_descriptions");
        assert_eq!(translation_file(1), "stat_descriptions");
    }

    #[test]
    fn domains_before_1_0_are_renumbered() {
        assert_eq!(renumber_domain(Some("0.5.5.10"), 37), 39);
        assert_eq!(renumber_domain(Some("4.5.4.11"), 34), 36);
        assert_eq!(renumber_domain(Some("0.5.5.10"), 38), 41);
        assert_eq!(renumber_domain(Some("0.5.5.10"), 28), 28);
        assert_eq!(renumber_domain(Some("1.0.0.1"), 37), 37);
        assert_eq!(renumber_domain(None, 39), 39);
    }

    #[test]
    fn a_mod_only_counts_the_first_tag_the_item_has() {
        let entry = ModEntry {
            id: "m".into(),
            level: 1,
            generation_type: "prefix".into(),
            mod_type: "t".into(),
            adds_tags: Vec::new(),
            spawn_weights: vec![("ring".into(), 500), ("default".into(), 0)],
        };
        assert_eq!(entry.weight_for(&HashSet::from(["ring"])), Some(500));
        assert_eq!(entry.weight_for(&HashSet::from(["default"])), Some(0));
        assert_eq!(entry.weight_for(&HashSet::from(["amulet"])), None);
    }

    #[test]
    fn link_markup_is_reduced_to_what_the_client_draws() {
        assert_eq!(display_text("+(20-30)% to [Resistances|Fire Resistance]"), "+(20-30)% to Fire Resistance");
        assert_eq!(display_text("+(7-10)% to all [ElementalDamage|Elemental] [Resistances]"), "+(7-10)% to all Elemental Resistances");
        assert_eq!(display_text("+1 Prefix Modifier allowed\n-1 Suffix Modifier allowed"), "+1 Prefix Modifier allowed\n-1 Suffix Modifier allowed");
        // An unclosed bracket is left as it stands rather than swallowing the rest.
        assert_eq!(display_text("adds [Fire to attacks"), "adds [Fire to attacks");
    }
}
