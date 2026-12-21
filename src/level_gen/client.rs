//! The client's own level generator, run in the interpreter, with the game's files handed to it where it reads them.

use crate::dat::client_image::Image;
use crate::dat::emulate::{Cpu, Host};
use iced_x86::Register;
use std::collections::HashMap;

const HEAP: u64 = 0x2_0000_0000;
const HEAP_BYTES: u64 = 0x1_0000_0000;
const IMPORTS: u64 = 0x3_0000_0000;
const TEB: u64 = 0x4_0000_0000;
const TLS_LIST: u64 = TEB + 0x1000;
const TLS_BLOCK: u64 = TEB + 0x1_0000;
const PAGE_BYTES: usize = 0x1000;
/// The file system's implementation as the generator finds it: empty, so a folder listing that would read the client's own index falls back to asking Windows.
const FILE_SYSTEM_IMPL: u64 = 0x1_0000;
const MAX_STEPS: usize = 20_000_000_000;

/// Where one patch's client keeps the functions the generator is answered at, as RVAs.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Addresses {
    pub runtime_init: u32,
    /// The C initializers and the C++ constructors of the game's globals, as the start and end of each table.
    pub c_init: (u32, u32),
    pub cpp_init: (u32, u32),
    /// A flag the game sets at startup that names the tables `.datc64`.
    pub compact_tables: u32,
    /// The startup task that sets up the object registers, and with them what reads an object's `.ot` file.
    pub object_system: u32,
    /// The generator's own spawn: given a spawn record, it builds the game object. Its callers already take a null answer, as it gives for a spot off the map.
    pub spawn: u32,
    /// The terrain's own spawn of a client object from a spawn record, which builds it as `spawn` does.
    pub terrain_object: u32,
    /// The terrain's placing of a doodad from a spawn record into its own geometry, which builds no object and is left to run.
    pub terrain_doodad: u32,
    /// Whether the generator spawns an object type on this side: a type's `+0x2d8` is 1 for the client's own objects and 2 for the server's, which the client leaves out.
    pub spawns_here: u32,
    /// Singletons the game builds on first use before it spawns anything, which object creation then reads from their globals.
    pub singletons: [u32; 1],
    pub new: u32,
    /// `operator new`, which retries and throws where `new` gives null.
    pub new_throwing: u32,
    pub new_aligned: u32,
    pub free: u32,
    pub free_sized: u32,
    pub memmove: u32,
    pub log: u32,
    pub file_system: u32,
    pub note_path: u32,
    pub read_file: u32,
    /// Whether the file system holds a path.
    pub exists: u32,
    /// The path a hash was noted for.
    pub path_of: u32,
    pub world_areas: u32,
    pub ensure_loaded: u32,
    /// `_CxxThrowException`.
    pub throw: u32,
    pub world: u32,
    pub generate: u32,
    /// An empty wide string in the client, which its lookups hand back for a path they do not know.
    pub empty_wide: u32,
    /// What each cell of a placed tile draws, for a tile lying in one of the eight orientations.
    pub tile_cells: u32,
}

/// The addresses in PoE 2 1.0.0.4.3's client.
pub const CLIENT_1_0_0_4_3: Addresses = Addresses {
    runtime_init: 0x301_7bd8,
    c_init: (0x333_a2d8, 0x333_a328),
    cpp_init: (0x332_9160, 0x333_a278),
    compact_tables: 0x4c0_a82d,
    object_system: 0x14_0c80,
    singletons: [0x137_dc60],
    spawn: 0x244_3f70,
    terrain_object: 0x17d_74b0,
    terrain_doodad: 0x17d_eda0,
    spawns_here: 0x244_33f0,
    new: 0x302_6500,
    new_throwing: 0x302_6550,
    new_aligned: 0x302_6910,
    free: 0x302_63e0,
    free_sized: 0x302_6470,
    memmove: 0x312_3590,
    log: 0x257_58b0,
    file_system: 0x120_a150,
    note_path: 0x120_a2b0,
    read_file: 0x120_9620,
    exists: 0x120_a450,
    path_of: 0x11f_5c90,
    world_areas: 0x28_0580,
    ensure_loaded: 0x262_73f0,
    throw: 0x307_fa20,
    world: 0x18c_3fd0,
    generate: 0x251_2e80,
    empty_wide: 0x343_a200,
    tile_cells: 0x217_d480,
};

/// The addresses in PoE 2 1.0.0.5's client.
pub const CLIENT_1_0_0_5: Addresses = Addresses {
    runtime_init: 0x301_dc08,
    c_init: (0x334_02d0, 0x334_0320),
    cpp_init: (0x332_f158, 0x334_0270),
    compact_tables: 0x4c1_1935,
    object_system: 0x14_0c80,
    singletons: [0x138_0860],
    spawn: 0x244_9b00,
    terrain_object: 0x17d_a130,
    terrain_doodad: 0x17e_1a20,
    spawns_here: 0x244_8f80,
    new: 0x302_c530,
    new_throwing: 0x302_c580,
    new_aligned: 0x302_c940,
    free: 0x302_c410,
    free_sized: 0x302_c4a0,
    memmove: 0x312_95d0,
    log: 0x257_b440,
    file_system: 0x120_ca30,
    note_path: 0x120_cb90,
    read_file: 0x120_bf00,
    exists: 0x120_cd30,
    path_of: 0x11f_8570,
    world_areas: 0x28_05e0,
    ensure_loaded: 0x262_cf80,
    throw: 0x308_5a60,
    world: 0x18c_6c50,
    generate: 0x251_8a50,
    empty_wide: 0x344_04c0,
    tile_cells: 0x218_2850,
};

/// How the generator's addresses are found in a build they were not mapped for, from the newest build they were.
pub const MAPPING: crate::level_gen::signatures::Mapping<Addresses> = crate::level_gen::signatures::Mapping { name: "level_gen", shipped: include_str!("client_signatures.json"), like: CLIENT_1_0_0_5 };

/// The addresses in `exe`: a build they were mapped for, else found in it by matching its code, kept in the folder `patch`.
pub fn addresses_in(exe: &[u8], patch: &std::path::Path) -> Result<Addresses, String> {
    addresses_for(exe).map(Ok).unwrap_or_else(|| MAPPING.addresses(exe, patch))
}

/// Keeps how `at` was found in `exe` once it has worked, when `exe` is a build the addresses were not mapped for.
pub fn learn(exe: &[u8], at: &Addresses, patch: &std::path::Path) {
    if addresses_for(exe).is_none() {
        MAPPING.learn(exe, at, patch);
    }
}

/// The addresses for the client `exe`, when it is a build they were found for.
pub fn addresses_for(exe: &[u8]) -> Option<Addresses> {
    match build_of(exe)? {
        STAMP_1_0_0_4_3 => Some(CLIENT_1_0_0_4_3),
        STAMP_1_0_0_5 => Some(CLIENT_1_0_0_5),
        _ => None,
    }
}

/// A client build's link time and image size, from its PE header.
pub fn build_of(exe: &[u8]) -> Option<(u32, u32)> {
    let le32 = |at: usize| exe.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let pe = le32(0x3C)? as usize;
    Some((le32(pe + 8)?, le32(pe + 24 + 56)?))
}

pub const STAMP_1_0_0_4_3: (u32, u32) = (0x6b20_cc8c, 0x53d_f000);
pub const STAMP_1_0_0_5: (u32, u32) = (0x6b22_295d, 0x53e_6000);

/// The game's files as the client reaches them: read whole, or only asked whether the index holds one.
#[derive(Clone, Copy)]
pub struct Source<'f> {
    pub read: &'f dyn Fn(&str) -> Option<Vec<u8>>,
    pub holds: &'f dyn Fn(&str) -> bool,
    /// What a folder holds directly: each name, and whether it is a folder.
    pub list: &'f dyn Fn(&str) -> Vec<(String, bool)>,
}

/// Answers the client's calls to the heap, Windows and its file system.
pub struct Client<'f> {
    base: u64,
    at: Addresses,
    next: u64,
    imports: HashMap<u64, (String, String)>,
    paths: HashMap<u64, String>,
    files: Source<'f>,
    file_system: u64,
    sizes: HashMap<u64, u64>,
    /// Blocks the client freed, by their size rounded up to 16 bytes, for its next requests of that size.
    spare: HashMap<u64, Vec<u64>>,
    finds: HashMap<u64, std::collections::VecDeque<(String, bool)>>,
    slots: Vec<u64>,
    last_error: u64,
    /// Every path the client asked for, and whether it was there.
    pub read: Vec<(String, bool)>,
    /// Every path the client asked about without reading it, and whether it was there.
    pub asked: Vec<(String, bool)>,
    /// Every folder listing the client asked Windows for, and how many entries it got.
    pub listed: Vec<(String, usize)>,
    /// Every object the generator asked to spawn, in order: the record's first 0x50 bytes and the paths of the type and object it names.
    pub spawned: Vec<Spawn>,
    /// The server's object type the generator was last told to spawn, so its spawn is marked as the server's.
    serving: u64,
    pub log: Vec<String>,
    /// Functions whose calls are recorded and then run as they are.
    pub watch: std::collections::HashSet<u32>,
    /// Where the shader compiler has just numbered a graph node's constants, when those numbers are wanted.
    numbers_at: Option<u32>,
    /// The number of each constant record of the pipeline's graph, as far as the compiler has got.
    numbered: Vec<Option<u32>>,
    /// Each call to a watched function: its address, its first four arguments and the stack pointer.
    pub watched: Vec<(u32, [u64; 4], u64)>,
    /// Memory read at each watched call, by address; filled by `watch_reads`.
    pub seen: Vec<Vec<(u64, Vec<u8>)>>,
    /// What to read at a watched call: a register by its place in `WATCHED` and a path of offsets, each but the last followed as a pointer.
    pub watch_reads: Vec<(usize, Vec<u64>, usize)>,
}

/// The registers a watch can read from, by number.
pub const WATCHED: [Register; 16] = [Register::RCX, Register::RDX, Register::R8, Register::R9, Register::RSP, Register::RAX, Register::RBX, Register::RBP, Register::RSI, Register::RDI, Register::R10, Register::R11, Register::R12, Register::R13, Register::R14, Register::R15];

