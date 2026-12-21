//! Finds where a client build keeps the functions and data another build of it was mapped at: a function by its code with every address left out, data through the instructions that name it.

use crate::dat::client_image::Image;
use iced_x86::{Decoder, DecoderOptions, Instruction, OpKind};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// How many of the instructions that name an address are kept as ways to find it.
const USERS_KEPT: usize = 3;

/// Function starts by length and code hash.
type ByShape = HashMap<(u32, u64), Vec<u32>>;

/// A function's code as a patch can leave it alike: its length and a hash of its bytes with every address left out (`exact`), and with every other number left out too (`loose`), as when its fields move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Shape {
    pub len: u32,
    pub exact: u64,
    pub loose: u64,
}

/// One way to find an address: `offset` bytes into a function of `shape`, or what the instruction there names.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Way {
    At { shape: Shape, offset: u32 },
    Named { shape: Shape, offset: u32 },
}

impl Way {
    fn parts(&self) -> (Shape, u32) {
        match *self {
            Way::At { shape, offset } | Way::Named { shape, offset } => (shape, offset),
        }
    }
}

/// The ways to find each address of one build, by name.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Signatures {
    pub build: (u32, u32),
    pub ways: BTreeMap<String, Vec<Way>>,
}

/// The addresses found in a build, by name, and those found only by their loose shape.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Found {
    pub build: (u32, u32),
    pub addresses: BTreeMap<String, u32>,
    pub changed: Vec<String>,
}

/// The shape of `code`, which starts at `begin`, calling `named` with each address in `wanted` an instruction names and that instruction's offset.
fn read(code: &[u8], begin: u32, wanted: Option<&HashSet<u32>>, mut named: impl FnMut(u32, u32)) -> Shape {
    let end = begin as u64 + code.len() as u64;
    let (mut exact, mut loose) = (code.to_vec(), code.to_vec());
    let mut decoder = Decoder::with_ip(64, code, begin as u64, DecoderOptions::NONE);
    let mut instruction = Instruction::default();
    while decoder.can_decode() {
        let at = decoder.position();
        decoder.decode_out(&mut instruction);
        let offsets = decoder.get_constant_offsets(&instruction);
        let target = target_of(&instruction);
        let branch = is_branch(&instruction);
        let mut blank = |from: usize, size: usize, both: bool| {
            let range = (at + from).min(code.len())..(at + from + size).min(code.len());
            loose[range.clone()].fill(0);
            if both {
                exact[range].fill(0);
            }
        };
        if offsets.has_displacement() {
            blank(offsets.displacement_offset(), offsets.displacement_size(), instruction.is_ip_rel_memory_operand());
        }
        if offsets.has_immediate() {
            match branch {
                true if target.is_some_and(|t| t < begin as u64 || t >= end) => blank(offsets.immediate_offset(), offsets.immediate_size(), true),
                true => {}
                false => blank(offsets.immediate_offset(), offsets.immediate_size(), false),
            }
        }
        if offsets.has_immediate2() {
            blank(offsets.immediate_offset2(), offsets.immediate_size2(), false);
        }
        if let (Some(wanted), Some(target)) = (wanted, target.and_then(|t| u32::try_from(t).ok())) {
            if wanted.contains(&target) {
                named(target, (instruction.ip() - begin as u64) as u32);
            }
        }
    }
    Shape { len: code.len() as u32, exact: fnv(&exact), loose: fnv(&loose) }
}

fn is_branch(instruction: &Instruction) -> bool {
    matches!(instruction.op0_kind(), OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64)
}

fn target_of(instruction: &Instruction) -> Option<u64> {
    if is_branch(instruction) {
        Some(instruction.near_branch_target())
    } else if instruction.is_ip_rel_memory_operand() {
        Some(instruction.ip_rel_memory_address())
    } else {
        None
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, b| (hash ^ *b as u64).wrapping_mul(0x100_0000_01b3))
}

fn code<'a>(image: &Image<'a>, begin: u32, end: u32) -> Option<&'a [u8]> {
    let at = image.offset(begin)?;
    image.data.get(at..at + end.checked_sub(begin)? as usize)
}

