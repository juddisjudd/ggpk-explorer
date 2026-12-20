//! A character's stats worked out by the game client's own calculators, run on the stats the game data gives the character.

pub mod character;
pub mod enemy;
pub mod items;
pub mod minion;
pub mod rules;
pub mod skills;

use crate::dat::client_image::Image;
use crate::dat::emulate::{Cpu, Host};
use crate::dat::exe_formulas::{Anchors, SlotKind};
use crate::dat::reader::DatReader;
use crate::dat::relational::{fetch_table, FileSource};
use iced_x86::{Mnemonic, OpKind, Register};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const HEAP: u64 = 0x1000_0000;
// Each field of the context a calculator gets points at a zeroed block this size, enough for a value per stat.
const FIELD_BLOCK: u64 = 0x4_0000;
const STEPS: usize = 400_000;
/// Where the tables served to calculators are laid out, well past the context's blocks.
const TABLE_HEAP: u64 = 0x4000_0000;
/// A table handle as the client's calculators read it: its rows' bounds at +0x28, a count it keeps at +0x38 and a reference count at +0x3C.
const HANDLE_ROWS: u64 = 0x28;
const HANDLE_SIZE: u64 = 0x100;

/// The three calls a calculator makes to read a table: the table store, the lookup of a table in it by path, and the call that makes sure the table is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TableCalls {
    pub store: u32,
    pub find: u32,
    pub ensure: u32,
}

/// A table's rows as the client keeps them: fixed-size rows end to end, as in the file.
pub struct ClientTable {
    pub rows: Vec<u8>,
    pub row_size: usize,
}

/// The tables at the client's paths, read from the game files, with a note for each one that is missing.
pub fn load_tables(source: &dyn FileSource, paths: &BTreeSet<String>) -> (HashMap<String, ClientTable>, Vec<String>) {
    let (mut tables, mut notes) = (HashMap::new(), Vec::new());
    for path in paths {
        let name = path.rsplit('/').next().unwrap_or(path).split('.').next().unwrap_or(path);
        let Some(dat) = fetch_table(source, name).and_then(|(file, bytes)| DatReader::new(bytes, &file).ok()) else {
            notes.push(format!("{} is not in the install, so calculators that read it stop", path));
            continue;
        };
        let row_size = dat.row_length.unwrap_or(0);
        let rows = dat.get_data().get(4..4 + dat.row_count as usize * row_size).map(|r| r.to_vec()).unwrap_or_default();
        tables.insert(path.clone(), ClientTable { rows, row_size });
    }
    (tables, notes)
}

/// The table calls most calculators that name a table make, and every table path they name.
pub fn table_calls(image: &Image, anchors: &Anchors) -> (Option<TableCalls>, BTreeSet<String>) {
    let (mut votes, mut paths): (HashMap<TableCalls, usize>, BTreeSet<String>) = Default::default();
    let getter = |at: u32| anchors.stat_getters.contains(&at) || anchors.constants_getter.is_some_and(|(g, _)| g == at);
    for &at in anchors.calculators.values() {
        let body = image.body(at).0;
        let Some((named, path)) = body.iter().enumerate().find_map(|(i, ins)| {
            let path = (ins.mnemonic() == Mnemonic::Lea && ins.is_ip_rel_memory_operand()).then(|| image.wide_string(ins.ip_rel_memory_address() as u32)).flatten()?;
            path.to_ascii_lowercase().ends_with(".dat").then_some((i, path))
        }) else {
            continue;
        };
        paths.insert(path);
        let calls: Vec<u32> = body[named..].iter().filter(|i| i.mnemonic() == Mnemonic::Call && i.op0_kind() == OpKind::NearBranch64).map(|i| i.near_branch_target() as u32).filter(|t| !getter(*t)).take(3).collect();
        if let [store, find, ensure] = calls[..] {
            *votes.entry(TableCalls { store, find, ensure }).or_default() += 1;
        }
    }
    (votes.into_iter().max_by_key(|(calls, n)| (*n, calls.store)).map(|(calls, _)| calls), paths)
}

/// The client's derived-stat graph, ready to run on a set of base stats.
pub struct Engine<'i, 'a> {
    cpu: Cpu<'i, 'a>,
    graph: Graph,
    base: u64,
}

