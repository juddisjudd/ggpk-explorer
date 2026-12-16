//! Hideouts and tiles in 3D: the room a hideout's tile set names, each slot filled with the tile its tag and size pick, built from the tiles' `.tgm` cells.

use crate::parsers::arm::{ArmFile, Direction, Slot, SlotK};
use crate::parsers::tdt::TdtHeader;
use crate::ui::links;
use crate::ui::mesh_preview::{MeshData, MeshPreview, MeshPreviewState, Turn};
use egui::{Color32, RichText};
use rayon::prelude::*;
use std::collections::HashMap;

/// World units across one tile, and across one `.tgm` cell.
pub const TILE: f32 = crate::parsers::arm::WORLD_UNITS_PER_TILE;

/// A file's bytes, or none where the index lacks it.
pub type Bytes = Option<Vec<u8>>;

/// One file at a time, or many with each bundle read once.
pub struct Files<'a> {
    pub one: &'a dyn Fn(&str) -> Bytes,
    pub many: &'a dyn Fn(&[String]) -> Vec<Bytes>,
}

/// Each placed tile's `.tgm` cells and where they sit in it, by tile.
type Cells = HashMap<usize, Vec<(String, [f32; 2])>>;

pub struct Hideout {
    pub name: String,
    /// The `.arm` room the tiles are placed by; none for a lone tile.
    pub room: Option<String>,
    pub ground: Option<MeshData>,
    /// Each tile drawn, with how many slots it fills.
    pub tiles: Vec<(String, usize)>,
    /// The `.tgt` files a lone tile is drawn from.
    pub graphics: Vec<String>,
    /// What could not be drawn, a sentence each.
    pub left_out: Vec<String>,
}

/// A tile the tile set offers, with its weight for a random pick.
struct Candidate {
    path: String,
    header: TdtHeader,
    weight: u32,
}

/// Where a tile goes: its corner in tiles from the room's south-west corner, and how it lies there.
struct Placement {
    tile: usize,
    at: [i64; 2],
    lie: Lie,
}

/// One of the eight ways a tile can lie in a slot: mirrored east to west or not, then turned clockwise a quarter at a time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Lie {
    mirrored: bool,
    turns: u8,
}

impl Lie {
    const ALL: [Lie; 8] = [
        Lie { mirrored: false, turns: 0 },
        Lie { mirrored: false, turns: 1 },
        Lie { mirrored: false, turns: 2 },
        Lie { mirrored: false, turns: 3 },
        Lie { mirrored: true, turns: 0 },
        Lie { mirrored: true, turns: 1 },
        Lie { mirrored: true, turns: 2 },
        Lie { mirrored: true, turns: 3 },
    ];

    /// A tile's south, east, north and west edges as they face once it lies this way.
    fn edges<T: Copy>(self, [s, e, n, w]: [T; 4]) -> [T; 4] {
        let sides = if self.mirrored { [s, w, n, e] } else { [s, e, n, w] };
        std::array::from_fn(|i| sides[(i + self.turns as usize) % 4])
    }

    /// The width and height a tile of `size` takes up lying this way.
    fn size(self, [w, h]: [u32; 2]) -> [u32; 2] {
        if self.turns % 2 == 1 { [h, w] } else { [w, h] }
    }

    /// The turn and offset taking a point of a tile `w` by `h` world units across to where it lies in its footprint.
    fn transform(self, w: f32, h: f32) -> (Turn, [f32; 2]) {
        let (mut m, mut o, mut across) = (crate::ui::mesh_preview::UNTURNED, [0.0, 0.0], w);
        let mut then = |step: Turn, shift: [f32; 2]| {
            m = [[step[0][0] * m[0][0] + step[0][1] * m[1][0], step[0][0] * m[0][1] + step[0][1] * m[1][1]], [step[1][0] * m[0][0] + step[1][1] * m[1][0], step[1][0] * m[0][1] + step[1][1] * m[1][1]]];
            o = [step[0][0] * o[0] + step[0][1] * o[1] + shift[0], step[1][0] * o[0] + step[1][1] * o[1] + shift[1]];
        };
        if self.mirrored {
            then([[-1.0, 0.0], [0.0, 1.0]], [w, 0.0]);
        }
        let mut up = h;
        for _ in 0..self.turns {
            // A clockwise quarter turn takes the south edge to the west.
            then([[0.0, 1.0], [-1.0, 0.0]], [0.0, across]);
            std::mem::swap(&mut across, &mut up);
        }
        (m, o)
    }
}