impl Client<'_> {
    fn alloc(&mut self, n: u64, align: u64) -> Result<u64, String> {
        let align = align.max(16);
        let at = (self.next + align - 1) & !(align - 1);
        if at + n > HEAP + HEAP_BYTES {
            return Err(format!("the client's heap ran out asking for {n:#x} bytes"));
        }
        self.next = at + n.max(1);
        self.sizes.insert(at, n);
        Ok(at)
    }

    /// A block for the client, reusing one it freed when one of the size is spare; a block the host sets up comes from `alloc` instead, which always gives fresh zeroed memory.
    fn new_block(&mut self, n: u64, align: u64) -> Result<u64, String> {
        if align <= 16 {
            if let Some(at) = self.spare.get_mut(&spare_size(n)).and_then(Vec::pop) {
                self.sizes.insert(at, n);
                return Ok(at);
            }
        }
        self.alloc(n, align)
    }

    fn free_block(&mut self, at: u64) {
        if let Some(n) = self.sizes.remove(&at) {
            self.spare.entry(spare_size(n)).or_default().push(at);
        }
    }

    fn import(&mut self, cpu: &mut Cpu, name: &str) -> Result<u64, String> {
        let (rcx, rdx, r8, r9) = (cpu.reg(Register::RCX), cpu.reg(Register::RDX), cpu.reg(Register::R8), cpu.reg(Register::R9));
        let stack = |n: u64| u64_at(cpu, cpu.reg(Register::RSP) + 8 + 8 * n);
        Ok(match name {
            "GetLastError" => self.last_error,
            "SetLastError" => {
                self.last_error = rcx;
                0
            }
            "FlsAlloc" | "TlsAlloc" => {
                self.slots.push(0);
                self.slots.len() as u64 - 1
            }
            "FlsGetValue" | "TlsGetValue" => self.slots.get(rcx as usize).copied().unwrap_or(0),
            "FlsSetValue" | "TlsSetValue" => match self.slots.get_mut(rcx as usize) {
                Some(slot) => {
                    *slot = rdx;
                    1
                }
                None => 0,
            },
            "FlsFree" | "TlsFree" => 1,
            "GetModuleHandleW" | "GetModuleHandleA" if rcx == 0 => self.base,
            "GetModuleHandleW" | "GetModuleHandleA" | "GetModuleHandleExW" | "GetProcAddress" | "LoadLibraryExW" | "LoadLibraryW" => 0,
            "IsProcessorFeaturePresent" => u64::from(rcx == 10),
            "IsDebuggerPresent" => 0,
            "GetNativeSystemInfo" | "GetSystemInfo" => {
                let mut info = [0u8; 48];
                info[0..2].copy_from_slice(&9u16.to_le_bytes());
                info[4..8].copy_from_slice(&0x1000u32.to_le_bytes());
                info[8..16].copy_from_slice(&0x1_0000u64.to_le_bytes());
                info[16..24].copy_from_slice(&0x7FFF_FFFE_FFFFu64.to_le_bytes());
                info[24..32].copy_from_slice(&1u64.to_le_bytes());
                info[32..36].copy_from_slice(&1u32.to_le_bytes());
                info[36..40].copy_from_slice(&8664u32.to_le_bytes());
                info[40..44].copy_from_slice(&0x1_0000u32.to_le_bytes());
                cpu.store(rcx, &info)?;
                0
            }
            "LocalFree" => 0,
            "GetFileVersionInfoSizeW" | "GetFileVersionInfoSizeA" => {
                self.last_error = 1813;
                0
            }
            "CoInitializeEx" | "CoInitialize" | "CoInitializeSecurity" => 0,
            "PathIsDirectoryW" | "PathIsDirectoryA" | "PathFileExistsW" | "PathFileExistsA" => 0,
            "FindFirstFileW" | "FindFirstFileExW" => {
                let data = if name == "FindFirstFileW" { rdx } else { r8 };
                let pattern = wide_until_nul(cpu, rcx)?.replace('\\', "/");
                let (folder, wanted) = pattern.rsplit_once('/').unwrap_or(("", &pattern));
                let mut found: std::collections::VecDeque<(String, bool)> = (self.files.list)(folder).into_iter().filter(|(entry, _)| wildcard_matches(wanted, entry)).collect();
                self.listed.push((pattern.clone(), found.len()));
                match found.pop_front() {
                    Some(first) => {
                        write_find_data(cpu, data, &first)?;
                        let handle = FIND_HANDLES + self.listed.len() as u64;
                        self.finds.insert(handle, found);
                        handle
                    }
                    None => {
                        self.last_error = 2;
                        u64::MAX
                    }
                }
            }
            "FindNextFileW" => match self.finds.get_mut(&rcx).and_then(|left| left.pop_front()) {
                Some(next) => {
                    write_find_data(cpu, rdx, &next)?;
                    1
                }
                None => {
                    self.last_error = 18;
                    0
                }
            },
            "FindClose" => {
                self.finds.remove(&rcx);
                1
            }
            "GetFileAttributesW" | "GetFileAttributesA" | "CreateFileW" | "CreateFileA" | "FindFirstFileA" => {
                self.last_error = 2;
                u64::MAX
            }
            "GetFileAttributesExW" | "GetFileAttributesExA" | "CreateDirectoryW" | "CreateDirectoryA" | "DeleteFileW" => {
                self.last_error = 2;
                0
            }
            "CloseHandle" => 1,
            "GetFullPathNameW" => {
                let mut units = Vec::new();
                for i in 0..0x8000u64 {
                    let unit = u16::from_le_bytes([read_byte(cpu, rcx + 2 * i)?, read_byte(cpu, rcx + 2 * i + 1)?]);
                    if unit == 0 {
                        break;
                    }
                    units.push(if unit == b'/' as u16 { b'\\' as u16 } else { unit });
                }
                if units.get(1) != Some(&(b':' as u16)) {
                    units.splice(0..0, "C:\\".encode_utf16());
                }
                let need = units.len() as u64;
                if (rdx as u32 as u64) <= need {
                    need + 1
                } else {
                    units.push(0);
                    cpu.store(r8, &units.iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>())?;
                    if r9 != 0 {
                        cpu.store(r9, &0u64.to_le_bytes())?;
                    }
                    need
                }
            }
            "SHGetFolderPathW" => {
                write_wide(cpu, stack(4)?, 260, "C:\\Users\\Player\\Documents")?;
                0
            }
            "GetEnvironmentVariableA" | "GetEnvironmentVariableW" => {
                self.last_error = 203;
                0
            }
            "GlobalMemoryStatus" => {
                let mut status = [0u8; 56];
                status[0..8].copy_from_slice(&56u64.to_le_bytes());
                for at in [8, 16, 24, 32, 40, 48] {
                    status[at..at + 8].copy_from_slice(&(16u64 << 30).to_le_bytes());
                }
                cpu.store(rcx, &status)?;
                0
            }
            "K32GetProcessMemoryInfo" => {
                cpu.store(rdx, &vec![0u8; r8 as u32 as usize])?;
                cpu.store(rdx, &(r8 as u32).to_le_bytes())?;
                1
            }
            "GlobalMemoryStatusEx" => {
                let mut status = [0u8; 64];
                status[0..4].copy_from_slice(&64u32.to_le_bytes());
                for at in [8, 16, 24, 32] {
                    status[at..at + 8].copy_from_slice(&(16u64 << 30).to_le_bytes());
                }
                for at in [40, 48] {
                    status[at..at + 8].copy_from_slice(&(128u64 << 40).to_le_bytes());
                }
                cpu.store(rcx, &status)?;
                1
            }
            "CommandLineToArgvW" => {
                let name: Vec<u8> = "PathOfExile.exe\0".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
                let text = self.alloc(name.len() as u64, 16)?;
                cpu.store(text, &name)?;
                let list = self.alloc(16, 16)?;
                cpu.store(list, &text.to_le_bytes())?;
                cpu.store(list + 8, &0u64.to_le_bytes())?;
                cpu.store(rdx, &1u32.to_le_bytes())?;
                list
            }
            "GetSystemTimeAsFileTime" | "GetSystemTimePreciseAsFileTime" => {
                cpu.store(rcx, &0u64.to_le_bytes())?;
                0
            }
            "GetCurrentProcess" => u64::MAX,
            "GetCurrentThread" => u64::MAX - 1,
            "Sleep" | "SwitchToThread" | "OutputDebugStringW" | "OutputDebugStringA" => 0,
            "GetStartupInfoW" | "GetStartupInfoA" => {
                cpu.store(rcx, &[0u8; 104])?;
                cpu.store(rcx, &104u32.to_le_bytes())?;
                0
            }
            "GetStdHandle" => u64::MAX,
            "GetFileType" => 0,
            "InitializeSListHead" | "SetUnhandledExceptionFilter" => 0,
            "SetConsoleCtrlHandler" | "AreFileApisANSI" | "FreeEnvironmentStringsW" | "FreeEnvironmentStringsA" => 1,
            "GetCommandLineW" | "GetEnvironmentStringsW" | "GetCommandLineA" | "GetEnvironmentStringsA" => {
                let wide = name.ends_with('W');
                let text = if name.starts_with("GetCommandLine") { "PathOfExile.exe" } else { "" };
                let mut bytes: Vec<u8> = if wide { text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect() } else { text.as_bytes().to_vec() };
                bytes.extend([0u8; 4]);
                let at = self.alloc(bytes.len() as u64, 16)?;
                cpu.store(at, &bytes)?;
                at
            }
            "GetModuleFileNameW" | "GetModuleFileNameA" => {
                let text = "C:\\PathOfExile.exe";
                let n = (text.len() as u64).min(r8.saturating_sub(1));
                let mut bytes: Vec<u8> = if name.ends_with('W') { text.encode_utf16().take(n as usize).flat_map(|u| u.to_le_bytes()).collect() } else { text.as_bytes()[..n as usize].to_vec() };
                bytes.extend([0u8; 2]);
                cpu.store(rdx, &bytes)?;
                n
            }
            "IsValidCodePage" | "IsValidLocale" | "IsValidLocaleName" => 1,
            "GetUserDefaultLCID" | "GetThreadLocale" | "GetSystemDefaultLCID" | "LocaleNameToLCID" => 0x409,
            "GetUserDefaultLocaleName" | "GetSystemDefaultLocaleName" => write_wide(cpu, rcx, rdx, "en-US")?,
            "LCIDToLocaleName" => write_wide(cpu, rdx, r8, "en-US")?,
            "GetLocaleInfoEx" | "GetLocaleInfoW" => {
                let kind = rdx as u32;
                let value = match kind & 0xFFFF {
                    0x1004 => "1252",
                    0x000B => "437",
                    0x000E => ".",
                    0x000F => ",",
                    0x0010 => "3;0",
                    0x0014 => "$",
                    0x005C => "en-US",
                    0x0059 => "en",
                    0x005A => "US",
                    _ => "",
                };
                if kind & 0x2000_0000 != 0 {
                    cpu.store(r8, &value.parse::<u32>().unwrap_or(0).to_le_bytes())?;
                    2
                } else {
                    write_wide(cpu, r8, r9, value)?
                }
            }
            "GetStringTypeW" => {
                for i in 0..r8 as u32 as u64 {
                    let unit = u16::from_le_bytes([read_byte(cpu, rdx + 2 * i)?, read_byte(cpu, rdx + 2 * i + 1)?]);
                    let c = char::from_u32(unit as u32).unwrap_or('\0');
                    let mut kind = 0u16;
                    if rcx == 1 {
                        kind |= if c.is_uppercase() { 1 } else { 0 } | if c.is_lowercase() { 2 } else { 0 } | if c.is_ascii_digit() { 4 } else { 0 };
                        kind |= if c.is_whitespace() { 8 } else { 0 } | if c.is_ascii_punctuation() { 0x10 } else { 0 } | if c.is_control() { 0x20 } else { 0 };
                        kind |= if c == ' ' || c == '\t' { 0x40 } else { 0 } | if c.is_ascii_hexdigit() { 0x80 } else { 0 } | if c.is_alphabetic() { 0x100 } else { 0 };
                    }
                    cpu.store(r9 + 2 * i, &kind.to_le_bytes())?;
                }
                1
            }
            "LCMapStringEx" | "LCMapStringW" => {
                let (to, room) = (stack(4)?, stack(5)? as u32 as i32);
                let n = r9 as u32 as i32;
                let mut units = Vec::new();
                for i in 0.. {
                    if n >= 0 && i >= n as u64 {
                        break;
                    }
                    let unit = u16::from_le_bytes([read_byte(cpu, r8 + 2 * i)?, read_byte(cpu, r8 + 2 * i + 1)?]);
                    units.push(unit);
                    if n < 0 && unit == 0 {
                        break;
                    }
                }
                let mapped: Vec<u16> = units
                    .iter()
                    .map(|u| match char::from_u32(*u as u32) {
                        Some(c) if rdx & 0x100 != 0 => c.to_lowercase().next().unwrap_or(c) as u16,
                        Some(c) if rdx & 0x200 != 0 => c.to_uppercase().next().unwrap_or(c) as u16,
                        _ => *u,
                    })
                    .collect();
                if room > 0 {
                    let bytes: Vec<u8> = mapped.iter().take(room as usize).flat_map(|u| u.to_le_bytes()).collect();
                    cpu.store(to, &bytes)?;
                }
                mapped.len() as u64
            }
            "GetACP" => 1252,
            "GetOEMCP" => 437,
            "GetCPInfo" => {
                cpu.store(rdx, &[1, 0, 0, 0, b'?', 0])?;
                cpu.store(rdx + 6, &[0u8; 12])?;
                1
            }
            "MultiByteToWideChar" => {
                let (to, room) = (stack(4)?, stack(5)? as u32 as i32);
                let mut bytes = Vec::new();
                if r9 as u32 as i32 == -1 {
                    for i in 0..1 << 20 {
                        let mut b = [0u8];
                        cpu.load(r8 + i, &mut b)?;
                        bytes.push(b[0]);
                        if b[0] == 0 {
                            break;
                        }
                    }
                } else {
                    bytes.resize(r9 as u32 as usize, 0);
                    cpu.load(r8, &mut bytes)?;
                }
                if room > 0 {
                    let units: Vec<u8> = bytes.iter().take(room as usize).flat_map(|b| (*b as u16).to_le_bytes()).collect();
                    cpu.store(to, &units)?;
                }
                bytes.len() as u64
            }
            "WideCharToMultiByte" => {
                let (to, room) = (stack(4)?, stack(5)? as u32 as i32);
                let mut units = Vec::new();
                if r9 as u32 as i32 == -1 {
                    for i in 0..1 << 20 {
                        let mut b = [0u8; 2];
                        cpu.load(r8 + 2 * i, &mut b)?;
                        let u = u16::from_le_bytes(b);
                        units.push(u);
                        if u == 0 {
                            break;
                        }
                    }
                } else {
                    let mut b = vec![0u8; 2 * r9 as u32 as usize];
                    cpu.load(r8, &mut b)?;
                    units = b.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                }
                if room > 0 {
                    let bytes: Vec<u8> = units.iter().take(room as usize).map(|u| if *u < 256 { *u as u8 } else { b'?' }).collect();
                    cpu.store(to, &bytes)?;
                }
                units.len() as u64
            }
            "GetProcessHeap" => 1,
            "EncodePointer" | "DecodePointer" => rcx,
            "HeapAlloc" => {
                let at = self.new_block(r8, 16)?;
                if rdx & HEAP_ZERO_MEMORY != 0 {
                    cpu.store(at, &vec![0u8; r8 as usize])?;
                }
                at
            }
            "HeapFree" => {
                self.free_block(r8);
                1
            }
            "HeapSize" => self.sizes.get(&r8).copied().unwrap_or(u64::MAX),
            "HeapReAlloc" => {
                let old = self.sizes.get(&r8).copied().unwrap_or(0).min(r9);
                let at = self.new_block(r9, 16)?;
                let mut buf = vec![0u8; old as usize];
                cpu.load(r8, &mut buf)?;
                if rdx & HEAP_ZERO_MEMORY != 0 {
                    buf.resize(r9 as usize, 0);
                }
                cpu.store(at, &buf)?;
                self.free_block(r8);
                at
            }
            "RaiseException" if rcx as u32 == 0xE000_0002 => 0,
            "EnterCriticalSection" | "LeaveCriticalSection" | "InitializeCriticalSection" | "InitializeCriticalSectionAndSpinCount" | "InitializeCriticalSectionEx" | "DeleteCriticalSection" => 1,
            "InitializeSRWLock" | "AcquireSRWLockExclusive" | "ReleaseSRWLockExclusive" | "AcquireSRWLockShared" | "ReleaseSRWLockShared" | "TryAcquireSRWLockExclusive" | "TryAcquireSRWLockShared" => 1,
            "InitializeConditionVariable" | "WakeAllConditionVariable" | "WakeConditionVariable" => 0,
            "GetTickCount" | "GetTickCount64" => 0,
            "GetCurrentThreadId" | "GetCurrentProcessId" => 1,
            "QueryPerformanceCounter" => {
                cpu.store(rcx, &0u64.to_le_bytes())?;
                1
            }
            "QueryPerformanceFrequency" => {
                cpu.store(rcx, &10_000_000u64.to_le_bytes())?;
                1
            }
            _ => return Err(format!("the client called {name}, which nothing answers")),
        })
    }

    /// A UTF-16 string the client passes as `{pointer, length}`.
    fn view(cpu: &Cpu, at: u64) -> Result<String, String> {
        let (data, len) = (u64_at(cpu, at)?, u64_at(cpu, at + 8)?);
        wide(cpu, data, len.min(1 << 16) as usize)
    }

    /// What a C++ exception says: its type from the throw information, and a `std::exception`'s message.
    fn thrown(&self, cpu: &Cpu, object: u64, info: u64) -> String {
        let rva = |at: u64| -> Option<u64> {
            let mut b = [0u8; 4];
            cpu.load(at, &mut b).ok()?;
            Some(self.base + u32::from_le_bytes(b) as u64)
        };
        let name = (|| {
            let types = rva(info + 12)?;
            let first = rva(types + 4)?;
            let descriptor = rva(first + 4)?;
            let mut buf = [0u8; 96];
            cpu.load(descriptor + 16, &mut buf).ok()?;
            Some(String::from_utf8_lossy(&buf[..buf.iter().position(|b| *b == 0).unwrap_or(96)]).into_owned())
        })()
        .unwrap_or_default();
        let text_at = |at: u64| -> Option<String> {
            let (size, cap) = (u64_at(cpu, object + at + 16).ok()?, u64_at(cpu, object + at + 24).ok()?);
            if size < 4 || size > cap || size > 0x1000 {
                return None;
            }
            if cap >= 15 && cap != 7 {
                let text = if cap > 15 { u64_at(cpu, object + at).ok()? } else { object + at };
                let mut buf = vec![0u8; size as usize];
                cpu.load(text, &mut buf).ok()?;
                if buf.iter().all(|b| (0x20..0x7f).contains(b)) {
                    return Some(String::from_utf8_lossy(&buf).into_owned());
                }
            }
            let text = if cap > 7 { u64_at(cpu, object + at).ok()? } else { object + at };
            let mut buf = vec![0u8; 2 * size as usize];
            cpu.load(text, &mut buf).ok()?;
            let units: Vec<u16> = buf.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            units.iter().all(|u| (0x20..0xd800).contains(u)).then(|| String::from_utf16_lossy(&units))
        };
        let wide = (0..0x150).step_by(8).filter_map(text_at).max_by_key(|t| t.len());
        let message = wide
            .or_else(|| {
                let text = u64_at(cpu, object + 8).ok()?;
                let mut buf = [0u8; 256];
                cpu.load(text, &mut buf).ok()?;
                Some(String::from_utf8_lossy(&buf[..buf.iter().position(|b| *b == 0).unwrap_or(256)]).into_owned())
            })
            .unwrap_or_default();
        format!("the client threw {name}: {message}")
    }

    fn read_file(&mut self, cpu: &mut Cpu) -> Result<u64, String> {
        let (out, hash) = (cpu.reg(Register::RDX), u64_at(cpu, cpu.reg(Register::R8))?);
        let path = self.paths.get(&hash).cloned().ok_or_else(|| format!("the client read a file by a hash it never named: {hash:#x}"))?;
        let bytes = (self.files.read)(&path);
        self.read.push((path, bytes.is_some()));
        cpu.store(out, &[0u8; 0x40])?;
        if let Some(bytes) = bytes {
            let data = self.alloc(bytes.len() as u64, 16)?;
            cpu.store(data, &bytes)?;
            let end = data + bytes.len() as u64;
            cpu.store(out, &[1])?;
            for (i, v) in [data, end, end].iter().enumerate() {
                cpu.store(out + 8 + 8 * i as u64, &v.to_le_bytes())?;
            }
        }
        cpu.store(out + 0x38, &15u64.to_le_bytes())?;
        Ok(out)
    }
}

