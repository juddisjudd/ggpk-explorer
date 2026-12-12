//! Equipped items as the stats they give a character: an item's own values worked out from its base type and local mods the way the client's item code does, and every other stat passed on.

use crate::dat::relational::{RelationalReader, Row};
use std::collections::BTreeMap;

const DAMAGE_TYPES: [&str; 5] = ["physical", "fire", "cold", "lightning", "chaos"];
const HIDDEN_SHARE: [&str; 4] = [
    "local_weapon_implicit_hidden_%_base_damage_is_fire",
    "local_weapon_implicit_hidden_%_base_damage_is_cold",
    "local_weapon_implicit_hidden_%_base_damage_is_lightning",
    "local_weapon_implicit_hidden_%_base_damage_is_chaos",
];
const ARMOUR_INCREASES: [&str; 4] = ["local_physical_damage_reduction_rating_+%", "local_armour_and_energy_shield_+%", "local_armour_and_evasion_+%", "local_armour_and_evasion_and_energy_shield_+%"];
const EVASION_INCREASES: [&str; 4] = ["local_evasion_rating_+%", "local_armour_and_evasion_+%", "local_evasion_and_energy_shield_+%", "local_armour_and_evasion_and_energy_shield_+%"];
const ENERGY_SHIELD_INCREASES: [&str; 4] = ["local_energy_shield_+%", "local_armour_and_energy_shield_+%", "local_evasion_and_energy_shield_+%", "local_armour_and_evasion_and_energy_shield_+%"];
const NO_ENERGY_SHIELD: [&str; 3] = ["local_unique_tabula_rasa_no_requirement_or_energy_shield", "local_no_energy_shield", "local_hidden_no_energy_shield"];
/// The stat an armour base's `IncreasedMovementSpeed` goes to; both are in permyriad.
const ARMOUR_MOVEMENT_SPEED: &str = "from_armour_movement_speed_+permyriad_final";
const MOD_STATS: [(&str, &str); 8] =
    [("Stat1", "Stat1Value"), ("Stat2", "Stat2Value"), ("Stat3", "Stat3Value"), ("Stat4", "Stat4Value"), ("Stat5", "Stat5Value"), ("Stat6", "Stat6Value"), ("Stat7", "Stat7Value"), ("Stat8", "Stat8Value")];

/// Where an item is worn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Slot {
    MainHand,
    OffHand,
    BodyArmour,
    Helmet,
    Gloves,
    Boots,
    Amulet,
    Ring,
    Ring2,
    Belt,
    Jewel,
}

impl Slot {
    pub const ALL: [(&'static str, Slot); 11] = [
        ("main_hand", Slot::MainHand),
        ("off_hand", Slot::OffHand),
        ("body_armour", Slot::BodyArmour),
        ("helmet", Slot::Helmet),
        ("gloves", Slot::Gloves),
        ("boots", Slot::Boots),
        ("amulet", Slot::Amulet),
        ("ring", Slot::Ring),
        ("ring2", Slot::Ring2),
        ("belt", Slot::Belt),
        ("jewel", Slot::Jewel),
    ];

    pub fn parse(name: &str) -> Result<Slot, String> {
        let wanted = name.trim().to_ascii_lowercase().replace([' ', '-'], "_");
        Slot::ALL
            .iter()
            .find(|(n, _)| *n == wanted || (wanted == "weapon" && *n == "main_hand") || (wanted == "body" && *n == "body_armour") || (wanted == "shield" && *n == "off_hand"))
            .map(|(_, s)| *s)
            .ok_or_else(|| format!("no slot {:?}; the slots are {}", name, Slot::ALL.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")))
    }

    pub fn name(self) -> &'static str {
        Slot::ALL.iter().find(|(_, s)| *s == self).map_or("?", |(n, _)| n)
    }

    /// The prefix of the stats an armour piece in this slot gives: armour, evasion and energy shield.
    fn defence_stats(self, off_hand_class: Option<&str>) -> Option<[&'static str; 3]> {
        Some(match self {
            Slot::BodyArmour => ["base_body_armour_physical_damage_reduction_rating", "base_body_armour_evasion_rating", "base_body_armour_maximum_energy_shield"],
            Slot::Helmet => ["base_helmet_armour", "base_helmet_evasion_rating", "base_helmet_maximum_energy_shield"],
            Slot::Gloves => ["base_gloves_armour", "base_gloves_evasion_rating", "base_gloves_maximum_energy_shield"],
            Slot::Boots => ["base_boots_armour", "base_boots_evasion_rating", "base_boots_maximum_energy_shield"],
            Slot::OffHand if off_hand_class == Some("Focus") => ["", "", "base_focus_maximum_energy_shield"],
            Slot::OffHand => ["base_shield_physical_damage_reduction_rating", "base_shield_evasion_rating", "base_shield_maximum_energy_shield"],
            _ => return None,
        })
    }
}

/// An item as given: its base type, quality, and its mods or stats.
#[derive(Debug, Clone)]
pub struct ItemSpec {
    pub slot: Slot,
    /// A BaseItemTypes name or id.
    pub base: String,
    pub quality: i64,
    /// Mods ids, each with the values its stats rolled; a stat with no value given takes the top of its range.
    pub mods: Vec<(String, Vec<i64>)>,
    /// Stats given outright, as on the item.
    pub stats: Vec<(String, i64)>,
    /// Leave the base type's implicit mods off.
    pub no_implicits: bool,
}

impl ItemSpec {
    pub fn new(slot: Slot, base: &str) -> Self {
        Self { slot, base: base.to_string(), quality: 0, mods: Vec::new(), stats: Vec::new(), no_implicits: false }
    }
}

/// What the base type of a weapon holds, as the client's weapon code reads it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WeaponBase {
    pub crit: i64,
    pub min: i64,
    pub max: i64,
    pub attack_time: i64,
    pub reload_time: i64,
    pub range: i64,
}

/// What the base type of an armour piece or shield holds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DefenceBase {
    pub armour: i64,
    pub evasion: i64,
    pub energy_shield: i64,
    pub block: i64,
}