/// A derived stat worked out here rather than by its calculator: the stats it reads, and what it makes of them.
pub struct Rule {
    pub reads: Vec<u32>,
    pub work: Box<dyn Fn(&[i32]) -> i32 + Send>,
}

struct Graph {
    calculators: HashMap<u32, u64>,
    rules: HashMap<u32, Rule>,
    getters: Vec<u64>,
    constants: Option<(u64, u64)>,
    tables: Option<(TableCalls, u64)>,
    /// Each served table's handle, by its path in lower case.
    handles: HashMap<String, u64>,
    context: u64,
    fields: Vec<(u64, u64)>,
    inputs: HashMap<u32, i32>,
    memo: HashMap<u32, i32>,
    active: Vec<u32>,
    failures: BTreeMap<u32, String>,
    reads: HashMap<u32, BTreeSet<u32>>,
}

impl<'i, 'a> Engine<'i, 'a> {
    /// Sets up the client's memory: the constants where its loader would store them, and a context for its calculators.
    pub fn new(image: &'i Image<'a>, anchors: &Anchors, constants: &HashMap<String, (i64, i64)>) -> Result<Self, String> {
        if anchors.stat_getters.is_empty() {
            return Err("no stat getters found in the client".to_string());
        }
        let mut cpu = Cpu::new(image);
        cpu.max_steps = STEPS;
        let base = image.base;
        for slot in &anchors.slots {
            let Some(&(value, divisor)) = constants.get(&slot.name) else { continue };
            let real = if slot.ratio && divisor != 0 { value as f64 / divisor as f64 } else { value as f64 };
            let bytes = match slot.kind {
                SlotKind::Int => (value as i32).to_le_bytes().to_vec(),
                SlotKind::Float => (real as f32).to_le_bytes().to_vec(),
                SlotKind::Double => real.to_le_bytes().to_vec(),
            };
            cpu.store(base + slot.at as u64, &bytes)?;
        }
        let fields: Vec<(u64, u64)> = anchors.context_fields.iter().enumerate().map(|(i, offset)| (*offset as u64, HEAP + FIELD_BLOCK * (i as u64 + 1))).collect();
        cpu.map(HEAP, FIELD_BLOCK * (fields.len() as u64 + 1));
        let getters: Vec<u64> = anchors.stat_getters.iter().map(|g| base + *g as u64).collect();
        let constants = anchors.constants_getter.map(|(getter, block)| (base + getter as u64, base + block as u64));
        for at in getters.iter().copied().chain(constants.map(|(getter, _)| getter)) {
            cpu.hook(at);
        }
        let graph = Graph {
            calculators: anchors.calculators.iter().map(|(n, at)| (*n, base + *at as u64)).collect(),
            rules: HashMap::new(),
            getters,
            constants,
            tables: None,
            handles: HashMap::new(),
            context: HEAP,
            fields,
            inputs: HashMap::new(),
            memo: HashMap::new(),
            active: Vec::new(),
            failures: BTreeMap::new(),
            reads: HashMap::new(),
        };
        Ok(Self { cpu, graph, base })
    }

    /// Answers the client's table calls with these tables, by path, so calculators that read a table run their own code on its rows.
    pub fn serve_tables(&mut self, calls: TableCalls, tables: &HashMap<String, ClientTable>) -> Result<(), String> {
        let base = self.base;
        let size: u64 = tables.values().map(|t| HANDLE_SIZE + (t.rows.len() as u64 + 15) / 16 * 16).sum::<u64>() + HANDLE_SIZE;
        self.cpu.map(TABLE_HEAP, size);
        let mut at = TABLE_HEAP + HANDLE_SIZE;
        for (path, table) in tables {
            let (handle, rows) = (at, at + HANDLE_SIZE);
            self.cpu.store(handle + HANDLE_ROWS, &(handle + 0x80).to_le_bytes())?;
            self.cpu.store(handle + 0x80, &rows.to_le_bytes())?;
            self.cpu.store(handle + 0x88, &(rows + (table.rows.len() / table.row_size.max(1) * table.row_size) as u64).to_le_bytes())?;
            self.cpu.store(rows, &table.rows)?;
            self.graph.handles.insert(path.to_ascii_lowercase(), handle);
            at = rows + (table.rows.len() as u64 + 15) / 16 * 16;
        }
        for target in [calls.store, calls.find, calls.ensure] {
            self.cpu.hook(base + target as u64);
        }
        self.graph.tables = Some((calls, base));
        Ok(())
    }