impl Hideout {
    /// The hideout whose `.hideout` decoration file is at `path`, built by its folder's `master.tsi`.
    pub fn load(path: &str, files: &Files) -> Self {
        let name = (files.one)(path)
            .map(|b| crate::parsers::utils::decode_text_lossy(&b))
            .and_then(|text| serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}')).ok())
            .and_then(|json| json["hideout_name"].as_str().map(str::to_string))
            .unwrap_or_else(|| file_name(path));
        let folder = &path[..path.rfind('/').map_or(0, |i| i + 1)];
        let mut hideout = Hideout { name, ..Self::empty() };
        match Self::room_and_tiles(folder, files) {
            Ok((room, arm, candidates)) => {
                hideout.room = Some(room);
                let placements = hideout.place(&arm, &candidates);
                hideout.build(&candidates, &placements, files);
            }
            Err(why) => hideout.left_out.push(why),
        }
        hideout
    }

    /// Nothing placed yet, for a note to go in.
    pub fn empty() -> Self {
        Hideout { name: String::new(), room: None, ground: None, tiles: Vec::new(), graphics: Vec::new(), left_out: Vec::new() }
    }

    /// The tile at `path` alone.
    pub fn tile(path: &str, files: &Files) -> Self {
        let mut hideout = Hideout { name: file_name(path), ..Self::empty() };
        match crate::parsers::tdt::read_tile(path, files.one) {
            Ok(header) => {
                hideout.graphics = header.tgts.clone();
                hideout.build(&[Candidate { path: path.to_string(), header, weight: 1 }], &[Placement { tile: 0, at: [0, 0], lie: Lie::default() }], files);
            }
            Err(why) => hideout.left_out.push(format!("The tile cannot be read: {why}.")),
        }
        hideout
    }

    fn room_and_tiles(folder: &str, files: &Files) -> Result<(String, ArmFile, Vec<Candidate>), String> {
        let text = |p: &str| (files.one)(p).map(|b| crate::parsers::utils::decode_text_lossy(&b));
        let master = format!("{folder}master.tsi");
        let tsi = crate::parsers::text_formats::tsi::parse(&text(&master).ok_or("There is no master.tsi beside this file, so its room is unknown.")?).map_err(|e| format!("The master.tsi cannot be read: {e}."))?;
        let setting = |key: &str| tsi.entries.iter().find(|e| e.key.eq_ignore_ascii_case(key)).map(|e| beside(folder, &e.value));
        let room_set = setting("RoomSet").ok_or("The master.tsi names no room set.")?;
        let rooms = crate::parsers::text_formats::rs::parse(&text(&room_set).unwrap_or_default()).map_err(|e| format!("The room set cannot be read: {e}."))?;
        let room = rooms.rooms.first().map(|r| r.arm_file.clone()).ok_or("The room set names no room.")?;
        let arm = crate::parsers::arm::parse(&text(&room).unwrap_or_default()).map_err(|e| format!("The room cannot be read: {e}."))?;
        let tile_set = setting("TileSet").ok_or("The master.tsi names no tile set.")?;
        let mut entries = Vec::new();
        let (mut queue, mut seen) = (vec![tile_set], Vec::new());
        while let Some(set) = queue.pop() {
            if seen.iter().any(|s: &String| s.eq_ignore_ascii_case(&set)) {
                continue;
            }
            let parsed = crate::parsers::text_formats::tst::parse(&text(&set).unwrap_or_default()).map_err(|e| format!("The tile set {set} cannot be read: {e}."))?;
            let here = &set[..set.rfind('/').map_or(0, |i| i + 1)];
            queue.extend(parsed.includes.iter().map(|i| beside(here, i)));
            entries.extend(parsed.tdt_files);
            seen.push(set);
        }
        let paths: Vec<String> = entries.iter().map(|e| e.tdt_file.clone()).collect();
        let read: HashMap<String, Vec<u8>> = paths.iter().cloned().zip((files.many)(&paths)).filter_map(|(p, b)| Some((p.to_ascii_lowercase(), b?))).collect();
        let fetch = |p: &str| read.get(&p.to_ascii_lowercase()).cloned().or_else(|| (files.one)(p));
        let candidates = entries
            .into_iter()
            .filter_map(|e| {
                let header = crate::parsers::tdt::read_tile(&e.tdt_file, &fetch).ok()?;
                Some(Candidate { path: e.tdt_file, header, weight: e.weight.unwrap_or(1).max(1) })
            })
            .collect();
        Ok((room, arm, candidates))
    }

