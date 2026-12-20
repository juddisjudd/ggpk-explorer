//! How the client matches a room's slot to the tiles of its tile set: by a key of edges, size, corner grounds, corner heights and edge spans, in each of eight orientations.

use std::collections::HashMap;

use crate::parsers::arm::SlotK;
use crate::parsers::tdt::TdtHeader;

/// For each orientation, which side of the unturned tile faces south, east, north and west once it lies that way.
pub const EDGE_FROM: [[usize; 4]; 8] = [[0, 1, 2, 3], [3, 0, 1, 2], [2, 3, 0, 1], [1, 2, 3, 0], [0, 3, 2, 1], [1, 0, 3, 2], [2, 1, 0, 3], [3, 2, 1, 0]];
/// For each orientation, which corner of the unturned tile lies south-west, south-east, north-east and north-west.
pub const CORNER_FROM: [[usize; 4]; 8] = [[0, 1, 2, 3], [3, 0, 1, 2], [2, 3, 0, 1], [1, 2, 3, 0], [1, 0, 3, 2], [2, 1, 0, 3], [3, 2, 1, 0], [0, 3, 2, 1]];

/// What a `.gt` ground type's flags say about matching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroundFlags {
    /// The first flag: a corner of this ground keeps its height when no tile fits exactly.
    pub keeps_height: bool,
    /// The fifth flag: the ground is left out of the key, so any tile's ground fits it.
    pub ignored: bool,
}

impl GroundFlags {
    /// The flags as the client reads them, where a missing fifth flag is off.
    pub fn of(gt: &crate::parsers::text_formats::gt::GtFile) -> Self {
        GroundFlags { keeps_height: gt.bool1, ignored: gt.bool5.unwrap_or(false) }
    }
}

/// What a slot asks of a tile, sides south, east, north, west and corners south-west, south-east, north-east, north-west.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileKey {
    pub edges: [String; 4],
    pub size: [u32; 2],
    pub grounds: [String; 4],
    pub heights: [i32; 4],
    /// Where each side's edge starts and ends along it, in thirds of a tile, the sides taken anticlockwise.
    pub edge_from: [u32; 4],
    pub edge_to: [u32; 4],
}

impl TileKey {
    pub fn of_tile(tile: &TdtHeader) -> Self {
        let mut key = TileKey {
            edges: tile.edges.each_ref().map(|e| e.to_ascii_lowercase()),
            size: tile.size,
            grounds: tile.fit.grounds.each_ref().map(|g| g.to_ascii_lowercase()),
            heights: tile.fit.heights.map(i32::from),
            edge_from: tile.fit.edge_from.map(u32::from),
            edge_to: tile.fit.edge_to.map(u32::from),
        };
        for side in 0..4 {
            let full = key.side_length(side) * 3;
            if key.edges[side].is_empty() {
                key.edge_from[side] = full;
                key.edge_to[side] = full;
            } else if key.edge_to[side] < key.edge_from[side] {
                (key.edge_from[side], key.edge_to[side]) = (key.edge_to[side], key.edge_from[side]);
            }
        }
        key
    }

    pub fn of_slot(slot: &SlotK) -> Self {
        TileKey {
            edges: slot.edges.each_ref().map(|e| e.edge.clone().unwrap_or_default().to_ascii_lowercase()),
            size: [slot.width, slot.height],
            grounds: slot.corners.each_ref().map(|c| c.ground.clone().unwrap_or_default().to_ascii_lowercase()),
            heights: {
                let low = slot.corners.iter().map(|c| c.height).min().unwrap_or(0);
                slot.corners.each_ref().map(|c| c.height - low)
            },
            edge_from: slot.edges.each_ref().map(|e| e.exit),
            edge_to: slot.edges.each_ref().map(|e| e.virtual_exit),
        }
    }