/// What the instruction at `rva` names: where it branches, or the memory it reads or writes.
fn named_by(image: &Image, rva: u32) -> Option<u32> {
    let at = image.offset(rva)?;
    let code = image.data.get(at..(at + 15).min(image.data.len()))?;
    let instruction = Decoder::with_ip(64, code, rva as u64, DecoderOptions::NONE).decode();
    target_of(&instruction).and_then(|t| u32::try_from(t).ok())
}

/// The ways to find each of `wanted` in `exe` again in another build: the function it sits in, when that function's code is unique, and up to three unique functions that name it.
pub fn signatures(exe: &[u8], wanted: &BTreeMap<String, u32>) -> Result<Signatures, String> {
    let image = Image::parse(exe)?;
    let targets: HashSet<u32> = wanted.values().copied().collect();
    let mut users: HashMap<u32, Vec<(usize, u32)>> = HashMap::new();
    let shapes: Vec<Option<Shape>> = image
        .functions
        .iter()
        .enumerate()
        .map(|(i, &(begin, end, _))| code(&image, begin, end).map(|code| read(code, begin, Some(&targets), |target, offset| users.entry(target).or_default().push((i, offset)))))
        .collect();
    let mut count: HashMap<(u32, u64), u32> = HashMap::new();
    for shape in shapes.iter().flatten() {
        *count.entry((shape.len, shape.exact)).or_default() += 1;
    }
    let unique = |i: usize| shapes[i].filter(|s| count[&(s.len, s.exact)] == 1);
    let mut ways = BTreeMap::new();
    for (name, &rva) in wanted {
        let mut found = Vec::new();
        let holder = image.functions.partition_point(|f| f.0 <= rva).checked_sub(1).filter(|&i| rva < image.functions[i].1);
        if let Some((i, shape)) = holder.and_then(|i| unique(i).map(|shape| (i, shape))) {
            found.push(Way::At { shape, offset: rva - image.functions[i].0 });
        }
        let mut named: Vec<(Shape, u32)> = users.get(&rva).into_iter().flatten().filter(|(i, _)| Some(*i) != holder).filter_map(|&(i, offset)| unique(i).map(|shape| (shape, offset))).collect();
        named.sort_by_key(|(shape, offset)| (shape.len, *offset));
        named.dedup_by_key(|(shape, _)| *shape);
        found.extend(named.into_iter().take(USERS_KEPT).map(|(shape, offset)| Way::Named { shape, offset }));
        if found.is_empty() {
            return Err(format!("{name} at {rva:#x} sits in no function of its own and is named by none"));
        }
        ways.insert(name.clone(), found);
    }
    Ok(Signatures { build: crate::level_gen::client::build_of(exe).ok_or("the client has no PE header")?, ways })
}

/// Where `exe` keeps each address `signatures` names. A function whose code matches with only its addresses left out is the same code; one that matches only with its numbers left out too is listed in `changed`.
pub fn find(exe: &[u8], signatures: &Signatures) -> Result<Found, String> {
    let image = Image::parse(exe)?;
    let lens: HashSet<u32> = signatures.ways.values().flatten().map(|way| way.parts().0.len).collect();
    let (mut exact, mut loose) = (ByShape::new(), ByShape::new());
    for &(begin, end, _) in &image.functions {
        if !lens.contains(&end.wrapping_sub(begin)) {
            continue;
        }
        let Some(code) = code(&image, begin, end) else { continue };
        let shape = read(code, begin, None, |_, _| {});
        exact.entry((shape.len, shape.exact)).or_default().push(begin);
        loose.entry((shape.len, shape.loose)).or_default().push(begin);
    }
    let answer = |ways: &[Way], table: &ByShape, by_loose: bool| -> Option<Result<u32, Vec<u32>>> {
        let answers: Vec<u32> = ways
            .iter()
            .filter_map(|way| {
                let (shape, offset) = way.parts();
                let Some([begin]) = table.get(&(shape.len, if by_loose { shape.loose } else { shape.exact })).map(Vec::as_slice) else { return None };
                match way {
                    Way::At { .. } => Some(begin + offset),
                    Way::Named { .. } => named_by(&image, begin + offset),
                }
            })
            .collect();
        let first = *answers.first()?;
        Some(if answers.iter().all(|a| *a == first) { Ok(first) } else { Err(answers) })
    };
    let mut found = Found { build: crate::level_gen::client::build_of(exe).ok_or("the client has no PE header")?, ..Default::default() };
    let mut missing = Vec::new();
    for (name, ways) in &signatures.ways {
        match answer(ways, &exact, false) {
            Some(Ok(rva)) => {
                found.addresses.insert(name.clone(), rva);
            }
            Some(Err(_)) => missing.push(name.clone()),
            None => match answer(ways, &loose, true) {
                Some(Ok(rva)) => {
                    found.addresses.insert(name.clone(), rva);
                    found.changed.push(name.clone());
                }
                _ => missing.push(name.clone()),
            },
        }
    }
    match missing.is_empty() {
        true => Ok(found),
        false => Err(format!("its code differs where the generator reaches it: {} of {} not found ({})", missing.len(), signatures.ways.len(), missing.join(", "))),
    }
}

