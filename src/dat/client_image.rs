//! The game client as a 64-bit Windows program: its sections, its functions and their code.

use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction};
use std::collections::{HashMap, HashSet};

const MAX_FUNCTION_BYTES: u32 = 1 << 20;
const MAX_BODY_INSTRUCTIONS: usize = 20_000;

pub(crate) fn le16(data: &[u8], at: usize) -> Option<u16> {
    data.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

pub(crate) fn le32(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn le64(data: &[u8], at: usize) -> Option<u64> {
    data.get(at..at + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap_or_default()))
}

/// A function the program takes from a library: the slot the loader fills with its address, and its name.
pub(crate) struct Import {
    pub(crate) slot: u32,
    pub(crate) dll: String,
    pub(crate) name: String,
}

/// What each thread's storage starts as: bytes copied from the program, then zeros.
pub(crate) struct ThreadTemplate {
    pub(crate) bytes: Vec<u8>,
    /// The variable the loader sets to the program's slot in a thread's storage list.
    pub(crate) index: u32,
}

pub struct Section {
    pub(crate) rva: u32,
    /// Bytes in the file; past them, up to `memory`, the section is zero when the program loads.
    pub(crate) len: u32,
    pub(crate) memory: u32,
    pub(crate) file: u32,
    pub(crate) code: bool,
}

impl Section {
    /// How far the section reaches once loaded: whole pages, zero past what the file holds.
    pub(crate) fn loaded(&self) -> u32 {
        self.len.max(self.memory).next_multiple_of(0x1000)
    }
}

pub struct Image<'a> {
    pub(crate) data: &'a [u8],
    /// Where the program asks to be loaded; every address in its code is relative to it.
    pub(crate) base: u64,
    pub(crate) sections: Vec<Section>,
    /// `.pdata`: each function's start, end and unwind record.
    pub(crate) functions: Vec<(u32, u32, u32)>,
}