/// A weapon's values after its local mods.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WeaponValues {
    /// Minimum and maximum damage by type, in `DAMAGE_TYPES` order.
    pub damage: [(i64, i64); 5],
    pub attack_time: i64,
    pub reload_time: i64,
    pub crit: i64,
    pub accuracy: i64,
}

/// An armour piece's or shield's values after its local mods.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DefenceValues {
    pub armour: i64,
    pub evasion: i64,
    pub energy_shield: i64,
    pub block: i64,
}

/// An item's stats by id, summed.
pub type ItemStats = BTreeMap<String, i64>;

fn get(stats: &ItemStats, id: &str) -> i64 {
    stats.get(id).copied().unwrap_or(0)
}

/// Whole-number division by 100 as the client's code does it: toward zero, on 32 bits.
fn per_hundred(v: i64) -> i64 {
    (v as i32 / 100) as i64
}

/// `(1 + quality%) × (1 + increased%) × value`, rounded half up, in single precision, as the client's item code multiplies.
fn scaled(quality: i64, increased: i64, value: i64) -> i64 {
    let q = quality as i32 as f32 * 0.01f32 + 1.0f32;
    let i = increased as i32 as f32 * 0.01f32 + 1.0f32;
    (q * i * value as i32 as f32 + 0.5f32) as i32 as i64
}

/// The item's quality as its damage and defences see it, including quality its mods add.
fn quality(stats: &ItemStats, base: i64) -> i64 {
    base + get(stats, "local_item_quality_+")
}

/// A weapon's damage, attack time, reload time and crit chance, following the client's weapon code (its per-damage-type functions read the stats named here).
pub fn weapon_values(base: &WeaponBase, stats: &ItemStats, item_quality: i64) -> WeaponValues {
    let q = quality(stats, item_quality);
    let damage_quality = if get(stats, "local_quality_does_not_increase_damage") != 0 { 0 } else { q };
    let shares: Vec<i64> = HIDDEN_SHARE.iter().map(|s| get(stats, s)).collect();
    let mut damage = [(0, 0); 5];
    let physical_share = 100 - shares.iter().sum::<i64>();
    let increased = get(stats, "local_physical_damage_+%");
    if get(stats, "local_weapon_no_physical_damage") == 0 {
        let low = per_hundred(physical_share * base.min) + get(stats, "local_minimum_added_physical_damage");
        let high = per_hundred(physical_share * base.max) + get(stats, "local_maximum_added_physical_damage");
        damage[0] = (scaled(damage_quality, increased, low).max(0), scaled(damage_quality, increased, high).max(0));
    }
    for (i, kind) in DAMAGE_TYPES.iter().enumerate().skip(1) {
        let share = shares[i - 1];
        let low = per_hundred(share * base.min) + get(stats, &format!("local_minimum_added_{}_damage", kind));
        let high = per_hundred(share * base.max) + get(stats, &format!("local_maximum_added_{}_damage", kind));
        damage[i] = (low.max(0), high.max(0));
    }
    let per_eighth = ((q as u32) >> 3) as i64 * get(stats, "local_attack_speed_+%_per_8%_quality");
    let speed = get(stats, "local_attack_speed_+%") + per_eighth;
    let attack_time = (base.attack_time as i32 as f32 / ((speed as i32 as f32) * 0.01f32 + 1.0f32)) as i32 as i64;
    let reload_time = (base.reload_time as i32 as f32 / (((speed + get(stats, "local_reload_speed_+%")) as i32 as f32) * 0.01f32 + 1.0f32)) as i32 as i64;
    let crit = match get(stats, "local_weapon_base_crit_chance_permyriad_override") {
        0 => {
            let increased = 100 + get(stats, "local_critical_strike_chance_+%") + ((q as u32) >> 2) as i64 * get(stats, "local_critical_strike_chance_+%_per_4%_quality");
            per_hundred((base.crit + get(stats, "local_critical_strike_chance")) * increased)
        }
        given => given,
    };
    WeaponValues { damage, attack_time, reload_time, crit, accuracy: get(stats, "local_accuracy_rating") }
}

