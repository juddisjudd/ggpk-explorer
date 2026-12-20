//! The client's fill step (`FillBlanks::TiliseBlank`): each cell a plain slot leaves takes a tile from the tile set's `.gft` list for its ground, tried in turn until one fits.

use super::rng::Rng;
use super::tiles::{GroundFlags, CORNER_FROM};
use crate::parsers::text_formats::gft::GftFile;
use std::collections::HashMap;

/// One cell a plain slot leaves for the fill step, in tiles from the room's south-west corner.
#[derive(Debug, Clone, PartialEq)]
pub struct FillCell {
    pub at: [i64; 2],
    /// The slot's ground as a `.gt` path in lower case; empty for none.
    pub ground: String,
}

/// What a `.gft` line offers: a tile, by its number in the caller's list, or a whole room.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fill {
    Tile(usize),
    Room,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FillEntry {
    pub fill: Fill,
    /// The orientation the line names; none lets the step choose.
    pub orientation: Option<u8>,
    pub weight: u32,
}

/// What the fill step needs to know of a tile.
#[derive(Debug, Clone)]
pub struct FillTile {
    pub size: [u32; 2],
    /// Corner grounds south-west, south-east, north-east, north-west, as `.gt` paths in lower case.
    pub grounds: [String; 4],
}

/// A ground as the fill step reads it.
#[derive(Debug, Clone)]
pub struct FillGround {
    /// The name its `.gft` section goes by.
    pub name: String,
    pub flags: GroundFlags,
    /// The fourth flag: a corner of this ground takes a tile of another ground that also has it.
    pub interchangeable: bool,
}

/// The fill lines of each section by name, tiles before rooms as the client tries them.
#[derive(Debug, Clone, Default)]
pub struct FillLists {
    pub sections: HashMap<String, Vec<FillEntry>>,
}

impl FillLists {
    /// The sections of a `.gft`, each tile line resolved to a number by `tile`; a line whose tile cannot be read is left out.
    pub fn of(gft: &GftFile, mut tile: impl FnMut(&str) -> Option<usize>) -> Self {
        let mut sections: HashMap<String, Vec<FillEntry>> = HashMap::new();
        for section in &gft.sections {
            let (mut tiles, mut rooms) = (Vec::new(), Vec::new());
            for line in &section.files {
                if line.path.to_ascii_lowercase().ends_with(".arm") {
                    rooms.push(FillEntry { fill: Fill::Room, orientation: None, weight: line.weight });
                    continue;
                }
                let Some(n) = tile(&line.path) else { continue };
                let named: Vec<u8> = line.rotations.iter().filter_map(|r| super::tiles::ORIENTATION_NAMES.iter().position(|o| o == r)).map(|o| o as u8).collect();
                if named.is_empty() {
                    tiles.push(FillEntry { fill: Fill::Tile(n), orientation: None, weight: line.weight });
                }
                for o in named {
                    tiles.push(FillEntry { fill: Fill::Tile(n), orientation: Some(o), weight: line.weight });
                }
            }
            tiles.extend(rooms);
            sections.entry(section.name.clone()).or_default().extend(tiles);
        }
        FillLists { sections }
    }

    /// The lines a ground takes: its own section, else `default`.
    fn for_ground(&self, ground: Option<&FillGround>) -> &[FillEntry] {
        ground
            .and_then(|g| self.sections.get(&g.name))
            .or_else(|| self.sections.get("default"))
            .map_or(&[], Vec::as_slice)
    }
}

/// A fill tile laid in the room: its number, its south-west cell and its orientation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Filled {
    pub tile: usize,
    pub at: [i64; 2],
    pub orientation: u8,
}

#[derive(Debug, Default)]
pub struct FillOutcome {
    pub placed: Vec<Filled>,
    /// Cells no tile of their list fits.
    pub unfilled: Vec<[i64; 2]>,
    /// Cells whose pick fell on a fill room, which is not laid.
    pub rooms: usize,
}

/// The room as the fill step sees it: which tile covers each cell, and the ground at each cell's south-west corner.
pub struct FillGrid<'a> {
    /// The south-west cell the grid starts at, and how many cells it runs east and north.
    pub origin: [i64; 2],
    pub size: [i64; 2],
    /// Row by row from the origin; `None` where no tile lies yet.
    pub covered: Vec<Option<usize>>,
    /// Cells a fill tile may not reach into, such as those no slot names.
    pub closed: Vec<bool>,
    pub grounds: HashMap<[i64; 2], String>,
    pub ground_info: &'a dyn Fn(&str) -> Option<FillGround>,
}

