//! Runs functions of the game client on chosen inputs, with the part of x86-64 its stat code uses, and with calls a host answers in place of the client's own.

use crate::dat::client_image::Image;
use iced_x86::{ConditionCode, Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, OpKind, Register};
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

const STACK_TOP: u64 = 0x7F00_0000_0000;
const STACK_BYTES: u64 = 0x80_0000;
// MXCSR as Windows starts a thread: every exception masked, round to nearest.
const MXCSR: u64 = 0x1F80;
pub const RETURN: u64 = 0xDEAD_0000_0000_0000;
const MAX_STEPS: usize = 20_000;
const PAGE: u64 = 0x1000;
// Room left below a running function's frame for a call its host makes in the middle of it.
const NESTED_GAP: u64 = 0x200;
const RSP: usize = 4;

/// A whole-number argument, in the Windows x64 convention: the first four in `rcx`, `rdx`, `r8` and `r9`, the rest on the stack.
#[derive(Debug, Clone, Copy)]
pub enum Arg {
    Int(i64),
}

/// Answers calls in place of the client's own functions.
pub trait Host {
    /// Called when the program reaches a hooked address; once it answers (true), the call returns to its caller.
    fn answer(&mut self, cpu: &mut Cpu, at: u64) -> Result<bool, String>;
}

struct NoHost;

impl Host for NoHost {
    fn answer(&mut self, _: &mut Cpu, _: u64) -> Result<bool, String> {
        Ok(false)
    }
}

/// Calls the function at `rva` and returns the float it leaves in `xmm0`.
pub fn run(image: &Image, rva: u32, args: &[Arg]) -> Result<f32, String> {
    let args: Vec<u64> = args.iter().map(|Arg::Int(v)| *v as u64).collect();
    let back = Cpu::new(image).call(&mut NoHost, image.base + rva as u64, &args)?;
    Ok(lane(back.xmm0))
}

/// What a call leaves in its return registers.
#[derive(Debug, Clone, Copy)]
pub struct Returned {
    pub rax: u64,
    pub xmm0: u128,
}

// The interpreter looks up every instruction and memory page by address, and the standard hash costs more than the work.
#[derive(Default, Clone, Copy)]
struct AddressHash(u64);

impl Hasher for AddressHash {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.write_u64(*b as u64);
        }
    }

    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517C_C1B7_2722_0A95);
    }
}

type Fast = BuildHasherDefault<AddressHash>;

#[derive(Clone, Copy)]
struct Saved {
    gpr: [u64; 16],
    xmm: [u128; 16],
    flags: [bool; 5],
    rip: u64,
}

const TLB_SIZE: usize = 256;
const TLB_MASK: u64 = (TLB_SIZE - 1) as u64;
const ICACHE_SIZE: usize = 4096;
const ICACHE_MASK: usize = ICACHE_SIZE - 1;
const EMPTY_SLOT: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct ICacheEntry {
    rip: u64,
    ins: Instruction,
    hooked: bool,
}

impl Default for ICacheEntry {
    fn default() -> Self {
        Self { rip: u64::MAX, ins: Instruction::default(), hooked: false }
    }
}

/// The processor and memory the client's code runs on: the program at its own base, a stack, and what the host sets aside.
pub struct Cpu<'i, 'a> {
    image: &'i Image<'a>,
    end: u64,
    gpr: [u64; 16],
    xmm: [u128; 16],
    zf: bool,
    cf: bool,
    sf: bool,
    of: bool,
    pf: bool,
    rip: u64,
    page_data: Vec<Box<[u8; PAGE as usize]>>,
    page_map: HashMap<u64, u32, Fast>,
    page_addrs: Vec<u64>,
    tlb: [(u64, u32); TLB_SIZE],
    zero: Vec<(u64, u64)>,
    decoded: HashMap<u64, Instruction, Fast>,
    icache: Option<Box<[ICacheEntry; ICACHE_SIZE]>>,
    hooks: HashSet<u64, Fast>,
    /// Where `gs` points: the thread's information block, for code that reaches its thread-local storage.
    pub gs: u64,
    pub max_steps: usize,
    /// Instructions run since the processor was made.
    pub steps: u64,
    /// Each call still running: where it went and where its return address sits.
    frames: Vec<(u64, u64)>,
    /// The instruction run last, so a stop at a bad address can say what sent it there.
    last: u64,
}

fn mask(size: usize) -> u64 {
    if size >= 8 { u64::MAX } else { (1u64 << (size * 8)) - 1 }
}

fn sign_extend(v: u64, size: usize) -> i64 {
    let shift = 64 - size as u32 * 8;
    ((v << shift) as i64) >> shift
}

fn lane(v: u128) -> f32 {
    f32::from_bits(v as u32)
}

fn with_lane(old: u128, v: f32) -> u128 {
    (old & !0xFFFF_FFFFu128) | v.to_bits() as u128
}

fn double(v: u128, lane: u32) -> f64 {
    f64::from_bits((v >> (64 * lane)) as u64)
}

fn with_double(old: u128, v: f64) -> u128 {
    (old & !(u64::MAX as u128)) | v.to_bits() as u128
}

/// Applies `f` to each `bits`-wide lane of two vectors.
fn lanes(a: u128, b: u128, bits: u32, f: impl Fn(u64, u64) -> u64) -> u128 {
    let m = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    (0..128 / bits).fold(0u128, |acc, i| acc | ((f((a >> (bits * i)) as u64 & m, (b >> (bits * i)) as u64 & m) & m) as u128) << (bits * i))
}

fn to_i32(x: f64) -> u32 {
    let r = x.round_ties_even();
    if r.is_finite() && r >= i32::MIN as f64 && r <= i32::MAX as f64 { r as i32 as u32 } else { 0x8000_0000 }
}

fn float_lanes(a: u128, b: u128, f: impl Fn(f32, f32) -> f32) -> u128 {
    (0..4).fold(0u128, |acc, i| acc | (f(f32::from_bits((a >> (32 * i)) as u32), f32::from_bits((b >> (32 * i)) as u32)).to_bits() as u128) << (32 * i))
}

fn lane_of(v: u128, bits: u32, i: u32) -> u64 {
    ((v >> (bits * i)) as u64) & if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 }
}

fn interleave(a: u128, b: u128, bits: u32, high: bool) -> u128 {
    let n = 64 / bits;
    let start = if high { n } else { 0 };
    (0..n).fold(0u128, |acc, i| acc | (lane_of(a, bits, start + i) as u128) << (bits * 2 * i) | (lane_of(b, bits, start + i) as u128) << (bits * (2 * i + 1)))
}

fn saturate(v: i64, lo: i64, hi: i64) -> u64 {
    v.clamp(lo, hi) as u64
}

fn truncate_f32(x: f32, round: bool) -> u32 {
    let x = if round { x.round_ties_even() } else { x.trunc() };
    if x.is_finite() && x >= i32::MIN as f32 && x < i32::MAX as f32 { x as i32 as u32 } else { 0x8000_0000 }
}

fn compare(predicate: u8, a: f64, b: f64) -> bool {
    match predicate & 7 {
        0 => a == b,
        1 => a < b,
        2 => a <= b,
        3 => a.is_nan() || b.is_nan(),
        4 => a != b,
        5 => !(a < b),
        6 => !(a <= b),
        _ => !a.is_nan() && !b.is_nan(),
    }
}

fn is_high_byte(reg: Register) -> bool {
    matches!(reg, Register::AH | Register::CH | Register::DH | Register::BH)
}

impl<'i, 'a> Cpu<'i, 'a> {
    pub fn new(image: &'i Image<'a>) -> Self {
        Self {
            image,
            end: image.base + image.end() as u64,
            gpr: [0; 16],
            xmm: [0; 16],
            zf: false,
            cf: false,
            sf: false,
            of: false,
            pf: false,
            rip: 0,
            page_data: Vec::new(),
            page_map: HashMap::default(),
            page_addrs: Vec::new(),
            tlb: [(u64::MAX, EMPTY_SLOT); TLB_SIZE],
            zero: vec![(STACK_TOP - STACK_BYTES, STACK_TOP)],
            decoded: HashMap::default(),
            icache: None,
            hooks: HashSet::default(),
            gs: 0,
            max_steps: MAX_STEPS,
            steps: 0,
            frames: Vec::new(),
            last: 0,
        }
    }

    #[inline(always)]
    fn icache_slot(rip: u64) -> usize {
        ((rip ^ (rip >> 12)) as usize) & ICACHE_MASK
    }

    /// Sets aside `len` bytes at `start` that read as zero until written.
    pub fn map(&mut self, start: u64, len: u64) {
        self.zero.push((start, start + len));
    }

    /// Makes the program stop at `at` and ask the host to answer.
    pub fn hook(&mut self, at: u64) {
        self.hooks.insert(at);
        if let Some(cache) = &mut self.icache {
            let slot = Self::icache_slot(at);
            if cache[slot].rip == at {
                cache[slot].hooked = true;
            }
        }
    }

    pub fn reg(&self, reg: Register) -> u64 {
        self.get(reg).unwrap_or(0)
    }

    pub fn set_reg(&mut self, reg: Register, value: u64) {
        let _ = self.set(reg, value);
    }

    /// Calls the function at `at`, leaving every register as it was, and returns what it left in `rax` and `xmm0`.
    pub fn call(&mut self, host: &mut dyn Host, at: u64, args: &[u64]) -> Result<Returned, String> {
        let saved = Saved { gpr: self.gpr, xmm: self.xmm, flags: [self.zf, self.cf, self.sf, self.of, self.pf], rip: self.rip };
        let result = self.enter(host, at, args);
        (self.gpr, self.xmm, self.rip) = (saved.gpr, saved.xmm, saved.rip);
        [self.zf, self.cf, self.sf, self.of, self.pf] = saved.flags;
        result
    }

    fn enter(&mut self, host: &mut dyn Host, at: u64, args: &[u64]) -> Result<Returned, String> {
        if self.gpr[RSP] == 0 {
            self.frames.clear();
        }
        let below = if self.gpr[RSP] == 0 { STACK_TOP - PAGE } else { self.gpr[RSP] - NESTED_GAP };
        let mut rsp = (below - 0x20 - 8 * args.len() as u64) & !0xF;
        for (i, v) in args.iter().enumerate() {
            match i {
                0..=3 => self.gpr[[1, 2, 8, 9][i]] = *v,
                _ => self.write(rsp + 0x20 + 8 * (i as u64 - 4), 8, *v as u128)?,
            }
        }
        rsp -= 8;
        self.write(rsp, 8, RETURN as u128)?;
        self.gpr[RSP] = rsp;
        self.rip = at;
        for _ in 0..self.max_steps {
            let rip = self.rip;
            if let Some(cache) = &self.icache {
                let entry = cache[Self::icache_slot(rip)];
                if entry.rip == rip && !entry.hooked {
                    self.steps += 1;
                    if self.step_ins(entry.ins)? {
                        return Ok(Returned { rax: self.gpr[0], xmm0: self.xmm[0] });
                    }
                    continue;
                }
            }
            if self.hooks.contains(&rip) {
                if host.answer(self, rip)? {
                    self.rip = self.pop()?;
                    self.drop_frames();
                    if self.rip == RETURN {
                        return Ok(Returned { rax: self.gpr[0], xmm0: self.xmm[0] });
                    }
                    continue;
                }
            }
            self.steps += 1;
            let ins = self.decode()?;
            if self.step_ins(ins)? {
                return Ok(Returned { rax: self.gpr[0], xmm0: self.xmm[0] });
            }
        }
        Err(format!("did not return within {} steps", self.max_steps))
    }