    /// The tile for each of the room's slots and how it lies: one of its tag whose edges match the slot's once turned or mirrored, by weight where several do.
    fn place(&mut self, arm: &ArmFile, candidates: &[Candidate]) -> Vec<Placement> {
        let mut missing = 0;
        let mut placements = Vec::new();
        for (row, slots) in arm.grid.iter().enumerate() {
            for (col, slot) in slots.iter().enumerate() {
                let Slot::K(k) = slot else { continue };
                let tag = k.slot_tag.as_deref().unwrap_or("");
                let want = k.edges.each_ref().map(|e| edge_name(e.edge.as_deref().unwrap_or("")));
                let mut options: Vec<(usize, Lie, usize)> = Vec::new();
                for (i, candidate) in candidates.iter().enumerate().filter(|(_, c)| c.header.tag.eq_ignore_ascii_case(tag)) {
                    // A tile lists its edges in the order a room's slot does.
                    let have = candidate.header.edges.each_ref().map(|e| edge_name(e));
                    for lie in Lie::ALL.into_iter().filter(|lie| lie.size(candidate.header.size) == [k.width, k.height]) {
                        let fit = lie.edges(have.each_ref()).iter().zip(&want).filter(|(a, b)| edges_meet(a, b)).count();
                        options.push((i, lie, fit));
                    }
                }
                // The best fit, which is all four edges unless the tile set has no such tile.
                let best = options.iter().map(|o| o.2).max();
                options.retain(|o| Some(o.2) == best);
                if options.is_empty() {
                    missing += 1;
                    continue;
                }
                let mut fits: Vec<usize> = options.iter().map(|o| o.0).collect();
                fits.dedup();
                let tile = pick(&fits, candidates, col, row);
                let mut lies: Vec<Lie> = options.iter().filter(|o| o.0 == tile).map(|o| o.1).collect();
                // A tile is mirrored only where its edges need it; between turns that fit alike the pick is random, as the game's is.
                if lies.iter().any(|lie| !lie.mirrored) {
                    lies.retain(|lie| !lie.mirrored);
                }
                let lie = lies[(col * 31 + row * 17) % lies.len()];
                placements.push(Placement { tile, at: corner(col, row, k), lie });
            }
        }
        if missing > 0 {
            self.left_out.push(format!("{missing} slots have no tile of their tag and size in the tile set."));
        }
        placements
    }

    /// Reads every placed tile's cells, once each, and joins them into one mesh.
    fn build(&mut self, candidates: &[Candidate], placements: &[Placement], files: &Files) {
        let (cells, meshes) = self.read_cells(candidates, placements, files);
        let parts: Vec<_> = lay(candidates, placements, &cells, &meshes).into_iter().map(|(_, mesh, m, o)| (mesh, m, o)).collect();
        if parts.iter().any(|(mesh, _, _)| mesh.triangle_count() > 0) {
            self.ground = Some(crate::ui::mesh_preview::assemble(&parts));
        } else if !self.tiles.is_empty() {
            self.left_out.push("The tiles placed here hold no ground of their own.".to_string());
        }
    }