/// Every address of `addresses` by name: each field, and each item of a list field as `field.i`.
pub fn named<T: Serialize>(addresses: &T) -> BTreeMap<String, u32> {
    let mut out = BTreeMap::new();
    let Ok(Value::Object(fields)) = serde_json::to_value(addresses) else { return out };
    for (name, value) in fields {
        match value {
            Value::Number(n) => {
                out.insert(name, n.as_u64().unwrap_or_default() as u32);
            }
            Value::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    out.insert(format!("{name}.{i}"), item.as_u64().unwrap_or_default() as u32);
                }
            }
            _ => {}
        }
    }
    out
}

/// `like` with every address replaced by the one `found` names.
pub fn with_named<T: Serialize + DeserializeOwned>(like: &T, found: &BTreeMap<String, u32>) -> Option<T> {
    let mut value = serde_json::to_value(like).ok()?;
    for (name, field) in value.as_object_mut()? {
        match field {
            Value::Number(_) => *field = (*found.get(name)?).into(),
            Value::Array(items) => {
                for (i, item) in items.iter_mut().enumerate() {
                    *item = (*found.get(&format!("{name}.{i}"))?).into();
                }
            }
            _ => {}
        }
    }
    serde_json::from_value(value).ok()
}

/// One set of addresses the app maps a client for: its name for the files it keeps, the ways shipped with the app, and a build's addresses to take the shape from.
pub struct Mapping<T: 'static> {
    pub name: &'static str,
    pub shipped: &'static str,
    pub like: T,
}

impl<T: Serialize + DeserializeOwned + Clone> Mapping<T> {
    fn kept(&self, patch: &Path) -> std::path::PathBuf {
        patch.join(format!("{}_addresses.json", self.name))
    }

    fn learned(&self, patch: &Path) -> Option<std::path::PathBuf> {
        patch.parent().map(|all| all.join(format!("{}_signatures.json", self.name)))
    }

    /// The addresses in `exe`: those found for it before and kept in the folder `patch`, else found by matching its code against the last build that worked here and then against the build the app shipped with.
    pub fn addresses(&self, exe: &[u8], patch: &Path) -> Result<T, String> {
        let build = crate::level_gen::client::build_of(exe).ok_or("the client has no PE header")?;
        let read = |path: &Path| std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        if let Some(found) = read(&self.kept(patch)).and_then(|v| serde_json::from_value::<Found>(v).ok()).filter(|f| f.build == build) {
            if let Some(addresses) = with_named(&self.like, &found.addresses) {
                return Ok(addresses);
            }
        }
        let learned = self.learned(patch).and_then(|path| read(&path)).and_then(|v| serde_json::from_value::<Signatures>(v).ok());
        let shipped = serde_json::from_str::<Signatures>(self.shipped).map_err(|e| format!("the shipped signatures do not read: {e}"))?;
        let mut why = String::new();
        for signatures in learned.iter().chain(std::iter::once(&shipped)) {
            match find(exe, signatures) {
                Ok(found) => {
                    let addresses = with_named(&self.like, &found.addresses).ok_or("the found addresses do not fill the table")?;
                    let _ = std::fs::create_dir_all(patch);
                    if let Ok(json) = serde_json::to_vec_pretty(&found) {
                        let _ = std::fs::write(self.kept(patch), json);
                    }
                    return Ok(addresses);
                }
                Err(e) => why = e,
            }
        }
        Err(format!("This client build is newer than the ones the app was mapped for, and {why}."))
    }