const HEAP_ZERO_MEMORY: u64 = 8;

fn spare_size(n: u64) -> u64 {
    (n.max(1) + 15) & !15
}

/// Where the handles of folder listings begin, well clear of anything else the client is handed.
const FIND_HANDLES: u64 = 0x7f00_0000;

/// A NUL-terminated UTF-16 string.
fn wide_until_nul(cpu: &Cpu, at: u64) -> Result<String, String> {
    let mut units = Vec::new();
    for i in 0..0x8000u64 {
        let unit = u16::from_le_bytes([read_byte(cpu, at + 2 * i)?, read_byte(cpu, at + 2 * i + 1)?]);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    Ok(String::from_utf16_lossy(&units))
}

/// Whether `name` fits a Windows file pattern of `*` and `?`, ignoring case.
fn wildcard_matches(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.to_lowercase().chars().collect(), name.to_lowercase().chars().collect());
    let (mut pi, mut ni, mut star, mut from) = (0, 0, None, 0);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            from = ni;
            pi += 1;
        } else if let Some(at) = star {
            pi = at + 1;
            from += 1;
            ni = from;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// A `WIN32_FIND_DATAW` for one entry: its attributes (a folder or a plain file) and its name.
fn write_find_data(cpu: &mut Cpu, at: u64, (name, folder): &(String, bool)) -> Result<(), String> {
    let mut data = vec![0u8; 0x250];
    data[..4].copy_from_slice(&(if *folder { 0x10u32 } else { 0x80 }).to_le_bytes());
    for (i, unit) in name.encode_utf16().take(259).enumerate() {
        data[0x2c + 2 * i..0x2e + 2 * i].copy_from_slice(&unit.to_le_bytes());
    }
    cpu.store(at, &data)
}

fn read_byte(cpu: &Cpu, at: u64) -> Result<u8, String> {
    let mut b = [0u8];
    cpu.load(at, &mut b)?;
    Ok(b[0])
}

/// Writes `text` and its terminator as UTF-16 when it fits in `room` units, returning the units it needs as Windows does.
fn write_wide(cpu: &mut Cpu, at: u64, room: u64, text: &str) -> Result<u64, String> {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);
    if room as u32 as usize >= units.len() {
        cpu.store(at, &units.iter().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>())?;
    }
    Ok(units.len() as u64)
}