/// An armour piece's or shield's defences and block, following the client's armour code.
pub fn defence_values(base: &DefenceBase, stats: &ItemStats, item_quality: i64, character_level: i64) -> DefenceValues {
    let q = if get(stats, "local_quality_does_not_increase_defences") != 0 { 0 } else { quality(stats, item_quality) };
    let sum = |ids: &[&str]| ids.iter().map(|s| get(stats, s)).sum::<i64>();
    let wraps_level = get(stats, "local_hand_wraps_player_level_to_use").max(0).min(character_level.max(0));
    let armour = scaled(q, sum(&ARMOUR_INCREASES), base.armour + get(stats, "local_base_physical_damage_reduction_rating"));
    let evasion_flat = get(stats, "local_base_evasion_rating") + get(stats, "local_evasion_rating_and_energy_shield") + (get(stats, "local_hand_wraps_evasion_rating_per_2_levels") * wraps_level) as i32 as i64 / 2;
    let evasion = scaled(q, sum(&EVASION_INCREASES), base.evasion + evasion_flat);
    let energy_shield = if NO_ENERGY_SHIELD.iter().any(|s| get(stats, s) != 0) {
        0
    } else {
        let flat = get(stats, "local_energy_shield") + get(stats, "local_evasion_rating_and_energy_shield") + (get(stats, "local_hand_wraps_energy_shield_per_2_levels") * wraps_level) as i32 as i64 / 2;
        scaled(q, sum(&ENERGY_SHIELD_INCREASES), base.energy_shield + flat)
    };
    let block = if get(stats, "local_no_block_chance") != 0 { 0 } else { per_hundred((base.block + get(stats, "local_additional_block_chance_%")) * (100 + get(stats, "local_block_chance_+%"))) };
    DefenceValues { armour, evasion, energy_shield, block }
}

/// An equipped item read from the tables: its own values and the stats it gives the character.
#[derive(Debug, Clone, Default)]
pub struct Equipped {
    pub slot: Option<Slot>,
    pub name: String,
    pub class: String,
    pub weapon: Option<WeaponValues>,
    pub defences: Option<DefenceValues>,
    /// Stats for the character, with where each came from.
    pub stats: Vec<(String, i64, String)>,
    /// Stats the item holds, after its mods.
    pub own: ItemStats,
    pub two_handed: bool,
    pub notes: Vec<String>,
}

fn find_base(reader: &RelationalReader, name: &str) -> Result<crate::dat::relational::Ref, String> {
    let table = reader.table("BaseItemTypes").ok_or("no BaseItemTypes table")?;
    let wanted = name.trim();
    let index = table
        .rows()
        .find(|r| r.id().eq_ignore_ascii_case(wanted))
        .or_else(|| table.rows().find(|r| r.str("Name").eq_ignore_ascii_case(wanted)))
        .map(|r| r.index)
        .ok_or_else(|| format!("no base item type named {:?}", name))?;
    Ok(crate::dat::relational::Ref { table, index })
}

/// The row of `table` whose `BaseItemType` key is the given base type.
fn row_for_base<'t>(table: &'t crate::dat::relational::LoadedTable, base: usize) -> Option<Row<'t>> {
    table.rows().find(|r| r.key("BaseItemType") == Some(base))
}