    /// Whether the client leaves this slot to its fill step rather than matching it to a tile: no tag, edges or slope, and one ground all round.
    pub fn is_fill(&self, tag: &str) -> bool {
        tag.is_empty() && self.heights == [0; 4] && self.edges.iter().all(String::is_empty) && self.grounds.iter().all(|g| *g == self.grounds[0])
    }

    fn side_length(&self, side: usize) -> u32 {
        self.size[side % 2]
    }

    /// The key of the tile once it lies in orientation `o`.
    pub fn oriented(&self, o: usize) -> Self {
        let e = EDGE_FROM[o];
        let c = CORNER_FROM[o];
        let mut key = TileKey {
            edges: e.map(|i| self.edges[i].clone()),
            size: if o % 2 == 1 { [self.size[1], self.size[0]] } else { self.size },
            grounds: c.map(|i| self.grounds[i].clone()),
            heights: c.map(|i| self.heights[i]),
            edge_from: e.map(|i| self.edge_from[i]),
            edge_to: e.map(|i| self.edge_to[i]),
        };
        if o >= 4 {
            for side in 0..4 {
                let full = key.side_length(side) * 3;
                let (from, to) = (key.edge_from[side], key.edge_to[side]);
                if from != full {
                    key.edge_from[side] = full - from - 1;
                    if to != full {
                        key.edge_from[side] = full - to - 1;
                        key.edge_to[side] = full - from - 1;
                    }
                }
            }
        }
        key
    }

    /// The key with every ground the client leaves out of matching taken out.
    pub fn without_ignored_grounds(mut self, flags: &dyn Fn(&str) -> Option<GroundFlags>) -> Self {
        for ground in &mut self.grounds {
            if !ground.is_empty() && flags(ground).is_some_and(|f| f.ignored) {
                ground.clear();
            }
        }
        self
    }

    /// The key the client tries when nothing fits exactly: heights dropped at corners whose ground does not keep them, or nothing when no corner changes.
    pub fn loosened(&self, flags: &dyn Fn(&str) -> Option<GroundFlags>) -> Option<Self> {
        let mut key = self.clone();
        for corner in 0..4 {
            if key.heights[corner] != 0 && !key.grounds[corner].is_empty() && flags(&key.grounds[corner]).is_some_and(|f| !f.keeps_height) {
                key.heights[corner] = 0;
            }
        }
        (key != *self).then_some(key)
    }
}

/// A tile set's lines in the order the client indexes them: the client loads each include where it meets it but holds a file's own lines until the file ends, so an include's tiles come first.
pub fn tile_set_entries(path: &str, text: &dyn Fn(&str) -> Option<String>) -> Vec<crate::parsers::text_formats::tst::Entry> {
    fn walk(path: &str, text: &dyn Fn(&str) -> Option<String>, depth: usize, out: &mut Vec<crate::parsers::text_formats::tst::Entry>) {
        let Some(set) = text(path).and_then(|t| crate::parsers::text_formats::tst::parse(&t).ok()) else { return };
        if depth < 16 {
            let here = &path[..path.rfind('/').map_or(0, |i| i + 1)];
            for include in &set.includes {
                let include = if include.contains('/') { include.clone() } else { format!("{here}{include}") };
                walk(&include, text, depth + 1, out);
            }
        }
        out.extend(set.tdt_files);
    }
    let mut out = Vec::new();
    walk(path, text, 0, &mut out);
    out
}

/// The orientation bit of each name a `.tst` line may give after its tile.
pub const ORIENTATION_NAMES: [&str; 8] = ["I", "R90", "R180", "R270", "FI", "FR90", "FR180", "FR270"];

/// The orientations a `.tst` line allows, one bit each, all of them when it names none.
pub fn set_orientations(names: &[String]) -> u8 {
    let mask = names.iter().filter_map(|n| ORIENTATION_NAMES.iter().position(|o| o == n)).fold(0u8, |m, o| m | 1 << o);
    if mask == 0 { 0xff } else { mask }
}