    /// The cells of each tile placed, and their meshes by path; notes the tiles that cannot be drawn.
    fn read_cells(&mut self, candidates: &[Candidate], placements: &[Placement], files: &Files) -> (Cells, HashMap<String, MeshData>) {
        let mut uses = vec![0usize; candidates.len()];
        placements.iter().for_each(|p| uses[p.tile] += 1);
        let mut cells = HashMap::new();
        for (i, candidate) in candidates.iter().enumerate().filter(|(i, _)| uses[*i] > 0) {
            match cells_of(&candidate.header, files) {
                Ok(list) => {
                    cells.insert(i, list);
                    self.tiles.push((candidate.path.clone(), uses[i]));
                }
                Err(Unbuilt::Pieces(n)) => self.left_out.push(format!("{} is built from {n} pieces, which are not placed yet.", file_name(&candidate.path))),
                Err(Unbuilt::Unreadable(why)) => self.left_out.push(format!("{} cannot be drawn: {why}.", file_name(&candidate.path))),
            }
        }
        self.tiles.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut paths: Vec<String> = cells.values().flatten().map(|(p, _)| p.clone()).collect();
        paths.sort();
        paths.dedup();
        let mut bytes = (files.many)(&paths);
        // A tile one cell across often keeps that cell under the bare root name, and from version 15 every tile keeps all its cells there, laid out from its south-west corner.
        let bare: Vec<(usize, String)> = bytes.iter().enumerate().filter(|(_, b)| b.is_none()).filter_map(|(i, _)| Some((i, format!("{}.tgm", paths[i].strip_suffix("_c1r1.tgm")?)))).collect();
        let found = (files.many)(&bare.iter().map(|(_, p)| p.clone()).collect::<Vec<_>>());
        let mut whole = std::collections::HashSet::new();
        for ((i, _), b) in bare.into_iter().zip(found) {
            if b.is_some() {
                whole.insert(paths[i].clone());
            }
            bytes[i] = b;
        }
        for (path, at) in cells.values_mut().flatten() {
            if whole.contains(path.as_str()) {
                *at = [0.0, 0.0];
            }
        }
        let meshes: HashMap<String, MeshData> = paths
            .into_par_iter()
            .zip(bytes)
            .filter_map(|(path, bytes)| {
                let model = crate::parsers::model::parse_model(&path, &bytes?).ok()?;
                let mesh = crate::ui::mesh_preview::extract(&model)?;
                Some((path, mesh))
            })
            .collect();
        (cells, meshes)
    }
}

/// Each cell of each placement with the turn and offset that put it in the room, by placement.
fn lay<'a>(candidates: &[Candidate], placements: &[Placement], cells: &Cells, meshes: &'a HashMap<String, MeshData>) -> Vec<(usize, &'a MeshData, Turn, [f32; 3])> {
    let mut parts = Vec::new();
    for (n, placement) in placements.iter().enumerate() {
        let [w, h] = candidates[placement.tile].header.size;
        let (m, o) = placement.lie.transform(w as f32 * TILE, h as f32 * TILE);
        for (path, [x, y]) in cells.get(&placement.tile).into_iter().flatten() {
            if let Some(mesh) = meshes.get(path) {
                let at = [m[0][0] * x + m[0][1] * y + o[0], m[1][0] * x + m[1][1] * y + o[1]];
                parts.push((n, mesh, m, [placement.at[0] as f32 * TILE + at[0], placement.at[1] as f32 * TILE + at[1], 0.0]));
            }
        }
    }
    parts
}

/// An edge type by its file name, so a room and a tile that spell its folder differently still meet.
fn edge_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase()
}

fn edges_meet(a: &str, b: &str) -> bool {
    a == b || a == "wildcard.et" || b == "wildcard.et"
}

enum Unbuilt {
    Pieces(usize),
    Unreadable(String),
}

/// The `.tgm` cells of a tile drawn from one `.tgt`; the cell in column c and row r (both from 1) sits c - 1 tiles east and r tiles south of its north-west corner.
fn cells_of(header: &TdtHeader, files: &Files) -> Result<Vec<(String, [f32; 2])>, Unbuilt> {
    use crate::parsers::text_formats::tgt::{parse, Section};
    let [tgt] = header.tgts.as_slice() else {
        return Err(if header.tgts.is_empty() { Unbuilt::Unreadable("it names no graphics".into()) } else { Unbuilt::Pieces(header.tgts.len()) });
    };
    let text = (files.one)(tgt).map(|b| crate::parsers::utils::decode_text_lossy(&b)).ok_or_else(|| Unbuilt::Unreadable(format!("{tgt} is not in the index")))?;
    match parse(&text).map_err(|e| Unbuilt::Unreadable(format!("{tgt} cannot be read: {e}")))?.section {
        Section::V1(v1) => Ok(vec![(v1.tile_mesh, [0.0, 0.0])]),
        Section::V3(v3) => {
            let [w, h] = v3.size;
            Ok((1..=h).flat_map(|r| (1..=w).map(move |c| (c, r))).map(|(c, r)| (format!("{}_c{c}r{r}.tgm", v3.tile_mesh_root), [(c - 1) as f32 * TILE, (h - r) as f32 * TILE])).collect())
        }
    }
}