/// The stats a mod gives, by id, with `values` in order and the top of each range for the rest.
fn mod_stats(reader: &RelationalReader, row: Row<'_>, values: &[i64]) -> Vec<(String, i64)> {
    let mut out = Vec::new();
    for (i, (stat, value)) in MOD_STATS.iter().enumerate() {
        let Some(id) = reader.deref_id(row, stat) else { continue };
        let (_, high) = row.interval(value).unwrap_or((0, 0));
        out.push((id, values.get(i).copied().unwrap_or(high)));
    }
    out
}

/// Reads an item's base type and mods, works out its own values, and lists the stats it gives a character of `character_level`.
pub fn equip(reader: &RelationalReader, spec: &ItemSpec, character_level: i64) -> Result<Equipped, String> {
    let base = find_base(reader, &spec.base)?;
    let row = base.row();
    let class = reader.deref_id(row, "ItemClass").unwrap_or_default();
    let mut item = Equipped { slot: Some(spec.slot), name: row.string("Name"), class: class.clone(), ..Equipped::default() };
    let mods = reader.table("Mods").ok_or("no Mods table")?;
    let stats_table = reader.table("Stats").ok_or("no Stats table")?;
    let mut lines: Vec<(String, i64, String)> = Vec::new();
    if !spec.no_implicits {
        for m in reader.deref_list(row, "Implicit_Mods") {
            for (stat, v) in mod_stats(reader, m.row(), &[]) {
                lines.push((stat, v, format!("{} implicit {}", item.name, m.id())));
            }
        }
    }
    for (id, values) in &spec.mods {
        let m = mods.by_id(id).ok_or_else(|| format!("no mod {:?} in Mods", id))?;
        for (stat, v) in mod_stats(reader, m, values) {
            lines.push((stat, v, format!("{} mod {}", item.name, id)));
        }
    }
    for (stat, v) in &spec.stats {
        lines.push((stat.clone(), *v, format!("{} given", item.name)));
    }
    for (stat, v, _) in &lines {
        *item.own.entry(stat.clone()).or_default() += v;
    }

    let wieldable = reader.table("WieldableClasses");
    let wield_index = wieldable.as_ref().and_then(|t| t.rows().find(|r| reader.deref_id(*r, "ItemClass").as_deref() == Some(class.as_str())).map(|r| (r.index, r.bool("TwoWeaponSlots"))));
    let hand = match spec.slot {
        Slot::MainHand => Some("main_hand"),
        Slot::OffHand => Some("off_hand"),
        _ => None,
    };
    let source = format!("{} ({})", item.name, class);
    let mut give = |stat: &str, value: i64, from: &str| {
        if !stat.is_empty() {
            item.stats.push((stat.to_string(), value, from.to_string()));
        }
    };

    if let (Some(hand), Some(weapon)) = (hand, reader.table("WeaponTypes").and_then(|t| row_for_base(&t, base.index).map(|r| weapon_base(r)))) {
        let values = weapon_values(&weapon, &item.own, spec.quality);
        give(&format!("has_{}_weapon", hand), 1, &source);
        give(&format!("has_{}_weapon_stats", hand), 1, &source);
        if let Some((index, two)) = wield_index {
            give(&format!("{}_base_weapon_type", hand), index as i64, &source);
            give(&format!("{}_wieldable_type", hand), index as i64, &source);
            item.two_handed = two;
        }
        for (i, kind) in DAMAGE_TYPES.iter().enumerate() {
            let (low, high) = values.damage[i];
            give(&format!("{}_weapon_minimum_{}_damage", hand, kind), low, &source);
            give(&format!("{}_weapon_maximum_{}_damage", hand, kind), high, &source);
        }
        give(&format!("{}_base_weapon_attack_duration_ms", hand), values.attack_time, &source);
        give(&format!("{}_weapon_critical_strike_chance", hand), values.crit, &source);
        give(&format!("{}_weapon_accuracy_rating", hand), values.accuracy, &source);
        give(&format!("{}_base_maximum_attack_distance", hand), weapon.range, &source);
        if hand == "main_hand" && weapon.reload_time > 0 {
            give("main_hand_base_reload_time", values.reload_time, &source);
        }
        item.weapon = Some(values);
    } else if let Some(hand) = hand {
        if let Some((index, two)) = wield_index {
            give(&format!("{}_wieldable_type", hand), index as i64, &source);
            item.two_handed = two;
        }
    }

    let armour = reader.table("ArmourTypes").and_then(|t| row_for_base(&t, base.index).map(|r| (r.int("Armour"), r.int("Evasion"), r.int("EnergyShield"), r.opt_int("IncreasedMovementSpeed").unwrap_or(0))));
    let block = reader.table("ShieldTypes").and_then(|t| row_for_base(&t, base.index).map(|r| r.int("Block")));
    if armour.is_some() || block.is_some() {
        let (armour_base, evasion, energy_shield, movement) = armour.unwrap_or_default();
        let base_values = DefenceBase { armour: armour_base, evasion, energy_shield, block: block.unwrap_or(0) };
        let values = defence_values(&base_values, &item.own, spec.quality, character_level);
        match spec.slot.defence_stats(Some(class.as_str())) {
            Some([a, e, s]) => {
                give(a, values.armour, &source);
                give(e, values.evasion, &source);
                give(s, values.energy_shield, &source);
            }
            None => item.notes.push(format!("{} has defences, but nothing says what they give in the {} slot", item.name, spec.slot.name())),
        }
        if block.is_some() {
            give("base_block_chance_%_from_shield", values.block, &source);
        }
        if movement != 0 {
            give(ARMOUR_MOVEMENT_SPEED, movement, &source);
        }
        item.defences = Some(values);
    }

    for (stat, value, from) in lines {
        let Some(row) = stats_table.by_id(&stat) else {
            item.notes.push(format!("{}: no stat {:?} in Stats", from, stat));
            continue;
        };
        let alias = match hand {
            Some("main_hand") => reader.deref_id(row, "MainHandAlias_Stat"),
            Some("off_hand") => reader.deref_id(row, "OffHandAlias_Stat"),
            _ => None,
        };
        match alias {
            Some(alias) => item.stats.push((alias, value, from)),
            None if row.bool("IsLocal") => {}
            None => item.stats.push((stat, value, from)),
        }
    }
    Ok(item)
}

