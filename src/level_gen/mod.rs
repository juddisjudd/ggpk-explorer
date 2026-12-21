//! The game client's level generator, ported: how an area, its level and the seed the client logs become the same map.

pub mod client;
pub mod fill;
pub mod graph;
pub mod pieces;
pub mod rng;
pub mod signatures;
pub mod story;
pub mod tile_graph;
pub mod tiles;

#[cfg(test)]
mod tests {
    use crate::dat::client_image::Image;
    use crate::dat::emulate::{Cpu, Host};
    use crate::settings::{AppSettings, Game};
    use std::path::Path;

    struct NoCalls;

    impl Host for NoCalls {
        fn answer(&mut self, _: &mut Cpu, at: u64) -> Result<bool, String> {
            Err(format!("unexpected call at {at:#x}"))
        }
    }

    /// Where the code holding all of `constants` close together begins: after the int3 padding before it, since a leaf function has no unwind record.
    fn code_starts_with(image: &Image, constants: &[u32]) -> Vec<u32> {
        let mut starts = Vec::new();
        for section in image.sections.iter().filter(|s| s.code) {
            let code = image.bytes(section);
            let first = constants[0].to_le_bytes();
            for at in (0..code.len().saturating_sub(4)).filter(|&i| code[i..i + 4] == first) {
                let window = &code[at.saturating_sub(256)..(at + 256).min(code.len())];
                if !constants.iter().all(|c| window.windows(4).any(|w| w == c.to_le_bytes())) {
                    continue;
                }
                let Some(pad) = code[..at].windows(2).rposition(|w| w == [0xCC, 0xCC]) else { continue };
                let start = (pad + 2) as u32;
                if start % 16 == 0 && !starts.contains(&(section.rva + start)) {
                    starts.push(section.rva + start);
                }
            }
        }
        starts
    }

    #[test]
    #[ignore]
    fn the_clients_draws_and_rolls_below_a_number_match_ours() {
        let settings = AppSettings::load();
        let exe = settings.ggpk_path_for(Game::Poe2).and_then(|p| Path::new(p).parent().and_then(crate::dat::exe_layout::client_binary)).expect("no PoE 2 client beside the configured install");
        let bytes = std::fs::read(&exe).unwrap();
        let image = Image::parse(&bytes).unwrap();
        let candidates = code_starts_with(&image, &[0xFF3A_58AD, 0x9908_B0DF, 0xFFFF_DF8C]);
        let found: Vec<u32> = candidates.iter().copied().filter(|&at| draws_match(&image, at)).collect();
        assert!(!found.is_empty(), "none of the client's Mersenne Twister draws at {candidates:x?} matches ours");
        // MSVC's uniform integer is a small function that calls the draw and divides.
        let below: Vec<u32> = callers(&image, found[0]).into_iter().filter(|&(start, end)| end - start < 400).map(|(start, _)| start).filter(|&at| bounded_draws_match(&image, at)).collect();
        assert!(!below.is_empty(), "no caller of the client's draw rolls below a number the way ours does");
    }

    const STATE: u64 = 0x2000_0000;
    const SEEDS: [u32; 3] = [1, 1_307_683_605, 0xFFFF_FFFF];

    /// A processor holding the twister seeded with `seed`, laid out as MSVC keeps it: the index, twice the state for its refills, then the tempering mask.
    fn seeded_cpu<'i, 'a>(image: &'i Image<'a>, seed: u32) -> Cpu<'i, 'a> {
        let mut cpu = Cpu::new(image);
        cpu.max_steps = 200_000;
        cpu.map(STATE, 0x2000);
        cpu.store(STATE, &624u32.to_le_bytes()).unwrap();
        for (i, word) in super::rng::Rng::new(seed, false).seeded_state().iter().enumerate() {
            cpu.store(STATE + 4 + 4 * i as u64, &word.to_le_bytes()).unwrap();
        }
        cpu.store(STATE + 4 * 0x4E1, &u32::MAX.to_le_bytes()).unwrap();
        cpu
    }

    fn draws_match(image: &Image, next: u32) -> bool {
        SEEDS.into_iter().all(|seed| {
            let mut ours = super::rng::Rng::new(seed, false);
            let mut cpu = seeded_cpu(image, seed);
            (0..2000).all(|_| cpu.call(&mut NoCalls, image.base + next as u64, &[STATE]).is_ok_and(|r| r.rax as u32 == ours.next_u32()))
        })
    }

    fn bounded_draws_match(image: &Image, below: u32) -> bool {
        const ADAPTER: u64 = STATE + 0x1800;
        SEEDS.into_iter().all(|seed| {
            let mut ours = super::rng::Rng::new(seed, false);
            let mut cpu = seeded_cpu(image, seed);
            // The adapter MSVC hands it: the engine, the bits a draw gives and their mask.
            cpu.store(ADAPTER, &STATE.to_le_bytes()).unwrap();
            cpu.store(ADAPTER + 8, &32u32.to_le_bytes()).unwrap();
            cpu.store(ADAPTER + 12, &u32::MAX.to_le_bytes()).unwrap();
            [2u32, 3, 7, 100, 1000, 0x8000_0001, 0xFFFF_FFFF].iter().cycle().take(1500).all(|&n| cpu.call(&mut NoCalls, image.base + below as u64, &[ADAPTER, n as u64]).is_ok_and(|r| r.rax as u32 == ours.below(n)))
        })
    }

    /// The unwind-recorded functions that call `target` directly.
    fn callers(image: &Image, target: u32) -> Vec<(u32, u32)> {
        image
            .functions
            .iter()
            .filter(|&&(start, end, _)| {
                image.offset(start).and_then(|at| image.data.get(at..at + (end - start) as usize)).is_some_and(|code| {
                    (0..code.len().saturating_sub(5)).any(|i| code[i] == 0xE8 && (start as i64 + i as i64 + 5 + i32::from_le_bytes(code[i + 1..i + 5].try_into().unwrap()) as i64) == target as i64)
                })
            })
            .map(|&(start, end, _)| (start, end))
            .collect()
    }
}