impl FillGrid<'_> {
    fn index(&self, [x, y]: [i64; 2]) -> Option<usize> {
        let (x, y) = (x - self.origin[0], y - self.origin[1]);
        (x >= 0 && y >= 0 && x < self.size[0] && y < self.size[1]).then(|| (y * self.size[0] + x) as usize)
    }

    fn free(&self, cell: [i64; 2]) -> bool {
        self.index(cell).is_some_and(|i| self.covered[i].is_none() && !self.closed[i])
    }

    fn tile_at(&self, cell: [i64; 2]) -> Option<usize> {
        self.index(cell).and_then(|i| self.covered[i])
    }

    /// Whether `tile`, lying with orientation `o`'s size, fits with its south-west cell at `at`: every cell free, and every corner ground it brings agreeing with the room's.
    fn fits(&self, tile: &FillTile, at: [i64; 2], o: u8) -> bool {
        let [w, h] = oriented_size(tile.size, o).map(i64::from);
        let cells = (0..h).flat_map(|j| (0..w).map(move |i| [at[0] + i, at[1] + j]));
        for (cell, local) in cells.zip((0..h).flat_map(|j| (0..w).map(move |i| [i, j]))) {
            if !self.free(cell) {
                return false;
            }
            let Some(here) = self.grounds.get(&cell).filter(|g| !g.is_empty()) else { continue };
            let theirs = corner_ground(tile, o, local, [w, h]);
            if theirs != here && !(self.stands_in(theirs) && self.stands_in(here)) {
                return false;
            }
        }
        true
    }

    fn stands_in(&self, ground: &str) -> bool {
        ground.is_empty() || (self.ground_info)(ground).is_some_and(|g| g.interchangeable)
    }

    /// Whether a copy of `tile` already lies across one of the area's sides.
    fn beside_itself(&self, tile: usize, at: [i64; 2], [w, h]: [i64; 2]) -> bool {
        let west = (0..h).map(|j| [at[0] - 1, at[1] + j]);
        let east = (0..h).map(|j| [at[0] + w, at[1] + j]);
        let south = (0..w).map(|i| [at[0] + i, at[1] - 1]);
        let north = (0..w).map(|i| [at[0] + i, at[1] + h]);
        west.chain(east).chain(south).chain(north).any(|cell| self.tile_at(cell) == Some(tile))
    }

    fn lay(&mut self, tile: usize, at: [i64; 2], size: [i64; 2]) {
        for j in 0..size[1] {
            for i in 0..size[0] {
                if let Some(n) = self.index([at[0] + i, at[1] + j]) {
                    self.covered[n] = Some(tile);
                }
            }
        }
    }
}

fn oriented_size([w, h]: [u32; 2], o: u8) -> [u32; 2] {
    if o % 2 == 1 && o < 8 {
        [h, w]
    } else {
        [w, h]
    }
}

/// The ground a tile brings to the south-west corner of its cell `local`, from the nearest of its four corners once it lies in orientation `o`.
fn corner_ground(tile: &FillTile, o: u8, [i, j]: [i64; 2], [w, h]: [i64; 2]) -> &str {
    let east = i * 2 >= w;
    let north = j * 2 >= h;
    let corner = match (east, north) {
        (false, false) => 0,
        (true, false) => 1,
        (true, true) => 2,
        (false, true) => 3,
    };
    &tile.grounds[CORNER_FROM[(o as usize).min(7)][corner]]
}

/// The orientation the client gives `entry` at `at`, or none when it does not fit; the draws are the client's own.
fn try_fill(grid: &FillGrid, tile: &FillTile, entry: &FillEntry, at: [i64; 2], rng: &mut Rng) -> Option<u8> {
    if let Some(o) = entry.orientation {
        return grid.fits(tile, at, o).then_some(o);
    }
    if tile.size[0] == tile.size[1] {
        return grid.fits(tile, at, 0).then(|| rng.below(8) as u8);
    }
    let mask = if grid.fits(tile, at, 0) { 0x55u8 } else { 0 } | if grid.fits(tile, at, 1) { 0xaa } else { 0 };
    if mask == 0 {
        return None;
    }
    let roll = rng.below(0x348);
    if mask == 0xff {
        return Some((roll & 7) as u8);
    }
    let allowed: Vec<u8> = (0..8).filter(|o| mask >> o & 1 == 1).collect();
    Some(allowed[roll as usize % allowed.len()])
}