/// The orientations a tile may lie in: its own mask narrows its tile set's unless it is 0 or 255.
pub fn allowed_orientations(tile: Option<u8>, set: u8) -> u8 {
    match tile {
        Some(own @ 1..=254) => set & own,
        _ => set,
    }
}

/// One way a tile may fill a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    /// The tile's place in the list the index was built from.
    pub tile: usize,
    pub orientation: u8,
    pub weight: u32,
}

/// The client's tile index: for each tag and key, the tiles that fit, in the order they were loaded and then by orientation.
#[derive(Default)]
pub struct TileIndex {
    exact: HashMap<(String, TileKey), Vec<Candidate>>,
    /// Keys with the heights cleared at corners whose ground does not keep them.
    loose: HashMap<(String, TileKey), Vec<Candidate>>,
}

impl TileIndex {
    /// The index of `tiles`, each with its tile set weight and orientation mask, in the order the client loads them.
    pub fn build(tiles: &[(&TdtHeader, u32, u8)], flags: &dyn Fn(&str) -> Option<GroundFlags>) -> Self {
        let mut index = TileIndex::default();
        for (i, (tile, weight, set)) in tiles.iter().enumerate() {
            if *weight == 0 || tile.tag == "postunique" {
                continue;
            }
            let key = TileKey::of_tile(tile).without_ignored_grounds(flags);
            let loose: Vec<usize> = (0..4).filter(|&c| key.heights[c] != 0 && !key.grounds[c].is_empty() && flags(&key.grounds[c]).is_some_and(|f| !f.keeps_height)).collect();
            let mask = allowed_orientations(tile.orientations, *set);
            for o in (0..8).filter(|o| mask & 1 << o != 0) {
                let candidate = Candidate { tile: i, orientation: o as u8, weight: *weight };
                let lying = key.oriented(o);
                if !loose.is_empty() {
                    let mut cleared = lying.clone();
                    for &c in &loose {
                        cleared.heights[CORNER_FROM[o].iter().position(|&from| from == c).unwrap()] = 0;
                    }
                    index.loose.entry((tile.tag.clone(), cleared)).or_default().push(candidate);
                }
                index.exact.entry((tile.tag.clone(), lying)).or_default().push(candidate);
            }
        }
        index
    }

