//! Formulas read out of the game client: every derived stat it registers, what each one's calculator reads, and named formulas checked by running them.

use crate::dat::client_image::{le32, Image};
use crate::dat::emulate::{self, Arg};
use crate::dat::exe_layout::ClientFile;
use crate::dat::relational::{FileSource, RelationalReader};
use crate::dat::schema::Schema;
use crate::dat::table_store;
use crate::settings::Game;
use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind, Register};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

const STORED: &str = "client_formulas.json";
const TOLERANCE: f32 = 1e-5;
const VOLATILE: [Register; 7] = [Register::RAX, Register::RCX, Register::RDX, Register::R8, Register::R9, Register::R10, Register::R11];
const FLOAT_OPS: [Mnemonic; 9] = [Mnemonic::Movss, Mnemonic::Mulss, Mnemonic::Divss, Mnemonic::Addss, Mnemonic::Subss, Mnemonic::Minss, Mnemonic::Maxss, Mnemonic::Comiss, Mnemonic::Ucomiss];
// `mov edx, <stat>` sits this many bytes before the call that reads the stat.
const STAT_SETUP: std::ops::RangeInclusive<usize> = 5..=13;
// A registration sets up its stat, calculator and inputs within this many bytes of the call.
const REGISTRATION_SETUP: std::ops::RangeInclusive<usize> = 5..=40;
// A stat getter tests the stat's bit in a bitset within this many instructions of its start.
const GETTER_PROLOGUE: usize = 48;
const ACCURACY: [i64; 6] = [1, 40, 300, 1000, 2500, 9000];
const EVASION: [i64; 6] = [0, 15, 200, 1000, 6000, 40000];
const MAX_EVADE: [i64; 3] = [75, 95, 100];
const ARMOUR: [i64; 7] = [-2000, -10, 0, 10, 500, 5000, 40000];
const DAMAGE: [i64; 4] = [1, 25, 400, 5000];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClientFormulas {
    /// How many GameConstants rows the client was found to load.
    pub constants: usize,
    /// Each stat the client derives from others, by its id.
    pub derived: BTreeMap<String, Calculator>,
    pub formulas: Vec<Formula>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Calculator {
    pub at: u32,
    /// The stats it reads, in the order its code reads them.
    pub reads: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constants: Vec<String>,
    /// The numbers written into its code, in the order they appear.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub literals: Vec<f32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Formula {
    pub name: String,
    /// The formula with its coefficients as `{a}`, `{b}`.
    pub expression: String,
    pub at: Option<u32>,
    pub coefficients: BTreeMap<String, f32>,
    /// What it gives where the expression does not apply.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cases: BTreeMap<String, f32>,
    /// How many inputs the client and the expression were run on and agreed.
    pub checked: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

impl Calculator {
    /// Whether two builds' calculators read the same things, in whatever order the compiler put them.
    fn reads_like(&self, other: &Calculator) -> bool {
        let numbers = |c: &Calculator| c.literals.iter().map(|v| v.to_bits()).collect::<BTreeSet<_>>();
        let stats = |c: &Calculator| c.reads.iter().cloned().collect::<BTreeSet<String>>();
        self.constants == other.constants && stats(self) == stats(other) && numbers(self) == numbers(other)
    }
}

/// How the GameConstants loader stores a constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotKind {
    Int,
    Float,
    Double,
}

/// One constant the loader stores, at `at`.
#[derive(Debug, Clone)]
pub struct Slot {
    pub at: u32,
    pub name: String,
    pub kind: SlotKind,
    /// Stored as Value / Divisor rather than Value.
    pub ratio: bool,
}

/// What it takes to run the client's calculators: each derived stat's calculator by stat number, the functions they read stats through, and where the constants live.
#[derive(Debug, Clone, Default)]
pub struct Anchors {
    pub calculators: BTreeMap<u32, u32>,
    pub stat_getters: Vec<u32>,
    /// The fields of a calculator's context its stat getter loads, by offset.
    pub context_fields: Vec<u32>,
    /// The function that hands out the constants, and the address it hands out.
    pub constants_getter: Option<(u32, u32)>,
    pub slots: Vec<Slot>,
}

/// Finds the anchors in a parsed client, given the ids of the patch's GameConstants and Stats rows in row order.
pub(crate) fn anchors(image: &Image, constants: &[String], stats: &[String]) -> Result<Anchors, String> {
    let client = Client::find(image, constants, stats)?;
    let mut slots: Vec<Slot> = client.slots.values().cloned().collect();
    slots.sort_by_key(|s| s.at);
    let mut stat_getters: Vec<u32> = client.stat_getters.iter().copied().collect();
    stat_getters.sort();
    let context_fields = context_fields(image, &stat_getters);
    Ok(Anchors { calculators: client.registered(), stat_getters, context_fields, constants_getter: client.getter, slots })
}

/// The fields the context getter loads off its first argument; it is the getter that falls back to another getter.
fn context_fields(image: &Image, getters: &[u32]) -> Vec<u32> {
    let mut out = BTreeSet::new();
    for &getter in getters {
        let body = image.body(getter).0;
        if !body.iter().any(|i| i.flow_control() == FlowControl::Call && i.near_branch_target() as u32 != getter && getters.contains(&(i.near_branch_target() as u32))) {
            continue;
        }
        let mut aliases = HashSet::from([Register::RCX]);
        for ins in &body {
            if ins.mnemonic() != Mnemonic::Mov || ins.op0_kind() != OpKind::Register || ins.op0_register().size() != 8 {
                continue;
            }
            let to = ins.op0_register();
            match ins.op1_kind() {
                OpKind::Register if aliases.contains(&ins.op1_register()) => {
                    aliases.insert(to);
                }
                OpKind::Memory if ins.memory_index() == Register::None && aliases.contains(&ins.memory_base()) => {
                    out.insert(ins.memory_displacement64() as u32);
                    aliases.remove(&to);
                }
                _ => {
                    aliases.remove(&to);
                }
            }
        }
    }
    out.into_iter().collect()
}

impl Formula {
    /// The expression with its coefficients filled in.
    pub fn text(&self) -> String {
        self.coefficients.iter().fold(self.expression.clone(), |text, (name, value)| text.replace(&format!("{{{}}}", name), &value.to_string()))
    }
}

impl ClientFormulas {
    pub fn formula(&self, name: &str) -> Option<&Formula> {
        self.formulas.iter().find(|f| f.name == name)
    }

    /// Reads the client, given the ids of the patch's GameConstants and Stats rows in row order.
    pub fn read(exe: &[u8], constants: &[String], stats: &[String]) -> Result<Self, String> {
        let image = Image::parse(exe)?;
        let client = Client::find(&image, constants, stats)?;
        let derived: BTreeMap<String, (Calculator, Vec<u32>)> = client.registered().into_iter().filter_map(|(n, at)| Some((client.stat(n)?.clone(), client.describe(at)))).collect();
        let formulas = SHAPES.iter().map(|shape| shape.find(&image, &derived)).collect();
        Ok(Self { constants: client.slots.len(), derived: derived.into_iter().map(|(stat, (calc, _))| (stat, calc)).collect(), formulas })
    }

    /// Reads the client with the GameConstants and Stats ids taken from the patch's tables.
    pub fn read_with(exe: &[u8], tables: &dyn FileSource, schema: &Schema, is_poe2: bool) -> Result<Self, String> {
        let reader = RelationalReader::new(tables, schema, is_poe2);
        let ids = |name: &str| reader.table(name).map(|t| t.rows().map(|r| r.id().to_string()).collect::<Vec<_>>()).ok_or_else(|| format!("no {} table to name the client's {}", name, name));
        Self::read(exe, &ids("GameConstants").unwrap_or_default(), &ids("Stats")?)
    }
}

pub fn stored_path(game: Game, version: &str) -> PathBuf {
    table_store::store_dir(game).join(version).join(STORED)
}

/// The formulas kept beside a patch's tables.
pub fn kept(game: Game, version: &str) -> Option<ClientFormulas> {
    serde_json::from_str(&std::fs::read_to_string(stored_path(game, version)).ok()?).ok()
}

/// Reads the client in the install, else the patch's on the CDN, naming what it finds from the patch's tables.
pub fn read_from(client: &ClientFile, schema: &Schema, game: Game) -> Result<ClientFormulas, String> {
    ClientFormulas::read_with(client.bytes()?, client.files(), schema, game.is_poe2())
}

/// Keeps a patch's formulas beside its tables, where the next patch is compared against them.
pub fn keep(game: Game, version: &str, formulas: &ClientFormulas) -> Result<PathBuf, String> {
    let path = stored_path(game, version);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    }
    let json = serde_json::to_string(formulas).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| format!("{}: {}", path.display(), e))?;
    Ok(path)
}

