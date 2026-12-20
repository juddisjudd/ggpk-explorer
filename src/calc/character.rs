//! The base stats a character starts from, read from the game data: `Character.ot`, the class's row in Characters, the level and the passives allocated.

use crate::calc::items::{self, Equipped, ItemSpec, Slot};
use crate::calc::skills::{self, Skill, SkillSpec};
use crate::dat::relational::RelationalReader;
use crate::parsers::object_dsl;
use std::collections::{BTreeMap, HashMap};

pub const CHARACTER_OT: &str = "Metadata/Characters/Character.ot";

/// A class's numbers in Characters, and the stat each one stands for.
const CLASS_STATS: [(&str, &str); 9] = [
    ("BaseMaxLife", "base_maximum_life"),
    ("BaseMaxMana", "base_maximum_mana"),
    ("BaseStrength", "base_strength"),
    ("BaseDexterity", "base_dexterity"),
    ("BaseIntelligence", "base_intelligence"),
    ("WeaponSpeed", "unarmed_base_attack_duration_ms"),
    ("MinDamage", "unarmed_base_minimum_physical_damage"),
    ("MaxDamage", "unarmed_base_maximum_physical_damage"),
    ("MaxAttackDistance", "unarmed_base_maximum_attack_distance"),
];

const PASSIVE_VALUES: [&str; 7] = ["Stat1Value", "Stat2Value", "Stat3Value", "Stat4Value", "Stat5Value", "Stat6Value", "Stat7Value"];

#[derive(Debug, Clone, Default)]
pub struct Build {
    /// A class's name or the end of its Characters id.
    pub class: String,
    pub level: u32,
    /// PassiveSkills ids, or their numbers in the passive tree.
    pub passives: Vec<String>,
    pub items: Vec<ItemSpec>,
    pub skill: Option<SkillSpec>,
    /// Stats given outright, which replace whatever else set them.
    pub set: Vec<(String, i64)>,
    /// The level of the zone the character stands in, which sets its elemental resistance penalty.
    pub area_level: Option<i64>,
}

/// Where the zone's resistance penalty goes: resistances unaffected by area penalties leave this stat out.
const AREA_RESISTANCE_PENALTY: &str = "resist_all_elements_%_from_map";

/// A character's base stats by stat id, and where each one came from.
#[derive(Debug, Clone, Default)]
pub struct BaseStats {
    pub class: String,
    pub values: BTreeMap<String, i64>,
    pub sources: BTreeMap<String, Vec<String>>,
    pub items: Vec<Equipped>,
    pub skill: Option<Skill>,
    pub notes: Vec<String>,
}

impl BaseStats {
    pub fn add(&mut self, stat: &str, value: i64, source: &str) {
        *self.values.entry(stat.to_string()).or_default() += value;
        self.sources.entry(stat.to_string()).or_default().push(format!("{} {}", source, value));
    }

    pub fn set(&mut self, stat: &str, value: i64, source: &str) {
        self.values.insert(stat.to_string(), value);
        self.sources.insert(stat.to_string(), vec![format!("{} {}", source, value)]);
    }
}

/// The `Stats` block of an object type, as whole numbers.
pub fn object_stats(text: &str) -> Vec<(String, i64)> {
    file_stats(&object_dsl::parse(text))
}

/// The `Stats` block of a parsed object type, as whole numbers.
pub fn file_stats(file: &object_dsl::ObjectFile) -> Vec<(String, i64)> {
    file.components
        .iter()
        .filter(|c| c.name == "Stats")
        .flat_map(|c| c.props.iter())
        .filter_map(|p| {
            let value = match p.value.as_str() {
                "true" => 1,
                "false" => 0,
                v => v.parse().ok()?,
            };
            Some((p.key.clone(), value))
        })
        .collect()
}

/// The tree nodes a class holds in place of others, as PassiveSkills rows: the tree names the shared node, the class gets its own.
fn class_overrides(reader: &RelationalReader, class: usize) -> HashMap<usize, usize> {
    let Some(table) = reader.table("ClassPassiveSkillOverrides") else { return HashMap::new() };
    table
        .rows()
        .filter(|r| r.key("CharacterToOverrideFor") == Some(class))
        .filter_map(|r| Some((r.key("SkillToOverride")?, r.key("Override")?)))
        .collect()
}