/// The south-west corner of a slot's footprint; the grid lists a slot at the corner its `origin` names.
fn corner(col: usize, row: usize, k: &SlotK) -> [i64; 2] {
    let (w, h) = (k.width as i64 - 1, k.height as i64 - 1);
    let (east, north) = match k.origin {
        Direction::NE => (true, true),
        Direction::SE => (true, false),
        Direction::NW => (false, true),
        _ => (false, false),
    };
    [col as i64 - if east { w } else { 0 }, row as i64 - if north { h } else { 0 }]
}

/// One of several tiles the slot may take, by weight, the same for a slot every time.
fn pick(fits: &[usize], candidates: &[Candidate], col: usize, row: usize) -> usize {
    let total: u64 = fits.iter().map(|&i| candidates[i].weight as u64).sum();
    let mut roll = ((col as u64).wrapping_mul(73_856_093) ^ (row as u64).wrapping_mul(19_349_663)) % total.max(1);
    for &i in fits {
        let weight = candidates[i].weight as u64;
        if roll < weight {
            return i;
        }
        roll -= weight;
    }
    fits[0]
}

fn beside(folder: &str, file: &str) -> String {
    if file.contains('/') { file.to_string() } else { format!("{folder}{file}") }
}

fn counted(n: usize, thing: &str) -> String {
    format!("{n} {thing}{}", if n == 1 { "" } else { "s" })
}

fn file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

pub struct HideoutViewer;

impl HideoutViewer {
    /// The ground in the 3D preview beside what was placed and left out; returns a clicked file.
    pub fn show(ui: &mut egui::Ui, id: u64, hideout: &Hideout, preview: &mut MeshPreviewState, materials: &crate::ui::mesh_preview::Materials, wanted: &mut Vec<String>) -> Option<String> {
        let mut opened = None;
        egui::SidePanel::left(egui::Id::new(("hideout_details", id))).resizable(true).default_width(300.0).show_inside(ui, |ui| {
            egui::ScrollArea::vertical().id_salt(("hideout_details_scroll", id)).show(ui, |ui| Self::details(ui, id, hideout, &mut opened));
        });
        match &hideout.ground {
            Some(ground) => MeshPreview::show(ui, id, ground, preview, materials, wanted),
            None => {
                ui.add_space(8.0);
                ui.label(RichText::new("Nothing to draw.").weak());
            }
        }
        opened
    }

