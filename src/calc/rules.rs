//! Derived stats whose calculators read a table through the client's own table loader, worked out here from the same table.

use crate::calc::Rule;
use crate::dat::client_image::Image;
use crate::dat::relational::RelationalReader;
use iced_x86::{Mnemonic, OpKind};
use std::collections::{BTreeMap, HashMap};

const FLAT_PHYSICAL_TABLE: &str = "FlatPhysicalDamageValues";
const FLAT_PHYSICAL_PATH: &str = "Data/Balance/FlatPhysicalDamageValues.dat";
const SCALING: &str = "Standard";
const LEVEL_CAP: u32 = 40;
/// The parent gem's level when it has one, else the gem's own.
const GEM_LEVELS: [&str; 2] = ["parent_active_skill_gem_level", "active_skill_gem_level"];
const FLAT_PHYSICAL: [(&str, &str); 2] = [("flat_minimum_physical_damage_from_gem_level", "MinPhys"), ("flat_maximum_physical_damage_from_gem_level", "MaxPhys")];

/// Rules for the calculators that read a table, each kept only where the calculator's code still names that table, row and level cap; notes say what was left to run as it is.
pub fn table_rules(image: &Image, calculators: &BTreeMap<u32, u32>, number: &HashMap<&str, u32>, reader: &RelationalReader) -> (Vec<(u32, Rule)>, Vec<String>) {
    let (mut rules, mut notes) = (Vec::new(), Vec::new());
    let Some(table) = reader.table(FLAT_PHYSICAL_TABLE) else {
        notes.push(format!("no {} table, so the gem-level flat damage calculators run as they are", FLAT_PHYSICAL_TABLE));
        return (rules, notes);
    };
    let Some(reads) = GEM_LEVELS.iter().map(|s| number.get(s).copied()).collect::<Option<Vec<u32>>>() else { return (rules, notes) };
    for (stat, column) in FLAT_PHYSICAL {
        let Some(at) = number.get(stat).and_then(|n| calculators.get(n)) else { continue };
        if !names(image, *at, &[FLAT_PHYSICAL_PATH, SCALING], LEVEL_CAP) {
            notes.push(format!("{}: its calculator no longer reads {} at {} up to level {}, so it runs as it is", stat, FLAT_PHYSICAL_TABLE, SCALING, LEVEL_CAP));
            continue;
        }
        let by_level: HashMap<i32, i32> =
            table.rows().filter(|r| reader.deref_id(*r, "ScalingType").as_deref() == Some(SCALING)).map(|r| (r.int("GemLevel") as i32, r.int(column) as i32)).collect();
        let work = move |levels: &[i32]| {
            let level = if levels[0] != 0 { levels[0] } else { levels[1] }.min(LEVEL_CAP as i32);
            if level < 1 { 0 } else { by_level.get(&level).copied().unwrap_or(0) }
        };
        rules.push((number[stat], Rule { reads: reads.clone(), work: Box::new(work) }));
    }
    (rules, notes)
}

/// Whether a calculator's code names each of `strings` and holds `cap` as a whole number.
fn names(image: &Image, at: u32, strings: &[&str], cap: u32) -> bool {
    let body = image.body(at).0;
    let found: Vec<String> = body.iter().filter(|i| i.mnemonic() == Mnemonic::Lea && i.is_ip_rel_memory_operand()).filter_map(|i| image.wide_string(i.ip_rel_memory_address() as u32)).collect();
    strings.iter().all(|s| found.iter().any(|f| f == s)) && body.iter().any(|i| i.mnemonic() == Mnemonic::Mov && i.op1_kind() == OpKind::Immediate32 && i.immediate32() == cap)
}