/// A patch's formulas: the kept copy, else read from the client and kept.
pub fn for_patch(client: &ClientFile, schema: &Schema, game: Game, version: &str) -> Result<ClientFormulas, String> {
    if let Some(kept) = kept(game, version) {
        return Ok(kept);
    }
    let formulas = read_from(client, schema, game)?;
    let _ = keep(game, version, &formulas);
    Ok(formulas)
}

fn names(list: &[&String]) -> String {
    let shown: Vec<&str> = list.iter().take(5).map(|s| s.as_str()).collect();
    match list.len() {
        n if n > 5 => format!("{}, and {} more", shown.join(", "), n - 5),
        _ => shown.join(", "),
    }
}

/// What moved between two patches' readings of the client, one line per change.
pub fn changes(old: &ClientFormulas, new: &ClientFormulas) -> Vec<String> {
    let mut out = Vec::new();
    for f in &new.formulas {
        let Some(was) = old.formula(&f.name) else {
            out.push(format!("{}: read for the first time", f.name));
            continue;
        };
        match (&was.problem, &f.problem) {
            (None, Some(problem)) => out.push(format!("{}: no longer found ({})", f.name, problem)),
            (Some(_), None) => out.push(format!("{}: found again, {}", f.name, f.text())),
            (Some(_), Some(_)) => {}
            (None, None) if was.expression != f.expression => out.push(format!("{}: now {}, was {}", f.name, f.text(), was.text())),
            (None, None) => {
                for (name, value) in f.coefficients.iter().chain(&f.cases) {
                    let before = was.coefficients.get(name).or_else(|| was.cases.get(name));
                    if before != Some(value) {
                        out.push(format!("{}: {} was {}, now {}", f.name, name, before.map_or("absent".to_string(), |v| v.to_string()), value));
                    }
                }
            }
        }
    }
    let added: Vec<&String> = new.derived.keys().filter(|k| !old.derived.contains_key(*k)).collect();
    let removed: Vec<&String> = old.derived.keys().filter(|k| !new.derived.contains_key(*k)).collect();
    let reworked: Vec<&String> = new.derived.iter().filter(|(k, c)| old.derived.get(*k).is_some_and(|o| !o.reads_like(c))).map(|(k, _)| k).collect();
    if !added.is_empty() {
        out.push(format!("{} derived stat(s) added: {}", added.len(), names(&added)));
    }
    if !removed.is_empty() {
        out.push(format!("{} derived stat(s) gone: {}", removed.len(), names(&removed)));
    }
    if !reworked.is_empty() {
        out.push(format!("{} calculator(s) now read other stats, constants or numbers: {}", reworked.len(), names(&reworked)));
    }
    out
}

