//! A skill gem as the stats it gives the skill it grants: its stat sets at a level, its quality, the flag stats of its skill types, and its supports.

use crate::dat::relational::{RelationalReader, Ref, Row};

/// The stat a stat set's `BaseMultiplier` goes to, in permyriad over 100%: it scales weapon and added damage alike, as in-game tooltips do; `active_skill_base_attack_damage_final_+permyriad` scales the weapon's damage only.
pub const BASE_MULTIPLIER: &str = "active_skill_attack_damage_+permyriad_final_from_gem";
pub const SPELL_CRIT: &str = "base_spell_critical_strike_chance";
pub const CAST_TIME: &str = "base_spell_cast_time_ms";
pub const ATTACK_SPEED_MULTIPLIER: &str = "active_skill_attack_speed_+%_final";
pub const ATTACK_TIME: &str = "active_skill_base_attack_time_override";
pub const GEM_LEVEL: &str = "active_skill_gem_level";
/// The stat set a skill's tooltip shows its damage from, when it names one.
const DISPLAY_SET: &str = "dps_display_statset_index";
/// The skill type of an effect that needs a weapon in each hand; Dagger Stab is two gems of one name, one effect with it and one without.
const DUAL_WIELD_ONLY: &str = "DualWieldOnly";

/// A gem as given: its name, level and quality, which of its stat sets to show, and its supports.
#[derive(Debug, Clone, Default)]
pub struct SkillSpec {
    /// A skill gem's name, the name of a skill a gem grants, or a GrantedEffects id.
    pub gem: String,
    pub level: i64,
    pub quality: i64,
    /// Which stat set to work out; the gem's own display set when not given.
    pub stat_set: Option<usize>,
    /// Support gems by name or GrantedEffects id, each with its level.
    pub supports: Vec<(String, i64)>,
}

/// The stats a skill gives, with where each came from.
#[derive(Debug, Clone, Default)]
pub struct Skill {
    pub name: String,
    pub granted_effect: String,
    pub stat_set: usize,
    pub stat_sets: Vec<String>,
    pub types: Vec<String>,
    pub stats: Vec<(String, i64, String)>,
    pub notes: Vec<String>,
}

impl Skill {
    pub fn is_attack(&self) -> bool {
        self.types.iter().any(|t| t == "Attack")
    }
}

/// The granted effect a GrantedEffects id, a gem's name or the name of a skill a gem grants stands for.
fn find_effect(reader: &RelationalReader, name: &str, dual_wielding: bool) -> Result<(String, Ref), String> {
    let effects = reader.table("GrantedEffects").ok_or("no GrantedEffects table")?;
    if let Some(row) = effects.by_id(name) {
        return Ok((name.to_string(), Ref { table: effects.clone(), index: row.index }));
    }
    let bases = reader.table("BaseItemTypes").ok_or("no BaseItemTypes table")?;
    let gems = reader.table("SkillGems").ok_or("no SkillGems table")?;
    let wanted = name.trim();
    let named: Vec<Row<'_>> = gems.rows().filter(|g| g.key("BaseItemType").and_then(|b| bases.row(b)).is_some_and(|b| b.str("Name").eq_ignore_ascii_case(wanted) || b.id().eq_ignore_ascii_case(wanted))).collect();
    if let Some(gem) = named.first() {
        let label = gem.key("BaseItemType").and_then(|b| bases.row(b)).map(|b| b.string("Name")).unwrap_or_default();
        let granted: Vec<Ref> = named.iter().flat_map(|g| reader.deref_list(*g, "GemEffects")).filter_map(|e| reader.deref(e.row(), "GrantedEffect")).collect();
        let effect = granted
            .iter()
            .find(|e| types(reader, e.row()).iter().any(|t| t == DUAL_WIELD_ONLY) == dual_wielding)
            .or(granted.first())
            .cloned()
            .ok_or_else(|| format!("{} grants no effect", label))?;
        return Ok((label, effect));
    }
    let found = gems
        .rows()
        .flat_map(|g| reader.deref_list(g, "GemEffects"))
        .flat_map(|e| reader.deref(e.row(), "GrantedEffect").into_iter().chain(reader.deref_list(e.row(), "AdditionalGrantedEffects")))
        .find_map(|effect| {
            let shown = reader.deref(effect.row(), "ActiveSkill").map(|a| a.row().string("DisplayedName"))?;
            shown.eq_ignore_ascii_case(wanted).then_some((shown, effect))
        });
    found.ok_or_else(|| format!("no skill gem, or skill a gem grants, named {:?}", name))
}

