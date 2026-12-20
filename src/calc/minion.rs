//! A player's minion as the client builds it: its monster variety's object chain, the stats the client sets from the variety's rows, the stats every player minion gets, and what its owner passes on through `MinionStats`.

use crate::calc::character::{self, BaseStats};
use crate::calc::items::ItemSpec;
use crate::calc::skills::{Skill, SkillSpec};
use crate::dat::relational::{FileSource, RelationalReader, Row};
use crate::parsers::object_dsl::{self, ObjectFile};

/// The monster Summon Squire raises.
pub const SQUIRE_VARIETY: &str = "Metadata/Monsters/Companions/SquirePlayerSummoned";
/// The Squire's row in MinionType, which `MinionStats` rows name.
pub const SQUIRE_TYPE: &str = "MercenaryCompanion";
/// Summon Squire as a GrantedEffects id; the Duelist's Esteemed Mentor grants its gem.
pub const SUMMON_SQUIRE: &str = "SquireCompanionPlayer";
/// The ancestor of every companion's object type; `MinionStats` rows marked `CompanionStat` reach only companions.
const COMPANION_BASE: &str = "Metadata/Monsters/Companions/CompanionBase.ot";
const MAX_CHAIN: usize = 16;

/// What the minion holds and uses, and stats given on top.
#[derive(Debug, Clone, Default)]
pub struct MinionSpec {
    pub items: Vec<ItemSpec>,
    pub skill: Option<SkillSpec>,
    pub stats: Vec<(String, i64)>,
}

/// A minion's base stats before its owner's, and whether `CompanionStat` rows reach it.
pub struct Minion {
    pub base: BaseStats,
    pub variety: String,
    pub companion: bool,
}

/// An object type and its ancestors, each ancestor before the files that extend it.
pub fn object_chain(source: &dyn FileSource, path: &str) -> Vec<(String, ObjectFile)> {
    fn visit(source: &dyn FileSource, path: &str, out: &mut Vec<(String, ObjectFile)>, seen: &mut Vec<String>) {
        if seen.len() > MAX_CHAIN || seen.iter().any(|s| s.eq_ignore_ascii_case(path)) {
            return;
        }
        seen.push(path.to_string());
        let Some(bytes) = source.fetch(path) else { return };
        let file = object_dsl::parse(&crate::parsers::utils::decode_text_lossy(&bytes));
        for parent in &file.parents {
            visit(source, &object_dsl::resolve_extends(parent, path), out, seen);
        }
        out.push((path.to_string(), file));
    }
    let mut out = Vec::new();
    visit(source, path, &mut out, &mut Vec::new());
    out
}

/// The chain's `Stats` blocks: a key adds to what the ancestors gave, and `set_<stat>` replaces that stat.
fn chain_stats(reader: &RelationalReader, chain: &[(String, ObjectFile)], out: &mut BaseStats) {
    let stats = reader.table("Stats");
    let is_stat = |id: &str| stats.as_ref().is_some_and(|t| t.by_id(id).is_some());
    for (path, file) in chain {
        let label = path.rsplit('/').next().unwrap_or(path);
        for (key, value) in character::file_stats(file) {
            match key.strip_prefix("set_").filter(|_| !is_stat(&key)) {
                Some(stat) => out.set(stat, value, label),
                None => out.add(&key, value, label),
            }
        }
    }
}

/// A `Monster` block's switch, the last file in the chain to give it deciding.
fn monster_flag(chain: &[(String, ObjectFile)], key: &str) -> bool {
    chain
        .iter()
        .rev()
        .flat_map(|(_, f)| f.components.iter().rev().filter(|c| c.name == "Monster"))
        .flat_map(|c| c.props.iter().rev())
        .find(|p| p.key == key)
        .is_some_and(|p| p.value == "true" || p.value == "1")
}

/// What the client sets on a monster from its MonsterVarieties and MonsterTypes rows unless its `Monster` block turns default stats off; for a monster with attacker stats left on, only the defensive ones are worked out here.
fn variety_stats(reader: &RelationalReader, variety: Row<'_>, chain: &[(String, ObjectFile)], out: &mut BaseStats) -> Result<(), String> {
    if monster_flag(chain, "disable_default_monster_stats") {
        return Ok(());
    }
    let label = format!("{} (MonsterVarieties)", variety.id());
    out.set("uses_default_monster_stats", 1, &label);
    let kind = reader.deref(variety, "MonsterType").ok_or_else(|| format!("{} names no MonsterTypes row", variety.id()))?;
    let kind = kind.row();
    let kind_label = format!("{} (MonsterTypes)", kind.id());
    out.set("monster_base_is_player_summoned", kind.bool("IsSummoned") as i64, &kind_label);
    if monster_flag(chain, "disable_default_attacker_monster_stats") {
        out.set("disable_default_attacker_monster_stats", 1, &label);
    } else {
        out.notes.push(format!("{} keeps the default attacker stats, which are not worked out here", variety.id()));
    }
    if out.values.get("is_trap_object").is_some_and(|v| *v != 0) {
        return Ok(());
    }
    out.set("monster_base_relative_defensiveness", variety.int("LifeMultiplier"), &label);
    out.set("monster_base_relative_poise_threshold_+%_final", variety.int("PoiseThreshold"), &label);
    for (column, stat) in [("EnergyShieldFromLife", "monster_base_int_ratio"), ("Armour", "monster_base_str_ratio"), ("Evasion", "monster_base_dex_ratio")] {
        out.set(stat, kind.int(column), &kind_label);
    }
    Ok(())
}