fn u64_at(cpu: &Cpu, at: u64) -> Result<u64, String> {
    let mut b = [0u8; 8];
    cpu.load(at, &mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn u32_at(cpu: &Cpu, at: u64) -> Result<u32, String> {
    let mut b = [0u8; 4];
    cpu.load(at, &mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn wide(cpu: &Cpu, at: u64, len: usize) -> Result<String, String> {
    if len > 0x10_0000 {
        return Err(format!("a string of {len:#x} units at {at:#x}"));
    }
    let mut buf = vec![0u8; len * 2];
    cpu.load(at, &mut buf)?;
    Ok(String::from_utf16_lossy(&buf.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()))
}

impl Host for Client<'_> {
    fn answer(&mut self, cpu: &mut Cpu, at: u64) -> Result<bool, String> {
        let rax = if let Some((dll, name)) = self.imports.get(&at).cloned() {
            self.import(cpu, &name).map_err(|e| format!("{e} ({dll})"))?
        } else {
            let (rcx, rdx, r8) = (cpu.reg(Register::RCX), cpu.reg(Register::RDX), cpu.reg(Register::R8));
            let rva = (at - self.base) as u32;
            let a = self.at;
            if self.numbers_at == Some(rva) {
                let node = cpu.reg(Register::R15);
                let graph = u64_at(cpu, cpu.reg(Register::R14))?;
                let records = u64_at(cpu, graph + 0xc0)?;
                self.numbered.resize(((u64_at(cpu, graph + 0xc8)? - records) / 0x3e8) as usize, None);
                let first = u64_at(cpu, node + 0x48)?;
                let mut count = [0u8; 1];
                cpu.load(node + 0x6a, &mut count)?;
                for record in first..first + count[0] as u64 {
                    let mut number = [0u8; 4];
                    cpu.load(records + record * 0x3e8 + 0x3d8, &mut number)?;
                    let slot = self.numbered.get_mut(record as usize).ok_or("a node's constants lie past the graph's")?;
                    if slot.replace(u32::from_le_bytes(number)).is_some() {
                        return Err("the client numbered a constant twice".into());
                    }
                }
                return Ok(false);
            }
            if self.watch.contains(&rva) {
                let args = [rcx, rdx, r8, cpu.reg(Register::R9)];
                let rsp = cpu.reg(Register::RSP);
                let all = WATCHED.map(|r| cpu.reg(r));
                let mut seen = Vec::new();
                for (arg, path, len) in &self.watch_reads {
                    let mut at = all[*arg];
                    let mut ok = true;
                    for (i, step) in path.iter().enumerate() {
                        at = at.wrapping_add(*step);
                        if i + 1 < path.len() {
                            match u64_at(cpu, at) {
                                Ok(next) => at = next,
                                Err(_) => {
                                    ok = false;
                                    break;
                                }
                            }
                        }
                    }
                    let mut bytes = vec![0u8; *len];
                    if !ok || cpu.load(at, &mut bytes).is_err() {
                        bytes.clear();
                    }
                    seen.push((at, bytes));
                }
                self.seen.push(seen);
                self.watched.push((rva, args, rsp));
                return Ok(false);
            }
            match rva {
                _ if rva == a.new || rva == a.new_throwing => self.new_block(rcx, 16)?,
                _ if rva == a.new_aligned => self.new_block(rcx, rdx)?,
                _ if rva == a.free || rva == a.free_sized => {
                    self.free_block(rcx);
                    0
                }
                _ if rva == a.memmove => {
                    if r8 > HEAP_BYTES {
                        return Err(format!("the client moved {r8:#x} bytes from {rdx:#x} to {rcx:#x}"));
                    }
                    let mut buf = vec![0u8; r8 as usize];
                    cpu.load(rdx, &mut buf)?;
                    cpu.store(rcx, &buf)?;
                    rcx
                }
                _ if rva == a.log => {
                    let text = u64_at(cpu, cpu.reg(Register::RSP) + 0x38).and_then(|s| {
                        let (len, cap) = (u64_at(cpu, s + 0x10)?, u64_at(cpu, s + 0x18)?);
                        let data = if cap > 7 { u64_at(cpu, s)? } else { s };
                        wide(cpu, data, len.min(1 << 12) as usize)
                    });
                    self.log.push(text.unwrap_or_default());
                    0
                }
                _ if rva == a.file_system => self.file_system,
                _ if rva == a.note_path => {
                    let path = Self::view(cpu, r8)?;
                    self.paths.insert(rdx, path);
                    0
                }
                _ if rva == a.read_file => self.read_file(cpu)?,
                _ if rva == a.exists => {
                    let path = Self::view(cpu, rdx)?;
                    let found = (self.files.holds)(&path);
                    self.asked.push((path, found));
                    u64::from(found)
                }
                _ if rva == a.path_of => {
                    let hash = u64_at(cpu, rcx)?;
                    let (text, len) = match self.paths.get(&hash).cloned() {
                        Some(path) => {
                            let units: Vec<u8> = path.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect();
                            let at = self.alloc(units.len() as u64, 16)?;
                            cpu.store(at, &units)?;
                            (at, units.len() as u64 / 2 - 1)
                        }
                        None => (self.base + self.at.empty_wide as u64, 0),
                    };
                    cpu.store(rdx, &text.to_le_bytes())?;
                    cpu.store(rdx + 8, &len.to_le_bytes())?;
                    rdx
                }
                _ if rva == a.spawn || rva == a.terrain_object => {
                    let mut spawn = Spawn::at(cpu, rdx)?;
                    spawn.server = self.serving != 0 && u64_at(cpu, rdx + 0x30)? == self.serving;
                    self.spawned.push(spawn);
                    0
                }
                _ if rva == a.spawns_here => {
                    self.serving = 0;
                    let handle = u64_at(cpu, rdx)?;
                    let kind = if handle == 0 { 0 } else { u64_at(cpu, handle + 0x28)? };
                    if kind == 0 || u32_at(cpu, kind + 0x2d8)? != SERVER_SIDE {
                        return Ok(false);
                    }
                    // The server's own answer: the type's realm must be any (0x3a) or the world's.
                    let realm = u32_at(cpu, kind + 0x2dc)?;
                    let here = realm == ANY_REALM || realm == u32_at(cpu, u64_at(cpu, rcx + 0x38)? + 0xc8)?;
                    if here {
                        self.serving = handle;
                    }
                    here as u64
                }
                _ if rva == a.terrain_doodad => {
                    self.spawned.push(Spawn::at(cpu, rdx)?);
                    return Ok(false);
                }
                _ if rva == a.throw => return Err(self.thrown(cpu, rcx, rdx)),
                _ => return Ok(false),
            }
        };
        cpu.set_reg(Register::RAX, rax);
        Ok(true)
    }
}

/// One object the generator asked for.
#[derive(Debug, Clone)]
pub struct Spawn {
    pub record: [u8; 0x50],
    pub kind: Option<String>,
    pub object: Option<String>,
    /// Whether the server spawns it, so the client only learns of it from the server.
    pub server: bool,
}

impl Spawn {
    fn at(cpu: &Cpu, record_at: u64) -> Result<Spawn, String> {
        let mut record = [0u8; 0x50];
        cpu.load(record_at, &mut record)?;
        let path = |at: u64| -> Option<String> {
            let handle = u64_at(cpu, record_at + at).ok().filter(|h| *h != 0)?;
            let (size, cap) = (u64_at(cpu, handle + 0x18).ok()?, u64_at(cpu, handle + 0x20).ok()?);
            let text = if cap > 7 { u64_at(cpu, handle + 8).ok()? } else { handle + 8 };
            wide(cpu, text, size as usize).ok()
        };
        Ok(Spawn { record, kind: path(0x30), object: path(0x38), server: false })
    }
}

/// The client set up to run its generator: a heap, a thread, its imports answered and its files read from `files`.
pub struct Machine<'i, 'a, 'f> {
    pub cpu: Cpu<'i, 'a>,
    pub client: Client<'f>,
    /// The global constructors that stopped, by RVA, and why.
    pub failed_init: Vec<(u32, String)>,
    pub base: u64,
    at: Addresses,
}

/// The started client kept in RAM so later areas clone pages in memory instead of decompressing `client.zst`.
pub struct StartedSnapshot {
    next: u64,
    last_error: u64,
    file_system: u64,
    slots: Vec<u64>,
    sizes: HashMap<u64, u64>,
    paths: HashMap<u64, String>,
    pages: Vec<(u64, Box<[u8; PAGE_BYTES]>)>,
}

impl StartedSnapshot {
    pub fn from_machine(machine: &Machine) -> Self {
        let c = &machine.client;
        let pages = machine
            .cpu
            .written()
            .map(|(at, bytes)| {
                let mut page = Box::new([0u8; PAGE_BYTES]);
                page.copy_from_slice(&bytes[..PAGE_BYTES]);
                (at, page)
            })
            .collect();
        Self {
            next: c.next,
            last_error: c.last_error,
            file_system: c.file_system,
            slots: c.slots.clone(),
            sizes: c.sizes.clone(),
            paths: c.paths.clone(),
            pages,
        }
    }

    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        use std::io::Write;
        let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
        let mut out = zstd::Encoder::new(std::io::BufWriter::new(file), 1).map_err(|e| e.to_string())?;
        let mut put = |v: u64| out.write_all(&v.to_le_bytes()).map_err(|e| e.to_string());
        put(self.next)?;
        put(self.last_error)?;
        put(self.file_system)?;
        put(self.slots.len() as u64)?;
        for v in &self.slots {
            put(*v)?;
        }
        put(self.sizes.len() as u64)?;
        for (k, v) in &self.sizes {
            put(*k)?;
            put(*v)?;
        }
        let mut text = Vec::new();
        for (k, v) in &self.paths {
            text.extend(k.to_le_bytes());
            text.extend((v.len() as u64).to_le_bytes());
            text.extend(v.as_bytes());
        }
        put(self.paths.len() as u64)?;
        out.write_all(&text).map_err(|e| e.to_string())?;
        out.write_all(&(self.pages.len() as u64).to_le_bytes()).map_err(|e| e.to_string())?;
        for (at, bytes) in &self.pages {
            out.write_all(&at.to_le_bytes()).map_err(|e| e.to_string())?;
            out.write_all(&bytes[..]).map_err(|e| e.to_string())?;
        }
        out.finish().map_err(|e| e.to_string())?.flush().map_err(|e| e.to_string())
    }

    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        use std::io::Read;
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut input = zstd::Decoder::new(file).map_err(|e| e.to_string())?;
        let word = |input: &mut dyn Read| -> Result<u64, String> {
            let mut b = [0u8; 8];
            input.read_exact(&mut b).map_err(|e| e.to_string())?;
            Ok(u64::from_le_bytes(b))
        };
        let next = word(&mut input)?;
        let last_error = word(&mut input)?;
        let file_system = word(&mut input)?;
        let slot_count = word(&mut input)? as usize;
        let mut slots = Vec::with_capacity(slot_count);
        for _ in 0..slot_count {
            slots.push(word(&mut input)?);
        }
        let size_count = word(&mut input)? as usize;
        let mut sizes = HashMap::with_capacity(size_count);
        for _ in 0..size_count {
            let (k, v) = (word(&mut input)?, word(&mut input)?);
            sizes.insert(k, v);
        }
        let path_count = word(&mut input)? as usize;
        let mut paths = HashMap::with_capacity(path_count);
        let mut text_buf = Vec::new();
        for _ in 0..path_count {
            let k = word(&mut input)?;
            let n = word(&mut input)? as usize;
            text_buf.resize(n, 0);
            input.read_exact(&mut text_buf).map_err(|e| e.to_string())?;
            paths.insert(k, String::from_utf8(text_buf.clone()).map_err(|e| e.to_string())?);
        }
        let page_count = word(&mut input)? as usize;
        let mut pages = Vec::with_capacity(page_count);
        for _ in 0..page_count {
            let at = word(&mut input)?;
            let mut page = Box::new([0u8; PAGE_BYTES]);
            input.read_exact(&mut page[..]).map_err(|e| e.to_string())?;
            pages.push((at, page));
        }
        Ok(Self { next, last_error, file_system, slots, sizes, paths, pages })
    }
}