/// One stat set's stats at a level: implicit flags, constants, the level's stats and its multiplier and crit.
fn set_stats(reader: &RelationalReader, set: Row<'_>, level: i64) -> (Vec<(String, i64)>, Vec<String>) {
    let mut out: Vec<(String, i64)> = Vec::new();
    for s in reader.deref_list_ids(set, "ImplicitStats") {
        out.push((s, 1));
    }
    for (s, v) in reader.deref_list_ids(set, "ConstantStats").into_iter().zip(set.list_int("ConstantStatsValues")) {
        out.push((s, v));
    }
    let mut notes = Vec::new();
    let per_level = reader.table("GrantedEffectStatSetsPerLevel");
    let levels: Vec<Row<'_>> = per_level.as_ref().map(|t| t.rows().filter(|r| r.key("StatSet") == Some(set.index)).collect()).unwrap_or_default();
    let row = levels
        .iter()
        .find(|r| r.int("GemLevel") == level)
        .or_else(|| levels.iter().filter(|r| r.int("GemLevel") <= level).max_by_key(|r| r.int("GemLevel")))
        .or_else(|| levels.iter().min_by_key(|r| r.int("GemLevel")));
    if let Some(row) = row.filter(|r| r.int("GemLevel") != level) {
        notes.push(format!("{} has no level {}, so its level {} is used", set.id(), level, row.int("GemLevel")));
    }
    match row.copied() {
        None => notes.push(format!("{} has no levels", set.id())),
        Some(row) => {
            for (s, v) in reader.deref_list_ids(row, "AdditionalStats").into_iter().zip(row.list_int("AdditionalStatsValues")) {
                out.push((s, v));
            }
            let resolved = row.list_int("BaseResolvedValues");
            let floats = row.list_float("FloatStatsValues");
            for (i, s) in reader.deref_list_ids(row, "FloatStats").into_iter().enumerate() {
                match resolved.get(i) {
                    Some(v) => out.push((s, *v)),
                    None => {
                        notes.push(format!("{} level {}: {} has no resolved value, so its float {} is truncated", set.id(), level, s, floats.get(i).copied().unwrap_or(0.0)));
                        out.push((s, floats.get(i).copied().unwrap_or(0.0) as i64));
                    }
                }
            }
            for s in reader.deref_list_ids(row, "AdditionalFlags") {
                out.push((s, 1));
            }
            let multiplier = row.int("BaseMultiplier");
            if multiplier != 0 {
                out.push((BASE_MULTIPLIER.to_string(), multiplier));
            }
            let crit = row.int("SpellCritChance");
            if crit != 0 {
                out.push((SPELL_CRIT.to_string(), crit));
            }
        }
    }
    (out, notes)
}

/// The stat sets of a granted effect, base set first.
fn stat_sets(reader: &RelationalReader, effect: Row<'_>) -> Vec<Ref> {
    reader.deref(effect, "StatSet").into_iter().chain(reader.deref_list(effect, "AdditionalStatSets")).collect()
}

/// A stat set's stats as the skill has them: an added set copies the base set's stats, less the ones it says it ignores, and its own values win.
fn layered(reader: &RelationalReader, sets: &[Ref], which: usize, level: i64) -> (Vec<(String, i64)>, Vec<String>) {
    let (base, mut notes) = set_stats(reader, sets[0].row(), level);
    if which == 0 {
        return (base, notes);
    }
    let own_row = sets[which].row();
    let (own, more) = set_stats(reader, own_row, level);
    notes.extend(more);
    let ignored = reader.deref_list_ids(own_row, "IgnoredStats");
    let mut out: Vec<(String, i64)> = base.into_iter().filter(|(s, _)| !ignored.contains(s) && !own.iter().any(|(o, _)| o == s)).collect();
    out.extend(own);
    (out, notes)
}

/// The stats of quality on a granted effect, for the stat set shown.
fn quality_stats(reader: &RelationalReader, effect: usize, set: usize, quality: i64) -> Vec<(String, i64)> {
    let Some(table) = reader.table("GrantedEffectQualityStats") else { return Vec::new() };
    let mut out = Vec::new();
    for row in table.rows().filter(|r| r.key("GrantedEffect") == Some(effect)) {
        let sets = row.list_int("ApplyToStatSets");
        if !sets.is_empty() && !sets.contains(&(set as i64)) {
            continue;
        }
        for (s, permille) in reader.deref_list_ids(row, "Stats").into_iter().zip(row.list_int("StatsValuesPermille")) {
            out.push((s, (permille * quality) as i32 as i64 / 1000));
        }
    }
    out
}