/// Runs the fill step over `cells` in the order the room placer queued them.
pub fn fill(grid: &mut FillGrid, cells: &[FillCell], lists: &FillLists, tiles: &[FillTile], rng: &mut Rng) -> FillOutcome {
    let mut outcome = FillOutcome::default();
    for cell in cells {
        if !grid.free(cell.at) {
            continue;
        }
        let ground = (!cell.ground.is_empty()).then(|| (grid.ground_info)(&cell.ground)).flatten();
        let list = lists.for_ground(ground.as_ref());
        let Some(plain) = list.iter().find_map(|e| if let Fill::Tile(t) = e.fill { Some(t) } else { None }) else {
            outcome.unfilled.push(cell.at);
            continue;
        };
        let mut options: Vec<FillEntry> = list.to_vec();
        loop {
            let weights: Vec<u32> = options.iter().map(|e| e.weight).collect();
            let Some(pick) = rng.weighted(&weights) else {
                outcome.unfilled.push(cell.at);
                break;
            };
            let entry = options[pick];
            let Fill::Tile(n) = entry.fill else {
                outcome.rooms += 1;
                break;
            };
            let tile = &tiles[n];
            let chosen = try_fill(grid, tile, &entry, cell.at, rng).filter(|&o| n == plain || !grid.beside_itself(n, cell.at, oriented_size(tile.size, o).map(i64::from)));
            if let Some(orientation) = chosen {
                grid.lay(n, cell.at, oriented_size(tile.size, orientation).map(i64::from));
                outcome.placed.push(Filled { tile: n, at: cell.at, orientation });
                break;
            }
            options.retain(|e| !(e.fill == entry.fill && e.orientation == entry.orientation));
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(size: [u32; 2], ground: &str) -> FillTile {
        FillTile { size, grounds: std::array::from_fn(|_| ground.to_string()) }
    }

    fn entry(n: usize, weight: u32) -> FillEntry {
        FillEntry { fill: Fill::Tile(n), orientation: None, weight }
    }

    fn info(path: &str) -> Option<FillGround> {
        let name = path.trim_end_matches(".gt").to_string();
        Some(FillGround { name, flags: GroundFlags { keeps_height: true, ignored: false }, interchangeable: path.starts_with("any") })
    }

    fn room<'a>(size: [i64; 2], ground: &str, ground_info: &'a dyn Fn(&str) -> Option<FillGround>) -> (FillGrid<'a>, Vec<FillCell>) {
        let n = (size[0] * size[1]) as usize;
        let cells: Vec<FillCell> = (0..size[1]).flat_map(|y| (0..size[0]).map(move |x| [x, y])).map(|at| FillCell { at, ground: ground.to_string() }).collect();
        let grounds = cells.iter().map(|c| (c.at, c.ground.clone())).collect();
        (FillGrid { origin: [0, 0], size, covered: vec![None; n], closed: vec![false; n], grounds, ground_info }, cells)
    }

    fn lists(sections: &[(&str, Vec<FillEntry>)]) -> FillLists {
        FillLists { sections: sections.iter().map(|(name, entries)| (name.to_string(), entries.clone())).collect() }
    }

    #[test]
    fn in_a_hideout_each_cell_takes_the_first_tile_of_its_ground_that_fits() {
        let (mut grid, cells) = room([3, 3], "grass.gt", &info);
        let tiles = [tile([3, 3], "grass.gt"), tile([1, 1], "grass.gt")];
        let out = fill(&mut grid, &cells, &lists(&[("grass", vec![entry(0, 5), entry(1, 100)])]), &tiles, &mut Rng::new(1, true));
        assert_eq!(out.placed, vec![Filled { tile: 0, at: [0, 0], orientation: 0 }]);
        assert_eq!((out.unfilled.len(), out.rooms), (0, 0));
    }

    #[test]
    fn a_tile_too_big_for_what_is_left_gives_way_to_the_next() {
        let (mut grid, cells) = room([2, 1], "grass.gt", &info);
        grid.covered[1] = Some(9);
        let tiles = [tile([2, 1], "grass.gt"), tile([1, 1], "grass.gt")];
        let out = fill(&mut grid, &cells, &lists(&[("grass", vec![entry(0, 1), entry(1, 1)])]), &tiles, &mut Rng::new(1, true));
        assert_eq!(out.placed, vec![Filled { tile: 1, at: [0, 0], orientation: 0 }]);
    }

    #[test]
    fn a_tile_may_start_a_cell_outside_the_room() {
        let (mut grid, _) = room([3, 3], "grass.gt", &info);
        grid.origin = [-1, -1];
        grid.covered[2 * 3 + 2] = Some(9);
        let cells = [FillCell { at: [-1, -1], ground: "grass.gt".into() }];
        let out = fill(&mut grid, &cells, &lists(&[("grass", vec![entry(0, 1), entry(1, 1)])]), &[tile([2, 2], "grass.gt"), tile([1, 1], "grass.gt")], &mut Rng::new(1, true));
        assert_eq!(out.placed, vec![Filled { tile: 0, at: [-1, -1], orientation: 0 }]);
        assert_eq!(grid.covered[..5], [Some(0), Some(0), None, Some(0), Some(0)]);
    }

    #[test]
    fn a_long_tile_turns_when_only_the_turn_fits() {
        let (mut grid, cells) = room([1, 2], "grass.gt", &info);
        let tiles = [tile([2, 1], "grass.gt")];
        let out = fill(&mut grid, &cells, &lists(&[("grass", vec![entry(0, 1)])]), &tiles, &mut Rng::new(1, true));
        assert_eq!(out.placed, vec![Filled { tile: 0, at: [0, 0], orientation: 1 }]);
    }

    #[test]
    fn only_the_grounds_plain_tile_may_lie_beside_itself() {
        let (mut grid, cells) = room([2, 1], "grass.gt", &info);
        let tiles = [tile([1, 1], "grass.gt"), tile([1, 1], "grass.gt")];
        let out = fill(&mut grid, &cells, &lists(&[("grass", vec![entry(0, 1)])]), &tiles, &mut Rng::new(1, true));
        assert_eq!(out.placed.iter().map(|f| f.tile).collect::<Vec<_>>(), vec![0, 0]);
        let (mut grid, cells) = room([2, 1], "grass.gt", &info);
        grid.covered[1] = Some(1);
        grid.closed[1] = true;
        let out = fill(&mut grid, &cells[..1], &lists(&[("grass", vec![entry(0, 1), entry(1, 1)])]), &tiles, &mut Rng::new(1, true));
        assert_eq!(out.placed[0].tile, 0, "the plain tile is tried first");
        let (mut grid, cells) = room([2, 1], "grass.gt", &info);
        grid.covered[1] = Some(1);
        let out = fill(&mut grid, &cells[..1], &lists(&[("grass", vec![entry(1, 1), entry(0, 1)]), ("default", vec![])]), &[tile([1, 1], "grass.gt"), tile([1, 1], "grass.gt")], &mut Rng::new(1, true));
        assert_eq!(out.placed[0].tile, 1, "the plain tile may repeat");
    }

    #[test]
    fn a_tile_of_another_ground_does_not_fit() {
        let (mut grid, cells) = room([1, 1], "grass.gt", &info);
        let tiles = [tile([1, 1], "sand.gt"), tile([1, 1], "grass.gt")];
        let out = fill(&mut grid, &cells, &lists(&[("grass", vec![entry(0, 1), entry(1, 1)])]), &tiles, &mut Rng::new(1, true));
        assert_eq!(out.placed[0].tile, 1);
    }

    #[test]
    fn a_ground_without_a_section_takes_the_default() {
        let tiles = [tile([1, 1], ""), tile([1, 1], "grass.gt")];
        let sections = lists(&[("default", vec![entry(0, 1)]), ("grass", vec![entry(1, 1)])]);
        for (ground, want) in [("rock.gt", 0), ("", 0), ("grass.gt", 1)] {
            let (mut grid, cells) = room([1, 1], ground, &info);
            grid.grounds.clear();
            let out = fill(&mut grid, &cells, &sections, &tiles, &mut Rng::new(1, true));
            assert_eq!(out.placed[0].tile, want, "{ground}");
        }
    }

    #[test]
    fn grounds_that_both_take_any_tile_meet() {
        let tiles = [tile([1, 1], "any.gt")];
        let (mut grid, cells) = room([1, 1], "grass.gt", &info);
        assert!(fill(&mut grid, &cells, &lists(&[("grass", vec![entry(0, 1)])]), &tiles, &mut Rng::new(1, true)).placed.is_empty());
        let (mut grid, cells) = room([1, 1], "any2.gt", &info);
        let out = fill(&mut grid, &cells, &lists(&[("any2", vec![entry(0, 1)])]), &tiles, &mut Rng::new(1, true));
        assert_eq!(out.placed.len(), 1);
    }

    #[test]
    fn a_pick_that_lands_on_a_room_is_counted() {
        let (mut grid, cells) = room([1, 1], "grass.gt", &info);
        let out = fill(&mut grid, &cells, &lists(&[("grass", vec![entry(0, 1), FillEntry { fill: Fill::Room, orientation: None, weight: 1 }])]), &[tile([2, 2], "grass.gt")], &mut Rng::new(1, true));
        assert_eq!((out.placed.len(), out.rooms), (0, 1));
    }
}