/// Assembles a build's base stats from the tables and `Character.ot`.
pub fn base_stats(reader: &RelationalReader, character_ot: &str, build: &Build) -> Result<BaseStats, String> {
    let mut out = BaseStats::default();
    for (stat, value) in object_stats(character_ot) {
        out.add(&stat, value, "Character.ot");
    }
    let characters = reader.table("Characters").ok_or("no Characters table")?;
    let wanted = build.class.to_ascii_lowercase();
    let class = characters
        .rows()
        .find(|r| r.str("Name").eq_ignore_ascii_case(&wanted) || r.id().to_ascii_lowercase().ends_with(&format!("/{}", wanted)))
        .ok_or_else(|| format!("no class named {:?}; the classes are {}", build.class, characters.rows().map(|r| r.string("Name")).collect::<Vec<_>>().join(", ")))?;
    out.class = class.string("Name");
    let label = format!("{} (Characters)", out.class);
    for (column, stat) in CLASS_STATS {
        if let Some(value) = class.opt_int(column) {
            out.add(stat, value, &label);
        }
    }
    out.set("level", build.level as i64, "level");
    if let Some(area) = build.area_level {
        let penalty = reader
            .table("ResistancePenaltyPerAreaLevel")
            .and_then(|t| t.rows().filter(|r| r.int("AreaLevel") <= area).max_by_key(|r| r.int("AreaLevel")).map(|r| r.int("Penalty")));
        match penalty {
            Some(0) => {}
            Some(penalty) => out.add(AREA_RESISTANCE_PENALTY, penalty, &format!("a level {} area (ResistancePenaltyPerAreaLevel)", area)),
            None => out.notes.push("no ResistancePenaltyPerAreaLevel row, so the area's resistance penalty is left out".to_string()),
        }
    }
    if !build.passives.is_empty() {
        let passives = reader.table("PassiveSkills").ok_or("no PassiveSkills table")?;
        let overrides = class_overrides(reader, class.index);
        for wanted in &build.passives {
            let by_number = wanted.parse::<i64>().ok();
            let found = passives
                .rows()
                .find(|r| r.id().eq_ignore_ascii_case(wanted) || by_number.is_some_and(|n| r.opt_int("PassiveSkillGraphId") == Some(n)))
                .ok_or_else(|| format!("no passive {:?} in PassiveSkills", wanted))?;
            let row = overrides.get(&found.index).and_then(|&i| passives.row(i)).unwrap_or(found);
            let label = if row.index == found.index {
                format!("{} ({})", row.str("Name"), row.id())
            } else {
                format!("{} ({}, in place of {} for {})", row.str("Name"), row.id(), found.id(), out.class)
            };
            for (stat, column) in reader.deref_list(row, "Stats").iter().zip(PASSIVE_VALUES) {
                out.add(stat.row().id(), row.opt_int(column).unwrap_or(0), &label);
            }
        }
    }
    gear(reader, &build.items, build.skill.as_ref(), build.level as i64, &mut out)?;
    for (stat, value) in &build.set {
        out.set(stat, *value, "given");
    }
    Ok(out)
}

/// Adds what the items and the skill give, the skill told which hands hold weapons.
pub fn gear(reader: &RelationalReader, items: &[ItemSpec], skill: Option<&SkillSpec>, level: i64, out: &mut BaseStats) -> Result<(), String> {
    for spec in items {
        let item = items::equip(reader, spec, level)?;
        for (stat, value, source) in &item.stats {
            out.add(stat, *value, source);
        }
        out.notes.extend(item.notes.iter().cloned());
        out.items.push(item);
    }
    let two_handed = out.items.iter().any(|i| i.slot == Some(Slot::MainHand) && i.two_handed);
    if two_handed && out.items.iter().any(|i| i.slot == Some(Slot::OffHand)) {
        out.notes.push("a two-handed weapon is in the main hand, so the off-hand item cannot be held with it in game".to_string());
    }
    if let Some(spec) = skill {
        let off_hand_weapon = out.items.iter().any(|i| i.slot == Some(Slot::OffHand) && i.weapon.is_some());
        let mut skill = skills::skill(reader, spec, off_hand_weapon)?;
        if skill.is_attack() {
            skill.stats.push(("skill_uses_main_hand".to_string(), 1, "an attack uses the main hand".to_string()));
            if off_hand_weapon {
                skill.stats.push(("skill_uses_off_hand".to_string(), 1, "an attack uses the off hand when one holds a weapon".to_string()));
            }
        }
        for (stat, value, source) in &skill.stats {
            out.add(stat, *value, source);
        }
        out.notes.extend(skill.notes.iter().cloned());
        out.skill = Some(skill);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_object_types_stats_as_numbers() {
        let text = "version 3\nabstract\nextends \"nothing\"\n\nStats\n{\n\tlevel = 1\n\tlife_per_level = 12\n\tenable_weapon_sets = true\n\tname = \"x\"\n}\n\nPathfinding\n{\n\tsize = 2\n}\n";
        assert_eq!(object_stats(text), vec![("level".to_string(), 1), ("life_per_level".to_string(), 12), ("enable_weapon_sets".to_string(), 1)]);
    }
}