    /// The tiles that may fill a slot of `tag` asking for `key`, as the client looks them up: exactly, then by the loose keys, then again with the slot's own loose heights cleared.
    pub fn candidates(&self, tag: &str, key: &TileKey, flags: &dyn Fn(&str) -> Option<GroundFlags>) -> Option<&[Candidate]> {
        let mut key = key.clone().without_ignored_grounds(flags);
        loop {
            let at = (tag.to_string(), key);
            if let Some(found) = self.exact.get(&at).or_else(|| self.loose.get(&at)).filter(|l| !l.is_empty()) {
                return Some(found);
            }
            key = at.1.loosened(flags)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::arm::Slot;
    use std::collections::HashMap;

    fn ground(keeps_height: bool, ignored: bool) -> Option<GroundFlags> {
        Some(GroundFlags { keeps_height, ignored })
    }

    fn tile(edges: [&str; 4], size: [u32; 2], grounds: [&str; 4], heights: [u8; 4]) -> TdtHeader {
        let full = |side: usize| size[side % 2] as u8 * 3;
        TdtHeader {
            version: 14,
            tgts: Vec::new(),
            pieces: Vec::new(),
            per_cell: false,
            step_height: 0,
            cells: Vec::new(),
            cells_unread: None,
            tag: String::new(),
            size,
            edges: edges.map(String::from),
            base: None,
            own: 0,
            fit: crate::parsers::tdt::TileFit { grounds: grounds.map(String::from), heights, edge_from: std::array::from_fn(|s| if edges[s].is_empty() { full(s) } else { 1 }), edge_to: std::array::from_fn(full) },
            orientations: Some(0),
        }
    }

    #[test]
    fn turning_moves_edges_corners_and_size_together() {
        let key = TileKey::of_tile(&tile(["a.et", "", "", "b.et"], [3, 2], ["x.gt", "y.gt", "", ""], [0, 1, 0, 0]));
        let turned = key.oriented(1);
        assert_eq!(turned.edges, ["b.et", "a.et", "", ""]);
        assert_eq!(turned.size, [2, 3]);
        assert_eq!(turned.grounds, ["", "x.gt", "y.gt", ""]);
        assert_eq!(turned.heights, [0, 0, 1, 0]);
        assert_eq!((turned.edge_from, turned.edge_to), ([1, 1, 6, 9], [6, 9, 6, 9]));
    }

    #[test]
    fn mirroring_runs_an_edge_span_the_other_way() {
        let key = TileKey::of_tile(&tile(["a.et", "", "", ""], [3, 2], ["", "", "", ""], [0; 4]));
        let mirrored = key.oriented(4);
        assert_eq!((mirrored.edge_from[0], mirrored.edge_to[0]), (7, 9));
        assert_eq!(mirrored.oriented(4).edge_from[0], 1);
    }

    #[test]
    fn a_tile_set_line_narrows_orientations_only_where_the_tile_allows() {
        assert_eq!(set_orientations(&[]), 0xff);
        assert_eq!(set_orientations(&["I".to_string(), "FR90".to_string()]), 0b0010_0001);
        assert_eq!(allowed_orientations(Some(0), 0b11), 0b11);
        assert_eq!(allowed_orientations(Some(0b110), 0xff), 0b110);
        assert_eq!(allowed_orientations(Some(0xff), 0b1), 0b1);
    }

    #[test]
    fn the_index_lists_tiles_in_load_order_then_by_orientation_and_skips_weight_zero() {
        let flags = |g: &str| match g {
            "trim.gt" => ground(true, true),
            "dune.gt" => ground(false, false),
            _ => ground(true, false),
        };
        let square = tile(["", "", "", ""], [1, 1], ["dune.gt"; 4], [0; 4]);
        let unused = tile(["", "", "", ""], [1, 1], ["dune.gt"; 4], [0; 4]);
        let trimmed = tile(["", "", "", ""], [1, 1], ["dune.gt", "dune.gt", "trim.gt", "dune.gt"], [0; 4]);
        let index = TileIndex::build(&[(&unused, 0, 0xff), (&square, 5, 0b11), (&trimmed, 1, 0xff)], &flags);
        let want = TileKey::of_tile(&square);
        let found = index.candidates("", &want, &flags).unwrap();
        assert_eq!(found.iter().map(|c| (c.tile, c.orientation)).collect::<Vec<_>>(), [(1, 0), (1, 1)]);
        let open = TileKey { grounds: ["dune.gt".into(), "dune.gt".into(), String::new(), "dune.gt".into()], ..want.clone() };
        assert_eq!(index.candidates("", &open, &flags).unwrap()[0].tile, 2);
    }

    #[test]
    fn a_slope_on_a_ground_that_drops_heights_falls_back_to_a_flat_tile() {
        let flags = |g: &str| if g == "dune.gt" { ground(false, false) } else { ground(true, false) };
        let flat = tile(["", "", "", ""], [1, 1], ["dune.gt", "rock.gt", "rock.gt", "rock.gt"], [0; 4]);
        let index = TileIndex::build(&[(&flat, 1, 0xff)], &flags);
        let sloped = TileKey { heights: [1, 0, 0, 0], ..TileKey::of_tile(&flat) };
        let found = index.candidates("", &sloped, &flags).unwrap();
        assert_eq!(found.iter().map(|c| c.orientation).collect::<Vec<_>>(), [0, 7]);
        let rock_slope = TileKey { heights: [0, 1, 0, 0], ..TileKey::of_tile(&flat) };
        assert!(index.candidates("", &rock_slope, &flags).is_none());
    }

    /// `cargo test --release slot_keys_real_data -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn slot_keys_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let one = |p: &str| crate::bundles::extract::find_file_info_by_path(&index, p).and_then(|f| crate::bundles::extract::extract_bundle_file_sync(f, &index, Some(&reader), None));
        let text = |p: &str| one(p).map(|b| crate::parsers::utils::decode_text_lossy(&b));
        let mut folders: Vec<String> = index.files.values().map(|f| f.path.clone()).filter(|p| p.ends_with(".hideout")).map(|p| p[..p.rfind('/').unwrap() + 1].to_string()).collect();
        folders.sort();
        folders.dedup();
        let mut tiles: HashMap<String, Option<TdtHeader>> = HashMap::new();
        let mut grounds: HashMap<String, Option<GroundFlags>> = HashMap::new();
        let (mut keyed, mut found, mut filled) = (0, 0, 0);
        for folder in &folders {
            let Some(tsi) = text(&format!("{folder}master.tsi")).and_then(|t| crate::parsers::text_formats::tsi::parse(&t).ok()) else { continue };
            let setting = |key: &str| tsi.entries.iter().find(|e| e.key.eq_ignore_ascii_case(key)).map(|e| if e.value.contains('/') { e.value.clone() } else { format!("{folder}{}", e.value) });
            let Some(rooms) = setting("RoomSet").and_then(|p| text(&p)).and_then(|t| crate::parsers::text_formats::rs::parse(&t).ok()) else { continue };
            let Some(arm) = rooms.rooms.first().and_then(|r| text(&r.arm_file)).and_then(|t| crate::parsers::arm::parse(&t).ok()) else { continue };
            let entries = crate::level_gen::tiles::tile_set_entries(&setting("TileSet").unwrap(), &|p| text(p));
            let fetch = |p: &str| one(p);
            let loaded: Vec<(TdtHeader, u32, u8)> = entries.iter().filter_map(|e| Some((tiles.entry(e.tdt_file.to_ascii_lowercase()).or_insert_with(|| crate::parsers::tdt::read_tile(&e.tdt_file, &fetch).ok()).clone()?, e.weight.unwrap_or(1), set_orientations(&e.rotations)))).collect();
            let mut named: Vec<String> = loaded.iter().flat_map(|(c, _, _)| c.fit.grounds.clone()).collect();
            for row in &arm.grid {
                for slot in row {
                    if let Slot::K(k) = slot {
                        named.extend(k.corners.iter().filter_map(|c| c.ground.clone()));
                    }
                }
            }
            for g in named.into_iter().filter(|g| !g.is_empty()).map(|g| g.to_ascii_lowercase()) {
                grounds.entry(g.clone()).or_insert_with(|| text(&g).and_then(|t| crate::parsers::text_formats::gt::parse(&t).ok()).map(|g| GroundFlags::of(&g)));
            }
            let flags = |g: &str| grounds.get(g).copied().flatten();
            let refs: Vec<(&TdtHeader, u32, u8)> = loaded.iter().map(|(t, w, m)| (t, *w, *m)).collect();
            let tile_index = TileIndex::build(&refs, &flags);
            for row in &arm.grid {
                for slot in row {
                    let Slot::K(k) = slot else { continue };
                    let tag = k.slot_tag.as_deref().unwrap_or("");
                    let want = TileKey::of_slot(k);
                    if want.is_fill(tag) {
                        filled += 1;
                        continue;
                    }
                    keyed += 1;
                    if tile_index.candidates(tag, &want, &flags).is_some() {
                        found += 1;
                    } else {
                        println!("{folder} tag {tag:?}: no tile for {want:?}");
                    }
                }
            }
        }
        println!("{filled} fill slots; {found} of {keyed} keyed slots have a tile");
        assert_eq!(found, keyed);
    }
}