    fn details(ui: &mut egui::Ui, id: u64, hideout: &Hideout, opened: &mut Option<String>) {
        ui.strong(&hideout.name);
        if let Some(room) = &hideout.room {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Room").weak());
                links::labelled_link(ui, &file_name(room), room, opened);
            });
        }
        for path in &hideout.graphics {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Graphics").weak());
                links::labelled_link(ui, &file_name(path), path, opened);
            });
        }
        ui.add_space(6.0);
        if hideout.room.is_some() {
            let placed: usize = hideout.tiles.iter().map(|(_, n)| n).sum();
            egui::CollapsingHeader::new(format!("{} in {}", counted(hideout.tiles.len(), "tile"), counted(placed, "slot"))).id_salt(("hideout_tiles", id)).default_open(hideout.tiles.len() <= 8).show(ui, |ui| {
                for (path, uses) in &hideout.tiles {
                    ui.horizontal(|ui| {
                        ui.add_sized([32.0, 16.0], egui::Label::new(RichText::new(format!("{uses}×")).weak().small()));
                        links::labelled_link(ui, &file_name(path), path, opened);
                    });
                }
            });
        }
        if !hideout.left_out.is_empty() {
            ui.add_space(6.0);
            ui.strong("Left out");
            for line in &hideout.left_out {
                ui.label(RichText::new(line).small().color(Color32::from_rgb(245, 158, 11)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::arm::{Corner, Edge};

    fn slot(width: u32, height: u32, origin: Direction) -> SlotK {
        let edge = |direction| Edge { direction, edge: None, exit: 0, virtual_exit: 0 };
        let corner = |direction| Corner { direction, ground: None, height: 0 };
        SlotK {
            width,
            height,
            edges: [edge(Direction::S), edge(Direction::E), edge(Direction::N), edge(Direction::W)],
            corners: [corner(Direction::SW), corner(Direction::SE), corner(Direction::NE), corner(Direction::NW)],
            slot_tag: None,
            origin,
        }
    }

    #[test]
    fn a_slot_is_listed_at_the_corner_its_origin_names() {
        assert_eq!(corner(2, 2, &slot(39, 33, Direction::SW)), [2, 2]);
        assert_eq!(corner(1, 1, &slot(3, 3, Direction::NE)), [-1, -1]);
        assert_eq!(corner(41, 1, &slot(3, 3, Direction::NW)), [41, -1]);
        assert_eq!(corner(1, 2, &slot(3, 3, Direction::SE)), [-1, 2]);
    }

    #[test]
    fn a_random_pick_follows_the_weights_and_stays_put() {
        let tile = |weight| Candidate { path: String::new(), header: TdtHeader { version: 14, tgts: Vec::new(), tag: String::new(), size: [3, 3], edges: Default::default(), base: None }, weight };
        let candidates = [tile(1), tile(0), tile(3)];
        let fits = [0, 2];
        let picks: Vec<usize> = (0..400).map(|i| pick(&fits, &candidates, i % 20, i / 20)).collect();
        let heavy = picks.iter().filter(|&&p| p == 2).count();
        assert!(heavy > 200 && heavy < 400, "{heavy}");
        assert_eq!(pick(&fits, &candidates, 5, 7), pick(&fits, &candidates, 5, 7));
    }

    #[test]
    fn a_tile_lies_with_each_edge_where_its_turn_says() {
        let (w, h) = (3.0 * TILE, 2.0 * TILE);
        // The middle of the tile's south, east, north and west edges.
        let middles = [[w / 2.0, 0.0], [w, h / 2.0], [w / 2.0, h], [0.0, h / 2.0]];
        for lie in Lie::ALL {
            let (m, o) = lie.transform(w, h);
            let [across, up] = lie.size([3, 2]).map(|n| n as f32 * TILE);
            let side = |[x, y]: [f32; 2]| {
                let p = [m[0][0] * x + m[0][1] * y + o[0], m[1][0] * x + m[1][1] * y + o[1]];
                [p[1].abs() < 0.01, (p[0] - across).abs() < 0.01, (p[1] - up).abs() < 0.01, p[0].abs() < 0.01].iter().position(|on| *on).unwrap()
            };
            let faces = lie.edges(["s", "e", "n", "w"]);
            for (edge, middle) in ["s", "e", "n", "w"].into_iter().zip(middles) {
                assert_eq!(faces[side(middle)], edge, "{lie:?}");
            }
            assert_eq!(m[0][0] * m[1][1] - m[0][1] * m[1][0] < 0.0, lie.mirrored, "{lie:?}");
        }
    }

    /// `cargo test --release hideouts_real_data -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn hideouts_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let one = |p: &str| crate::bundles::extract::find_file_info_by_path(&index, p).and_then(|f| crate::bundles::extract::extract_bundle_file_sync(f, &index, Some(&reader), None));
        let many = |paths: &[String]| crate::bundles::extract::extract_many(paths, &index, Some(&reader), None);
        let files = Files { one: &one, many: &many };
        let mut paths: Vec<String> = index.files.values().map(|f| f.path.clone()).filter(|p| p.ends_with(".hideout")).collect();
        paths.sort();
        let (mut drawn, mut triangles) = (0, 0);
        for path in &paths {
            let started = std::time::Instant::now();
            let hideout = Hideout::load(path, &files);
            let tris = hideout.ground.as_ref().map_or(0, |g| g.triangle_count());
            if tris > 0 {
                drawn += 1;
                triangles += tris;
                let ground = hideout.ground.as_ref().unwrap();
                assert!(ground.positions.iter().all(|p| p.iter().all(|v| v.is_finite())));
            }
            let slots: usize = hideout.tiles.iter().map(|(_, n)| n).sum();
            println!("{:<34} {:>4} slots {:>9} tris {:>6} ms  {}", hideout.name, slots, tris, started.elapsed().as_millis(), hideout.left_out.join(" "));
        }
        println!("{} of {} hideouts draw ground, {} triangles in all", drawn, paths.len(), triangles);
        assert!(drawn * 10 >= paths.len() * 9, "{drawn} of {}", paths.len());
    }
}