    /// Keeps the ways to find `addresses` in `exe`, once they have worked, so the next patch is matched against this one.
    pub fn learn(&self, exe: &[u8], addresses: &T, patch: &Path) {
        let Some(path) = self.learned(patch) else { return };
        let build = crate::level_gen::client::build_of(exe);
        let current = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Signatures>(&b).ok());
        if current.is_some_and(|s| Some(s.build) == build) {
            return;
        }
        if let Ok(signatures) = signatures(exe, &named(addresses)) {
            if let Ok(json) = serde_json::to_vec(&signatures) {
                let partial = path.with_extension("part");
                if std::fs::write(&partial, json).is_ok() {
                    let _ = std::fs::rename(&partial, &path);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_calls_out_leave_the_exact_shape_alone() {
        // mov rax,[rip+0x1000]; call +0x2000; mov ecx,[rax+0x10]; ret
        let first = [0x48, 0x8b, 0x05, 0x00, 0x10, 0x00, 0x00, 0xe8, 0x00, 0x20, 0x00, 0x00, 0x8b, 0x48, 0x10, 0xc3];
        let mut moved = first;
        moved[3..7].copy_from_slice(&0x5555u32.to_le_bytes());
        moved[8..12].copy_from_slice(&0x7777u32.to_le_bytes());
        assert_eq!(read(&first, 0x1000, None, |_, _| {}), read(&moved, 0x9000, None, |_, _| {}));
    }

    #[test]
    fn a_moved_field_changes_only_the_exact_shape() {
        let first = [0x8b, 0x48, 0x10, 0xc3];
        let moved = [0x8b, 0x48, 0x28, 0xc3];
        let (a, b) = (read(&first, 0x1000, None, |_, _| {}), read(&moved, 0x1000, None, |_, _| {}));
        assert_ne!(a.exact, b.exact);
        assert_eq!(a.loose, b.loose);
    }

    #[test]
    fn a_branch_inside_the_function_is_kept() {
        // jmp +0 then nop nop ret, against jmp +1
        let first = [0xeb, 0x00, 0x90, 0x90, 0xc3];
        let other = [0xeb, 0x01, 0x90, 0x90, 0xc3];
        assert_ne!(read(&first, 0x1000, None, |_, _| {}).loose, read(&other, 0x1000, None, |_, _| {}).loose);
    }

    #[test]
    fn instructions_name_what_they_reach() {
        let code = [0x48, 0x8d, 0x0d, 0x10, 0x00, 0x00, 0x00, 0xe8, 0x00, 0x01, 0x00, 0x00, 0xc3];
        let mut seen = Vec::new();
        read(&code, 0x1000, Some(&HashSet::from([0x1017, 0x110c])), |target, offset| seen.push((target, offset)));
        assert_eq!(seen, vec![(0x1017, 0), (0x110c, 7)]);
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    struct Table {
        one: u32,
        pair: (u32, u32),
        list: [u32; 1],
    }

    #[test]
    fn addresses_go_by_name_and_back() {
        let table = Table { one: 1, pair: (2, 3), list: [4] };
        let names = named(&table);
        assert_eq!(names.keys().cloned().collect::<Vec<_>>(), ["list.0", "one", "pair.0", "pair.1"]);
        let moved: BTreeMap<String, u32> = names.iter().map(|(k, v)| (k.clone(), v + 10)).collect();
        assert_eq!(with_named(&table, &moved), Some(Table { one: 11, pair: (12, 13), list: [14] }));
        assert_eq!(with_named(&table, &BTreeMap::new()), None);
    }
}