    fn drop_frames(&mut self) {
        while self.frames.last().is_some_and(|&(_, slot)| slot < self.gpr[RSP]) {
            self.frames.pop();
        }
    }

    /// The functions still running, innermost last, as the program called them.
    pub fn backtrace(&self) -> Vec<u64> {
        self.frames.iter().map(|&(target, _)| target).collect()
    }

    /// Every page written so far, by address.
    pub fn written(&self) -> impl Iterator<Item = (u64, &[u8])> {
        self.page_addrs.iter().zip(self.page_data.iter()).map(|(at, page)| (*at, &page[..]))
    }

    pub fn reserve_pages(&mut self, count: usize) {
        self.page_data.reserve(count);
        self.page_addrs.reserve(count);
        self.page_map.reserve(count);
    }

    /// Puts back a page saved from [`Cpu::written`].
    pub fn restore(&mut self, at: u64, bytes: &[u8]) {
        if let Some(&slot) = self.page_map.get(&at) {
            self.page_data[slot as usize].copy_from_slice(&bytes[..PAGE as usize]);
            return;
        }
        let mut page = Box::new([0u8; PAGE as usize]);
        page.copy_from_slice(&bytes[..PAGE as usize]);
        let slot = self.page_data.len() as u32;
        self.page_data.push(page);
        self.page_addrs.push(at);
        self.page_map.insert(at, slot);
        self.tlb[(at & TLB_MASK) as usize] = (at, slot);
    }

    #[inline(always)]
    fn page_slot_ro(&self, page: u64) -> Option<usize> {
        let entry = self.tlb[(page & TLB_MASK) as usize];
        if entry.0 == page {
            return Some(entry.1 as usize);
        }
        self.page_map.get(&page).map(|&s| s as usize)
    }

    #[inline(always)]
    fn ensure_page_slot(&mut self, page: u64, at: u64) -> Result<usize, String> {
        let tlb_idx = (page & TLB_MASK) as usize;
        let entry = self.tlb[tlb_idx];
        if entry.0 == page {
            return Ok(entry.1 as usize);
        }
        if let Some(&slot) = self.page_map.get(&page) {
            self.tlb[tlb_idx] = (page, slot);
            return Ok(slot as usize);
        }
        let mut fresh = Box::new([0u8; PAGE as usize]);
        if self.in_image(page * PAGE) {
            self.from_image(page * PAGE, &mut fresh[..])?;
        } else if !self.set_aside(at) {
            return Err(format!("writes {:#x}, which nothing set aside", at));
        }
        let slot = self.page_data.len() as u32;
        self.page_data.push(fresh);
        self.page_addrs.push(page);
        self.page_map.insert(page, slot);
        self.tlb[tlb_idx] = (page, slot);
        Ok(slot as usize)
    }

    /// Where the interpreter stands, and the instruction it ran before that.
    pub fn at(&self) -> (u64, u64) {
        (self.rip, self.last)
    }

    fn in_image(&self, addr: u64) -> bool {
        addr >= self.image.base && addr < self.end
    }

    fn set_aside(&self, addr: u64) -> bool {
        self.zero.iter().any(|(start, end)| addr >= *start && addr < *end)
    }

    /// Bytes of the program as it loads: the file's bytes, then zeros to the end of each section's last page.
    fn from_image(&self, addr: u64, buf: &mut [u8]) -> Result<(), String> {
        let image = self.image;
        let mut done = 0;
        while done < buf.len() {
            let rva = (addr + done as u64 - image.base) as u32;
            let rest = &mut buf[done..];
            let section = image.sections.iter().find(|s| rva >= s.rva && rva - s.rva < s.loaded());
            let n = match section {
                Some(s) if rva - s.rva < s.len => {
                    let into = (rva - s.rva) as usize;
                    let n = rest.len().min(s.len as usize - into);
                    let from = s.file as usize + into;
                    rest[..n].copy_from_slice(image.data.get(from..from + n).ok_or_else(|| format!("reads past the end of the program at {:#x}", addr))?);
                    n
                }
                Some(s) => {
                    let n = rest.len().min((s.rva + s.loaded() - rva) as usize);
                    rest[..n].fill(0);
                    n
                }
                None if image.sections.first().is_some_and(|s| rva < s.rva) => {
                    let n = rest.len().min((image.sections[0].rva - rva) as usize);
                    rest[..n].copy_from_slice(image.data.get(rva as usize..rva as usize + n).ok_or_else(|| format!("reads past the end of the program at {:#x}", addr))?);
                    n
                }
                None => return Err(format!("reads {:#x}, between the program's sections", addr + done as u64)),
            };
            done += n;
        }
        Ok(())
    }

    /// Reads memory into `buf`.
    pub fn load(&self, addr: u64, buf: &mut [u8]) -> Result<(), String> {
        let mut done = 0;
        while done < buf.len() {
            let at = addr.wrapping_add(done as u64);
            let offset = (at & (PAGE - 1)) as usize;
            let n = (buf.len() - done).min(PAGE as usize - offset);
            let chunk = &mut buf[done..done + n];
            if let Some(slot) = self.page_slot_ro(at >> 12) {
                chunk.copy_from_slice(&self.page_data[slot][offset..offset + n]);
            } else if self.in_image(at) {
                self.from_image(at, chunk)?;
            } else if self.set_aside(at) {
                chunk.fill(0);
            } else {
                return Err(format!("reads {:#x}, which nothing set aside", at));
            }
            done += n;
        }
        Ok(())
    }

    /// Writes `data` to memory.
    pub fn store(&mut self, addr: u64, data: &[u8]) -> Result<(), String> {
        let mut done = 0;
        while done < data.len() {
            let at = addr.wrapping_add(done as u64);
            let offset = (at & (PAGE - 1)) as usize;
            let n = (data.len() - done).min(PAGE as usize - offset);
            let slot = self.ensure_page_slot(at >> 12, at)?;
            self.page_data[slot][offset..offset + n].copy_from_slice(&data[done..done + n]);
            done += n;
        }
        Ok(())
    }

    fn store_repeat(&mut self, addr: u64, pattern: &[u8], count: usize) -> Result<(), String> {
        let width = pattern.len();
        let total = count * width;
        if total == 0 {
            return Ok(());
        }
        let all_zero = pattern.iter().all(|&b| b == 0);
        let mut done = 0;
        while done < total {
            let at = addr.wrapping_add(done as u64);
            let offset = (at & (PAGE - 1)) as usize;
            let n = (total - done).min(PAGE as usize - offset);
            let slot = self.ensure_page_slot(at >> 12, at)?;
            let dst = &mut self.page_data[slot][offset..offset + n];
            if all_zero {
                dst.fill(0);
            } else if width == 1 {
                dst.fill(pattern[0]);
            } else {
                for (i, b) in dst.iter_mut().enumerate() {
                    *b = pattern[(done + i) % width];
                }
            }
            done += n;
        }
        Ok(())
    }

    #[inline(always)]
    fn read(&self, addr: u64, len: usize) -> Result<u128, String> {
        let offset = (addr & (PAGE - 1)) as usize;
        if offset + len <= PAGE as usize {
            if let Some(slot) = self.page_slot_ro(addr >> 12) {
                let slice = &self.page_data[slot][offset..offset + len];
                return Ok(match len {
                    8 => u64::from_le_bytes(slice.try_into().unwrap()) as u128,
                    4 => u32::from_le_bytes(slice.try_into().unwrap()) as u128,
                    2 => u16::from_le_bytes(slice.try_into().unwrap()) as u128,
                    1 => slice[0] as u128,
                    16 => u128::from_le_bytes(slice.try_into().unwrap()),
                    _ => {
                        let mut bytes = [0u8; 16];
                        bytes[..len].copy_from_slice(slice);
                        u128::from_le_bytes(bytes)
                    }
                });
            }
        }
        let mut bytes = [0u8; 16];
        self.load(addr, &mut bytes[..len])?;
        Ok(u128::from_le_bytes(bytes))
    }

    #[inline(always)]
    fn write(&mut self, addr: u64, len: usize, value: u128) -> Result<(), String> {
        let offset = (addr & (PAGE - 1)) as usize;
        if offset + len <= PAGE as usize {
            let slot = self.ensure_page_slot(addr >> 12, addr)?;
            self.page_data[slot][offset..offset + len].copy_from_slice(&value.to_le_bytes()[..len]);
            return Ok(());
        }
        self.store(addr, &value.to_le_bytes()[..len])
    }

    fn get(&self, reg: Register) -> Result<u64, String> {
        if is_high_byte(reg) {
            return Ok(self.gpr[reg.full_register().number()] >> 8 & 0xFF);
        }
        if !reg.is_gpr() {
            return Err(format!("reads {:?} as a whole number", reg));
        }
        Ok(self.gpr[reg.full_register().number()] & mask(reg.size()))
    }

    fn set(&mut self, reg: Register, value: u64) -> Result<(), String> {
        if !reg.is_gpr() {
            return Err(format!("writes {:?} as a whole number", reg));
        }
        let slot = &mut self.gpr[reg.full_register().number()];
        *slot = match (is_high_byte(reg), reg.size()) {
            (true, _) => (*slot & !0xFF00) | (value & 0xFF) << 8,
            (false, 8) => value,
            (false, 4) => value & 0xFFFF_FFFF,
            (false, size) => (*slot & !mask(size)) | (value & mask(size)),
        };
        Ok(())
    }

    fn address(&self, ins: &Instruction, op: u32) -> Result<u64, String> {
        ins.virtual_address(op, 0, |reg, _, _| match reg {
            Register::ES | Register::CS | Register::SS | Register::DS => Some(0),
            Register::GS => Some(self.gs),
            r if r.is_gpr() => self.get(r).ok(),
            _ => None,
        })
        .ok_or_else(|| format!("cannot work out the address in {:?} at {:#x}", ins.mnemonic(), ins.ip()))
    }

    fn width(ins: &Instruction, op: u32) -> usize {
        match ins.op_kind(op) {
            OpKind::Register => ins.op_register(op).size(),
            OpKind::Memory => ins.memory_size().size(),
            _ if op > 0 => Self::width(ins, 0),
            _ => 8,
        }
    }

    fn int(&self, ins: &Instruction, op: u32, size: usize) -> Result<u64, String> {
        Ok(match ins.op_kind(op) {
            OpKind::Register => self.get(ins.op_register(op))?,
            OpKind::Memory => self.read(self.address(ins, op)?, size)? as u64,
            _ => ins.try_immediate(op).map_err(|_| format!("reads operand {} of {:?} at {:#x}", op, ins.mnemonic(), ins.ip()))?,
        } & mask(size))
    }