    /// Works out `stat` with `rule` instead of its calculator.
    pub fn rule(&mut self, stat: u32, rule: Rule) {
        self.graph.rules.insert(stat, rule);
    }

    /// Starts over from these base stats, by stat number.
    pub fn set_inputs(&mut self, inputs: HashMap<u32, i32>) {
        self.graph.inputs = inputs;
        self.graph.memo.clear();
        self.graph.failures.clear();
        self.graph.reads.clear();
    }

    /// A stat's value: a derived stat as its calculator works it out, any other as given.
    pub fn value(&mut self, stat: u32) -> i32 {
        self.graph.value(&mut self.cpu, stat)
    }

    pub fn is_derived(&self, stat: u32) -> bool {
        self.graph.calculators.contains_key(&stat) || self.graph.rules.contains_key(&stat)
    }

    pub fn derived(&self) -> impl Iterator<Item = u32> + '_ {
        self.graph.calculators.keys().copied()
    }

    /// The calculators that stopped, by stat number, and why; each counts as 0.
    pub fn failures(&self) -> &BTreeMap<u32, String> {
        &self.graph.failures
    }

    /// The stats a derived stat's calculator read the last time it ran.
    pub fn reads(&self, stat: u32) -> Option<&BTreeSet<u32>> {
        self.graph.reads.get(&stat)
    }
}

impl Graph {
    fn value(&mut self, cpu: &mut Cpu, n: u32) -> i32 {
        if let Some(v) = self.memo.get(&n) {
            return *v;
        }
        let given = self.inputs.get(&n).copied().unwrap_or(0);
        if self.active.contains(&n) {
            return given;
        }
        if let Some(reads) = self.rules.get(&n).map(|r| r.reads.clone()) {
            self.active.push(n);
            let values: Vec<i32> = reads.iter().map(|r| self.value(cpu, *r)).collect();
            self.active.pop();
            let v = (self.rules[&n].work)(&values);
            self.reads.insert(n, reads.into_iter().collect());
            self.memo.insert(n, v);
            return v;
        }
        let Some(&at) = self.calculators.get(&n) else { return given };
        self.active.push(n);
        self.reads.insert(n, BTreeSet::new());
        let result = self.prepare(cpu).and_then(|context| cpu.call(self, at, &[context]));
        self.active.pop();
        let v = match result {
            Ok(back) => back.rax as u32 as i32,
            Err(e) => {
                self.failures.insert(n, e);
                0
            }
        };
        self.memo.insert(n, v);
        v
    }

    /// Points each context field at its own block, with nothing marked as worked out, so every read goes through a getter.
    fn prepare(&self, cpu: &mut Cpu) -> Result<u64, String> {
        for (offset, block) in &self.fields {
            cpu.store(self.context + offset, &block.to_le_bytes())?;
            cpu.store(*block, &[0u8; 0x1000])?;
        }
        Ok(self.context)
    }
}