fn weapon_base(row: Row<'_>) -> WeaponBase {
    WeaponBase { crit: row.int("CritChance"), min: row.int("DamageMin"), max: row.int("DamageMax"), attack_time: row.int("Speed"), reload_time: row.int("ReloadTime"), range: row.int("RangeMax") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(given: &[(&str, i64)]) -> ItemStats {
        given.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    #[test]
    fn quality_multiplies_the_local_increase_and_each_end_rounds_half_up() {
        let base = WeaponBase { crit: 500, min: 6, max: 10, attack_time: 800, reload_time: 0, range: 11 };
        let v = weapon_values(&base, &stats(&[("local_physical_damage_+%", 50), ("local_minimum_added_physical_damage", 2), ("local_maximum_added_physical_damage", 3)]), 20);
        assert_eq!(v.damage[0], ((1.2f32 * 1.5 * 8.0 + 0.5) as i64, (1.2f32 * 1.5 * 13.0 + 0.5) as i64));
        assert_eq!(v.damage[0], (14, 23));
        assert_eq!(v.attack_time, 800);
        assert_eq!(v.crit, 500);
    }

    #[test]
    fn a_hidden_share_of_base_damage_moves_to_its_element_before_increases() {
        let base = WeaponBase { crit: 500, min: 10, max: 20, attack_time: 1000, ..WeaponBase::default() };
        let v = weapon_values(&base, &stats(&[("local_weapon_implicit_hidden_%_base_damage_is_fire", 30), ("local_minimum_added_fire_damage", 1)]), 0);
        assert_eq!(v.damage[0], (7, 14));
        assert_eq!(v.damage[1], (4, 6));
    }

    #[test]
    fn attack_speed_divides_the_base_time_and_quality_feeds_its_per_quality_stats() {
        let base = WeaponBase { crit: 500, min: 1, max: 2, attack_time: 800, ..WeaponBase::default() };
        let v = weapon_values(&base, &stats(&[("local_attack_speed_+%", 10), ("local_attack_speed_+%_per_8%_quality", 1), ("local_critical_strike_chance_+%", 20), ("local_critical_strike_chance", 100)]), 20);
        assert_eq!(v.attack_time, (800f32 / 1.12f32) as i64);
        assert_eq!(v.crit, 720);
    }

    #[test]
    fn hybrid_increases_count_toward_each_defence_they_name() {
        let base = DefenceBase { armour: 100, evasion: 80, energy_shield: 30, block: 25 };
        let v = defence_values(&base, &stats(&[("local_armour_and_energy_shield_+%", 20), ("local_physical_damage_reduction_rating_+%", 30), ("local_energy_shield", 10), ("local_additional_block_chance_%", 5)]), 10, 1);
        assert_eq!(v.armour, scaled(10, 50, 100));
        assert_eq!(v.evasion, scaled(10, 0, 80));
        assert_eq!(v.energy_shield, scaled(10, 20, 40));
        assert_eq!(v.block, 30);
    }
}