    fn set_int(&mut self, ins: &Instruction, op: u32, size: usize, value: u64) -> Result<(), String> {
        match ins.op_kind(op) {
            OpKind::Register => self.set(ins.op_register(op), value),
            OpKind::Memory => {
                let at = self.address(ins, op)?;
                self.write(at, size, (value & mask(size)) as u128)
            }
            kind => Err(format!("writes to a {:?} operand at {:#x}", kind, ins.ip())),
        }
    }

    /// An SSE operand: a whole register, or `bytes` read from memory or a general register.
    fn vector(&self, ins: &Instruction, op: u32, bytes: usize) -> Result<u128, String> {
        match ins.op_kind(op) {
            OpKind::Register if ins.op_register(op).is_xmm() => Ok(self.xmm[ins.op_register(op).number()]),
            OpKind::Register => Ok(self.get(ins.op_register(op))? as u128),
            OpKind::Memory => self.read(self.address(ins, op)?, bytes),
            kind => Err(format!("reads a {:?} operand as a vector at {:#x}", kind, ins.ip())),
        }
    }

    fn set_vector(&mut self, ins: &Instruction, op: u32, bytes: usize, value: u128) -> Result<(), String> {
        match ins.op_kind(op) {
            OpKind::Register if ins.op_register(op).is_xmm() => {
                self.xmm[ins.op_register(op).number()] = value;
                Ok(())
            }
            OpKind::Register => self.set(ins.op_register(op), value as u64),
            OpKind::Memory => {
                let at = self.address(ins, op)?;
                self.write(at, bytes, value)
            }
            kind => Err(format!("writes a vector to a {:?} operand at {:#x}", kind, ins.ip())),
        }
    }

    /// A packed shift's count: an immediate, or the low quadword of a register or memory.
    fn count(&self, ins: &Instruction) -> Result<u64, String> {
        match ins.op1_kind() {
            OpKind::Immediate8 => Ok(ins.immediate8() as u64),
            _ => Ok(self.vector(ins, 1, 16)? as u64),
        }
    }

    fn holds(&self, cc: ConditionCode) -> bool {
        match cc {
            ConditionCode::None => true,
            ConditionCode::o => self.of,
            ConditionCode::no => !self.of,
            ConditionCode::b => self.cf,
            ConditionCode::ae => !self.cf,
            ConditionCode::e => self.zf,
            ConditionCode::ne => !self.zf,
            ConditionCode::be => self.cf || self.zf,
            ConditionCode::a => !self.cf && !self.zf,
            ConditionCode::s => self.sf,
            ConditionCode::ns => !self.sf,
            ConditionCode::p => self.pf,
            ConditionCode::np => !self.pf,
            ConditionCode::l => self.sf != self.of,
            ConditionCode::ge => self.sf == self.of,
            ConditionCode::le => self.zf || self.sf != self.of,
            ConditionCode::g => !self.zf && self.sf == self.of,
        }
    }

    fn result_flags(&mut self, r: u64, size: usize) {
        let r = r & mask(size);
        self.zf = r == 0;
        self.sf = r >> (size * 8 - 1) & 1 == 1;
        self.pf = (r as u8).count_ones().is_multiple_of(2);
    }

    fn add_flags(&mut self, a: u64, b: u64, size: usize, subtract: bool) -> u64 {
        let (a, b) = (a & mask(size), b & mask(size));
        let r = if subtract { a.wrapping_sub(b) } else { a.wrapping_add(b) } & mask(size);
        let top = |v: u64| v >> (size * 8 - 1) & 1 == 1;
        self.cf = if subtract { a < b } else { r < a };
        self.of = if subtract { top(a) != top(b) && top(r) != top(a) } else { top(a) == top(b) && top(r) != top(a) };
        self.result_flags(r, size);
        r
    }

    fn compare_floats(&mut self, a: f32, b: f32) {
        self.of = false;
        self.sf = false;
        (self.zf, self.pf, self.cf) = match a.partial_cmp(&b) {
            None => (true, true, true),
            Some(std::cmp::Ordering::Less) => (false, false, true),
            Some(std::cmp::Ordering::Equal) => (true, false, false),
            Some(std::cmp::Ordering::Greater) => (false, false, false),
        };
    }

    fn flags_word(&self) -> u64 {
        u64::from(self.cf) | 2 | u64::from(self.pf) << 2 | u64::from(self.zf) << 6 | u64::from(self.sf) << 7 | u64::from(self.of) << 11
    }

    fn set_flags_word(&mut self, v: u64) {
        (self.cf, self.pf, self.zf, self.sf) = (v & 1 != 0, v & 4 != 0, v & 0x40 != 0, v & 0x80 != 0);
        if v > 0xFF {
            self.of = v & 0x800 != 0;
        }
    }

    /// A string instruction's step over `rsi` and `rdi`: what it reads at `rsi` and `rdi` and where both go next.
    fn string_step(&mut self, width: usize, uses_rsi: bool, uses_rdi: bool) -> Result<(u64, u64), String> {
        let (s, d) = (if uses_rsi { self.read(self.gpr[6], width)? as u64 } else { 0 }, if uses_rdi { self.read(self.gpr[7], width)? as u64 } else { 0 });
        if uses_rsi {
            self.gpr[6] = self.gpr[6].wrapping_add(width as u64);
        }
        if uses_rdi {
            self.gpr[7] = self.gpr[7].wrapping_add(width as u64);
        }
        Ok((s, d))
    }