/// The client image, resolved addresses, and started snapshot kept warm in RAM across layouts.
pub struct WarmClient {
    exe: Vec<u8>,
    at: Addresses,
    world_areas_table: Vec<u8>,
    world_areas_count: u64,
    snapshot: StartedSnapshot,
}

impl WarmClient {
    pub fn open(exe_path: &std::path::Path, keep: &std::path::Path, files: Source<'_>, progress: &dyn Fn(&'static str)) -> Result<Self, String> {
        progress("Reading the game client");
        let exe = std::fs::read(exe_path).map_err(|e| format!("{}: {e}", exe_path.display()))?;
        let patch = keep.parent().unwrap_or(std::path::Path::new("."));
        let at = addresses_in(&exe, patch)?;
        let table = (files.read)("Data/Balance/WorldAreas.datc64").ok_or("WorldAreas is not in the index.")?;
        let count = u32::from_le_bytes(table.get(..4).ok_or("WorldAreas is empty.")?.try_into().unwrap()) as u64;
        let snapshot = if keep.exists() {
            progress("Loading the started client");
            match StartedSnapshot::load(keep) {
                Ok(snap) => snap,
                Err(_) => Self::build_snapshot(&exe, at, files, keep, progress)?,
            }
        } else {
            Self::build_snapshot(&exe, at, files, keep, progress)?
        };
        learn(&exe, &at, patch);
        Ok(Self { exe, at, world_areas_table: table, world_areas_count: count, snapshot })
    }

    fn build_snapshot(exe: &[u8], at: Addresses, files: Source<'_>, keep: &std::path::Path, progress: &dyn Fn(&'static str)) -> Result<StartedSnapshot, String> {
        let image = Image::parse(exe)?;
        progress("Starting the game client");
        let mut machine = Machine::new(&image, at, files)?;
        progress("Loading the game's areas");
        machine.world_areas()?;
        progress("Starting the game's objects");
        machine.start_object_system()?;
        let snap = StartedSnapshot::from_machine(&machine);
        if let Some(dir) = keep.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let partial = keep.with_extension("part");
        if snap.save(&partial).is_ok() {
            let _ = std::fs::rename(&partial, keep);
        }
        Ok(snap)
    }

    pub fn generate_area(&self, files: Source<'_>, area: &str, level: u8, seed: u32, progress: &dyn Fn(&'static str)) -> Result<Layout, String> {
        let image = Image::parse(&self.exe)?;
        let index = area_index(&self.world_areas_table, area).ok_or_else(|| format!("{area} is not a WorldAreas row."))? as u64;
        let mut machine = Machine::from_snapshot(&image, self.at, files, &self.snapshot)?;
        let (handle, begin, end) = machine.world_areas()?;
        let row = begin + index * ((end - begin) / self.world_areas_count.max(1));
        if machine.u64_at(row).and_then(|p| machine.wide(p, area.len())).as_deref() != Ok(area) {
            return Err(format!("the client's WorldAreas row {index} is not {area}"));
        }
        progress("Laying out the area");
        let world = machine.generate(handle, row, level, seed)?;
        machine.layout(world, area, level, seed)
    }
}

impl<'i, 'a, 'f> Machine<'i, 'a, 'f> {
    /// Sets the client up and runs its startup: the C runtime, then the game's global constructors.
    pub fn new(image: &'i Image<'a>, at: Addresses, files: Source<'f>) -> Result<Self, String> {
        let mut machine = Self::bare(image, at, files)?;
        if machine.call(at.runtime_init, &[1])? & 0xFF == 0 {
            return Err("the client's C runtime did not start".into());
        }
        for (start, end) in [at.c_init, at.cpp_init] {
            for slot in (start..end).step_by(8) {
                let f = machine.u64_at(image.base + slot as u64)?;
                if f == 0 {
                    continue;
                }
                let rva = f.wrapping_sub(image.base) as u32;
                if let Err(e) = machine.call(rva, &[]) {
                    machine.failed_init.push((rva, e));
                }
            }
        }
        Ok(machine)
    }

    /// Writes the machine's memory and the host's state, so a later run can [`Machine::load`] it instead of starting the client again.
    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        StartedSnapshot::from_machine(self).save(path)
    }

    /// A machine restored from an in-memory [`StartedSnapshot`].
    pub fn from_snapshot(image: &'i Image<'a>, at: Addresses, files: Source<'f>, snap: &StartedSnapshot) -> Result<Self, String> {
        let mut machine = Self::bare(image, at, files)?;
        let c = &mut machine.client;
        c.next = snap.next;
        c.last_error = snap.last_error;
        c.file_system = snap.file_system;
        c.slots = snap.slots.clone();
        c.sizes = snap.sizes.clone();
        c.paths = snap.paths.clone();
        machine.cpu.reserve_pages(snap.pages.len());
        for (at, bytes) in &snap.pages {
            machine.cpu.restore(*at, &bytes[..]);
        }
        Ok(machine)
    }

    /// A machine as [`Machine::save`] left it.
    pub fn load(image: &'i Image<'a>, at: Addresses, files: Source<'f>, path: &std::path::Path) -> Result<Self, String> {
        let snap = StartedSnapshot::load(path)?;
        Self::from_snapshot(image, at, files, &snap)
    }

    fn bare(image: &'i Image<'a>, at: Addresses, files: Source<'f>) -> Result<Self, String> {
        let mut cpu = Cpu::new(image);
        cpu.max_steps = MAX_STEPS;
        cpu.map(HEAP, HEAP_BYTES);
        cpu.map(TEB, 0x100_0000);
        let mut client = Client { base: image.base, at, next: HEAP, imports: HashMap::new(), paths: HashMap::new(), files, file_system: 0, sizes: HashMap::new(), spare: HashMap::new(), finds: HashMap::new(), slots: vec![0], last_error: 0, read: Vec::new(), asked: Vec::new(), listed: Vec::new(), spawned: Vec::new(), serving: 0, log: Vec::new(), watch: Default::default(), numbers_at: None, numbered: Vec::new(), watched: Vec::new(), seen: Vec::new(), watch_reads: Vec::new() };
        for (i, import) in image.imports().into_iter().enumerate() {
            let thunk = IMPORTS + 16 * i as u64;
            cpu.store(image.base + import.slot as u64, &thunk.to_le_bytes())?;
            cpu.hook(thunk);
            client.imports.insert(thunk, (import.dll, import.name));
        }
        cpu.map(IMPORTS, 0x10_0000);
        let template = image.thread_template().ok_or("the client has no thread-local storage")?;
        cpu.store(TLS_BLOCK, &template.bytes)?;
        cpu.store(image.base + template.index as u64, &0u32.to_le_bytes())?;
        cpu.store(TEB + 0x30, &TEB.to_le_bytes())?;
        cpu.store(TEB + 0x58, &TLS_LIST.to_le_bytes())?;
        for i in 0..64u64 {
            cpu.store(TLS_LIST + 8 * i, &TLS_BLOCK.to_le_bytes())?;
        }
        cpu.gs = TEB;
        client.file_system = client.alloc(0x100, 16)?;
        for f in [at.new, at.new_throwing, at.new_aligned, at.free, at.free_sized, at.memmove, at.log, at.file_system, at.note_path, at.read_file, at.exists, at.path_of, at.spawn, at.terrain_object, at.terrain_doodad, at.spawns_here, at.throw] {
            cpu.hook(image.base + f as u64);
        }
        cpu.store(image.base + at.compact_tables as u64, &[1])?;
        Ok(Self { cpu, client, failed_init: Vec::new(), base: image.base, at })
    }

    pub fn alloc(&mut self, n: u64) -> Result<u64, String> {
        self.client.alloc(n, 16)
    }

    pub fn call(&mut self, rva: u32, args: &[u64]) -> Result<u64, String> {
        let back = self.cpu.call(&mut self.client, self.base + rva as u64, args);
        back.map(|r| r.rax).map_err(|e| {
            let trace: Vec<String> = self.cpu.backtrace().iter().map(|a| format!("{:#x}", a.wrapping_sub(self.base))).collect();
            let (at, last) = self.cpu.at();
            format!("{e} (at {:#x} after {:#x}, in {})", at.wrapping_sub(self.base), last.wrapping_sub(self.base), trace.join(" > "))
        })
    }

    pub fn u64_at(&self, at: u64) -> Result<u64, String> {
        u64_at(&self.cpu, at)
    }

    /// The part of the heap handed out so far.
    pub fn heap(&self) -> std::ops::Range<u64> {
        HEAP..self.client.next
    }

    /// Keeps the number the shader compiler gives each constant from here on, read at `rva`, where it has just written a node's.
    pub fn keep_numbers(&mut self, rva: u32) {
        self.client.numbers_at = Some(rva);
        self.cpu.hook(self.base + rva as u64);
    }

    /// The numbers given since the last call, by record; a node the client never reaches leaves its constants without one.
    pub fn take_numbers(&mut self) -> Vec<Option<u32>> {
        std::mem::take(&mut self.client.numbered)
    }

    /// Records every later call to the client function at `rva` in `client.watched`, then runs it.
    pub fn watch(&mut self, rva: u32) {
        self.client.watch.insert(rva);
        self.cpu.hook(self.base + rva as u64);
    }

    pub fn wide(&self, at: u64, len: usize) -> Result<String, String> {
        wide(&self.cpu, at, len)
    }

    /// The WorldAreas table as the client loaded it: its handle, and where its rows start and end.
    pub fn world_areas(&mut self) -> Result<(u64, u64, u64), String> {
        let out = self.alloc(16)?;
        self.call(self.at.world_areas, &[out])?;
        let handle = self.u64_at(out)?;
        self.call(self.at.ensure_loaded, &[handle])?;
        let rows = self.u64_at(handle + 0x28)?;
        Ok((handle, self.u64_at(rows)?, self.u64_at(rows + 8)?))
    }

    /// Runs the game's startup task for its object registers, as the game queues it: a function given one captured pointer to where it keeps what it makes.
    pub fn start_object_system(&mut self) -> Result<(), String> {
        let holder = self.alloc(0x40)?;
        let capture = self.alloc(8)?;
        self.cpu.store(capture, &holder.to_le_bytes())?;
        self.call(self.at.object_system, &[capture]).map(|_| ())
    }

    /// The path a resource handle names.
    pub fn handle_path(&self, handle: u64) -> Option<String> {
        let (size, cap) = (self.u64_at(handle + 0x18).ok()?, self.u64_at(handle + 0x20).ok()?);
        if size > cap || cap < 7 || size > 0x400 {
            return None;
        }
        let text = if cap > 7 { self.u64_at(handle + 8).ok()? } else { handle + 8 };
        self.wide(text, size as usize).ok()
    }

    /// Gives the client's file system an empty inner block, which the lookups it inlines read through.
    pub fn ready_file_system(&mut self) -> Result<(), String> {
        let file_system = self.client.file_system;
        if u64_at(&self.cpu, file_system + 8)? == 0 {
            let empty = self.alloc(FILE_SYSTEM_IMPL)?;
            self.cpu.store(file_system + 8, &empty.to_le_bytes())?;
        }
        Ok(())
    }

    /// Builds a world on an area's row and runs the client's generation for it, as the game does when the server names the area, its level and its seed.
    pub fn generate(&mut self, table: u64, row: u64, level: u8, seed: u32) -> Result<u64, String> {
        for getter in self.at.singletons {
            self.call(getter, &[])?;
        }
        self.ready_file_system()?;
        let world = self.alloc(0x8000)?;
        self.call(self.at.world, &[world, 0, 0])?;
        self.cpu.store(world + 0xa8, &row.to_le_bytes())?;
        self.cpu.store(world + 0xb0, &table.to_le_bytes())?;
        self.cpu.store(world + 0xcc, &[level])?;
        let (features, moved) = (self.alloc(24)?, self.alloc(24)?);
        self.call(self.at.generate, &[world, 0, seed as u64, features, moved])?;
        Ok(world)
    }
}