/// The stats every player minion gets, which the minion base types say to keep in this table rather than in their own files.
fn intrinsic_stats(reader: &RelationalReader, out: &mut BaseStats) {
    let Some(table) = reader.table("PlayerMinionIntrinsicStats") else {
        out.notes.push("no PlayerMinionIntrinsicStats table, so the stats every player minion gets are left out".to_string());
        return;
    };
    for row in table.rows() {
        if let Some(stat) = reader.deref_id(row, "Stat") {
            out.add(&stat, row.int("Value"), "PlayerMinionIntrinsicStats");
        }
    }
}

/// The Squire's base stats before its owner's: its object chain, the client's default monster stats for its variety, every player minion's stats, its level one below its owner's, its items and its skill.
pub fn squire(reader: &RelationalReader, source: &dyn FileSource, owner_level: i64, spec: &MinionSpec) -> Result<Minion, String> {
    let varieties = reader.table("MonsterVarieties").ok_or("no MonsterVarieties table")?;
    let variety = varieties.by_id(SQUIRE_VARIETY).ok_or_else(|| format!("no {} in MonsterVarieties", SQUIRE_VARIETY))?;
    let ot = format!("{}.ot", variety.str("BaseMonsterTypeIndex"));
    let chain = object_chain(source, &ot);
    if chain.is_empty() {
        return Err(format!("{} is not in the install", ot));
    }
    let mut base = BaseStats { class: variety.string("Name"), ..BaseStats::default() };
    chain_stats(reader, &chain, &mut base);
    variety_stats(reader, variety, &chain, &mut base)?;
    intrinsic_stats(reader, &mut base);
    base.set("is_player_minion", 1, "a player's minion");
    let level = (owner_level - 1).max(1);
    base.set("level", level, "one below its owner's (mercenary_companion_level_equals_player_level_minus_1), at least 1");
    character::gear(reader, &spec.items, spec.skill.as_ref(), level, &mut base)?;
    for (stat, value) in &spec.stats {
        base.add(stat, *value, "given");
    }
    let companion = chain.iter().any(|(p, _)| p.eq_ignore_ascii_case(COMPANION_BASE));
    Ok(Minion { base, variety: variety.id().to_string(), companion })
}

/// The stats of the skill that raised a minion that reach the minion itself: all but those Stats marks `CannotGrantToMinion` and the flags of the skill's own types, which is how stats only the minion's calculators read, such as Summon Squire's life-to-tankiness swap, get there.
pub fn granted(reader: &RelationalReader, skill: &Skill) -> Vec<(String, i64, String)> {
    let stats = reader.table("Stats");
    let grantable = |id: &str| stats.as_ref().and_then(|t| t.by_id(id)).is_some_and(|r| !r.bool("CannotGrantToMinion"));
    let flags: Vec<String> = reader.table("ActiveSkillType").map(|t| skill.types.iter().filter_map(|ty| t.by_id(ty).and_then(|r| reader.deref_id(r, "FlagStat"))).collect()).unwrap_or_default();
    skill.stats.iter().filter(|(stat, value, _)| *value != 0 && grantable(stat) && !flags.contains(stat)).cloned().collect()
}

/// The owner's stats that reach a minion of this type, each with the stats it becomes on the minion, from `MinionStats`: a row naming types reaches only those, its second list names types it skips.
pub fn passed_on(reader: &RelationalReader, minion_type: &str, companion: bool) -> Vec<(String, Vec<String>)> {
    let Some(table) = reader.table("MinionStats") else { return Vec::new() };
    table
        .rows()
        .filter(|r| {
            let (only, except) = (reader.deref_list_ids(*r, "MinionType"), reader.deref_list_ids(*r, "MinionType2"));
            (only.is_empty() || only.iter().any(|t| t == minion_type)) && !except.iter().any(|t| t == minion_type) && (companion || !r.bool("CompanionStat"))
        })
        .filter_map(|r| Some((reader.deref_id(r, "MinionStat")?, reader.deref_list_ids(r, "PlayerStat"))))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_monster_block_switch_is_decided_by_the_last_file_that_gives_it() {
        let parent = object_dsl::parse("version 3\nMonster\n{\n\tdisable_default_attacker_monster_stats = true\n}\n");
        let child = object_dsl::parse("version 3\nMonster\n{\n\tdisable_default_attacker_monster_stats = false\n}\n");
        let chain = vec![("a.ot".to_string(), parent), ("b.ot".to_string(), child)];
        assert!(!monster_flag(&chain, "disable_default_attacker_monster_stats"));
        assert!(monster_flag(&chain[..1], "disable_default_attacker_monster_stats"));
        assert!(!monster_flag(&chain, "disable_default_monster_stats"));
    }
}