    /// The instructions past the common ones; false for one this interpreter does not know.
    fn step_more(&mut self, ins: &Instruction, size: usize) -> Result<bool, String> {
        let m = ins.mnemonic();
        match m {
            Mnemonic::Xadd => {
                let (a, b) = (self.int(ins, 0, size)?, self.int(ins, 1, size)?);
                let r = self.add_flags(a, b, size, false);
                self.set_int(ins, 1, size, a)?;
                self.set_int(ins, 0, size, r)?;
            }
            Mnemonic::Xchg => {
                let (a, b) = (self.int(ins, 0, size)?, self.int(ins, 1, size)?);
                self.set_int(ins, 0, size, b)?;
                self.set_int(ins, 1, size, a)?;
            }
            Mnemonic::Cmpxchg => {
                let (a, acc) = (self.int(ins, 0, size)?, self.gpr[0] & mask(size));
                self.add_flags(acc, a, size, true);
                if acc == a {
                    let v = self.int(ins, 1, size)?;
                    self.set_int(ins, 0, size, v)?;
                } else {
                    let reg = match size {
                        1 => Register::AL,
                        2 => Register::AX,
                        4 => Register::EAX,
                        _ => Register::RAX,
                    };
                    self.set(reg, a)?;
                }
            }
            Mnemonic::Not => {
                let a = self.int(ins, 0, size)?;
                self.set_int(ins, 0, size, !a & mask(size))?;
            }
            Mnemonic::Bsf | Mnemonic::Bsr => {
                let a = self.int(ins, 1, size)?;
                self.zf = a == 0;
                if a != 0 {
                    let v = if m == Mnemonic::Bsf { a.trailing_zeros() } else { 63 - a.leading_zeros() };
                    self.set_int(ins, 0, size, v as u64)?;
                }
            }
            Mnemonic::Tzcnt | Mnemonic::Lzcnt | Mnemonic::Popcnt => {
                let a = self.int(ins, 1, size)?;
                let bits = size as u32 * 8;
                let v = match m {
                    Mnemonic::Tzcnt => a.trailing_zeros().min(bits),
                    Mnemonic::Lzcnt => a.leading_zeros() - (64 - bits),
                    _ => a.count_ones(),
                };
                self.cf = m != Mnemonic::Popcnt && a == 0;
                self.zf = if m == Mnemonic::Popcnt { a == 0 } else { v == 0 };
                self.set_int(ins, 0, size, v as u64)?;
            }
            Mnemonic::Bswap => {
                let a = self.int(ins, 0, size)?;
                let v = if size == 8 { a.swap_bytes() } else { (a as u32).swap_bytes() as u64 };
                self.set_int(ins, 0, size, v)?;
            }
            Mnemonic::Btc => {
                let (a, bit) = (self.int(ins, 0, size)?, self.int(ins, 1, size)? % (size as u64 * 8));
                self.cf = a >> bit & 1 == 1;
                self.set_int(ins, 0, size, a ^ 1 << bit)?;
            }
            Mnemonic::Shld | Mnemonic::Shrd => {
                let (a, b) = (self.int(ins, 0, size)?, self.int(ins, 1, size)?);
                let bits = size as u32 * 8;
                let n = (self.int(ins, 2, 1)? & if size == 8 { 63 } else { 31 }) as u32;
                if n > 0 {
                    let wide = if m == Mnemonic::Shld { ((a as u128) << bits | b as u128) << n >> bits } else { ((b as u128) << bits | a as u128) >> n };
                    let r = wide as u64 & mask(size);
                    self.cf = if m == Mnemonic::Shld { a >> (bits - n) & 1 == 1 } else { a >> (n - 1) & 1 == 1 };
                    self.result_flags(r, size);
                    self.set_int(ins, 0, size, r)?;
                }
            }
            Mnemonic::Shlx | Mnemonic::Shrx | Mnemonic::Sarx => {
                let (a, n) = (self.int(ins, 1, size)?, self.int(ins, 2, size)? & if size == 8 { 63 } else { 31 });
                let r = match m {
                    Mnemonic::Shlx => a << n,
                    Mnemonic::Shrx => a >> n,
                    _ => (sign_extend(a, size) >> n) as u64,
                };
                self.set_int(ins, 0, size, r & mask(size))?;
            }
            Mnemonic::Andn => {
                let r = !self.int(ins, 1, size)? & self.int(ins, 2, size)? & mask(size);
                self.result_flags(r, size);
                (self.cf, self.of) = (false, false);
                self.set_int(ins, 0, size, r)?;
            }
            Mnemonic::Bzhi => {
                let (a, n) = (self.int(ins, 1, size)?, self.int(ins, 2, size)? & 0xFF);
                let r = if n >= size as u64 * 8 { a } else { a & ((1u64 << n) - 1) };
                self.cf = n >= size as u64 * 8;
                self.result_flags(r, size);
                self.set_int(ins, 0, size, r)?;
            }
            Mnemonic::Cwde => self.set(Register::EAX, sign_extend(self.gpr[0] & 0xFFFF, 2) as u32 as u64)?,
            Mnemonic::Cbw => self.set(Register::AX, sign_extend(self.gpr[0] & 0xFF, 1) as u16 as u64)?,
            Mnemonic::Cwd => self.set(Register::DX, if (self.gpr[0] as i16) < 0 { 0xFFFF } else { 0 })?,
            Mnemonic::Stc => self.cf = true,
            Mnemonic::Clc => self.cf = false,
            Mnemonic::Cmc => self.cf = !self.cf,
            Mnemonic::Cld | Mnemonic::Pause | Mnemonic::Lfence | Mnemonic::Mfence | Mnemonic::Sfence | Mnemonic::Prefetcht0 | Mnemonic::Prefetcht1 | Mnemonic::Prefetcht2 | Mnemonic::Prefetchnta | Mnemonic::Prefetchw | Mnemonic::Vzeroupper => {}
            Mnemonic::Lahf => self.set(Register::AH, self.flags_word() & 0xFF)?,
            Mnemonic::Sahf => {
                let v = self.gpr[0] >> 8 & 0xFF;
                self.set_flags_word(v);
            }
            Mnemonic::Pushfq | Mnemonic::Pushf => {
                let v = self.flags_word();
                self.push(v)?;
            }
            Mnemonic::Popfq | Mnemonic::Popf => {
                let v = self.pop()?;
                self.set_flags_word(v | 0x1000);
            }
            Mnemonic::Leave => {
                self.gpr[RSP] = self.gpr[5];
                self.gpr[5] = self.pop()?;
            }
            Mnemonic::Sal => {
                let a = self.int(ins, 0, size)?;
                let n = (self.int(ins, 1, 1)? & if size == 8 { 63 } else { 31 }) as u32;
                if n > 0 {
                    self.cf = a >> (size as u32 * 8 - n) & 1 == 1;
                    let r = a << n & mask(size);
                    self.result_flags(r, size);
                    self.set_int(ins, 0, size, r)?;
                }
            }
            Mnemonic::Rcl => {
                let mut a = self.int(ins, 0, size)?;
                let n = (self.int(ins, 1, 1)? & if size == 8 { 63 } else { 31 }) as u32;
                for _ in 0..n {
                    let out = a >> (size * 8 - 1) & 1 == 1;
                    a = (a << 1 | u64::from(self.cf)) & mask(size);
                    self.cf = out;
                }
                self.set_int(ins, 0, size, a)?;
            }
            Mnemonic::Lodsb | Mnemonic::Lodsw | Mnemonic::Lodsd | Mnemonic::Lodsq => {
                let width = ins.memory_size().size();
                let (s, _) = self.string_step(width, true, false)?;
                let reg = [Register::AL, Register::AX, Register::EAX, Register::RAX][width.trailing_zeros() as usize];
                self.set(reg, s)?;
            }
            Mnemonic::Scasb | Mnemonic::Scasw | Mnemonic::Scasd | Mnemonic::Scasq | Mnemonic::Cmpsb | Mnemonic::Cmpsw | Mnemonic::Cmpsd | Mnemonic::Cmpsq if ins.op0_kind() != OpKind::Register => {
                let width = ins.memory_size().size();
                let scan = matches!(m, Mnemonic::Scasb | Mnemonic::Scasw | Mnemonic::Scasd | Mnemonic::Scasq);
                let repeat = ins.has_repe_prefix() || ins.has_repne_prefix();
                loop {
                    if repeat && self.gpr[1] == 0 {
                        break;
                    }
                    let (s, d) = self.string_step(width, !scan, true)?;
                    let left = if scan { self.gpr[0] & mask(width) } else { s };
                    self.add_flags(left, d, width, true);
                    if !repeat {
                        break;
                    }
                    self.gpr[1] -= 1;
                    if (ins.has_repe_prefix() && !self.zf) || (ins.has_repne_prefix() && self.zf) {
                        break;
                    }
                }
            }
            Mnemonic::Rdtsc | Mnemonic::Rdtscp => {
                self.gpr[0] = self.steps & 0xFFFF_FFFF;
                self.gpr[2] = self.steps >> 32;
                if ins.mnemonic() == Mnemonic::Rdtscp {
                    self.gpr[1] = 0;
                }
            }
            Mnemonic::Cpuid => {
                let (a, b, c, d) = match self.gpr[0] as u32 {
                    0 => (1, 0x756E_6547, 0x6C65_746E, 0x4965_6E69),
                    1 => (0x0001_06A0, 0, 0, 1 << 25 | 1 << 26),
                    _ => (0, 0, 0, 0),
                };
                (self.gpr[0], self.gpr[3], self.gpr[1], self.gpr[2]) = (a, b, c, d);
            }
            Mnemonic::Xgetbv => (self.gpr[0], self.gpr[2]) = (0, 0),
            Mnemonic::Addps | Mnemonic::Subps | Mnemonic::Mulps | Mnemonic::Divps | Mnemonic::Minps | Mnemonic::Maxps | Mnemonic::Sqrtps => {
                let (a, b) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 16)?);
                let r = match m {
                    Mnemonic::Addps => float_lanes(a, b, |x, y| x + y),
                    Mnemonic::Subps => float_lanes(a, b, |x, y| x - y),
                    Mnemonic::Mulps => float_lanes(a, b, |x, y| x * y),
                    Mnemonic::Divps => float_lanes(a, b, |x, y| x / y),
                    Mnemonic::Minps => float_lanes(a, b, |x, y| if x < y { x } else { y }),
                    Mnemonic::Maxps => float_lanes(a, b, |x, y| if x > y { x } else { y }),
                    _ => float_lanes(b, 0, |x, _| x.sqrt()),
                };
                self.set_vector(ins, 0, 16, r)?;
            }
            Mnemonic::Cmpps | Mnemonic::Cmpss | Mnemonic::Cmppd | Mnemonic::Cmpsd if ins.op0_kind() == OpKind::Register => {
                let (a, b, p) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, if matches!(m, Mnemonic::Cmpss) { 4 } else if m == Mnemonic::Cmpsd { 8 } else { 16 })?, ins.immediate8());
                let r = match m {
                    Mnemonic::Cmpps => (0..4).fold(0u128, |acc, i| acc | if compare(p, f32::from_bits(lane_of(a, 32, i) as u32) as f64, f32::from_bits(lane_of(b, 32, i) as u32) as f64) { 0xFFFF_FFFFu128 << (32 * i) } else { 0 }),
                    Mnemonic::Cmppd => (0..2).fold(0u128, |acc, i| acc | if compare(p, double(a, i), double(b, i)) { (u64::MAX as u128) << (64 * i) } else { 0 }),
                    Mnemonic::Cmpss => (a & !0xFFFF_FFFFu128) | if compare(p, lane(a) as f64, lane(b) as f64) { 0xFFFF_FFFF } else { 0 },
                    _ => (a & !(u64::MAX as u128)) | if compare(p, double(a, 0), double(b, 0)) { u64::MAX as u128 } else { 0 },
                };
                self.set_vector(ins, 0, 16, r)?;
            }
            Mnemonic::Shufps => {
                let (a, b, p) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 16)?, ins.immediate8() as u32);
                let pick = |v: u128, i: u32| lane_of(v, 32, p >> (2 * i) & 3) as u128;
                self.set_vector(ins, 0, 16, pick(a, 0) | pick(a, 1) << 32 | pick(b, 2) << 64 | pick(b, 3) << 96)?;
            }
            Mnemonic::Shufpd => {
                let (a, b, p) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 16)?, ins.immediate8() as u32);
                self.set_vector(ins, 0, 16, lane_of(a, 64, p & 1) as u128 | (lane_of(b, 64, p >> 1 & 1) as u128) << 64)?;
            }
            Mnemonic::Unpcklps | Mnemonic::Unpckhps | Mnemonic::Unpckhpd | Mnemonic::Punpcklbw | Mnemonic::Punpcklwd | Mnemonic::Punpckhbw | Mnemonic::Punpckhwd | Mnemonic::Punpckhdq | Mnemonic::Punpckhqdq => {
                let (a, b) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 16)?);
                let r = match m {
                    Mnemonic::Unpcklps => interleave(a, b, 32, false),
                    Mnemonic::Unpckhps | Mnemonic::Punpckhdq => interleave(a, b, 32, true),
                    Mnemonic::Unpckhpd | Mnemonic::Punpckhqdq => interleave(a, b, 64, true),
                    Mnemonic::Punpcklbw => interleave(a, b, 8, false),
                    Mnemonic::Punpcklwd => interleave(a, b, 16, false),
                    Mnemonic::Punpckhbw => interleave(a, b, 8, true),
                    _ => interleave(a, b, 16, true),
                };
                self.set_vector(ins, 0, 16, r)?;
            }
            Mnemonic::Movmskps | Mnemonic::Movmskpd | Mnemonic::Pmovmskb => {
                let v = self.vector(ins, 1, 16)?;
                let bits = match m {
                    Mnemonic::Movmskps => 32,
                    Mnemonic::Movmskpd => 64,
                    _ => 8,
                };
                let r = (0..128 / bits).fold(0u64, |acc, i| acc | ((v >> (bits * i + bits - 1)) as u64 & 1) << i);
                self.set_int(ins, 0, size, r)?;
            }
            Mnemonic::Movlhps => {
                let (a, b) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 16)?);
                self.set_vector(ins, 0, 16, (a & u64::MAX as u128) | (b & u64::MAX as u128) << 64)?;
            }
            Mnemonic::Movhlps => {
                let (a, b) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 16)?);
                self.set_vector(ins, 0, 16, (a & !(u64::MAX as u128)) | b >> 64)?;
            }
            Mnemonic::Movlps | Mnemonic::Movlpd | Mnemonic::Movhps | Mnemonic::Movhpd => {
                let high = matches!(m, Mnemonic::Movhps | Mnemonic::Movhpd);
                if ins.op0_kind() == OpKind::Memory {
                    let v = self.vector(ins, 1, 16)?;
                    self.set_vector(ins, 0, 8, if high { v >> 64 } else { v } & u64::MAX as u128)?;
                } else {
                    let (a, v) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 8)? & u64::MAX as u128);
                    self.set_vector(ins, 0, 16, if high { (a & u64::MAX as u128) | v << 64 } else { (a & !(u64::MAX as u128)) | v })?;
                }
            }
            Mnemonic::Cvttps2dq | Mnemonic::Cvtps2dq => {
                let v = self.vector(ins, 1, 16)?;
                let r = (0..4).fold(0u128, |acc, i| acc | (truncate_f32(f32::from_bits(lane_of(v, 32, i) as u32), m == Mnemonic::Cvtps2dq) as u128) << (32 * i));
                self.set_vector(ins, 0, 16, r)?;
            }
            Mnemonic::Cvtsi2sd => {
                let from = Self::width(ins, 1);
                let v = sign_extend(self.int(ins, 1, from)?, from) as f64;
                let old = self.vector(ins, 0, 16)?;
                self.set_vector(ins, 0, 16, with_double(old, v))?;
            }
            Mnemonic::Cvttsd2si | Mnemonic::Cvtsd2si => {
                let x = double(self.vector(ins, 1, 8)?, 0);
                let x = if m == Mnemonic::Cvtsd2si { x.round_ties_even() } else { x.trunc() };
                let v = match size {
                    8 if x.is_finite() && x >= i64::MIN as f64 && x < i64::MAX as f64 => x as i64 as u64,
                    8 => 1 << 63,
                    _ if x.is_finite() && x >= i32::MIN as f64 && x <= i32::MAX as f64 => x as i32 as u32 as u64,
                    _ => 1 << 31,
                };
                self.set_int(ins, 0, size, v)?;
            }
            Mnemonic::Cvttpd2dq | Mnemonic::Cvtpd2dq => {
                let v = self.vector(ins, 1, 16)?;
                let lane = |x: f64| -> u128 {
                    let x = if m == Mnemonic::Cvtpd2dq { x.round_ties_even() } else { x.trunc() };
                    (if x.is_nan() || x < i32::MIN as f64 || x > i32::MAX as f64 { i32::MIN } else { x as i32 }) as u32 as u128
                };
                self.set_vector(ins, 0, 16, lane(double(v, 0)) | lane(double(v, 1)) << 32)?;
            }
            Mnemonic::Cvtpd2ps => {
                let v = self.vector(ins, 1, 16)?;
                self.set_vector(ins, 0, 16, ((double(v, 0) as f32).to_bits() as u128) | ((double(v, 1) as f32).to_bits() as u128) << 32)?;
            }
            Mnemonic::Pshufb => {
                let (a, b) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 16)?);
                let r = (0..16).fold(0u128, |acc, i| {
                    let s = lane_of(b, 8, i) as u32;
                    acc | if s & 0x80 != 0 { 0 } else { (lane_of(a, 8, s & 15) as u128) << (8 * i) }
                });
                self.set_vector(ins, 0, 16, r)?;
            }
            Mnemonic::Pshuflw | Mnemonic::Pshufhw => {
                let (v, p) = (self.vector(ins, 1, 16)?, ins.immediate8() as u32);
                let start = if m == Mnemonic::Pshufhw { 4 } else { 0 };
                let mut r = v;
                for i in 0..4 {
                    let w = lane_of(v, 16, start + (p >> (2 * i) & 3)) as u128;
                    r = (r & !(0xFFFFu128 << (16 * (start + i)))) | w << (16 * (start + i));
                }
                self.set_vector(ins, 0, 16, r)?;
            }
            Mnemonic::Pmuludq => {
                let (a, b) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 16)?);
                let r = (lane_of(a, 32, 0) * lane_of(b, 32, 0)) as u128 | ((lane_of(a, 32, 2) * lane_of(b, 32, 2)) as u128) << 64;
                self.set_vector(ins, 0, 16, r)?;
            }
            Mnemonic::Paddb | Mnemonic::Paddw | Mnemonic::Psubb | Mnemonic::Psubw | Mnemonic::Pmulld | Mnemonic::Pmullw | Mnemonic::Pcmpeqb | Mnemonic::Pcmpeqw | Mnemonic::Pcmpeqd | Mnemonic::Pcmpeqq | Mnemonic::Pcmpgtb | Mnemonic::Pcmpgtw | Mnemonic::Pcmpgtd | Mnemonic::Pminub | Mnemonic::Pmaxub | Mnemonic::Pminsw | Mnemonic::Pmaxsw | Mnemonic::Pminsd | Mnemonic::Pmaxsd | Mnemonic::Pminud | Mnemonic::Pmaxud | Mnemonic::Pavgb | Mnemonic::Pavgw => {
                let (a, b) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 16)?);
                let bits = match m {
                    Mnemonic::Paddb | Mnemonic::Psubb | Mnemonic::Pcmpeqb | Mnemonic::Pcmpgtb | Mnemonic::Pminub | Mnemonic::Pmaxub | Mnemonic::Pavgb => 8,
                    Mnemonic::Pmulld | Mnemonic::Pcmpeqd | Mnemonic::Pcmpgtd | Mnemonic::Pminsd | Mnemonic::Pmaxsd | Mnemonic::Pminud | Mnemonic::Pmaxud => 32,
                    Mnemonic::Pcmpeqq => 64,
                    _ => 16,
                };
                let all = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
                let signed = |x: u64| sign_extend(x, bits as usize / 8);
                let r = lanes(a, b, bits, |x, y| match m {
                    Mnemonic::Paddb | Mnemonic::Paddw => x.wrapping_add(y),
                    Mnemonic::Psubb | Mnemonic::Psubw => x.wrapping_sub(y),
                    Mnemonic::Pmulld | Mnemonic::Pmullw => x.wrapping_mul(y),
                    Mnemonic::Pcmpeqb | Mnemonic::Pcmpeqw | Mnemonic::Pcmpeqd | Mnemonic::Pcmpeqq => if x == y { all } else { 0 },
                    Mnemonic::Pcmpgtb | Mnemonic::Pcmpgtw | Mnemonic::Pcmpgtd => if signed(x) > signed(y) { all } else { 0 },
                    Mnemonic::Pminub | Mnemonic::Pminud => x.min(y),
                    Mnemonic::Pmaxub | Mnemonic::Pmaxud => x.max(y),
                    Mnemonic::Pminsw | Mnemonic::Pminsd => if signed(x) < signed(y) { x } else { y },
                    Mnemonic::Pmaxsw | Mnemonic::Pmaxsd => if signed(x) > signed(y) { x } else { y },
                    _ => (x + y + 1) >> 1,
                });
                self.set_vector(ins, 0, 16, r)?;
            }
            Mnemonic::Psllw | Mnemonic::Psrlw | Mnemonic::Psraw => {
                let (a, n) = (self.vector(ins, 0, 16)?, self.count(ins)?);
                let r = lanes(a, 0, 16, |x, _| match m {
                    _ if n >= 16 && m != Mnemonic::Psraw => 0,
                    Mnemonic::Psllw => x << n,
                    Mnemonic::Psrlw => x >> n,
                    _ => ((x as u16 as i16) >> n.min(15)) as u16 as u64,
                });
                self.set_vector(ins, 0, 16, r)?;
            }
            Mnemonic::Packsswb | Mnemonic::Packuswb | Mnemonic::Packssdw | Mnemonic::Packusdw => {
                let (a, b) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 16)?);
                let (from, to) = if matches!(m, Mnemonic::Packssdw | Mnemonic::Packusdw) { (32, 16) } else { (16, 8) };
                let (lo, hi) = match m {
                    Mnemonic::Packsswb => (-128, 127),
                    Mnemonic::Packuswb => (0, 255),
                    Mnemonic::Packssdw => (-32768, 32767),
                    _ => (0, 65535),
                };
                let n = 128 / from;
                let r = (0..2 * n).fold(0u128, |acc, i| {
                    let v = if i < n { a } else { b };
                    let x = sign_extend(lane_of(v, from, i % n), from as usize / 8);
                    acc | ((saturate(x, lo, hi) & ((1 << to) - 1)) as u128) << (to * i)
                });
                self.set_vector(ins, 0, 16, r)?;
            }
            Mnemonic::Pextrb | Mnemonic::Pextrw | Mnemonic::Pextrd | Mnemonic::Pextrq => {
                let (v, i) = (self.vector(ins, 1, 16)?, ins.immediate8() as u32);
                let bits = match m {
                    Mnemonic::Pextrb => 8,
                    Mnemonic::Pextrw => 16,
                    Mnemonic::Pextrd => 32,
                    _ => 64,
                };
                let x = lane_of(v, bits, i % (128 / bits));
                if ins.op0_kind() == OpKind::Memory {
                    self.set_int(ins, 0, bits as usize / 8, x)?;
                } else {
                    self.set_int(ins, 0, size, x)?;
                }
            }
            Mnemonic::Pinsrb | Mnemonic::Pinsrw | Mnemonic::Pinsrd | Mnemonic::Pinsrq => {
                let bits = match m {
                    Mnemonic::Pinsrb => 8,
                    Mnemonic::Pinsrw => 16,
                    Mnemonic::Pinsrd => 32,
                    _ => 64,
                };
                let (a, i) = (self.vector(ins, 0, 16)?, ins.immediate8() as u32 % (128 / bits));
                let x = match ins.op1_kind() {
                    OpKind::Memory => self.read(self.address(ins, 1)?, bits as usize / 8)? as u64,
                    _ => self.get(ins.op1_register())?,
                } & if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
                let keep = !(((if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 }) as u128) << (bits * i));
                self.set_vector(ins, 0, 16, (a & keep) | (x as u128) << (bits * i))?;
            }
            Mnemonic::Palignr => {
                let (a, b, n) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 16)?, ins.immediate8() as u32);
                let r = match n {
                    0 => b,
                    1..=15 => b >> (8 * n) | a << (8 * (16 - n)),
                    16 => a,
                    17..=31 => a >> (8 * (n - 16)),
                    _ => 0,
                };
                self.set_vector(ins, 0, 16, r)?;
            }
            Mnemonic::Pblendvb => {
                let (a, b, sel) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 16)?, self.xmm[0]);
                let r = (0..16).fold(0u128, |acc, i| acc | (if lane_of(sel, 8, i) & 0x80 != 0 { lane_of(b, 8, i) } else { lane_of(a, 8, i) } as u128) << (8 * i));
                self.set_vector(ins, 0, 16, r)?;
            }
            Mnemonic::Ptest => {
                let (a, b) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 16)?);
                (self.zf, self.cf, self.of, self.sf, self.pf) = (a & b == 0, !a & b == 0, false, false, false);
            }
            Mnemonic::Andnpd => {
                let (a, b) = (self.vector(ins, 0, 16)?, self.vector(ins, 1, 16)?);
                self.set_vector(ins, 0, 16, !a & b)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn push(&mut self, value: u64) -> Result<(), String> {
        self.gpr[RSP] = self.gpr[RSP].wrapping_sub(8);
        self.write(self.gpr[RSP], 8, value as u128)
    }

    fn pop(&mut self) -> Result<u64, String> {
        let v = self.read(self.gpr[RSP], 8)? as u64;
        self.gpr[RSP] = self.gpr[RSP].wrapping_add(8);
        Ok(v)
    }

    fn decode(&mut self) -> Result<Instruction, String> {
        let rip = self.rip;
        let ins = if let Some(&ins) = self.decoded.get(&rip) {
            ins
        } else {
            if !self.in_image(rip) {
                return Err(format!("jumps to {:#x}, outside the program", rip));
            }
            let mut code = [0u8; 15];
            let len = (self.end - rip).min(15) as usize;
            self.load(rip, &mut code[..len])?;
            let ins = Decoder::with_ip(64, &code[..len], rip, DecoderOptions::NONE).decode();
            if ins.is_invalid() {
                return Err(format!("no instruction at {:#x}", rip));
            }
            self.decoded.insert(rip, ins);
            ins
        };
        if self.icache.is_none() && self.decoded.len() >= 128 {
            self.icache = Some(Box::new([ICacheEntry::default(); ICACHE_SIZE]));
        }
        if let Some(cache) = &mut self.icache {
            let hooked = self.hooks.contains(&rip);
            cache[Self::icache_slot(rip)] = ICacheEntry { rip, ins, hooked };
        }
        Ok(ins)
    }

    fn step_ins(&mut self, ins: Instruction) -> Result<bool, String> {
        self.last = ins.ip();
        self.rip = ins.next_ip();
        let size = Self::width(&ins, 0);
        match ins.mnemonic() {
            Mnemonic::Nop | Mnemonic::Endbr64 => {}
            Mnemonic::Mov => {
                let v = self.int(&ins, 1, size)?;
                self.set_int(&ins, 0, size, v)?;
            }
            Mnemonic::Movzx => {
                let v = self.int(&ins, 1, Self::width(&ins, 1))?;
                self.set_int(&ins, 0, size, v)?;
            }
            Mnemonic::Movsx | Mnemonic::Movsxd => {
                let from = Self::width(&ins, 1);
                let v = sign_extend(self.int(&ins, 1, from)?, from) as u64;
                self.set_int(&ins, 0, size, v)?;
            }
            Mnemonic::Lea => {
                let v = self.address(&ins, 1)?;
                self.set_int(&ins, 0, size, v)?;
            }
            Mnemonic::Push => {
                let v = self.int(&ins, 0, 8)?;
                self.push(v)?;
            }
            Mnemonic::Pop => {
                let v = self.pop()?;
                self.set_int(&ins, 0, 8, v)?;
            }
            Mnemonic::Add | Mnemonic::Sub | Mnemonic::Cmp => {
                let (a, b) = (self.int(&ins, 0, size)?, self.int(&ins, 1, size)?);
                let r = self.add_flags(a, b, size, ins.mnemonic() != Mnemonic::Add);
                if ins.mnemonic() != Mnemonic::Cmp {
                    self.set_int(&ins, 0, size, r)?;
                }
            }
            Mnemonic::Inc | Mnemonic::Dec => {
                let (cf, a) = (self.cf, self.int(&ins, 0, size)?);
                let r = self.add_flags(a, 1, size, ins.mnemonic() == Mnemonic::Dec);
                self.cf = cf;
                self.set_int(&ins, 0, size, r)?;
            }
            Mnemonic::Neg => {
                let a = self.int(&ins, 0, size)?;
                let r = self.add_flags(0, a, size, true);
                self.set_int(&ins, 0, size, r)?;
            }
            Mnemonic::And | Mnemonic::Or | Mnemonic::Xor | Mnemonic::Test => {
                let (a, b) = (self.int(&ins, 0, size)?, self.int(&ins, 1, size)?);
                let r = match ins.mnemonic() {
                    Mnemonic::Or => a | b,
                    Mnemonic::Xor => a ^ b,
                    _ => a & b,
                };
                self.result_flags(r, size);
                (self.cf, self.of) = (false, false);
                if ins.mnemonic() != Mnemonic::Test {
                    self.set_int(&ins, 0, size, r)?;
                }
            }
            Mnemonic::Shl | Mnemonic::Shr | Mnemonic::Sar => {
                let a = self.int(&ins, 0, size)?;
                let n = (self.int(&ins, 1, 1)? & if size == 8 { 63 } else { 31 }) as u32;
                if n > 0 {
                    let r = match ins.mnemonic() {
                        Mnemonic::Shl => a << n,
                        Mnemonic::Shr => a >> n,
                        _ => (sign_extend(a, size) >> n) as u64,
                    };
                    self.cf = match ins.mnemonic() {
                        Mnemonic::Shl => a >> (size as u32 * 8 - n) & 1 == 1,
                        _ => a >> (n - 1) & 1 == 1,
                    };
                    self.result_flags(r, size);
                    self.set_int(&ins, 0, size, r)?;
                }
            }
            Mnemonic::Stosb | Mnemonic::Stosw | Mnemonic::Stosd | Mnemonic::Stosq => {
                let width = ins.memory_size().size();
                let count = if ins.has_rep_prefix() { self.gpr[1] } else { 1 };
                let value = self.gpr[0].to_le_bytes();
                let total = count as u128 * width as u128;
                if total > 1 << 32 {
                    return Err(format!("a string store of {count:#x} items at {:#x}", self.rip));
                }
                self.store_repeat(self.gpr[7], &value[..width], count as usize)?;
                self.gpr[7] = self.gpr[7].wrapping_add(total as u64);
                if ins.has_rep_prefix() {
                    self.gpr[1] = 0;
                }
            }
            Mnemonic::Movsb | Mnemonic::Movsw | Mnemonic::Movsq | Mnemonic::Movsd if ins.op0_kind() == OpKind::MemoryESRDI => {
                let width = ins.memory_size().size();
                let count = if ins.has_rep_prefix() { self.gpr[1] } else { 1 };
                let len = count as usize * width;
                if len > 1 << 32 {
                    return Err(format!("a string move of {len:#x} bytes at {:#x}", self.rip));
                }
                let (from, to) = (self.gpr[6], self.gpr[7]);
                if to > from && to < from + len as u64 {
                    for i in 0..len as u64 {
                        let b = self.read(from + i, 1)? as u8;
                        self.store(to + i, &[b])?;
                    }
                } else {
                    let mut buf = vec![0u8; len];
                    self.load(from, &mut buf)?;
                    self.store(to, &buf)?;
                }
                self.gpr[6] = from.wrapping_add(len as u64);
                self.gpr[7] = to.wrapping_add(len as u64);
                if ins.has_rep_prefix() {
                    self.gpr[1] = 0;
                }
            }
            Mnemonic::Rol | Mnemonic::Ror => {
                let a = self.int(&ins, 0, size)?;
                let bits = size as u32 * 8;
                let n = (self.int(&ins, 1, 1)? & if size == 8 { 63 } else { 31 }) as u32 % bits;
                let r = match ins.mnemonic() {
                    Mnemonic::Rol => (a << n | a >> ((bits - n) % bits)) & mask(size),
                    _ => (a >> n | a << ((bits - n) % bits)) & mask(size),
                };
                if n > 0 {
                    self.cf = if ins.mnemonic() == Mnemonic::Rol { r & 1 == 1 } else { r >> (bits - 1) & 1 == 1 };
                }
                self.set_int(&ins, 0, size, r)?;
            }
            Mnemonic::Imul if ins.op_count() > 1 => {
                let (a, b) = match ins.op_count() {
                    2 => (self.int(&ins, 0, size)?, self.int(&ins, 1, size)?),
                    _ => (self.int(&ins, 1, size)?, self.int(&ins, 2, size)?),
                };
                let wide = sign_extend(a, size) as i128 * sign_extend(b, size) as i128;
                let r = wide as u64 & mask(size);
                (self.cf, self.of) = (wide != sign_extend(r, size) as i128, wide != sign_extend(r, size) as i128);
                self.set_int(&ins, 0, size, r)?;
            }
            Mnemonic::Imul | Mnemonic::Mul if size >= 4 => {
                let (a, b) = (self.gpr[0] & mask(size), self.int(&ins, 0, size)?);
                let wide = match ins.mnemonic() {
                    Mnemonic::Imul => (sign_extend(a, size) as i128 * sign_extend(b, size) as i128) as u128,
                    _ => a as u128 * b as u128,
                };
                let (low, high) = if size == 8 { (Register::RAX, Register::RDX) } else { (Register::EAX, Register::EDX) };
                self.set(low, wide as u64 & mask(size))?;
                self.set(high, (wide >> (size * 8)) as u64 & mask(size))?;
            }
            Mnemonic::Div | Mnemonic::Idiv if size >= 4 => {
                let divisor = self.int(&ins, 0, size)?;
                if divisor == 0 {
                    return Err(format!("divides by zero at {:#x}", ins.ip()));
                }
                let bits = size as u32 * 8;
                let wide = (self.gpr[2] as u128 & mask(size) as u128) << bits | (self.gpr[0] & mask(size)) as u128;
                let (quotient, remainder) = if ins.mnemonic() == Mnemonic::Div {
                    let q = wide / divisor as u128;
                    (u64::try_from(q).ok().filter(|q| *q <= mask(size)), (wide % divisor as u128) as u64)
                } else {
                    let n = (wide << (128 - 2 * bits)) as i128 >> (128 - 2 * bits);
                    let d = sign_extend(divisor, size) as i128;
                    let q = n / d;
                    let fits = q >= -(1i128 << (bits - 1)) && q < 1i128 << (bits - 1);
                    (fits.then_some(q as u64 & mask(size)), (n % d) as u64 & mask(size))
                };
                let quotient = quotient.ok_or_else(|| format!("divides past the register at {:#x}", ins.ip()))?;
                let (low, high) = if size == 8 { (Register::RAX, Register::RDX) } else { (Register::EAX, Register::EDX) };
                self.set(low, quotient)?;
                self.set(high, remainder)?;
            }
            Mnemonic::Cdqe => self.gpr[0] = sign_extend(self.gpr[0], 4) as u64,
            Mnemonic::Cdq => self.set(Register::EDX, if self.gpr[0] as i32 >= 0 { 0 } else { u32::MAX as u64 })?,
            Mnemonic::Cqo => self.gpr[2] = if (self.gpr[0] as i64) < 0 { u64::MAX } else { 0 },
            _ if ins.flow_control() == FlowControl::ConditionalBranch => {
                if self.holds(ins.condition_code()) {
                    self.rip = ins.near_branch_target();
                }
            }
            Mnemonic::Jmp | Mnemonic::Call => {
                let target = match ins.op0_kind() {
                    OpKind::NearBranch64 => ins.near_branch_target(),
                    _ => self.int(&ins, 0, 8)?,
                };
                if ins.mnemonic() == Mnemonic::Call {
                    self.push(ins.next_ip())?;
                    self.frames.push((target, self.gpr[RSP]));
                }
                self.rip = target;
            }
            Mnemonic::Ret => {
                self.rip = self.pop()?;
                if ins.op_count() == 1 {
                    self.gpr[RSP] = self.gpr[RSP].wrapping_add(ins.immediate16() as u64);
                }
                self.drop_frames();
                return Ok(self.rip == RETURN);
            }
            Mnemonic::Cmovo | Mnemonic::Cmovno | Mnemonic::Cmovb | Mnemonic::Cmovae | Mnemonic::Cmove | Mnemonic::Cmovne | Mnemonic::Cmovbe | Mnemonic::Cmova | Mnemonic::Cmovs | Mnemonic::Cmovns | Mnemonic::Cmovp | Mnemonic::Cmovnp | Mnemonic::Cmovl | Mnemonic::Cmovge | Mnemonic::Cmovle | Mnemonic::Cmovg => {
                if self.holds(ins.condition_code()) {
                    let v = self.int(&ins, 1, size)?;
                    self.set_int(&ins, 0, size, v)?;
                } else if size == 4 {
                    let v = self.int(&ins, 0, 4)?;
                    self.set_int(&ins, 0, 4, v)?;
                }
            }
            Mnemonic::Seto | Mnemonic::Setno | Mnemonic::Setb | Mnemonic::Setae | Mnemonic::Sete | Mnemonic::Setne | Mnemonic::Setbe | Mnemonic::Seta | Mnemonic::Sets | Mnemonic::Setns | Mnemonic::Setp | Mnemonic::Setnp | Mnemonic::Setl | Mnemonic::Setge | Mnemonic::Setle | Mnemonic::Setg => {
                let v = u64::from(self.holds(ins.condition_code()));
                self.set_int(&ins, 0, 1, v)?;
            }
            Mnemonic::Movss => match (ins.op0_kind(), ins.op1_kind()) {
                (OpKind::Register, OpKind::Register) => {
                    let v = self.vector(&ins, 1, 4)?;
                    let old = self.vector(&ins, 0, 16)?;
                    self.set_vector(&ins, 0, 16, (old & !0xFFFF_FFFFu128) | (v & 0xFFFF_FFFF))?;
                }
                (OpKind::Register, _) => {
                    let v = self.vector(&ins, 1, 4)?;
                    self.set_vector(&ins, 0, 16, v)?;
                }
                _ => {
                    let v = self.vector(&ins, 1, 16)?;
                    self.set_vector(&ins, 0, 4, v & 0xFFFF_FFFF)?;
                }
            },
            Mnemonic::Movd | Mnemonic::Movq => {
                let bytes = if ins.mnemonic() == Mnemonic::Movd { 4 } else { 8 };
                let v = self.vector(&ins, 1, bytes)? & ((1u128 << (bytes * 8)) - 1);
                self.set_vector(&ins, 0, if ins.op0_register().is_xmm() { 16 } else { bytes }, v)?;
            }
            Mnemonic::Movaps | Mnemonic::Movups | Mnemonic::Movdqa | Mnemonic::Movdqu | Mnemonic::Movapd | Mnemonic::Movupd => {
                let v = self.vector(&ins, 1, 16)?;
                self.set_vector(&ins, 0, 16, v)?;
            }
            Mnemonic::Xorps | Mnemonic::Xorpd | Mnemonic::Pxor | Mnemonic::Andps | Mnemonic::Andpd | Mnemonic::Pand | Mnemonic::Orps | Mnemonic::Orpd | Mnemonic::Por | Mnemonic::Andnps | Mnemonic::Pandn => {
                let (a, b) = (self.vector(&ins, 0, 16)?, self.vector(&ins, 1, 16)?);
                let r = match ins.mnemonic() {
                    Mnemonic::Xorps | Mnemonic::Xorpd | Mnemonic::Pxor => a ^ b,
                    Mnemonic::Orps | Mnemonic::Orpd | Mnemonic::Por => a | b,
                    Mnemonic::Andnps | Mnemonic::Pandn => !a & b,
                    _ => a & b,
                };
                self.set_vector(&ins, 0, 16, r)?;
            }
            Mnemonic::Cvtsi2ss => {
                let from = Self::width(&ins, 1);
                let v = sign_extend(self.int(&ins, 1, from)?, from) as f32;
                let old = self.vector(&ins, 0, 16)?;
                self.set_vector(&ins, 0, 16, with_lane(old, v))?;
            }
            Mnemonic::Cvtdq2ps => {
                let v = self.vector(&ins, 1, 16)?;
                let r = (0..4).fold(0u128, |acc, i| acc | ((((v >> (32 * i)) as u32 as i32) as f32).to_bits() as u128) << (32 * i));
                self.set_vector(&ins, 0, 16, r)?;
            }
            Mnemonic::Cvttss2si | Mnemonic::Cvtss2si => {
                let x = lane(self.vector(&ins, 1, 4)?);
                let x = if ins.mnemonic() == Mnemonic::Cvtss2si { x.round_ties_even() } else { x.trunc() };
                let v = match size {
                    8 if x.is_finite() && x >= i64::MIN as f32 && x < i64::MAX as f32 => x as i64 as u64,
                    8 => 1 << 63,
                    _ if x.is_finite() && x >= i32::MIN as f32 && x < i32::MAX as f32 => x as i32 as u32 as u64,
                    _ => 1 << 31,
                };
                self.set_int(&ins, 0, size, v)?;
            }
            Mnemonic::Addss | Mnemonic::Subss | Mnemonic::Mulss | Mnemonic::Divss | Mnemonic::Minss | Mnemonic::Maxss | Mnemonic::Sqrtss => {
                let old = self.vector(&ins, 0, 16)?;
                let (a, b) = (lane(old), lane(self.vector(&ins, 1, 4)?));
                let r = match ins.mnemonic() {
                    Mnemonic::Addss => a + b,
                    Mnemonic::Subss => a - b,
                    Mnemonic::Mulss => a * b,
                    Mnemonic::Divss => a / b,
                    Mnemonic::Minss => if a < b { a } else { b },
                    Mnemonic::Maxss => if a > b { a } else { b },
                    _ => b.sqrt(),
                };
                self.set_vector(&ins, 0, 16, with_lane(old, r))?;
            }
            Mnemonic::Comiss | Mnemonic::Ucomiss => {
                let (a, b) = (lane(self.vector(&ins, 0, 4)?), lane(self.vector(&ins, 1, 4)?));
                self.compare_floats(a, b);
            }
            Mnemonic::Bt | Mnemonic::Btr | Mnemonic::Bts => {
                let (a, bit) = (self.int(&ins, 0, size)?, self.int(&ins, 1, size)? % (size as u64 * 8));
                self.cf = a >> bit & 1 == 1;
                match ins.mnemonic() {
                    Mnemonic::Btr => self.set_int(&ins, 0, size, a & !(1 << bit))?,
                    Mnemonic::Bts => self.set_int(&ins, 0, size, a | 1 << bit)?,
                    _ => {}
                }
            }
            Mnemonic::Adc | Mnemonic::Sbb => {
                let (a, b, carry) = (self.int(&ins, 0, size)?, self.int(&ins, 1, size)?, u64::from(self.cf));
                let r = self.add_flags(a, b.wrapping_add(carry), size, ins.mnemonic() == Mnemonic::Sbb);
                if carry == 1 && b & mask(size) == mask(size) {
                    self.cf = true;
                }
                self.set_int(&ins, 0, size, r)?;
            }
            Mnemonic::Rcr => {
                let n = self.int(&ins, 1, 1)? & 0x1F;
                let mut v = self.int(&ins, 0, size)?;
                for _ in 0..n {
                    let low = v & 1 == 1;
                    v = (v >> 1) | u64::from(self.cf) << (size * 8 - 1);
                    self.cf = low;
                }
                self.set_int(&ins, 0, size, v)?;
            }
            Mnemonic::Stmxcsr => self.set_int(&ins, 0, 4, MXCSR)?,
            Mnemonic::Ldmxcsr => {
                if self.int(&ins, 0, 4)? & 0x6000 != 0 {
                    return Err(format!("asks for a rounding other than to nearest at {:#x}", ins.ip()));
                }
            }
            Mnemonic::Movsd if (0..ins.op_count()).any(|op| ins.op_kind(op) == OpKind::Register && ins.op_register(op).is_xmm()) => match (ins.op0_kind(), ins.op1_kind()) {
                (OpKind::Register, OpKind::Register) => {
                    let v = self.vector(&ins, 1, 16)?;
                    let old = self.vector(&ins, 0, 16)?;
                    self.set_vector(&ins, 0, 16, (old & !(u64::MAX as u128)) | (v & u64::MAX as u128))?;
                }
                (OpKind::Register, _) => {
                    let v = self.vector(&ins, 1, 8)?;
                    self.set_vector(&ins, 0, 16, v)?;
                }
                _ => {
                    let v = self.vector(&ins, 1, 16)?;
                    self.set_vector(&ins, 0, 8, v & u64::MAX as u128)?;
                }
            },
            Mnemonic::Addsd | Mnemonic::Subsd | Mnemonic::Mulsd | Mnemonic::Divsd | Mnemonic::Minsd | Mnemonic::Maxsd | Mnemonic::Sqrtsd => {
                let old = self.vector(&ins, 0, 16)?;
                let (a, b) = (double(old, 0), double(self.vector(&ins, 1, 8)?, 0));
                let r = match ins.mnemonic() {
                    Mnemonic::Addsd => a + b,
                    Mnemonic::Subsd => a - b,
                    Mnemonic::Mulsd => a * b,
                    Mnemonic::Divsd => a / b,
                    Mnemonic::Minsd => if a < b { a } else { b },
                    Mnemonic::Maxsd => if a > b { a } else { b },
                    _ => b.sqrt(),
                };
                self.set_vector(&ins, 0, 16, with_double(old, r))?;
            }
            Mnemonic::Addpd | Mnemonic::Subpd | Mnemonic::Mulpd | Mnemonic::Divpd => {
                let (a, b) = (self.vector(&ins, 0, 16)?, self.vector(&ins, 1, 16)?);
                let op = ins.mnemonic();
                let r = lanes(a, b, 64, |x, y| {
                    let (x, y) = (f64::from_bits(x), f64::from_bits(y));
                    match op {
                        Mnemonic::Addpd => x + y,
                        Mnemonic::Subpd => x - y,
                        Mnemonic::Mulpd => x * y,
                        _ => x / y,
                    }
                    .to_bits()
                });
                self.set_vector(&ins, 0, 16, r)?;
            }
            Mnemonic::Comisd | Mnemonic::Ucomisd => {
                let (a, b) = (double(self.vector(&ins, 0, 8)?, 0), double(self.vector(&ins, 1, 8)?, 0));
                (self.of, self.sf) = (false, false);
                (self.zf, self.pf, self.cf) = match a.partial_cmp(&b) {
                    None => (true, true, true),
                    Some(std::cmp::Ordering::Less) => (false, false, true),
                    Some(std::cmp::Ordering::Equal) => (true, false, false),
                    Some(std::cmp::Ordering::Greater) => (false, false, false),
                };
            }
            Mnemonic::Cvtss2sd => {
                let old = self.vector(&ins, 0, 16)?;
                let v = lane(self.vector(&ins, 1, 4)?) as f64;
                self.set_vector(&ins, 0, 16, with_double(old, v))?;
            }
            Mnemonic::Cvtsd2ss => {
                let old = self.vector(&ins, 0, 16)?;
                let v = double(self.vector(&ins, 1, 8)?, 0) as f32;
                self.set_vector(&ins, 0, 16, with_lane(old, v))?;
            }
            Mnemonic::Cvtps2pd => {
                let v = self.vector(&ins, 1, 8)?;
                let r = (lane(v) as f64).to_bits() as u128 | ((f32::from_bits((v >> 32) as u32) as f64).to_bits() as u128) << 64;
                self.set_vector(&ins, 0, 16, r)?;
            }
            Mnemonic::Cvtdq2pd => {
                let v = self.vector(&ins, 1, 8)?;
                let r = ((v as u32 as i32) as f64).to_bits() as u128 | ((((v >> 32) as u32 as i32) as f64).to_bits() as u128) << 64;
                self.set_vector(&ins, 0, 16, r)?;
            }
            Mnemonic::Cvtpd2dq => {
                let v = self.vector(&ins, 1, 16)?;
                let r = to_i32(double(v, 0)) as u128 | (to_i32(double(v, 1)) as u128) << 32;
                self.set_vector(&ins, 0, 16, r)?;
            }
            Mnemonic::Pshufd => {
                let (v, order) = (self.vector(&ins, 1, 16)?, ins.immediate8() as u32);
                let r = (0..4).fold(0u128, |acc, i| acc | ((v >> (32 * (order >> (2 * i) & 3))) as u32 as u128) << (32 * i));
                self.set_vector(&ins, 0, 16, r)?;
            }
            Mnemonic::Punpckldq => {
                let (a, b) = (self.vector(&ins, 0, 16)?, self.vector(&ins, 1, 16)?);
                let r = (a as u32 as u128) | ((b as u32 as u128) << 32) | (((a >> 32) as u32 as u128) << 64) | (((b >> 32) as u32 as u128) << 96);
                self.set_vector(&ins, 0, 16, r)?;
            }
            Mnemonic::Unpcklpd | Mnemonic::Punpcklqdq => {
                let (a, b) = (self.vector(&ins, 0, 16)?, self.vector(&ins, 1, 16)?);
                self.set_vector(&ins, 0, 16, (a & u64::MAX as u128) | (b & u64::MAX as u128) << 64)?;
            }
            Mnemonic::Paddd | Mnemonic::Paddq | Mnemonic::Psubd | Mnemonic::Psubq => {
                let (a, b) = (self.vector(&ins, 0, 16)?, self.vector(&ins, 1, 16)?);
                let bits = if matches!(ins.mnemonic(), Mnemonic::Paddd | Mnemonic::Psubd) { 32 } else { 64 };
                let add = matches!(ins.mnemonic(), Mnemonic::Paddd | Mnemonic::Paddq);
                self.set_vector(&ins, 0, 16, lanes(a, b, bits, |x, y| if add { x.wrapping_add(y) } else { x.wrapping_sub(y) }))?;
            }
            Mnemonic::Psllq | Mnemonic::Psrlq | Mnemonic::Pslld | Mnemonic::Psrld | Mnemonic::Psrad => {
                let (a, n) = (self.vector(&ins, 0, 16)?, self.count(&ins)?);
                let bits = if matches!(ins.mnemonic(), Mnemonic::Psllq | Mnemonic::Psrlq) { 64 } else { 32 };
                let op = ins.mnemonic();
                let r = lanes(a, 0, bits, |x, _| match op {
                    _ if n >= bits as u64 && op != Mnemonic::Psrad => 0,
                    Mnemonic::Psllq | Mnemonic::Pslld => x << n,
                    Mnemonic::Psrlq | Mnemonic::Psrld => x >> n,
                    _ => ((x as u32 as i32) >> n.min(31)) as u32 as u64,
                });
                self.set_vector(&ins, 0, 16, r)?;
            }
            Mnemonic::Psrldq | Mnemonic::Pslldq => {
                let (a, n) = (self.vector(&ins, 0, 16)?, ins.immediate8() as u32);
                let r = match n {
                    16.. => 0,
                    _ if ins.mnemonic() == Mnemonic::Psrldq => a >> (8 * n),
                    _ => a << (8 * n),
                };
                self.set_vector(&ins, 0, 16, r)?;
            }
            _ if self.step_more(&ins, size)? => {}
            _ => return Err(format!("cannot run {:?} at {:#x}", ins.mnemonic(), ins.ip())),
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dat::client_image::Section;
    use iced_x86::code_asm::*;

    const BASE: u64 = 0x1000;

    fn image(code: &[u8]) -> Image<'_> {
        Image { data: code, base: 0, sections: vec![Section { rva: BASE as u32, len: code.len() as u32, memory: code.len() as u32, file: 0, code: true }], functions: Vec::new() }
    }

    fn float(image: &Image, at: u64, args: &[Arg]) -> f32 {
        run(image, at as u32, args).unwrap()
    }

    #[test]
    fn runs_a_ratio_with_constants_from_the_program() {
        let mut a = CodeAssembler::new(64).unwrap();
        let (mut weight, mut both_zero, mut main) = (a.create_label(), a.create_label(), a.create_label());
        a.test(edx, edx).unwrap();
        a.jne(main).unwrap();
        a.test(ecx, ecx).unwrap();
        a.jne(main).unwrap();
        a.movss(xmm0, dword_ptr(both_zero)).unwrap();
        a.ret().unwrap();
        a.set_label(&mut main).unwrap();
        a.mov(eax, ecx).unwrap();
        a.cvtsi2ss(xmm0, rax).unwrap();
        a.mov(eax, edx).unwrap();
        a.cvtsi2ss(xmm1, rax).unwrap();
        a.mulss(xmm1, dword_ptr(weight)).unwrap();
        a.addss(xmm1, xmm0).unwrap();
        a.divss(xmm0, xmm1).unwrap();
        a.ret().unwrap();
        a.set_label(&mut weight).unwrap();
        a.dd(&[0.3f32.to_bits()]).unwrap();
        a.set_label(&mut both_zero).unwrap();
        a.dd(&[0.75f32.to_bits()]).unwrap();
        let code = a.assemble(BASE).unwrap();
        let image = image(&code);

        assert!((float(&image, BASE, &[Arg::Int(1000), Arg::Int(1000)]) - 1000.0 / 1300.0).abs() < 1e-6);
        assert_eq!(float(&image, BASE, &[Arg::Int(0), Arg::Int(0)]), 0.75);
    }

    #[test]
    fn follows_calls_with_pointers_into_its_own_stack() {
        let mut a = CodeAssembler::new(64).unwrap();
        let mut clamp = a.create_label();
        a.sub(rsp, 0x38).unwrap();
        a.cvtsi2ss(xmm0, ecx).unwrap();
        a.movss(dword_ptr(rsp + 0x20), xmm0).unwrap();
        a.mov(dword_ptr(rsp + 0x24), 0u32).unwrap();
        a.mov(dword_ptr(rsp + 0x28), 10f32.to_bits()).unwrap();
        a.lea(rcx, ptr(rsp + 0x20)).unwrap();
        a.lea(rdx, ptr(rsp + 0x24)).unwrap();
        a.lea(r8, ptr(rsp + 0x28)).unwrap();
        a.call(clamp).unwrap();
        a.add(rsp, 0x38).unwrap();
        a.ret().unwrap();
        a.set_label(&mut clamp).unwrap();
        a.movss(xmm0, dword_ptr(rcx)).unwrap();
        a.comiss(xmm0, dword_ptr(rdx)).unwrap();
        a.movss(xmm0, dword_ptr(r8)).unwrap();
        a.cmovb(rcx, rdx).unwrap();
        a.comiss(xmm0, dword_ptr(rcx)).unwrap();
        a.cmovb(rcx, r8).unwrap();
        a.movss(xmm0, dword_ptr(rcx)).unwrap();
        a.ret().unwrap();
        let code = a.assemble(BASE).unwrap();
        let image = image(&code);

        assert_eq!(float(&image, BASE, &[Arg::Int(4)]), 4.0);
        assert_eq!(float(&image, BASE, &[Arg::Int(-2)]), 0.0);
        assert_eq!(float(&image, BASE, &[Arg::Int(30)]), 10.0);
    }

    #[test]
    fn reads_a_fifth_argument_from_the_stack() {
        let mut a = CodeAssembler::new(64).unwrap();
        a.sub(rsp, 0x28).unwrap();
        a.mov(eax, dword_ptr(rsp + 0x50)).unwrap();
        a.add(eax, ecx).unwrap();
        a.cvtsi2ss(xmm0, eax).unwrap();
        a.add(rsp, 0x28).unwrap();
        a.ret().unwrap();
        let code = a.assemble(BASE).unwrap();
        let image = image(&code);

        assert_eq!(float(&image, BASE, &[Arg::Int(2), Arg::Int(0), Arg::Int(0), Arg::Int(0), Arg::Int(40)]), 42.0);
    }

    #[test]
    fn runs_double_precision_and_packed_moves() {
        let mut a = CodeAssembler::new(64).unwrap();
        let mut halves = a.create_label();
        a.cvtsi2ss(xmm0, ecx).unwrap();
        a.cvtsi2ss(xmm1, edx).unwrap();
        a.cvtss2sd(xmm2, xmm0).unwrap();
        a.punpckldq(xmm1, xmm0).unwrap();
        a.cvtps2pd(xmm3, xmm1).unwrap();
        a.pshufd(xmm4, xmm3, 0xEE).unwrap();
        a.mulsd(xmm4, qword_ptr(halves)).unwrap();
        a.addsd(xmm4, xmm2).unwrap();
        a.movq(rax, xmm4).unwrap();
        a.btr(rax, 63).unwrap();
        a.movq(xmm4, rax).unwrap();
        a.cvtsd2ss(xmm0, xmm4).unwrap();
        a.ret().unwrap();
        a.set_label(&mut halves).unwrap();
        a.dq(&[0.5f64.to_bits()]).unwrap();
        let code = a.assemble(BASE).unwrap();
        let image = image(&code);

        assert_eq!(float(&image, BASE, &[Arg::Int(-6), Arg::Int(2)]), 9.0);
    }

    #[test]
    fn reads_the_zero_filled_tail_of_a_section() {
        let mut a = CodeAssembler::new(64).unwrap();
        a.movss(xmm0, dword_ptr(BASE + 0x1100)).unwrap();
        a.ret().unwrap();
        let code = a.assemble(BASE).unwrap();
        let mut image = image(&code);
        assert!(run(&image, BASE as u32, &[]).is_err());
        image.sections[0].memory = 0x1200;
        assert_eq!(float(&image, BASE, &[]), 0.0);
    }

    #[test]
    fn divides_signed_and_unsigned() {
        let mut a = CodeAssembler::new(64).unwrap();
        a.mov(eax, ecx).unwrap();
        a.cdq().unwrap();
        a.idiv(r8d).unwrap();
        a.mov(r9d, eax).unwrap();
        a.mov(eax, ecx).unwrap();
        a.xor(edx, edx).unwrap();
        a.div(r8d).unwrap();
        a.add(eax, r9d).unwrap();
        a.add(eax, edx).unwrap();
        a.cvtsi2ss(xmm0, eax).unwrap();
        a.ret().unwrap();
        let code = a.assemble(BASE).unwrap();
        let image = image(&code);

        assert_eq!(float(&image, BASE, &[Arg::Int(-7), Arg::Int(0), Arg::Int(2)]), (-3i32 + (0xFFFF_FFF9u32 / 2) as i32 + 1) as f32);
        assert!(run(&image, BASE as u32, &[Arg::Int(1), Arg::Int(0), Arg::Int(0)]).unwrap_err().starts_with("divides by zero"));
    }

    #[test]
    fn stops_at_an_instruction_it_does_not_know() {
        let mut a = CodeAssembler::new(64).unwrap();
        a.rdrand(eax).unwrap();
        a.ret().unwrap();
        let code = a.assemble(BASE).unwrap();
        assert!(run(&image(&code), BASE as u32, &[]).unwrap_err().starts_with("cannot run"));
    }

    #[test]
    fn hook_invalidates_cached_instructions_and_rep_stos_crosses_pages() {
        let mut a = CodeAssembler::new(64).unwrap();
        let mut helper = a.create_label();
        for _ in 0..140 {
            a.nop().unwrap();
        }
        a.call(helper).unwrap();
        a.ret().unwrap();
        a.set_label(&mut helper).unwrap();
        a.mov(eax, 11).unwrap();
        a.ret().unwrap();
        let code = a.assemble(BASE).unwrap();
        let img = image(&code);
        let mut cpu = Cpu::new(&img);
        struct Override(u64);
        impl Host for Override {
            fn answer(&mut self, cpu: &mut Cpu, at: u64) -> Result<bool, String> {
                if at == self.0 {
                    cpu.set_reg(Register::RAX, 99);
                    return Ok(true);
                }
                Ok(false)
            }
        }
        let mut host = Override(0);
        assert_eq!(cpu.call(&mut host, BASE, &[]).unwrap().rax, 11);
        assert!(cpu.icache.is_some());
        let helper_ip = BASE + 140 + 5 + 1;
        cpu.hook(helper_ip);
        host.0 = helper_ip;
        assert_eq!(cpu.call(&mut host, BASE, &[]).unwrap().rax, 99);

        let buf = 0x2000_0FF0;
        cpu.map(0x2000_0000, 0x3000);
        cpu.store_repeat(buf, &0x1122_3344u32.to_le_bytes(), 8).unwrap();
        let mut out = [0u8; 32];
        cpu.load(buf, &mut out).unwrap();
        for chunk in out.chunks_exact(4) {
            assert_eq!(chunk, 0x1122_3344u32.to_le_bytes());
        }
    }
}