/// A tile as the client placed it: its `.tdt`, the cell its south-west corner takes, the client's orientation number, and how far that cell is raised in 32nds of a tile.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PlacedTile {
    pub path: String,
    pub at: [u32; 2],
    pub orientation: u8,
    pub height: i16,
}

/// An object the generator spawned: its type, its `.ao`, where it stands in world units, its height where it is not stood on the ground, its turn about the up axis, its size, and its whole turn as a quaternion when it leans.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Object {
    pub kind: String,
    pub object: String,
    pub at: [f32; 2],
    pub height: Option<f32>,
    pub angle: f32,
    pub scale: f32,
    pub lean: Option<[f32; 4]>,
    /// Spawned by the server, as the game's NPCs, stashes and waypoints are.
    #[serde(default)]
    pub server: bool,
}

/// An area as the client's generator laid it out for one level and seed.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Layout {
    pub area: String,
    pub level: u8,
    pub seed: u32,
    /// The grid in tiles, west to east and south to north.
    pub size: [u32; 2],
    pub tiles: Vec<PlacedTile>,
    pub objects: Vec<Object>,
    pub heights: HeightMap,
}

/// The ground's heights as the client's `heightmap_sampler` holds them for its fog (built by 0x15295c0): each texel the height of the terrain cell under it, up from the ground plane in world units, kept as a half.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HeightMap {
    /// Texels west to east and south to north.
    pub size: [u32; 2],
    pub per_tile: u32,
    pub halves: Vec<u16>,
}

impl HeightMap {
    /// The client's texels a tile: fewer on a grid of more than 10,000 tiles.
    pub fn texels_per_tile(tiles: [u64; 2]) -> u64 {
        if tiles[0] * tiles[1] <= 10_000 { 10 } else { 5 }
    }

    /// The terrain cell, 23 a tile each way, whose height a texel holds.
    pub fn cell_of(texel: u64, texels_per_tile: u64) -> u64 {
        texel * CELLS_PER_TILE / texels_per_tile
    }

    /// Every level the client fills, the first this map: each next level half as wide and high, never less than one, its texels the mean of the up to four beneath, cut to a half again.
    pub fn levels(&self) -> Vec<([usize; 2], Vec<u16>)> {
        let mut levels = vec![([self.size[0] as usize, self.size[1] as usize], self.halves.clone())];
        while let Some(([w, h], below)) = levels.last().filter(|([w, h], _)| *w > 1 || *h > 1) {
            let (next_w, next_h) = ((*w / 2).max(1), (*h / 2).max(1));
            let mut next = Vec::with_capacity(next_w * next_h);
            for y in 0..next_h {
                for x in 0..next_w {
                    let (mut sum, mut count) = (0.0f32, 0.0f32);
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let (sx, sy) = (2 * x + dx, 2 * y + dy);
                        if sx < *w && sy < *h {
                            sum += from_half(below[sy * w + sx]);
                            count += 1.0;
                        }
                    }
                    next.push(to_half(if count > 0.0 { sum * (1.0 / count) } else { 0.0 }));
                }
            }
            levels.push(([next_w, next_h], next));
        }
        levels
    }
}

/// A float as the client's 0x2d40480 keeps it in 16 bits: its mantissa cut rather than rounded, and anything past the largest half taken to infinity.
pub fn to_half(f: f32) -> u16 {
    let bits = f.to_bits();
    let sign = bits & 0x8000_0000;
    let mut u = bits ^ sign;
    if u < 0x3880_0000 {
        u = (f32::from_bits(u) * 137_438_953_472.0) as i32 as u32;
    }
    if u > 0x477f_e000 && u < 0x7f80_0000 {
        u = 0x7f80_0000;
    }
    if u > 0x7f80_0000 && u < 0x7f80_2000 {
        u = 0x7f80_2000;
    }
    u >>= 13;
    if u > 0x23bff {
        u -= 0x1c000;
    }
    if u > 0x3ff {
        u += 0x4000;
    }
    (u as u16) | (sign >> 16) as u16
}

/// A half as a float, exactly.
pub fn from_half(h: u16) -> f32 {
    let sign = ((h as u32) & 0x8000) << 16;
    let (exponent, mantissa) = (((h >> 10) & 0x1f) as u32, (h & 0x3ff) as u32);
    let magnitude = match exponent {
        0 => (mantissa as f32 * (1.0 / 16_777_216.0)).to_bits(),
        0x1f => 0x7f80_0000 | mantissa << 13,
        _ => (exponent + 112) << 23 | mantissa << 13,
    };
    f32::from_bits(sign | magnitude)
}

/// An object type's side (`+0x2d8`) when only the server spawns it.
const SERVER_SIDE: u32 = 2;
/// An object type's realm (`+0x2dc`) when every world spawns it.
const ANY_REALM: u32 = 0x3a;
const TERRAIN_SLOT: u64 = 0x1d0;
/// The terrain view the renderer asks for heights (world `+0x8d8`), as far before the grid the slot hands back.
const TERRAIN_VIEW: u64 = 0x68;
/// The view's height of a cell (0x18d3700 on 1.0.0.5), in its vtable.
const VIEW_HEIGHT: u64 = 0x20;
const CELLS_PER_TILE: u64 = 23;
const TERRAIN_SIZE: u64 = 0x18;
const TERRAIN_CELLS: u64 = 0x28;
const CELL_BYTES: u64 = 0x38;

impl Machine<'_, '_, '_> {
    /// What the generation of `world` placed: each tile once, at its south-west cell, and the objects it spawned.
    pub fn layout(&mut self, world: u64, area: &str, level: u8, seed: u32) -> Result<Layout, String> {
        let slot = self.u64_at(self.u64_at(world)? + TERRAIN_SLOT)?;
        let terrain = self.call(slot.wrapping_sub(self.base) as u32, &[world])?;
        let (width, height) = (self.u64_at(terrain + TERRAIN_SIZE)?, self.u64_at(terrain + TERRAIN_SIZE + 8)?);
        if width == 0 || height == 0 || width * height > 1 << 20 {
            return Err(format!("the generated grid reads {width} by {height} tiles"));
        }
        let cells = self.u64_at(terrain + TERRAIN_CELLS)?;
        let mut tiles = Vec::new();
        for index in 0..width * height {
            let at = cells + index * CELL_BYTES;
            let mut place = [0u8; 8];
            self.cpu.load(at + 0x30, &mut place)?;
            if place[4..6] != [0, 0] {
                continue;
            }
            let Some(path) = self.u64_at(at + 8).ok().filter(|h| *h != 0).and_then(|h| self.handle_path(h)) else { continue };
            let height = i16::from_le_bytes([place[0], place[1]]);
            tiles.push(PlacedTile { path, at: [(index % width) as u32, (index / width) as u32], orientation: place[6], height });
        }
        let objects = self
            .client
            .spawned
            .iter()
            .filter_map(|spawn| {
                let f = |i: usize| f32::from_le_bytes(spawn.record[4 * i..4 * i + 4].try_into().unwrap());
                let lean = [f(8), f(9), f(10), f(11)];
                Some(Object {
                    kind: spawn.kind.clone()?,
                    object: spawn.object.clone()?,
                    at: [f(2), f(3)],
                    height: Some(f(4)).filter(|h| h.is_finite()),
                    angle: f(5),
                    scale: f(6),
                    lean: (lean[0] != 0.0 || lean[1] != 0.0).then_some(lean),
                    server: spawn.server,
                })
            })
            .collect();
        let heights = self.heights(terrain - TERRAIN_VIEW, [width, height])?;
        Ok(Layout { area: area.to_string(), level, seed, size: [width as u32, height as u32], tiles, objects, heights })
    }

    /// The height map the client builds for its fog, asked of the terrain view as the client asks it, a texel at a time.
    fn heights(&mut self, view: u64, tiles: [u64; 2]) -> Result<HeightMap, String> {
        let height = self.u64_at(self.u64_at(view)? + VIEW_HEIGHT)?;
        let per_tile = HeightMap::texels_per_tile(tiles);
        let size = [tiles[0] * per_tile, tiles[1] * per_tile];
        let cell = self.alloc(8)?;
        let mut halves = Vec::with_capacity((size[0] * size[1]) as usize);
        let mut buf = [0u8; 8];
        for y in 0..size[1] {
            let cy = HeightMap::cell_of(y, per_tile) as i32;
            buf[4..8].copy_from_slice(&cy.to_le_bytes());
            for x in 0..size[0] {
                let cx = HeightMap::cell_of(x, per_tile) as i32;
                buf[0..4].copy_from_slice(&cx.to_le_bytes());
                self.cpu.store(cell, &buf)?;
                let back = self.cpu.call(&mut self.client, height, &[view, cell]).map_err(|e| format!("the terrain's height of cell [{cx}, {cy}]: {e}"))?;
                halves.push(to_half(f32::from_bits(back.xmm0 as u32)));
            }
        }
        Ok(HeightMap { size: [size[0] as u32, size[1] as u32], per_tile: per_tile as u32, halves })
    }
}