/// The skill types a granted effect's active skill has, by id.
fn types(reader: &RelationalReader, effect: Row<'_>) -> Vec<String> {
    reader.deref(effect, "ActiveSkill").map(|a| reader.deref_list_ids(a.row(), "ActiveSkillTypes")).unwrap_or_default()
}

/// Reads a gem and its supports into the stats of the skill it grants, the dual-wield version when each hand holds a weapon.
pub fn skill(reader: &RelationalReader, spec: &SkillSpec, dual_wielding: bool) -> Result<Skill, String> {
    let (name, effect) = find_effect(reader, &spec.gem, dual_wielding)?;
    let row = effect.row();
    if row.bool("IsSupport") {
        return Err(format!("{} is a support; give it with --support on an active skill", name));
    }
    let level = spec.level.max(1);
    let sets = stat_sets(reader, row);
    if sets.is_empty() {
        return Err(format!("{} has no stat sets", effect.id()));
    }
    let shown = match spec.stat_set {
        Some(k) => k,
        None => {
            let (base, _) = set_stats(reader, sets[0].row(), level);
            base.iter().find(|(s, _)| s == DISPLAY_SET).map_or(0, |(_, v)| *v as usize)
        }
    };
    if shown >= sets.len() {
        return Err(format!("{} has {} stat sets; there is no set {}", name, sets.len(), shown));
    }
    let mut out = Skill { name: name.clone(), granted_effect: effect.id(), stat_set: shown, stat_sets: sets.iter().map(|s| s.id()).collect(), ..Skill::default() };
    let label = format!("{} level {}", name, level);
    let (stats, notes) = layered(reader, &sets, shown, level);
    out.notes.extend(notes);
    for (s, v) in stats {
        out.stats.push((s, v, format!("{} ({})", label, sets[shown].id())));
    }
    out.stats.push((GEM_LEVEL.to_string(), level, label.clone()));
    let cast = row.int("CastTime");
    if cast > 0 {
        out.stats.push((CAST_TIME.to_string(), cast, format!("{} cast time", label)));
    }
    if let Some((multiplier, attack_time)) = reader.table("GrantedEffectsPerLevel").and_then(|t| t.rows().find(|r| r.key("GrantedEffect") == Some(effect.index) && r.int("Level") == level).map(|r| (r.int("AttackSpeedMultiplier"), r.int("AttackTime")))) {
        if multiplier != 0 {
            out.stats.push((ATTACK_SPEED_MULTIPLIER.to_string(), multiplier, format!("{} attack speed multiplier", label)));
        }
        if attack_time != 0 {
            out.stats.push((ATTACK_TIME.to_string(), attack_time, format!("{} attack time", label)));
        }
    }
    if spec.quality != 0 {
        for (s, v) in quality_stats(reader, effect.index, shown, spec.quality) {
            out.stats.push((s, v, format!("{} quality {}", name, spec.quality)));
        }
    }
    out.types = types(reader, row);

    for (support, support_level) in &spec.supports {
        let (support_name, support_effect) = find_effect(reader, support, false)?;
        let srow = support_effect.row();
        if !srow.bool("IsSupport") {
            out.notes.push(format!("{} is not a support, so it was left out", support_name));
            continue;
        }
        let allowed = reader.deref_list_ids(srow, "AllowedActiveSkillTypes");
        let excluded = reader.deref_list_ids(srow, "ExcludedActiveSkillTypes");
        if excluded.iter().any(|t| out.types.contains(t)) {
            out.notes.push(format!("{} cannot support {} (it excludes one of its types)", support_name, name));
            continue;
        }
        if !allowed.is_empty() && !allowed.iter().any(|t| out.types.contains(t)) {
            out.notes.push(format!("{} needs one of {} to support {}; supported anyway as asked", support_name, allowed.join(", "), name));
        }
        let ssets = stat_sets(reader, srow);
        let Some(first) = ssets.first() else { continue };
        let slevel = (*support_level).max(1);
        let (stats, notes) = set_stats(reader, first.row(), slevel);
        out.notes.extend(notes);
        for (s, v) in stats {
            out.stats.push((s, v, format!("{} (support) level {}", support_name, slevel)));
        }
        for t in reader.deref_list_ids(srow, "AddedActiveSkillTypes") {
            if !out.types.contains(&t) {
                out.types.push(t);
            }
        }
    }

    if let Some(table) = reader.table("ActiveSkillType") {
        for t in &out.types {
            if let Some(flag) = table.by_id(t).and_then(|r| reader.deref_id(r, "FlagStat")) {
                out.stats.push((flag, 1, format!("{} is {}", name, t)));
            }
        }
    }
    Ok(out)
}