/// The client's own anchors, found by pattern so nothing carries over from one build to the next.
struct Client<'i, 'a> {
    image: &'i Image<'a>,
    stats: &'i [String],
    /// Where the GameConstants loader stores each constant.
    slots: HashMap<u32, Slot>,
    /// The function that hands out the constants, and the address it hands out.
    getter: Option<(u32, u32)>,
    stat_getters: HashSet<u32>,
    registrar: u32,
    calls: Vec<(u32, u32)>,
}

impl<'i, 'a> Client<'i, 'a> {
    fn find(image: &'i Image<'a>, constants: &[String], stats: &'i [String]) -> Result<Self, String> {
        let calls = image.direct_calls();
        let mut callers: HashMap<u32, usize> = HashMap::new();
        for (_, target) in &calls {
            *callers.entry(*target).or_default() += 1;
        }
        let (slots, loader) = constant_slots(image, constants);
        let getter = constants_getter(image, &slots, loader, &callers);
        let (registrar, stat_getters) = stat_calls(image, &calls, stats.len())?;
        Ok(Self { image, stats, slots, getter, stat_getters, registrar, calls })
    }

    /// The client numbers a stat by its row in Stats, plus one.
    fn stat(&self, number: u32) -> Option<&'i String> {
        self.stats.get((number as usize).checked_sub(1)?)
    }

    /// Each derived stat's number and its calculator, from the calls that register them.
    fn registered(&self) -> BTreeMap<u32, u32> {
        let records: BTreeSet<(u32, u32)> = self.calls.iter().filter(|(_, t)| *t == self.registrar).filter_map(|(site, _)| self.image.entry(*site)).collect();
        let mut out = BTreeMap::new();
        for (begin, end) in records {
            let (mut stat, mut calculator) = (None, None);
            for ins in self.image.decode(begin, end) {
                match ins.mnemonic() {
                    Mnemonic::Mov if ins.op0_kind() == OpKind::Register && ins.op0_register() == Register::EDX && ins.op1_kind() == OpKind::Immediate32 => stat = Some(ins.immediate32()),
                    Mnemonic::Lea if ins.op0_register() == Register::R8 && ins.is_ip_rel_memory_operand() => calculator = Some(ins.ip_rel_memory_address() as u32),
                    Mnemonic::Call if ins.near_branch_target() == self.registrar as u64 => {
                        if let (Some(n), Some(at)) = (stat.take().filter(|n| self.stat(*n).is_some()), calculator.take()) {
                            out.insert(n, at);
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }

    /// What a calculator reads, and the functions it calls.
    fn describe(&self, at: u32) -> (Calculator, Vec<u32>) {
        let (body, tails) = self.image.body(at);
        let (mut reads, mut constants, mut literals, mut callees): (Vec<String>, BTreeSet<String>, Vec<f32>, Vec<u32>) = Default::default();
        let (mut stat, mut live): (Option<u32>, HashSet<Register>) = (None, HashSet::new());
        for ins in &body {
            if ins.mnemonic() == Mnemonic::Mov && ins.op0_kind() == OpKind::Register && ins.op0_register() == Register::EDX && ins.op1_kind() == OpKind::Immediate32 {
                stat = Some(ins.immediate32());
            }
            if ins.flow_control() == FlowControl::Call {
                let target = if ins.op0_kind() == OpKind::NearBranch64 { ins.near_branch_target() as u32 } else { 0 };
                if self.stat_getters.contains(&target) {
                    if let Some(name) = stat.and_then(|n| self.stat(n)).filter(|n| !reads.contains(n)) {
                        reads.push(name.clone());
                    }
                } else if self.getter.is_some_and(|(getter, _)| getter == target) {
                    live = HashSet::from([Register::RAX]);
                    stat = None;
                    continue;
                } else if target != 0 && !callees.contains(&target) {
                    callees.push(target);
                }
                live.retain(|r| !VOLATILE.contains(r));
                stat = None;
                continue;
            }
            if let Some((_, block)) = self.getter {
                for op in 0..ins.op_count() {
                    if ins.op_kind(op) == OpKind::Memory && ins.memory_index() == Register::None && live.contains(&ins.memory_base().full_register()) {
                        if let Some(slot) = self.slots.get(&block.wrapping_add(ins.memory_displacement64() as u32)) {
                            constants.insert(slot.name.clone());
                        }
                    }
                }
            }
            if FLOAT_OPS.contains(&ins.mnemonic()) && ins.is_ip_rel_memory_operand() && ins.op0_kind() != OpKind::Memory {
                if let Some(v) = self.image.float_at(ins.ip_rel_memory_address() as u32).filter(|v| v.is_finite() && !literals.contains(v)) {
                    literals.push(v);
                }
            }
            if ins.mnemonic() == Mnemonic::Mov && ins.op0_kind() == OpKind::Register && ins.op1_kind() == OpKind::Register {
                let (to, from) = (ins.op0_register().full_register(), ins.op1_register().full_register());
                if live.contains(&from) {
                    live.insert(to);
                } else {
                    live.remove(&to);
                }
            } else if ins.op_count() > 0 && ins.op0_kind() == OpKind::Register && !matches!(ins.mnemonic(), Mnemonic::Cmp | Mnemonic::Test) {
                live.remove(&ins.op0_register().full_register());
            }
        }
        for tail in tails {
            if !callees.contains(&tail) {
                callees.push(tail);
            }
        }
        (Calculator { at, reads, constants: constants.into_iter().collect(), literals }, callees)
    }
}

/// UTF-16 strings in the program's data that are one of `wanted`, by address.
fn wide_names(image: &Image, wanted: &HashSet<&str>) -> HashMap<u32, String> {
    let mut out = HashMap::new();
    for section in image.sections.iter().filter(|s| !s.code) {
        let data = image.bytes(section);
        let mut at = 0;
        while at + 1 < data.len() {
            let start = at;
            let mut name = String::new();
            while at + 1 < data.len() && data[at + 1] == 0 && (data[at].is_ascii_alphanumeric() || data[at] == b'_' || data[at] == b' ') {
                name.push(data[at] as char);
                at += 2;
            }
            if name.is_empty() {
                at += 2;
            } else if data.get(at..at + 2) == Some(&[0, 0]) && wanted.contains(name.as_str()) {
                out.insert(section.rva + start as u32, name);
            }
        }
    }
    out
}

/// Where the GameConstants loader stores each constant: it names one, then stores what it found, divided by the row's divisor for a ratio.
fn constant_slots(image: &Image, constants: &[String]) -> (HashMap<u32, Slot>, Option<u32>) {
    let wanted: HashSet<&str> = constants.iter().map(|s| s.as_str()).collect();
    let names = wide_names(image, &wanted);
    let mut owners: HashMap<u32, usize> = HashMap::new();
    for site in image.references(&names.keys().copied().collect()).values().flatten() {
        if let Some((begin, _)) = image.function(*site) {
            *owners.entry(begin).or_default() += 1;
        }
    }
    let Some(loader) = owners.into_iter().max_by_key(|(begin, n)| (*n, *begin)).map(|(begin, _)| begin) else { return (HashMap::new(), None) };
    let mut slots = HashMap::new();
    let (mut pending, mut divided): (Option<&String>, bool) = (None, false);
    for ins in image.body(loader).0 {
        if ins.mnemonic() == Mnemonic::Lea && ins.is_ip_rel_memory_operand() {
            if let Some(name) = names.get(&(ins.ip_rel_memory_address() as u32)) {
                (pending, divided) = (Some(name), false);
                continue;
            }
        }
        if pending.is_some() && matches!(ins.mnemonic(), Mnemonic::Divss | Mnemonic::Divsd) {
            divided = true;
        }
        if let Some(name) = pending.filter(|_| ins.op_count() == 2 && ins.op0_kind() == OpKind::Memory && ins.is_ip_rel_memory_operand()) {
            let kind = match ins.mnemonic() {
                Mnemonic::Movss => SlotKind::Float,
                Mnemonic::Movsd => SlotKind::Double,
                _ => SlotKind::Int,
            };
            let at = ins.ip_rel_memory_address() as u32;
            slots.insert(at, Slot { at, name: name.clone(), kind, ratio: divided });
            pending = None;
        }
    }
    (slots, Some(loader))
}

/// The most called function that hands out the address of the constants.
fn constants_getter(image: &Image, slots: &HashMap<u32, Slot>, loader: Option<u32>, callers: &HashMap<u32, usize>) -> Option<(u32, u32)> {
    let low = *slots.keys().min()?;
    let near: HashSet<u32> = (low.saturating_sub(0x40)..=low).collect();
    let mut best: Option<(usize, u32, u32)> = None;
    for site in image.references(&near).values().flatten() {
        let Some((begin, _)) = image.function(*site).filter(|(begin, _)| Some(*begin) != loader) else { continue };
        let (body, _) = image.body(begin);
        let Some(block) = body.iter().find(|i| i.mnemonic() == Mnemonic::Lea && i.is_ip_rel_memory_operand() && near.contains(&(i.ip_rel_memory_address() as u32))) else { continue };
        let calls = callers.get(&begin).copied().unwrap_or(0);
        if best.is_none_or(|(most, _, _)| calls > most) {
            best = Some((calls, begin, block.ip_rel_memory_address() as u32));
        }
    }
    best.map(|(_, getter, block)| (getter, block))
}

/// The registrar (called with a stat, its calculator and its inputs) and the functions that read a stat by number.
fn stat_calls(image: &Image, calls: &[(u32, u32)], stat_count: usize) -> Result<(u32, HashSet<u32>), String> {
    let (mut readers, mut registrars): (HashMap<u32, usize>, HashMap<u32, usize>) = Default::default();
    for &(site, target) in calls {
        let Some(at) = image.offset(site) else { continue };
        let byte = |back: usize| at.checked_sub(back).and_then(|p| image.data.get(p)).copied();
        let stat_at = |back: usize| byte(back) == Some(0xBA) && le32(image.data, at - back + 1).is_some_and(|n| n >= 1 && n as usize <= stat_count);
        let close = STAT_SETUP.into_iter().any(stat_at);
        let near = close || REGISTRATION_SETUP.into_iter().any(stat_at);
        let calculator = REGISTRATION_SETUP.into_iter().any(|back| byte(back) == Some(0x4C) && byte(back - 1) == Some(0x8D) && byte(back - 2) == Some(0x05));
        if close {
            *readers.entry(target).or_default() += 1;
        }
        if near && calculator {
            *registrars.entry(target).or_default() += 1;
        }
    }
    let registrar = registrars.into_iter().max_by_key(|(t, n)| (*n, *t)).map(|(t, _)| t).ok_or("no derived stats are registered in this program")?;
    let most = readers.values().copied().max().unwrap_or(0);
    Ok((registrar, readers.into_iter().filter(|(t, n)| *t != registrar && n * 20 >= most && tests_a_stat_bit(image, *t)).map(|(t, _)| t).collect()))
}

/// Whether a function finds its stat's bit in a bitset first (`stat >> 5` and `stat & 31`), as a stat getter does and the allocators and lookups called with the same setup do not.
fn tests_a_stat_bit(image: &Image, at: u32) -> bool {
    let start: Vec<Instruction> = image.body(at).0.into_iter().take(GETTER_PROLOGUE).collect();
    let immediate = |i: &Instruction, value: u64| i.op_count() == 2 && i.try_immediate(1).is_ok_and(|v| v == value);
    start.iter().any(|i| matches!(i.mnemonic(), Mnemonic::Shr | Mnemonic::Sar) && immediate(i, 5)) && start.iter().any(|i| i.mnemonic() == Mnemonic::And && immediate(i, 0x1F))
}

type Runner<'r> = &'r dyn Fn(&[Arg]) -> Result<f32, String>;

#[derive(Debug, Default)]
struct Fit {
    coefficients: BTreeMap<String, f32>,
    cases: BTreeMap<String, f32>,
    checked: usize,
}

/// One way a formula can be written, with the solver that finds its coefficients and checks them.
struct Form {
    expression: &'static str,
    fit: fn(Runner, &[f32]) -> Result<Fit, String>,
}

/// A named formula: the calculators that lead to it and the forms it is known to take.
struct Shape {
    name: &'static str,
    anchored: fn(&str, &Calculator) -> bool,
    forms: &'static [Form],
}

const HIT_RATIO: Form = Form {
    expression: "{a} × accuracy / (accuracy + {b} × evasion), held between 1 − DefaultMaxEvadeChancePercent / 100 and 1 (no upper bound with chance_to_hit_uncapped)",
    fit: |run, literals| hit_chance(run, literals, false),
};

const HIT_POWER: Form = Form {
    expression: "{a} × accuracy / (accuracy + (evasion / {b})^{c}), held between {lowest} and 1",
    fit: hit_chance_power,
};

const SHAPES: [Shape; 3] = [
    Shape { name: "Hit chance", anchored: hit_anchor, forms: &[HIT_RATIO, HIT_POWER] },
    Shape {
        name: "Hit chance against players",
        anchored: hit_anchor,
        forms: &[Form {
            expression: "1 − {a} × evasion / (evasion + {b} × accuracy), held between 1 − DefaultMaxEvadeChancePercent / 100 and 1 (no upper bound with chance_to_hit_uncapped)",
            fit: |run, literals| hit_chance(run, literals, true),
        }],
    },
    Shape {
        name: "Armour damage reduction",
        anchored: |stat, calc| stat.contains("physical_damage_reduction") && calc.reads.iter().any(|r| r == "armour" || r == "physical_damage_reduction_rating"),
        forms: &[Form { expression: "min(maximum reduction, additional reduction + armour / (|armour| + {a} × damage)) − reduction removed", fit: armour }],
    },
];

fn hit_anchor(stat: &str, calc: &Calculator) -> bool {
    stat.contains("chance_to_hit") || calc.constants.iter().any(|c| c == "DefaultMaxEvadeChancePercent")
}

impl Shape {
    /// Tries each function the anchored calculators call, and keeps the first that one of the forms reproduces.
    fn find(&self, image: &Image, derived: &BTreeMap<String, (Calculator, Vec<u32>)>) -> Formula {
        let anchors: Vec<&String> = derived.iter().filter(|(stat, (calc, _))| (self.anchored)(stat, calc)).map(|(stat, _)| stat).collect();
        let candidates: BTreeSet<u32> = anchors.iter().flat_map(|stat| derived[*stat].1.iter().copied()).collect();
        let mut first_problem = None;
        for &at in &candidates {
            let literals: Vec<f32> = image.body(at).0.iter().filter(|i| i.is_ip_rel_memory_operand()).filter_map(|i| image.float_at(i.ip_rel_memory_address() as u32)).filter(|v| v.is_finite()).collect();
            let run = |args: &[Arg]| emulate::run(image, at, args);
            for form in self.forms {
                match (form.fit)(&run, &literals) {
                    Ok(fit) => {
                        return Formula { name: self.name.to_string(), expression: form.expression.to_string(), at: Some(at), coefficients: fit.coefficients, cases: fit.cases, checked: fit.checked, problem: None };
                    }
                    Err(e) => {
                        first_problem.get_or_insert(format!("{:#x}: {}", at, e));
                    }
                }
            }
        }
        let problem = match (anchors.len(), candidates.len(), first_problem) {
            (0, _, _) => "no calculator leads to it in this client".to_string(),
            (_, 0, _) => format!("its calculators call no helper, so it is written into them ({})", names(&anchors)),
            (_, n, Some(first)) => format!("none of the {} functions its calculators call behaves like it; the first: {}", n, first),
            (_, n, None) => format!("none of the {} functions its calculators call behaves like it", n),
        };
        Formula { name: self.name.to_string(), expression: self.forms[0].expression.to_string(), problem: Some(problem), ..Formula::default() }
    }
}

/// A solved coefficient, replaced by the number in the function's code it matches.
fn snap(value: f32, literals: &[f32]) -> f32 {
    literals.iter().copied().find(|l| (l - value).abs() <= 1e-4 * value.abs().max(1.0)).unwrap_or(value)
}

fn agrees(client: f32, expression: f32) -> bool {
    client == expression || (client - expression).abs() <= TOLERANCE
}

/// Arguments: accuracy, evasion, whether hit chance is uncapped, the maximum evade chance in percent.
fn hit_chance(run: Runner, literals: &[f32], against_players: bool) -> Result<Fit, String> {
    let at = |accuracy: i64, evasion: i64, uncapped: bool, max_evade: i64| run(&[Arg::Int(accuracy), Arg::Int(evasion), Arg::Int(uncapped as i64), Arg::Int(max_evade)]);
    let (a, b) = if against_players {
        let a = snap(1.0 - at(0, 1000, true, 100)?, literals);
        (a, snap(a / (1.0 - at(1000, 1000, true, 100)?) - 1.0, literals))
    } else {
        let a = snap(at(1000, 0, true, 100)?, literals);
        (a, snap(a / at(1000, 1000, true, 100)? - 1.0, literals))
    };
    if !a.is_finite() || !b.is_finite() {
        return Err("gives no finite coefficients".to_string());
    }
    let mut checked = 0;
    for accuracy in ACCURACY {
        for evasion in EVASION {
            for uncapped in [false, true] {
                for max_evade in MAX_EVADE {
                    let (acc, eva) = (accuracy as f32, evasion as f32);
                    let x = if against_players { 1.0 - a * eva / (eva + b * acc) } else { a * acc / (acc + b * eva) };
                    let low = 1.0 - (max_evade as f32 / 100.0).clamp(0.0, 1.0);
                    let expected = x.max(low).min(if uncapped { f32::INFINITY } else { 1.0 });
                    let client = at(accuracy, evasion, uncapped, max_evade)?;
                    if !agrees(client, expected) {
                        return Err(format!("at accuracy {} and evasion {} it gives {}, the expression {}", accuracy, evasion, client, expected));
                    }
                    checked += 1;
                }
            }
        }
    }
    let cases = BTreeMap::from([("accuracy and evasion both 0".to_string(), at(0, 0, false, 95)?)]);
    Ok(Fit { coefficients: BTreeMap::from([("a".to_string(), a), ("b".to_string(), b)]), cases, checked })
}

/// Arguments: accuracy and evasion; the bounds are fixed in the code.
fn hit_chance_power(run: Runner, literals: &[f32]) -> Result<Fit, String> {
    let at = |accuracy: i64, evasion: i64| run(&[Arg::Int(accuracy), Arg::Int(evasion)]);
    let lowest = at(1, 100_000_000)?;
    let between = |v: f32| v > lowest && v < 1.0;
    let (a1, a2, e1, e2) = (100.0f32, 300.0f32, 2000.0f32, 20000.0f32);
    let (f11, f21, f12) = (at(100, 2000)?, at(300, 2000)?, at(100, 20000)?);
    if !(lowest > 0.0 && lowest < 1.0 && between(f11) && between(f21) && between(f12)) {
        return Err(format!("gives {}, {} and {} with a floor of {}, not a ratio held between bounds", f11, f21, f12, lowest));
    }
    let a = snap((a1 - a2) / (a1 / f11 - a2 / f21), literals);
    let (p1, p2) = (a * a1 / f11 - a1, a * a1 / f12 - a1);
    let c = snap((p1 / p2).ln() / (e1 / e2).ln(), literals);
    let b = snap(e1 / p1.powf(1.0 / c), literals);
    if ![a, b, c].iter().all(|v| v.is_finite() && *v > 0.0) {
        return Err("gives no positive coefficients".to_string());
    }
    let mut checked = 0;
    for accuracy in ACCURACY {
        for evasion in EVASION {
            let (acc, eva) = (accuracy as f32, evasion as f32);
            let expected = (a * acc / (acc + (eva / b).powf(c))).max(lowest).min(1.0);
            let client = at(accuracy, evasion)?;
            if !agrees(client, expected) {
                return Err(format!("at accuracy {} and evasion {} it gives {}, the expression {}", accuracy, evasion, client, expected));
            }
            checked += 1;
        }
    }
    let coefficients = BTreeMap::from([("a".to_string(), a), ("b".to_string(), b), ("c".to_string(), c), ("lowest".to_string(), lowest)]);
    Ok(Fit { coefficients, cases: BTreeMap::from([("accuracy and evasion both 0".to_string(), at(0, 0)?)]), checked })
}

/// Arguments: armour, additional reduction, maximum reduction and reduction removed in percent, then the damage on the stack.
fn armour(run: Runner, literals: &[f32]) -> Result<Fit, String> {
    let at = |armour: i64, additional: i64, maximum: i64, removed: i64, damage: i64| run(&[Arg::Int(armour), Arg::Int(additional), Arg::Int(maximum), Arg::Int(removed), Arg::Int(damage)]);
    let a = snap((1000.0 / at(1000, 0, 100, 0, 100)? - 1000.0) / 100.0, literals);
    if !a.is_finite() || a <= 0.0 {
        return Err("gives no positive coefficient".to_string());
    }
    let mut checked = 0;
    for armour in ARMOUR {
        for damage in DAMAGE {
            for additional in [0, 15] {
                for maximum in [50, 90, 100] {
                    for removed in [0, 5] {
                        let x = if armour + damage == 0 { 0.0 } else { armour as f32 / ((armour as f32).abs() + a * damage as f32) };
                        let expected = (maximum as f32 / 100.0).min(additional as f32 / 100.0 + x) - removed as f32 / 100.0;
                        let client = at(armour, additional, maximum, removed, damage)?;
                        if !agrees(client, expected) {
                            return Err(format!("at armour {} and damage {} it gives {}, the expression {}", armour, damage, client, expected));
                        }
                        checked += 1;
                    }
                }
            }
        }
    }
    Ok(Fit { coefficients: BTreeMap::from([("a".to_string(), a)]), cases: BTreeMap::new(), checked })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ints(args: &[Arg]) -> Vec<f32> {
        let mut v: Vec<f32> = args.iter().map(|Arg::Int(v)| *v as f32).collect();
        v.resize(5, 0.0);
        v
    }

    fn clamp(x: f32, args: &[f32]) -> f32 {
        x.max(1.0 - (args[3] / 100.0).clamp(0.0, 1.0)).min(if args[2] != 0.0 { f32::INFINITY } else { 1.0 })
    }

    fn player(args: &[Arg]) -> Result<f32, String> {
        let v = ints(args);
        if v[0] == 0.0 && v[1] == 0.0 {
            return Ok(0.75);
        }
        Ok(clamp(1.25 * v[0] / (v[0] + 0.3 * v[1]), &v))
    }

    fn monster(args: &[Arg]) -> Result<f32, String> {
        let v = ints(args);
        Ok(clamp(1.0 - 0.95 * v[1] / (v[1] + 4.0 * v[0]), &v))
    }

    #[test]
    fn solves_hit_chance_and_snaps_to_the_numbers_in_the_code() {
        let fit = hit_chance(&player, &[0.75, 1.0, 1.25, 0.3, 100.0], false).unwrap();
        assert_eq!(fit.coefficients["a"], 1.25);
        assert_eq!(fit.coefficients["b"], 0.3);
        assert_eq!(fit.cases["accuracy and evasion both 0"], 0.75);
        assert_eq!(fit.checked, 216);
    }

    #[test]
    fn tells_the_two_hit_chance_formulas_apart() {
        assert!(hit_chance(&monster, &[0.95, 4.0], false).is_err());
        assert!(hit_chance(&player, &[1.25, 0.3], true).is_err());
        let fit = hit_chance(&monster, &[0.95, 4.0], true).unwrap();
        assert_eq!((fit.coefficients["a"], fit.coefficients["b"]), (0.95, 4.0));
    }

    #[test]
    fn solves_the_power_form_with_its_floor() {
        let client = |args: &[Arg]| -> Result<f32, String> {
            let v = ints(args);
            if v[0] == 0.0 && v[1] == 0.0 {
                return Ok(0.75);
            }
            Ok((1.25 * v[0] / (v[0] + (v[1] / 5.0).powf(0.9))).clamp(0.05, 1.0))
        };
        let fit = hit_chance_power(&client, &[0.75, 0.9, 5.0, 1.25]).unwrap();
        assert_eq!([fit.coefficients["a"], fit.coefficients["b"], fit.coefficients["c"], fit.coefficients["lowest"]], [1.25, 5.0, 0.9, 0.05]);
        assert!(hit_chance_power(&player, &[1.25, 0.3]).is_err());
        assert!(hit_chance(&client, &[0.75, 0.9, 5.0, 1.25], false).is_err());
    }

    #[test]
    fn solves_armour_with_negative_armour_and_its_caps() {
        let client = |args: &[Arg]| -> Result<f32, String> {
            let v = ints(args);
            let x = if v[0] + v[4] == 0.0 { 0.0 } else { v[0] / (v[0].abs() + 10.0 * v[4]) };
            Ok((v[2] / 100.0).min(v[1] / 100.0 + x) - v[3] / 100.0)
        };
        let fit = armour(&client, &[10.0, 100.0]).unwrap();
        assert_eq!(fit.coefficients["a"], 10.0);
        assert_eq!(fit.checked, 336);
        assert!(armour(&|_: &[Arg]| Ok(0.5), &[]).is_err());
    }

    #[test]
    fn reports_a_moved_coefficient_and_new_stats() {
        let formula = |b: f32| Formula { name: "Hit chance".into(), expression: "{a} {b}".into(), coefficients: BTreeMap::from([("a".into(), 1.25), ("b".into(), b)]), checked: 1, ..Formula::default() };
        let old = ClientFormulas { formulas: vec![formula(0.3)], ..ClientFormulas::default() };
        let mut new = ClientFormulas { formulas: vec![formula(0.25)], ..ClientFormulas::default() };
        new.derived.insert("chance_to_hit_%".into(), Calculator::default());
        assert_eq!(changes(&old, &new), vec!["Hit chance: b was 0.3, now 0.25".to_string(), "1 derived stat(s) added: chance_to_hit_%".to_string()]);
        assert_eq!(new.formulas[0].text(), "1.25 0.25");
    }

    #[test]
    fn a_calculator_compiled_in_another_order_has_not_changed() {
        let calc = |reads: &[&str], literals: &[f32]| Calculator { reads: reads.iter().map(|r| r.to_string()).collect(), literals: literals.to_vec(), ..Calculator::default() };
        let with = |c: Calculator| ClientFormulas { derived: BTreeMap::from([("armour".to_string(), c)]), ..ClientFormulas::default() };
        let old = with(calc(&["a", "b"], &[100.0, 0.5]));
        assert!(changes(&old, &with(calc(&["b", "a"], &[0.5, 100.0]))).is_empty());
        assert_eq!(changes(&old, &with(calc(&["a", "b"], &[100.0, 0.25]))), vec!["1 calculator(s) now read other stats, constants or numbers: armour".to_string()]);
    }
}

#[cfg(test)]
mod real_data_tests {
    use super::*;
    use crate::dat::table_store::StoredTables;
    use crate::settings::AppSettings;
    use std::path::Path;

    /// `cargo test --release client_formulas_real_data -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn client_formulas_real_data() {
        let settings = AppSettings::load();
        let path = settings.schema_local_path.clone().map(PathBuf::from).unwrap_or_else(|| AppSettings::get_app_data_dir().join("schema.min.json"));
        let schema: Schema = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut games = 0;
        for game in [Game::Poe2, Game::Poe1] {
            let exe = settings.ggpk_path_for(game).and_then(|p| Path::new(p).parent().and_then(crate::dat::exe_layout::client_binary));
            let (Some(exe), Some(version)) = (exe, table_store::versions(game).into_iter().next()) else { continue };
            let stored = StoredTables::open(game, &version).unwrap();
            let started = std::time::Instant::now();
            let found = ClientFormulas::read_with(&std::fs::read(&exe).unwrap(), &stored, &schema, game.is_poe2()).unwrap();
            println!("{}: {} derived stats, {} constants, in {:.1?}, against kept patch {}", game.label(), found.derived.len(), found.constants, started.elapsed(), version);
            for f in &found.formulas {
                match &f.problem {
                    None => println!("  {} at {:#x}: {} (checked on {}; {:?})", f.name, f.at.unwrap_or(0), f.text(), f.checked, f.cases),
                    Some(problem) => println!("  {}: {}", f.name, problem),
                }
            }
            assert!(found.derived.len() > 2000, "too few derived stats");
            if game == Game::Poe2 {
                let coefficients = |name: &str| found.formula(name).map(|f| f.coefficients.values().copied().collect::<Vec<_>>()).unwrap_or_default();
                assert_eq!(coefficients("Hit chance"), vec![1.25, 0.3]);
                assert_eq!(coefficients("Hit chance against players"), vec![0.95, 4.0]);
                assert_eq!(coefficients("Armour damage reduction"), vec![10.0]);
            }
            games += 1;
        }
        assert!(games > 0, "no configured install with a client and kept tables");
    }
}
