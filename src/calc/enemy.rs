//! The monster a character is checked against: `Monster.ot`'s stats at a level, run through the same calculators, and the share of a hit that gets past its defences.

use crate::calc::character::object_stats;
use crate::dat::client_image::Image;
use crate::dat::emulate::{self, Arg};
use std::collections::BTreeMap;

pub const MONSTER_OT: &str = "Metadata/Monsters/Monster.ot";
/// Set by the server for a monster whose defences scale with its level the default way.
const DEFAULT_STATS: &str = "uses_default_monster_stats";

pub const DAMAGE_TYPES: [&str; 5] = ["physical", "fire", "cold", "lightning", "chaos"];

/// What a monster's calculators are read for, in the order they are shown.
pub const SHEET: [&str; 8] = [
    "armour",
    "evasion_rating",
    "virtual_maximum_physical_damage_reduction_%",
    "additional_physical_damage_reduction_%_against_hits",
    "fire_damage_resistance_%",
    "cold_damage_resistance_%",
    "lightning_damage_resistance_%",
    "chaos_damage_resistance_%",
];

/// A monster as given: its level and any stats on top of `Monster.ot`'s.
#[derive(Debug, Clone, Default)]
pub struct EnemySpec {
    pub level: Option<i64>,
    pub stats: Vec<(String, i64)>,
}

/// A monster's base stats by id, with where each came from.
pub fn base_stats(monster_ot: &str, level: i64, spec: &EnemySpec) -> (BTreeMap<String, i64>, BTreeMap<String, Vec<String>>) {
    let (mut values, mut sources): (BTreeMap<String, i64>, BTreeMap<String, Vec<String>>) = Default::default();
    let mut add = |stat: &str, value: i64, from: &str| {
        *values.entry(stat.to_string()).or_default() += value;
        sources.entry(stat.to_string()).or_default().push(format!("{} {}", from, value));
    };
    for (stat, value) in object_stats(monster_ot) {
        add(&stat, value, "Monster.ot");
    }
    add(DEFAULT_STATS, 1, "a monster on default stats");
    for (stat, value) in &spec.stats {
        add(stat, *value, "given");
    }
    values.insert("level".to_string(), level);
    sources.insert("level".to_string(), vec![format!("enemy level {}", level)]);
    (values, sources)
}

/// The monster's defences against one hit, as its calculators work them out.
#[derive(Debug, Clone, Copy, Default)]
pub struct Defences {
    pub armour: i64,
    pub additional_reduction: i64,
    pub maximum_reduction: i64,
    /// Fire, cold, lightning and chaos resistance.
    pub resistances: [i64; 4],
}

/// The share of each damage type of a hit that reaches the monster, and how each was found.
#[derive(Debug, Clone, Default)]
pub struct Mitigation {
    pub kept: [f64; 5],
    pub how: [String; 5],
}

/// Physical damage through the client's own armour function at `armour_at`; other types through resistance less penetration, which is applied on the hit outside the calculators, so this is the plain subtraction and says so.
pub fn mitigation(image: &Image, armour_at: Option<u32>, defences: &Defences, physical_hit: i64, penetration: [i64; 4]) -> Mitigation {
    let mut out = Mitigation::default();
    match armour_at {
        Some(at) if physical_hit > 0 => {
            let args = [Arg::Int(defences.armour), Arg::Int(defences.additional_reduction), Arg::Int(defences.maximum_reduction), Arg::Int(0), Arg::Int(physical_hit)];
            match emulate::run(image, at, &args) {
                Ok(reduction) => {
                    out.kept[0] = 1.0 - reduction.clamp(-10.0, 1.0) as f64;
                    out.how[0] = format!("the client's armour function: {} armour against a {} hit takes {:.1}%", defences.armour, physical_hit, reduction * 100.0);
                }
                Err(e) => {
                    out.kept[0] = 1.0;
                    out.how[0] = format!("the client's armour function stopped ({}), so none is taken", e);
                }
            }
        }
        Some(_) => {
            out.kept[0] = 1.0;
            out.how[0] = "no physical damage".to_string();
        }
        None => {
            out.kept[0] = 1.0;
            out.how[0] = "the client's armour function was not found, so none is taken".to_string();
        }
    }
    for i in 0..4 {
        let resist = defences.resistances[i];
        let left = resist - penetration[i];
        out.kept[i + 1] = (100 - left) as f64 / 100.0;
        out.how[i + 1] = if penetration[i] != 0 { format!("{}% resistance less {}% penetration (plain subtraction)", resist, penetration[i]) } else { format!("{}% resistance", resist) };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_monster_starts_from_its_object_type_at_the_level_given() {
        let ot = "version 3\nabstract\nextends \"nothing\"\n\nStats\n{\n\tmaximum_physical_damage_reduction_% = 75\n\tbase_maximum_all_resistances_% = 75\n}\n";
        let (values, sources) = base_stats(ot, 45, &EnemySpec { level: None, stats: vec![("base_fire_damage_resistance_%".to_string(), 30)] });
        assert_eq!(values["maximum_physical_damage_reduction_%"], 75);
        assert_eq!(values[DEFAULT_STATS], 1);
        assert_eq!(values["level"], 45);
        assert_eq!(values["base_fire_damage_resistance_%"], 30);
        assert_eq!(sources["level"], vec!["enemy level 45".to_string()]);
    }
}