impl Host for Graph {
    fn answer(&mut self, cpu: &mut Cpu, at: u64) -> Result<bool, String> {
        if let Some((_, block)) = self.constants.filter(|(getter, _)| *getter == at) {
            cpu.set_reg(Register::RAX, block);
            return Ok(true);
        }
        if let Some((calls, base)) = self.tables {
            if at == base + calls.store as u64 {
                cpu.set_reg(Register::RAX, TABLE_HEAP);
                return Ok(true);
            }
            if at == base + calls.find as u64 {
                let key = cpu.reg(Register::RDX);
                let (mut pointer, mut length) = ([0u8; 8], [0u8; 8]);
                cpu.load(key, &mut pointer)?;
                cpu.load(key + 8, &mut length)?;
                let length = u64::from_le_bytes(length).min(0x200) as usize;
                let mut text = vec![0u8; length * 2];
                cpu.load(u64::from_le_bytes(pointer), &mut text)?;
                let path = String::from_utf16_lossy(&text.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()).to_ascii_lowercase();
                let handle = self.handles.get(&path).copied().ok_or_else(|| format!("reads the table {}, which was not served", path))?;
                cpu.set_reg(Register::RAX, handle);
                return Ok(true);
            }
            if at == base + calls.ensure as u64 {
                return Ok(true);
            }
        }
        if !self.getters.contains(&at) {
            return Ok(false);
        }
        let n = cpu.reg(Register::EDX) as u32;
        if let Some(reader) = self.active.last() {
            self.reads.entry(*reader).or_default().insert(n);
        }
        let v = self.value(cpu, n);
        cpu.set_reg(Register::RAX, v as u32 as u64);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dat::client_image::Section;
    use crate::dat::exe_formulas::Slot;
    use iced_x86::code_asm::*;
    use iced_x86::BlockEncoderOptions;

    const BASE: u64 = 0x1000;

    /// Stat 1 is stat 2 plus constant X; stat 2 is twice stat 3; stat 4 reads memory nothing set aside.
    fn client() -> (Vec<u8>, Anchors) {
        let mut a = CodeAssembler::new(64).unwrap();
        let (mut first, mut second, mut broken, mut getter, mut constants, mut block) = (a.create_label(), a.create_label(), a.create_label(), a.create_label(), a.create_label(), a.create_label());
        a.set_label(&mut first).unwrap();
        a.push(rbx).unwrap();
        a.sub(rsp, 0x20).unwrap();
        a.mov(edx, 2u32).unwrap();
        a.call(getter).unwrap();
        a.mov(ebx, eax).unwrap();
        a.call(constants).unwrap();
        a.add(ebx, dword_ptr(rax)).unwrap();
        a.mov(eax, ebx).unwrap();
        a.add(rsp, 0x20).unwrap();
        a.pop(rbx).unwrap();
        a.ret().unwrap();
        a.set_label(&mut second).unwrap();
        a.sub(rsp, 0x28).unwrap();
        a.mov(edx, 3u32).unwrap();
        a.call(getter).unwrap();
        a.imul_3(eax, eax, 2).unwrap();
        a.add(rsp, 0x28).unwrap();
        a.ret().unwrap();
        a.set_label(&mut broken).unwrap();
        a.mov(rax, qword_ptr(rcx + 0x40)).unwrap();
        a.mov(eax, dword_ptr(rax + 0x2000_0000)).unwrap();
        a.ret().unwrap();
        a.set_label(&mut getter).unwrap();
        a.ret().unwrap();
        a.set_label(&mut constants).unwrap();
        a.ret().unwrap();
        a.set_label(&mut block).unwrap();
        a.dd(&[0]).unwrap();
        let built = a.assemble_options(BASE, BlockEncoderOptions::RETURN_NEW_INSTRUCTION_OFFSETS).unwrap();
        let at = |label: &CodeLabel| built.label_ip(label).unwrap() as u32;
        let anchors = Anchors {
            calculators: BTreeMap::from([(1, at(&first)), (2, at(&second)), (4, at(&broken))]),
            stat_getters: vec![at(&getter)],
            context_fields: vec![0, 8],
            constants_getter: Some((at(&constants), at(&block))),
            slots: vec![Slot { at: at(&block), name: "X".to_string(), kind: SlotKind::Int, ratio: false }],
        };
        (built.inner.code_buffer, anchors)
    }

    /// Stat 5 reads the second row's second field of `Data/T.dat` through the store, the lookup and the load check.
    fn table_client() -> (Vec<u8>, Anchors) {
        let mut a = CodeAssembler::new(64).unwrap();
        let (mut calc, mut getter, mut store, mut find, mut ensure, mut path) = (a.create_label(), a.create_label(), a.create_label(), a.create_label(), a.create_label(), a.create_label());
        a.set_label(&mut calc).unwrap();
        a.push(rbx).unwrap();
        a.sub(rsp, 0x30).unwrap();
        a.lea(rax, ptr(path)).unwrap();
        a.mov(qword_ptr(rsp + 0x20), rax).unwrap();
        a.mov(qword_ptr(rsp + 0x28), 10).unwrap();
        a.call(store).unwrap();
        a.mov(rcx, rax).unwrap();
        a.lea(rdx, ptr(rsp + 0x20)).unwrap();
        a.call(find).unwrap();
        a.mov(rbx, rax).unwrap();
        a.mov(rcx, rax).unwrap();
        a.call(ensure).unwrap();
        a.mov(rax, qword_ptr(rbx + 0x28)).unwrap();
        a.mov(rax, qword_ptr(rax)).unwrap();
        a.mov(eax, dword_ptr(rax + 12)).unwrap();
        a.add(rsp, 0x30).unwrap();
        a.pop(rbx).unwrap();
        a.ret().unwrap();
        for label in [&mut getter, &mut store, &mut find, &mut ensure] {
            a.set_label(label).unwrap();
            a.ret().unwrap();
        }
        a.set_label(&mut path).unwrap();
        let text: Vec<u8> = "Data/T.dat".encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect();
        a.db(&text).unwrap();
        let built = a.assemble_options(BASE, BlockEncoderOptions::RETURN_NEW_INSTRUCTION_OFFSETS).unwrap();
        let at = |label: &CodeLabel| built.label_ip(label).unwrap() as u32;
        let anchors = Anchors { calculators: BTreeMap::from([(5, at(&calc))]), stat_getters: vec![at(&getter)], context_fields: vec![0], constants_getter: None, slots: Vec::new() };
        (built.inner.code_buffer, anchors)
    }

    #[test]
    fn serves_a_table_to_a_calculator_that_reads_it_through_the_store() {
        let (code, anchors) = table_client();
        let image = Image { data: &code, base: 0, sections: vec![Section { rva: BASE as u32, len: code.len() as u32, memory: code.len() as u32, file: 0, code: true }], functions: Vec::new() };
        let (calls, paths) = table_calls(&image, &anchors);
        assert_eq!(paths, BTreeSet::from(["Data/T.dat".to_string()]));
        let calls = calls.expect("the three table calls");
        let rows: Vec<u8> = [7u32, 11, 13, 17].iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut engine = Engine::new(&image, &anchors, &HashMap::new()).unwrap();
        engine.serve_tables(calls, &HashMap::from([("Data/T.dat".to_string(), ClientTable { rows, row_size: 8 })])).unwrap();
        engine.set_inputs(HashMap::new());
        assert_eq!(engine.value(5), 17, "{:?}", engine.failures());
    }

    #[test]
    fn runs_derived_stats_through_the_ones_they_read() {
        let (code, anchors) = client();
        let image = Image { data: &code, base: 0, sections: vec![Section { rva: BASE as u32, len: code.len() as u32, memory: code.len() as u32, file: 0, code: true }], functions: Vec::new() };
        let mut engine = Engine::new(&image, &anchors, &HashMap::from([("X".to_string(), (5, 1))])).unwrap();
        engine.set_inputs(HashMap::from([(3, 10)]));
        assert_eq!(engine.value(1), 25);
        assert_eq!(engine.reads(1), Some(&BTreeSet::from([2])));
        assert_eq!(engine.reads(2), Some(&BTreeSet::from([3])));
        assert_eq!(engine.value(4), 0);
        assert!(engine.failures().contains_key(&4));
        engine.set_inputs(HashMap::from([(3, -1)]));
        assert_eq!(engine.value(1), 3);
        assert!(engine.failures().is_empty());
    }
}

#[cfg(test)]
mod real_data_tests {
    use super::*;
    use crate::dat::relational::RelationalReader;
    use crate::dat::schema::Schema;
    use crate::dat::table_store::{self, StoredTables};
    use crate::settings::{AppSettings, Game};
    use std::path::{Path, PathBuf};