/// The client started and its WorldAreas loaded, kept in `keep` so later areas skip the startup; built and kept when it is not there.
pub fn started<'i, 'a, 'f>(image: &'i Image<'a>, at: Addresses, files: Source<'f>, keep: &std::path::Path, progress: &dyn Fn(&'static str)) -> Result<Machine<'i, 'a, 'f>, String> {
    if keep.exists() {
        if let Ok(machine) = Machine::load(image, at, files, keep) {
            return Ok(machine);
        }
    }
    progress("Starting the game client");
    let mut machine = Machine::new(image, at, files)?;
    progress("Loading the game's areas");
    machine.world_areas()?;
    progress("Starting the game's objects");
    machine.start_object_system()?;
    if let Some(dir) = keep.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let partial = keep.with_extension("part");
    if machine.save(&partial).is_ok() {
        let _ = std::fs::rename(&partial, keep);
    }
    Ok(machine)
}

/// Runs the client's generator for the WorldAreas row `area` at `level` with `seed`, starting from the client kept at `keep`.
pub fn generate_area(exe: &[u8], files: Source, keep: &std::path::Path, area: &str, level: u8, seed: u32, progress: &dyn Fn(&'static str)) -> Result<Layout, String> {
    let patch = keep.parent().unwrap_or(std::path::Path::new("."));
    let at = addresses_in(exe, patch)?;
    let image = Image::parse(exe)?;
    let table = (files.read)("Data/Balance/WorldAreas.datc64").ok_or("WorldAreas is not in the index.")?;
    let count = u32::from_le_bytes(table.get(..4).ok_or("WorldAreas is empty.")?.try_into().unwrap()) as u64;
    let index = area_index(&table, area).ok_or_else(|| format!("{area} is not a WorldAreas row."))? as u64;
    let mut machine = started(&image, at, files, keep, progress)?;
    let (handle, begin, end) = machine.world_areas()?;
    let row = begin + index * ((end - begin) / count.max(1));
    if machine.u64_at(row).and_then(|p| machine.wide(p, area.len())).as_deref() != Ok(area) {
        return Err(format!("the client's WorldAreas row {index} is not {area}"));
    }
    progress("Laying out the area");
    let world = machine.generate(handle, row, level, seed)?;
    let layout = machine.layout(world, area, level, seed)?;
    learn(exe, &at, patch);
    Ok(layout)
}

/// Where an area's row sits in a WorldAreas file: its index, by the area's id.
pub fn area_index(table: &[u8], id: &str) -> Option<usize> {
    let count = u32::from_le_bytes(table.get(..4)?.try_into().ok()?) as usize;
    let marker = table.windows(8).position(|w| w == [0xBB; 8])?;
    let width = (marker - 4) / count.max(1);
    (0..count).find(|i| {
        let at = 4 + i * width;
        let Some(offset) = table.get(at..at + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()) as usize) else { return false };
        let text = &table[(marker + offset).min(table.len())..];
        let units: Vec<u16> = text.chunks(2).map(|c| u16::from_le_bytes([c[0], *c.get(1).unwrap_or(&0)])).take_while(|u| *u != 0).collect();
        String::from_utf16_lossy(&units) == id
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_pattern_matches_as_windows_matches_it() {
        assert!(wildcard_matches("*", "anything.dds"));
        assert!(wildcard_matches("tree_*.ao", "Tree_01.ao"));
        assert!(wildcard_matches("tree_??.ao", "tree_12.ao"));
        assert!(!wildcard_matches("tree_??.ao", "tree_123.ao"));
        assert!(wildcard_matches("*_*.dds", "a_b_c.dds"));
        assert!(!wildcard_matches("*.ao", "tree.aoc"));
        assert!(wildcard_matches("", ""));
        assert!(!wildcard_matches("", "a"));
    }

    #[test]
    fn heights_keep_the_clients_halves() {
        for (f, h) in [(0.0, 0x0000), (1.0, 0x3c00), (-2.5, 0xc100), (65504.0, 0x7bff), (65520.0, 0x7c00), (f32::INFINITY, 0x7c00), (5.960_464_5e-8, 0x0001), (3.051_757_8e-5, 0x0200)] {
            assert_eq!(to_half(f), h, "{f}");
        }
        assert_eq!(to_half(1.0 + 1.0 / 1024.0), 0x3c01);
        assert_eq!(to_half(1.0 + 1.0 / 1536.0), 0x3c00, "the client cuts the mantissa, it does not round it");
        for h in (0..=0xffffu16).filter(|h| h & 0x7c00 != 0x7c00 || h & 0x3ff == 0) {
            assert_eq!(to_half(from_half(h)), h, "{h:#06x}");
        }
        assert_eq!(from_half(0x3555), 0.333_251_95);
    }

    #[test]
    fn each_height_level_is_the_mean_of_the_one_below() {
        let map = HeightMap { size: [3, 2], per_tile: 1, halves: [1.0, 2.0, 3.0, 5.0, 6.0, 7.0].map(to_half).to_vec() };
        let levels = map.levels();
        assert_eq!(levels.iter().map(|(size, _)| *size).collect::<Vec<_>>(), [[3, 2], [1, 1]]);
        assert_eq!(from_half(levels[1].1[0]), 3.5, "the third column has no partner at this level");
        let wide = HeightMap { size: [4, 1], per_tile: 1, halves: [0.0, 2.0, 4.0, 8.0].map(to_half).to_vec() };
        assert_eq!(wide.levels().iter().map(|(size, texels)| (*size, texels.iter().map(|h| from_half(*h)).collect::<Vec<_>>())).collect::<Vec<_>>(), [([4, 1], vec![0.0, 2.0, 4.0, 8.0]), ([2, 1], vec![1.0, 6.0]), ([1, 1], vec![3.5])]);
    }

    #[test]
    fn a_texel_holds_the_cell_the_client_asks_about() {
        assert_eq!(HeightMap::texels_per_tile([33, 30]), 10);
        assert_eq!(HeightMap::texels_per_tile([101, 100]), 5);
        assert_eq!((0..10).map(|t| HeightMap::cell_of(t, 10)).collect::<Vec<_>>(), [0, 2, 4, 6, 9, 11, 13, 16, 18, 20]);
        assert_eq!(HeightMap::cell_of(10, 10), 23);
    }

    #[test]
    fn started_snapshot_round_trips_through_zstd() {
        let mut page = Box::new([0u8; PAGE_BYTES]);
        page[0] = 0xAB;
        page[PAGE_BYTES - 1] = 0xCD;
        let snap = StartedSnapshot {
            next: 0x1000_2000,
            last_error: 5,
            file_system: 0x1000_0100,
            slots: vec![0, 42, 99],
            sizes: HashMap::from([(0x1000_0200, 64)]),
            paths: HashMap::from([(7, "Metadata/Terrain/test.tdt".to_string())]),
            pages: vec![(0x14000, page)],
        };
        let path = std::env::temp_dir().join(format!("ggpk-snap-test-{}.zst", std::process::id()));
        snap.save(&path).unwrap();
        let loaded = StartedSnapshot::load(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(loaded.next, snap.next);
        assert_eq!(loaded.last_error, snap.last_error);
        assert_eq!(loaded.file_system, snap.file_system);
        assert_eq!(loaded.slots, snap.slots);
        assert_eq!(loaded.sizes, snap.sizes);
        assert_eq!(loaded.paths, snap.paths);
        assert_eq!(loaded.pages.len(), 1);
        assert_eq!(loaded.pages[0].0, 0x14000);
        assert_eq!(loaded.pages[0].1[0], 0xAB);
        assert_eq!(loaded.pages[0].1[PAGE_BYTES - 1], 0xCD);
    }

    #[test]
    #[ignore]
    fn the_client_generates_clearfell() {
        let exe = std::fs::read(std::env::var("LEVEL_GEN_CLIENT").expect("LEVEL_GEN_CLIENT names a client the generator is mapped for")).unwrap();
        let keep = std::path::PathBuf::from(std::env::var("LEVEL_GEN_SNAPSHOT").expect("LEVEL_GEN_SNAPSHOT names where the started client is kept"));
        let (reader, index) = crate::parsers::real_source();
        let bundles = crate::bundles::extract::FileByFile::new(&index, Some(&reader), None);
        let reading = std::cell::Cell::new(std::time::Duration::ZERO);
        let read = |path: &str| {
            let clock = std::time::Instant::now();
            let bytes = bundles.read(path);
            reading.set(reading.get() + clock.elapsed());
            bytes
        };
        let holds = |path: &str| bundles.holds(path);
        let list = |folder: &str| bundles.list(folder);
        let clock = std::time::Instant::now();
        let layout = generate_area(&exe, Source { read: &read, holds: &holds, list: &list }, &keep, "G1_town", 15, 1, &|step| println!("{step}")).unwrap();
        println!("generated in {:?}, {:?} of it reading files", clock.elapsed(), reading.get());
        if let Some(out) = std::env::var_os("LEVEL_GEN_LAYOUT") {
            std::fs::write(out, serde_json::to_string_pretty(&layout).unwrap()).unwrap();
        }
        let [width, height] = layout.size;
        let mut covered = vec![0u8; (width * height) as usize];
        for tile in &layout.tiles {
            let size = crate::parsers::tdt::read_tile(&tile.path, &read).unwrap().size;
            let [w, h] = if tile.orientation % 2 == 1 { [size[1], size[0]] } else { size };
            for y in tile.at[1]..tile.at[1] + h {
                for x in tile.at[0]..tile.at[0] + w {
                    covered[(y * width + x) as usize] += 1;
                }
            }
        }
        println!("{} x {}, {} tiles, {} objects; first objects {:?}", width, height, layout.tiles.len(), layout.objects.len(), &layout.objects[..3.min(layout.objects.len())]);
        assert_eq!(layout.size, [33, 30]);
        assert!(covered.iter().all(|n| *n == 1), "every cell is covered by one tile");
        let heights = &layout.heights;
        assert_eq!((heights.size, heights.per_tile), ([330, 300], 10));
        assert_eq!(heights.halves.len(), 330 * 300);
        let mut raised = vec![0i16; (width * height) as usize];
        for tile in &layout.tiles {
            let size = crate::parsers::tdt::read_tile(&tile.path, &read).unwrap().size;
            let [w, h] = if tile.orientation % 2 == 1 { [size[1], size[0]] } else { size };
            for y in tile.at[1]..tile.at[1] + h {
                for x in tile.at[0]..tile.at[0] + w {
                    raised[(y * width + x) as usize] = tile.height;
                }
            }
        }
        let (mut low, mut high, mut level) = (f32::MAX, f32::MIN, 0usize);
        for (i, half) in heights.halves.iter().enumerate() {
            let h = from_half(*half);
            assert!(h.is_finite() && h.abs() < 47_812.5, "texel {i} holds {h}");
            (low, high) = (low.min(h), high.max(h));
            let tile = (i as u32 % heights.size[0]) / 10 + (i as u32 / heights.size[0]) / 10 * width;
            level += (from_half(to_half(raised[tile as usize] as f32 * 7.8125)) == h) as usize;
        }
        println!("heights {low} to {high}; {level} of {} texels at their tile's own height", heights.halves.len());
        assert!(high > low, "the ground is not flat everywhere");
    }

    /// `LEVEL_GEN_CLIENTS="old.exe;new.exe" cargo test --release signatures_carry_between_mapped_builds -- --ignored --nocapture`: the ways to find the generator's addresses in either of two builds mapped by hand find every address of the other.
    #[test]
    #[ignore]
    fn signatures_carry_between_mapped_builds() {
        use crate::level_gen::signatures::{find, named, signatures};
        let exes: Vec<Vec<u8>> = std::env::var("LEVEL_GEN_CLIENTS").expect("LEVEL_GEN_CLIENTS names two mapped clients, split by ;").split(';').map(|p| std::fs::read(p).unwrap()).collect();
        for (from, to) in [(&exes[0], &exes[1]), (&exes[1], &exes[0])] {
            let ways = signatures(from, &named(&addresses_for(from).unwrap())).unwrap();
            let found = find(to, &ways).unwrap();
            let wrong: Vec<String> = named(&addresses_for(to).unwrap()).into_iter().filter(|(name, rva)| found.addresses.get(name) != Some(rva)).map(|(name, rva)| format!("{name}: {:x?} for {rva:#x}", found.addresses.get(&name))).collect();
            println!("{:x?} to {:x?}: {} found, by loose shape {:?}, wrong {wrong:?}", build_of(from).unwrap(), build_of(to).unwrap(), found.addresses.len(), found.changed);
            assert!(wrong.is_empty());
        }
    }

    /// `LEVEL_GEN_CLIENT=… cargo test --release the_shipped_signatures_find_a_client -- --ignored --nocapture`: where the shipped signatures find the generator's and the shader namer's addresses in that client, and which matched only once their numbers were left out.
    #[test]
    #[ignore]
    fn the_shipped_signatures_find_a_client() {
        use crate::level_gen::signatures::find;
        let exe = std::fs::read(std::env::var("LEVEL_GEN_CLIENT").expect("LEVEL_GEN_CLIENT names a client")).unwrap();
        for mapping in [(MAPPING.name, MAPPING.shipped), (crate::shader::names::MAPPING.name, crate::shader::names::MAPPING.shipped)] {
            let found = find(&exe, &serde_json::from_str(mapping.1).unwrap()).unwrap();
            println!("{}: {} found in {:x?}, by loose shape {:?}", mapping.0, found.addresses.len(), found.build, found.changed);
            println!("  {:x?}", found.addresses);
            let mapped = match mapping.0 {
                "shader" => crate::shader::names::addresses_for(&exe).map(|at| crate::level_gen::signatures::named(&at)),
                _ => addresses_for(&exe).map(|at| crate::level_gen::signatures::named(&at)),
            };
            if let Some(mapped) = mapped {
                assert_eq!(found.addresses, mapped, "the found addresses differ from those mapped by hand");
                println!("  the same as mapped by hand");
            }
        }
    }

    /// `LEVEL_GEN_CLIENT=… cargo test --release write_the_shipped_signatures -- --ignored --nocapture`: writes the ways to find the generator's and the shader namer's addresses in that client, a mapped build or one they are found in, as the ones the app ships with.
    #[test]
    #[ignore]
    fn write_the_shipped_signatures() {
        use crate::level_gen::signatures::{named, signatures};
        let exe = std::fs::read(std::env::var("LEVEL_GEN_CLIENT").expect("LEVEL_GEN_CLIENT names a client")).unwrap();
        let scratch = std::env::temp_dir().join("ggpk-explorer-signatures").join("patch");
        let at = addresses_in(&exe, &scratch).unwrap();
        let shader = crate::shader::names::addresses_for(&exe).map(Ok).unwrap_or_else(|| crate::shader::names::MAPPING.addresses(&exe, &scratch)).unwrap();
        for (path, wanted) in [("src/level_gen/client_signatures.json", named(&at)), ("src/shader/client_signatures.json", named(&shader))] {
            let ways = signatures(&exe, &wanted).unwrap();
            let by_own = ways.ways.values().filter(|w| matches!(w.first(), Some(crate::level_gen::signatures::Way::At { .. }))).count();
            println!("{path}: {} addresses, {by_own} by their own function's code", ways.ways.len());
            std::fs::write(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path), serde_json::to_string_pretty(&ways).unwrap() + "\n").unwrap();
        }
    }

    /// `LEVEL_GEN_CLIENT=… LEVEL_GEN_SNAPSHOT=… cargo test --release the_clients_cell_tables_match_ours -- --ignored --nocapture`, with `LEVEL_GEN_AREA` and `LEVEL_GEN_LEVEL` for another area than The Grelwood: every tile the client places, read by the client and by `tdt::read_tile`, and its cells laid out by the client and by `pieces::table` in all eight orientations.
    #[test]
    #[ignore]
    fn the_clients_cell_tables_match_ours() {
        let exe = std::fs::read(std::env::var("LEVEL_GEN_CLIENT").expect("LEVEL_GEN_CLIENT names a client the generator is mapped for")).unwrap();
        let keep = std::path::PathBuf::from(std::env::var("LEVEL_GEN_SNAPSHOT").expect("LEVEL_GEN_SNAPSHOT names where the started client is kept"));
        let area = std::env::var("LEVEL_GEN_AREA").unwrap_or_else(|_| "G1_4".into());
        let level: u8 = std::env::var("LEVEL_GEN_LEVEL").ok().and_then(|l| l.parse().ok()).unwrap_or(4);
        let (reader, index) = crate::parsers::real_source();
        let bundles = crate::bundles::extract::FileByFile::new(&index, Some(&reader), None);
        let read = |path: &str| bundles.read(path);
        let holds = |path: &str| bundles.holds(path);
        let list = |folder: &str| bundles.list(folder);
        let at = addresses_for(&exe).unwrap();
        let image = Image::parse(&exe).unwrap();
        let table = read("Data/Balance/WorldAreas.datc64").unwrap();
        let count = u32::from_le_bytes(table[..4].try_into().unwrap()) as u64;
        let row_index = area_index(&table, &area).unwrap() as u64;
        let mut machine = started(&image, at, Source { read: &read, holds: &holds, list: &list }, &keep, &|step| println!("{step}")).unwrap();
        let (handle, begin, end) = machine.world_areas().unwrap();
        let world = machine.generate(handle, begin + row_index * ((end - begin) / count), level, 1).unwrap();
        let slot = machine.u64_at(machine.u64_at(world).unwrap() + TERRAIN_SLOT).unwrap();
        let terrain = machine.call(slot.wrapping_sub(machine.base) as u32, &[world]).unwrap();
        let (width, height) = (machine.u64_at(terrain + TERRAIN_SIZE).unwrap(), machine.u64_at(terrain + TERRAIN_SIZE + 8).unwrap());
        let cells = machine.u64_at(terrain + TERRAIN_CELLS).unwrap();
        let mut tiles = std::collections::BTreeMap::new();
        let mut heights = std::collections::BTreeMap::new();
        for n in 0..width * height {
            let mut raised = [0u8; 2];
            machine.cpu.load(cells + n * CELL_BYTES + 0x30, &mut raised).unwrap();
            *heights.entry(i16::from_le_bytes(raised)).or_insert(0) += 1;
            let handle = machine.u64_at(cells + n * CELL_BYTES + 8).unwrap();
            if let Some(path) = (handle != 0).then(|| machine.handle_path(handle)).flatten() {
                tiles.insert(path, machine.u64_at(handle + 0x28).unwrap());
            }
        }
        let byte = |m: &Machine, at: u64| {
            let mut b = [0u8];
            m.cpu.load(at, &mut b).unwrap();
            b[0]
        };
        let (mut checked, mut with_pieces, mut wrong) = (0, 0, Vec::new());
        for (path, tile) in &tiles {
            let ours = crate::parsers::tdt::read_tile(path, &read).unwrap();
            let size = [byte(&machine, tile + 0x60) as u32, byte(&machine, tile + 0x61) as u32];
            let records = (machine.u64_at(tile + 0x90).unwrap(), machine.u64_at(tile + 0x98).unwrap());
            let theirs: Vec<crate::parsers::tdt::Cell> = (0..(records.1 - records.0) / 0x38)
                .map(|i| {
                    let r = records.0 + i * 0x38;
                    let (packed, magnitude) = (byte(&machine, r + 0x37), (byte(&machine, r + 0x37) & 0xf) as i8);
                    crate::parsers::tdt::Cell {
                        flags: u16::from_le_bytes([byte(&machine, r + 0x30), byte(&machine, r + 0x31)]) & 0xfff,
                        piece: byte(&machine, r + 0x36) >> 2,
                        orientation: packed >> 5,
                        step: if packed & 0x10 != 0 { -magnitude } else { magnitude },
                    }
                })
                .collect();
            let per_cell = byte(&machine, tile + 0x16d) & 2 != 0;
            let step_height = byte(&machine, tile + 0x177);
            if (ours.size, ours.per_cell, ours.step_height, &ours.cells) != (size, per_cell, step_height, &theirs) {
                wrong.push(format!("{path}: read {:?} {} {} against the client's {size:?} {per_cell} {step_height}, {} of {} cells differ", ours.size, ours.per_cell, ours.step_height, ours.cells.iter().zip(&theirs).filter(|(a, b)| a != b).count(), theirs.len()));
                continue;
            }
            with_pieces += per_cell as usize;
            for o in 0..8u8 {
                let out = machine.alloc(0x28).unwrap();
                machine.call(at.tile_cells, &[*tile, out, o as u64]).unwrap();
                let [w, h, first, last] = [0, 8, 0x10, 0x18].map(|k| machine.u64_at(out + k).unwrap());
                let mut bytes = vec![0u8; (last - first) as usize];
                machine.cpu.load(first, &mut bytes).unwrap();
                let port = crate::level_gen::pieces::table(ours.size, &ours.cells, o).unwrap();
                let port_bytes: Vec<u8> = port.cells.iter().flat_map(|d| [d.piece, d.cell[0], d.cell[1], d.step as u8, d.orientation]).collect();
                if port.size != [w as usize, h as usize] || port_bytes != bytes {
                    wrong.push(format!("{path} lying {o}: {:?} against the client's {w} by {h}, first differing entry {:?}", port.size, port_bytes.chunks(5).zip(bytes.chunks(5)).position(|(a, b)| a != b)));
                }
            }
            checked += 1;
        }
        println!("{area}: {checked} of {} tiles read and laid out as the client does in all eight orientations, {with_pieces} of them with pieces per cell; cells by height {heights:?}", tiles.len());
        for line in wrong.iter().take(10) {
            println!("  {line}");
        }
        assert!(wrong.is_empty(), "{} tiles differ", wrong.len());
    }
}