impl<'a> Image<'a> {
    pub(crate) fn parse(data: &'a [u8]) -> Result<Self, String> {
        let bad = || "not a 64-bit Windows program".to_string();
        let pe = le32(data, 0x3C).ok_or_else(bad)? as usize;
        let optional = pe + 24;
        if data.get(pe..pe + 4) != Some(b"PE\0\0".as_slice()) || le16(data, pe + 4) != Some(0x8664) || le16(data, optional) != Some(0x20B) {
            return Err(bad());
        }
        let count = le16(data, pe + 6).ok_or_else(bad)? as usize;
        let first = optional + le16(data, pe + 20).ok_or_else(bad)? as usize;
        let sections = (0..count)
            .map(|i| {
                let at = first + i * 40;
                Some(Section { rva: le32(data, at + 12)?, len: le32(data, at + 16)?, memory: le32(data, at + 8)?, file: le32(data, at + 20)?, code: le32(data, at + 36)? & 0x2000_0000 != 0 })
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(bad)?;
        let base = le32(data, optional + 24).zip(le32(data, optional + 28)).map(|(low, high)| (high as u64) << 32 | low as u64).ok_or_else(bad)?;
        let mut image = Image { data, base, sections, functions: Vec::new() };
        let exceptions = optional + 112 + 3 * 8;
        let (rva, len) = (le32(data, exceptions).ok_or_else(bad)?, le32(data, exceptions + 4).ok_or_else(bad)?);
        let start = image.offset(rva).ok_or_else(bad)?;
        image.functions = (0..len as usize / 12)
            .filter_map(|i| {
                let at = start + i * 12;
                Some((le32(data, at)?, le32(data, at + 4)?, le32(data, at + 8)?))
            })
            .collect();
        Ok(image)
    }

    pub(crate) fn offset(&self, rva: u32) -> Option<usize> {
        let s = self.sections.iter().find(|s| rva >= s.rva && rva - s.rva < s.len)?;
        Some(s.file as usize + (rva - s.rva) as usize).filter(|at| *at < self.data.len())
    }

    pub(crate) fn bytes(&self, section: &Section) -> &'a [u8] {
        let start = (section.file as usize).min(self.data.len());
        &self.data[start..(start + section.len as usize).min(self.data.len())]
    }

    /// The function holding `rva`, following chained unwind records back to the function they continue.
    pub(crate) fn function(&self, rva: u32) -> Option<(u32, u32)> {
        let mut i = self.functions.partition_point(|f| f.0 <= rva).checked_sub(1)?;
        if rva >= self.functions[i].1 {
            return None;
        }
        for _ in 0..8 {
            let Some(unwind) = self.offset(self.functions[i].2) else { break };
            let (Some(flags), Some(codes)) = (self.data.get(unwind), self.data.get(unwind + 2)) else { break };
            if (flags >> 3) & 4 == 0 {
                break;
            }
            let Some(parent) = le32(self.data, unwind + 4 + ((*codes as usize + 1) & !1) * 2) else { break };
            match self.functions.binary_search_by_key(&parent, |f| f.0) {
                Ok(found) => i = found,
                Err(_) => break,
            }
        }
        Some((self.functions[i].0, self.functions[i].1))
    }

    /// Instructions addressed by RVA, so every branch and RIP-relative target is an RVA too.
    pub(crate) fn decode(&self, begin: u32, end: u32) -> Vec<Instruction> {
        let Some(start) = self.offset(begin) else { return Vec::new() };
        let len = end.saturating_sub(begin).min(MAX_FUNCTION_BYTES) as usize;
        let Some(code) = self.data.get(start..start + len) else { return Vec::new() };
        Decoder::with_ip(64, code, begin as u64, DecoderOptions::NONE).into_iter().collect()
    }

    /// Where code names each target through a RIP-relative displacement.
    pub(crate) fn references(&self, targets: &HashSet<u32>) -> HashMap<u32, Vec<u32>> {
        let mut out: HashMap<u32, Vec<u32>> = HashMap::new();
        let (Some(low), Some(high)) = (targets.iter().min().copied(), targets.iter().max().copied()) else { return out };
        for section in self.sections.iter().filter(|s| s.code) {
            let code = self.bytes(section);
            for (i, window) in code.windows(4).enumerate() {
                let rel = i32::from_le_bytes([window[0], window[1], window[2], window[3]]) as i64;
                let target = section.rva as i64 + i as i64 + 4 + rel;
                if target >= low as i64 && target <= high as i64 && targets.contains(&(target as u32)) {
                    out.entry(target as u32).or_default().push(section.rva + i as u32);
                }
            }
        }
        out
    }

    /// The `.pdata` record holding `rva` as listed, without following a chained record back to the function it continues.
    pub(crate) fn entry(&self, rva: u32) -> Option<(u32, u32)> {
        let i = self.functions.partition_point(|f| f.0 <= rva).checked_sub(1)?;
        let (begin, end, _) = self.functions[i];
        (rva < end).then_some((begin, end))
    }

    fn starts_function(&self, rva: u32) -> bool {
        self.functions.binary_search_by_key(&rva, |f| f.0).is_ok()
    }

    /// A function's instructions in address order, found by following its jumps, with the functions it jumps into at their start.
    pub(crate) fn body(&self, start: u32) -> (Vec<Instruction>, Vec<u32>) {
        let (mut seen, mut todo, mut out, mut tails) = (HashSet::new(), vec![start], Vec::new(), Vec::new());
        while let Some(at) = todo.pop() {
            let Some(offset) = self.offset(at) else { continue };
            let code = &self.data[offset..(offset + MAX_FUNCTION_BYTES as usize).min(self.data.len())];
            let mut decoder = Decoder::with_ip(64, code, at as u64, DecoderOptions::NONE);
            while decoder.can_decode() && out.len() < MAX_BODY_INSTRUCTIONS {
                let ins = decoder.decode();
                if ins.is_invalid() || !seen.insert(ins.ip() as u32) {
                    break;
                }
                out.push(ins);
                match ins.flow_control() {
                    FlowControl::Return | FlowControl::Interrupt | FlowControl::Exception | FlowControl::IndirectBranch => break,
                    FlowControl::UnconditionalBranch => {
                        let target = ins.near_branch_target() as u32;
                        if target != start && self.starts_function(target) {
                            tails.push(target);
                        } else {
                            todo.push(target);
                        }
                        break;
                    }
                    FlowControl::ConditionalBranch => todo.push(ins.near_branch_target() as u32),
                    _ => {}
                }
            }
        }
        out.sort_by_key(|i| i.ip());
        (out, tails)
    }

    /// Every direct `call` in the code, as its site and target.
    pub(crate) fn direct_calls(&self) -> Vec<(u32, u32)> {
        let code: Vec<&Section> = self.sections.iter().filter(|s| s.code).collect();
        let inside = |rva: i64| code.iter().any(|s| rva >= s.rva as i64 && rva < (s.rva + s.len) as i64);
        let mut out = Vec::new();
        for section in &code {
            let bytes = self.bytes(section);
            for (i, window) in bytes.windows(5).enumerate() {
                if window[0] != 0xE8 {
                    continue;
                }
                let site = section.rva as i64 + i as i64;
                let target = site + 5 + i32::from_le_bytes([window[1], window[2], window[3], window[4]]) as i64;
                if inside(target) {
                    out.push((site as u32, target as u32));
                }
            }
        }
        out
    }

    /// An entry of the optional header's data directory: its RVA and length.
    fn directory(&self, index: usize) -> Option<(u32, u32)> {
        let at = le32(self.data, 0x3C)? as usize + 24 + 112 + index * 8;
        Some((le32(self.data, at)?, le32(self.data, at + 4)?)).filter(|(rva, _)| *rva != 0)
    }

    fn c_string(&self, rva: u32) -> Option<String> {
        let at = self.offset(rva)?;
        let bytes = self.data.get(at..)?;
        let end = bytes.iter().position(|b| *b == 0)?;
        Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
    }

    /// Every function the program imports by name, in the import table's order.
    pub(crate) fn imports(&self) -> Vec<Import> {
        let mut out = Vec::new();
        let Some((table, _)) = self.directory(1) else { return out };
        for descriptor in (0..).map(|i| table + i * 20) {
            let Some(at) = self.offset(descriptor) else { break };
            let (Some(names), Some(dll), Some(slots)) = (le32(self.data, at), le32(self.data, at + 12), le32(self.data, at + 16)) else { break };
            if slots == 0 {
                break;
            }
            let dll = self.c_string(dll).unwrap_or_default();
            let names = if names == 0 { slots } else { names };
            for i in 0.. {
                let Some(entry) = self.offset(names + i * 8).and_then(|at| le64(self.data, at)) else { break };
                if entry == 0 {
                    break;
                }
                let name = if entry >> 63 == 1 { format!("#{}", entry & 0xFFFF) } else { self.c_string(entry as u32 + 2).unwrap_or_default() };
                out.push(Import { slot: slots + i * 8, dll: dll.clone(), name });
            }
        }
        out
    }

    /// The thread-local storage template from the TLS directory.
    pub(crate) fn thread_template(&self) -> Option<ThreadTemplate> {
        let (dir, _) = self.directory(9)?;
        let at = self.offset(dir)?;
        let rva = |va: u64| va.checked_sub(self.base).map(|r| r as u32);
        let (start, end, index) = (rva(le64(self.data, at)?)?, rva(le64(self.data, at + 8)?)?, rva(le64(self.data, at + 16)?)?);
        let from = self.offset(start)?;
        let bytes = self.data.get(from..from + end.checked_sub(start)? as usize)?.to_vec();
        Some(ThreadTemplate { bytes, index })
    }

    /// The end of the last section as loaded, relative to `base`.
    pub(crate) fn end(&self) -> u32 {
        self.sections.iter().map(|s| s.rva + s.loaded()).max().unwrap_or(0)
    }

    /// A float kept in the program's data, as code reads it through a RIP-relative operand.
    pub(crate) fn float_at(&self, rva: u32) -> Option<f32> {
        let section = self.sections.iter().find(|s| !s.code && rva >= s.rva && rva - s.rva < s.len)?;
        let at = section.file as usize + (rva - section.rva) as usize;
        Some(f32::from_bits(le32(self.data, at)?))
    }
}