    /// `cargo test --release calc_engine_real_data -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn calc_engine_real_data() {
        std::thread::Builder::new().stack_size(256 << 20).spawn(survey).unwrap().join().unwrap();
    }

    fn survey() {
        let settings = AppSettings::load();
        let path = settings.schema_local_path.clone().map(PathBuf::from).unwrap_or_else(|| AppSettings::get_app_data_dir().join("schema.min.json"));
        let schema: Schema = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let exe = settings.ggpk_path_for(Game::Poe2).and_then(|p| Path::new(p).parent().and_then(crate::dat::exe_layout::client_binary)).expect("no PoE 2 client beside the configured install");
        let version = table_store::versions(Game::Poe2).into_iter().next().expect("no kept PoE 2 tables");
        let stored = StoredTables::open(Game::Poe2, &version).unwrap();
        let tables = RelationalReader::new(&stored, &schema, true);
        let shadow = crate::calc::character::Build { class: "Shadow".to_string(), level: 1, passives: vec!["30634".to_string()], area_level: Some(17), ..Default::default() };
        let shadow = crate::calc::character::base_stats(&tables, "", &shadow).unwrap();
        assert_eq!(shadow.values.get("evasion_rating_+%"), Some(&15), "a Shadow holds Evasion where the tree has Energy Shield Delay: {:?}", shadow.sources);
        assert_eq!(shadow.values.get("resist_all_elements_%_from_map"), Some(&-10), "a level 17 area's resistance penalty");
        let stats: Vec<String> = tables.table("Stats").unwrap().rows().map(|r| r.id().to_string()).collect();
        let constants_table = tables.table("GameConstants").unwrap();
        let constant_ids: Vec<String> = constants_table.rows().map(|r| r.id().to_string()).collect();
        let constants: HashMap<String, (i64, i64)> = constants_table.rows().map(|r| (r.id().to_string(), (r.int("Value"), r.int("Divisor")))).collect();
        let bytes = std::fs::read(&exe).unwrap();
        let image = Image::parse(&bytes).unwrap();
        let anchors = crate::dat::exe_formulas::anchors(&image, &constant_ids, &stats).unwrap();
        println!("{} calculators, getters {:x?}, context fields {:x?}, {} constants placed", anchors.calculators.len(), anchors.stat_getters, anchors.context_fields, anchors.slots.len());
        let mut engine = Engine::new(&image, &anchors, &constants).unwrap();
        let (calls, paths) = table_calls(&image, &anchors);
        let calls = calls.expect("no table calls found in the calculators");
        let (served, missing) = load_tables(&stored, &paths);
        println!("table calls {:x?}, {} tables served, missing {:?}", calls, served.len(), missing);
        engine.serve_tables(calls, &served).unwrap();
        let number: HashMap<&str, u32> = stats.iter().enumerate().map(|(i, id)| (id.as_str(), i as u32 + 1)).collect();
        let (rules, notes) = rules::table_rules(&image, &anchors.calculators, &number, &tables);
        assert!(notes.is_empty(), "{:?}", notes);
        assert_eq!(rules.len(), 2, "both gem-level flat damage rules");
        for (stat, rule) in rules {
            engine.rule(stat, rule);
        }
        engine.set_inputs(HashMap::new());
        let started = std::time::Instant::now();
        let all: Vec<u32> = engine.derived().collect();
        for n in &all {
            engine.value(*n);
        }
        let failures = engine.failures().clone();
        println!("{} of {} ran with no inputs, in {:.1?}", all.len() - failures.len(), all.len(), started.elapsed());
        let mut why: BTreeMap<String, usize> = BTreeMap::new();
        for (n, e) in &failures {
            println!("    {}: {}", stats[*n as usize - 1], e);
            *why.entry(e.split(" at ").next().unwrap_or(e).to_string()).or_default() += 1;
        }
        println!("{:?}", why);
        engine.set_inputs(HashMap::from([(number["active_skill_gem_level"], 20)]));
        let (low, high) = (engine.value(number["flat_minimum_physical_damage_from_gem_level"]), engine.value(number["flat_maximum_physical_damage_from_gem_level"]));
        println!("flat physical damage at gem level 20: {} to {}", low, high);
        assert!(low > 0 && high > low);
        let monsters = tables.table("DefaultMonsterStats").unwrap();
        for (stat, column) in [("evasion_rating", "Evasion"), ("armour", "Armour")] {
            let (mut off, mut worst, mut far) = (0, (0.0f64, 0, 0, 0), Vec::new());
            for row in monsters.rows() {
                let level = row.index as i32 + 1;
                engine.set_inputs(HashMap::from([(number["level"], level), (number["uses_default_monster_stats"], 1)]));
                if level <= 82 {
                    assert_eq!(engine.value(number["character_sheet_reference_evasion"]) as i64, row.int("Evasion"), "reference evasion at level {}", level);
                }
                let (client, table) = (engine.value(number[stat]) as i64, row.int(column));
                let share = (client - table).abs() as f64 / table.max(1) as f64;
                off += (client != table) as usize;
                if (client - table).abs() > 2 && share > 0.05 {
                    far.push(level);
                }
                if share > worst.0 {
                    worst = (share, level, client, table);
                }
            }
            println!("{} on default monster stats: {} of {} levels differ from DefaultMonsterStats.{}, most at level {} ({} against {})", stat, off, monsters.len(), column, worst.1, worst.2, worst.3);
            assert!(far.is_empty(), "{} is more than 2 and 5% off the table at levels {:?}", stat, far);
        }
        assert_eq!(anchors.stat_getters.len(), 2, "expected the context and stats-object getters");
        assert!(all.len() - failures.len() >= 4300, "too many calculators stopped");
    }
}
