//! Runs functions of the game client on chosen inputs, with the part of x86-64 its stat code uses, and with calls a host answers in place of the client's own.

use crate::dat::client_image::Image;
use iced_x86::{ConditionCode, Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, OpKind, Register};
use std::collections::HashMap;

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
const CMOV: [Mnemonic; 16] = [
    Mnemonic::Cmovo, Mnemonic::Cmovno, Mnemonic::Cmovb, Mnemonic::Cmovae, Mnemonic::Cmove, Mnemonic::Cmovne, Mnemonic::Cmovbe, Mnemonic::Cmova,
    Mnemonic::Cmovs, Mnemonic::Cmovns, Mnemonic::Cmovp, Mnemonic::Cmovnp, Mnemonic::Cmovl, Mnemonic::Cmovge, Mnemonic::Cmovle, Mnemonic::Cmovg,
];
const SET: [Mnemonic; 16] = [
    Mnemonic::Seto, Mnemonic::Setno, Mnemonic::Setb, Mnemonic::Setae, Mnemonic::Sete, Mnemonic::Setne, Mnemonic::Setbe, Mnemonic::Seta,
    Mnemonic::Sets, Mnemonic::Setns, Mnemonic::Setp, Mnemonic::Setnp, Mnemonic::Setl, Mnemonic::Setge, Mnemonic::Setle, Mnemonic::Setg,
];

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

#[derive(Clone, Copy)]
struct Saved {
    gpr: [u64; 16],
    xmm: [u128; 16],
    flags: [bool; 5],
    rip: u64,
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
    /// Pages written so far; a page of the program is copied here when first written.
    pages: HashMap<u64, Box<[u8; PAGE as usize]>>,
    /// Ranges that read as zero until written.
    zero: Vec<(u64, u64)>,
    decoded: HashMap<u64, Instruction>,
    hooks: Vec<u64>,
    pub max_steps: usize,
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
            pages: HashMap::new(),
            zero: vec![(STACK_TOP - STACK_BYTES, STACK_TOP)],
            decoded: HashMap::new(),
            hooks: Vec::new(),
            max_steps: MAX_STEPS,
        }
    }

    /// Sets aside `len` bytes at `start` that read as zero until written.
    pub fn map(&mut self, start: u64, len: u64) {
        self.zero.push((start, start + len));
    }

    /// Makes the program stop at `at` and ask the host to answer.
    pub fn hook(&mut self, at: u64) {
        if !self.hooks.contains(&at) {
            self.hooks.push(at);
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
            if self.hooks.contains(&self.rip) {
                let here = self.rip;
                if host.answer(self, here)? {
                    self.rip = self.pop()?;
                    if self.rip == RETURN {
                        return Ok(Returned { rax: self.gpr[0], xmm0: self.xmm[0] });
                    }
                    continue;
                }
            }
            if self.step()? {
                return Ok(Returned { rax: self.gpr[0], xmm0: self.xmm[0] });
            }
        }
        Err(format!("did not return within {} steps", self.max_steps))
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
            let offset = (at % PAGE) as usize;
            let n = (buf.len() - done).min(PAGE as usize - offset);
            let chunk = &mut buf[done..done + n];
            if let Some(page) = self.pages.get(&(at / PAGE)) {
                chunk.copy_from_slice(&page[offset..offset + n]);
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
            let offset = (at % PAGE) as usize;
            let n = (data.len() - done).min(PAGE as usize - offset);
            let page = at / PAGE;
            if !self.pages.contains_key(&page) {
                let mut fresh = Box::new([0u8; PAGE as usize]);
                if self.in_image(page * PAGE) {
                    self.from_image(page * PAGE, &mut fresh[..])?;
                } else if !self.set_aside(at) {
                    return Err(format!("writes {:#x}, which nothing set aside", at));
                }
                self.pages.insert(page, fresh);
            }
            if let Some(slot) = self.pages.get_mut(&page) {
                slot[offset..offset + n].copy_from_slice(&data[done..done + n]);
            }
            done += n;
        }
        Ok(())
    }

    fn read(&self, addr: u64, len: usize) -> Result<u128, String> {
        let mut bytes = [0u8; 16];
        self.load(addr, &mut bytes[..len])?;
        Ok(u128::from_le_bytes(bytes))
    }

    fn write(&mut self, addr: u64, len: usize, value: u128) -> Result<(), String> {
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
        if let Some(ins) = self.decoded.get(&self.rip) {
            return Ok(*ins);
        }
        if !self.in_image(self.rip) {
            return Err(format!("jumps to {:#x}, outside the program", self.rip));
        }
        let mut code = [0u8; 15];
        let len = (self.end - self.rip).min(15) as usize;
        self.load(self.rip, &mut code[..len])?;
        let ins = Decoder::with_ip(64, &code[..len], self.rip, DecoderOptions::NONE).decode();
        if ins.is_invalid() {
            return Err(format!("no instruction at {:#x}", self.rip));
        }
        self.decoded.insert(self.rip, ins);
        Ok(ins)
    }

    /// Runs one instruction; true once the function returns to its caller.
    fn step(&mut self) -> Result<bool, String> {
        let ins = self.decode()?;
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
                }
                self.rip = target;
            }
            Mnemonic::Ret => {
                self.rip = self.pop()?;
                if ins.op_count() == 1 {
                    self.gpr[RSP] = self.gpr[RSP].wrapping_add(ins.immediate16() as u64);
                }
                return Ok(self.rip == RETURN);
            }
            m if CMOV.contains(&m) => {
                if self.holds(ins.condition_code()) {
                    let v = self.int(&ins, 1, size)?;
                    self.set_int(&ins, 0, size, v)?;
                } else if size == 4 {
                    let v = self.int(&ins, 0, 4)?;
                    self.set_int(&ins, 0, 4, v)?;
                }
            }
            m if SET.contains(&m) => {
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
        a.rdtsc().unwrap();
        a.ret().unwrap();
        let code = a.assemble(BASE).unwrap();
        assert!(run(&image(&code), BASE as u32, &[]).unwrap_err().starts_with("cannot run"));
    }
}
