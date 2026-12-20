//! Hideouts and tiles in 3D: the room a hideout's tile set names, each slot filled with the tile its tag and size pick, built from the tiles' `.tgm` cells, with the room's objects standing on them.

use crate::level_gen::fill::{FillCell, FillGrid, FillGround, FillLists, FillTile};
use crate::level_gen::pieces::{self, Drawn, NOTHING};
use crate::level_gen::rng::Rng;
use crate::level_gen::tiles::{set_orientations, GroundFlags, TileIndex, TileKey};
use crate::parsers::arm::{ArmFile, Direction, Slot, SlotK};
use crate::parsers::model::pose::Skeleton;
use crate::parsers::tdt::TdtHeader;
use crate::ui::effects::look::Look as EffectLook;
use crate::ui::effects::placed::{Placed, Player, Spot, Still};
use crate::ui::effects::{Effects, ParticleMesh};
use crate::ui::links;
use crate::parsers::object_dsl::ObjectFile;
use crate::ui::mesh_preview::{ColourTable, CubeMap, Lighting, MeshData, MeshPreview, MeshPreviewState, MeshTexture, Part, PointLight, ScreenFog, Turn};
use egui::{Color32, RichText};
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;

/// World units across one tile, and across one `.tgm` cell.
pub const TILE: f32 = crate::parsers::arm::WORLD_UNITS_PER_TILE;
/// The steps a room places objects in across one tile.
const STEPS: f32 = crate::parsers::arm::SUBTILES_PER_TILE;

/// A file's bytes, or none where the index lacks it.
pub type Bytes = Option<Vec<u8>>;

/// One file at a time, or many with each bundle read once.
pub struct Files<'a> {
    pub one: &'a (dyn Fn(&str) -> Bytes + Sync),
    pub many: &'a (dyn Fn(&[String]) -> Vec<Bytes> + Sync),
}

/// Each placed tile's `.tgm` cells and where they sit in it, by tile.
type Cells = HashMap<usize, Vec<(String, [f32; 2])>>;

/// A mesh a tile is drawn with: one of its `.tgm` files where it is one piece, or what one of its own cells draws where each cell names its piece.
#[derive(Clone, PartialEq, Eq, Hash)]
enum MeshKey {
    File(usize, String),
    Cell(usize, [u8; 2]),
}

pub struct Hideout {
    pub name: String,
    /// The `.arm` room the tiles are placed by; none for a lone tile.
    pub room: Option<String>,
    /// The tiles and the objects standing on them, as one mesh.
    pub scene: Option<MeshData>,
    /// Each tile drawn, with how many slots it fills.
    pub tiles: Vec<(String, usize)>,
    /// Each object drawn, with how many times.
    pub objects: Vec<(String, usize)>,
    /// What the objects play and the shapes of theirs that draw as effects, which only the graphics card draws.
    pub effects: Option<Placed>,
    /// The objects whose meshes move with their clips, which only the graphics card bends.
    pub movers: Option<Movers>,
    /// The `.tgt` files a lone tile is drawn from.
    pub graphics: Vec<String>,
    /// What could not be drawn, a sentence each.
    pub left_out: Vec<String>,
    /// The `.env` an area is lit by, and the light read from it.
    pub env: Option<String>,
    pub lighting: Option<Arc<Lighting>>,
    /// The point lights the objects stand with, which light the area when it has a `.env`.
    pub lights: usize,
    /// The quest flags the objects were drawn for, as a player holding them would see them.
    pub held: Vec<String>,
    /// The quest flags that show or hide its objects, in the order its objects name them.
    pub story_flags: Vec<String>,
    /// Each tile material's path as the game's files write it, by its key; the client names a material's shaders by the path as written.
    pub written: HashMap<String, String>,
}

/// A tile the tile set offers, with its weight for a random pick.
struct Candidate {
    path: String,
    header: TdtHeader,
    weight: u32,
    /// The orientations its tile set line allows, one bit each.
    orientations: u8,
}

/// What the room's generator files name: the room, the tiles it may take and the grounds they stand on.
struct Plan {
    room: String,
    arm: ArmFile,
    candidates: Vec<Candidate>,
    /// How many of the candidates come from the tile set; the rest come only from the fill list.
    tile_set: usize,
    grounds: HashMap<String, FillGround>,
    fill: Option<FillLists>,
    looks: Looks,
}

/// The materials a room's tiles are drawn with beyond what each tile names.
#[derive(Default)]
struct Looks {
    /// A ground's material by the ground's name, from the `.mtd`.
    grounds: HashMap<String, String>,
    /// The material of a ground the `.mtd` names no group for.
    default_ground: Option<String>,
    /// The `.tmo`'s replacements, by the material key they replace.
    overrides: HashMap<String, String>,
}

impl Looks {
    /// What a `master.tsi`'s materials list and tile material overrides say, given its settings by key.
    fn of_master(setting: &dyn Fn(&str) -> Option<String>, text: &dyn Fn(&str) -> Option<String>) -> Self {
        let mtd = setting("MaterialsList").and_then(|p| text(&p)).and_then(|t| crate::parsers::text_formats::mtd::parse(&t).ok());
        let tmo = setting("TileMaterialOverrides").and_then(|p| text(&p)).and_then(|t| crate::parsers::text_formats::tmo::parse(&t).ok());
        Looks::read(mtd, tmo)
    }

    fn read(mtd: Option<crate::parsers::text_formats::mtd::MtdFile>, tmo: Option<crate::parsers::text_formats::tmo::TmoFile>) -> Self {
        let mut looks = Looks::default();
        for group in mtd.into_iter().flat_map(|m| m.groups) {
            let Some(first) = group.entries.first() else { continue };
            match group.name {
                Some(name) => {
                    looks.grounds.entry(name).or_insert_with(|| first.mat_file.clone());
                }
                None if looks.default_ground.is_none() => looks.default_ground = Some(first.mat_file.clone()),
                None => {}
            }
        }
        for o in tmo.into_iter().flat_map(|t| t.overrides) {
            if let Some(key) = crate::ui::mesh_preview::material_key(&o.from) {
                looks.overrides.insert(key, o.to);
            }
        }
        looks
    }

    /// The key a tile's material is drawn under once the room's replacement is applied.
    fn key(&self, material: &str) -> Option<String> {
        let key = crate::ui::mesh_preview::material_key(material)?;
        match self.overrides.get(&key) {
            Some(to) => crate::ui::mesh_preview::material_key(to),
            None => Some(key),
        }
    }
}

/// Where a tile goes: its corner in tiles from the room's south-west corner, and how it lies there.
struct Placement {
    tile: usize,
    at: [i64; 2],
    lie: Lie,
    /// How far the cell the tile is placed at is raised, in 32nds of a tile.
    height: i16,
}

/// One of the eight ways a tile can lie in a slot: mirrored east to west or not, then turned clockwise a quarter at a time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Lie {
    mirrored: bool,
    turns: u8,
}

impl Lie {
    /// How a tile lies in the client's orientation `o`: 0 to 3 turn it a quarter anticlockwise each, 4 to 7 mirror it first.
    fn of_orientation(o: u8) -> Lie {
        Lie { mirrored: o >= 4, turns: (4 - o % 4) % 4 }
    }

    /// The client's orientation for lying this way.
    fn orientation(self) -> u8 {
        (if self.mirrored { 4 } else { 0 }) + (4 - self.turns % 4) % 4
    }

    #[cfg(test)]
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
    #[cfg(test)]
    fn edges<T: Copy>(self, [s, e, n, w]: [T; 4]) -> [T; 4] {
        let sides = if self.mirrored { [s, w, n, e] } else { [s, e, n, w] };
        std::array::from_fn(|i| sides[(i + self.turns as usize) % 4])
    }

    /// The width and height a tile of `size` takes up lying this way.
    #[cfg(test)]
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
        match Self::plan(&format!("{folder}master.tsi"), files, Room::First) {
            Ok(plan) => hideout.lay_out(&plan, files),
            Err(why) => hideout.left_out.push(why),
        }
        hideout
    }

    /// The area whose room graph is at `graph`, named `name`, when the graph holds one room; `seeded` for an area outside a hideout, whose tiles the game draws at random.
    pub fn area(name: &str, graph: &str, env: &str, seeded: bool, held: &[String], files: &Files) -> Self {
        let mut hideout = Hideout { name: name.to_string(), held: held.to_vec(), ..Self::empty() };
        if !env.is_empty() {
            hideout.env = Some(env.to_string());
            match Self::lighting(env, files, None) {
                Ok((lighting, note)) => {
                    hideout.lighting = Some(Arc::new(lighting));
                    hideout.left_out.extend(note);
                }
                Err(why) => hideout.left_out.push(why),
            }
        }
        let text = (files.one)(graph).map(|b| crate::parsers::utils::decode_text_lossy(&b)).unwrap_or_default();
        let built = crate::parsers::level::parse_dgr(&text).map_err(|e| format!("The room graph cannot be read: {e}.")).and_then(|g| match g.nodes.as_slice() {
            [node] => Self::plan(&g.master, files, Room::Tagged(&node.name)),
            nodes => Err(format!("This area is built from {} rooms, and placing rooms is not ported yet.", nodes.len())),
        });
        match built {
            Ok(plan) => {
                hideout.lay_out(&plan, files);
                if seeded {
                    hideout.left_out.push(SEEDED.to_string());
                }
            }
            Err(why) => hideout.left_out.push(why),
        }
        hideout
    }

    /// The area as the client's own generator laid it out, lit by its `.env`, its tiles drawn with the materials its room graph's `master.tsi` names.
    pub fn generated(name: &str, layout: &crate::level_gen::client::Layout, graph: &str, env: &str, held: &[String], files: &Files) -> Self {
        let mut hideout = Hideout { name: name.to_string(), held: held.to_vec(), ..Self::empty() };
        if !env.is_empty() {
            hideout.env = Some(env.to_string());
            match Self::lighting(env, files, Some(&layout.heights)) {
                Ok((lighting, note)) => {
                    hideout.lighting = Some(Arc::new(lighting));
                    hideout.left_out.extend(note);
                }
                Err(why) => hideout.left_out.push(why),
            }
        }
        let text = |p: &str| (files.one)(p).map(|b| crate::parsers::utils::decode_text_lossy(&b));
        let master = text(graph).and_then(|t| crate::parsers::level::parse_dgr(&t).ok()).map(|g| g.master);
        let tsi = master.as_deref().and_then(text).and_then(|t| crate::parsers::text_formats::tsi::parse(&t).ok());
        let looks = match (&master, &tsi) {
            (Some(master), Some(tsi)) => {
                let folder = &master[..master.rfind('/').map_or(0, |i| i + 1)];
                let setting = |key: &str| tsi.entries.iter().find(|e| e.key.eq_ignore_ascii_case(key)).map(|e| beside(folder, &e.value));
                Looks::of_master(&setting, &text)
            }
            _ => {
                hideout.left_out.push("The room graph's master.tsi cannot be read, so the ground is drawn without the area's materials.".to_string());
                Looks::default()
            }
        };
        let mut paths: Vec<String> = layout.tiles.iter().map(|t| t.path.clone()).collect();
        paths.sort_by_key(|p| p.to_ascii_lowercase());
        paths.dedup_by_key(|p| p.to_ascii_lowercase());
        let read: HashMap<String, Vec<u8>> = paths.iter().cloned().zip((files.many)(&paths)).filter_map(|(p, b)| Some((p.to_ascii_lowercase(), b?))).collect();
        let fetch = |p: &str| read.get(&p.to_ascii_lowercase()).cloned().or_else(|| (files.one)(p));
        let mut candidates = Vec::new();
        let mut by_path = HashMap::new();
        for path in paths {
            match crate::parsers::tdt::read_tile(&path, &fetch) {
                Ok(header) => {
                    by_path.insert(path.to_ascii_lowercase(), candidates.len());
                    candidates.push(Candidate { path, header, weight: 1, orientations: 0xff });
                }
                Err(why) => hideout.left_out.push(format!("{} cannot be read: {why}.", file_name(&path))),
            }
        }
        let placements: Vec<Placement> = layout
            .tiles
            .iter()
            .filter_map(|t| Some(Placement { tile: *by_path.get(&t.path.to_ascii_lowercase())?, at: t.at.map(i64::from), lie: Lie::of_orientation(t.orientation), height: t.height }))
            .collect();
        let grounds = read_grounds(candidates.iter().flat_map(|c| c.header.fit.grounds.clone()).collect(), files);
        hideout.build(&candidates, &placements, &Prop::of_layout(layout), files, &looks, &grounds);
        hideout
    }

    /// The room at `path` laid out with the `master.tsi` beside it or one folder up, as for a town.
    pub fn room(path: &str, files: &Files) -> Self {
        let mut hideout = Hideout { name: file_name(path), ..Self::empty() };
        let folder = &path[..path.rfind('/').map_or(0, |i| i + 1)];
        let parent = folder.trim_end_matches('/').rfind('/').map_or("", |i| &folder[..i + 1]);
        let master = [folder, parent].into_iter().find(|f| (files.one)(&format!("{f}master.tsi")).is_some());
        match master.ok_or_else(|| "There is no master.tsi beside this room or one folder up, so its tiles are unknown.".to_string()).and_then(|f| Self::plan(&format!("{f}master.tsi"), files, Room::At(path))) {
            Ok(plan) => {
                hideout.lay_out(&plan, files);
                hideout.left_out.push(SEEDED.to_string());
            }
            Err(why) => hideout.left_out.push(why),
        }
        hideout
    }

    fn lay_out(&mut self, plan: &Plan, files: &Files) {
        self.room = Some(plan.room.clone());
        let placements = self.place(plan);
        self.build(&plan.candidates, &placements, &Prop::of_room(&plan.arm), files, &plan.looks, &plan.grounds);
    }

    /// Nothing placed yet, for a note to go in.
    pub fn empty() -> Self {
        Hideout { name: String::new(), room: None, scene: None, tiles: Vec::new(), objects: Vec::new(), effects: None, movers: None, graphics: Vec::new(), left_out: Vec::new(), env: None, lighting: None, lights: 0, held: Vec::new(), story_flags: Vec::new(), written: HashMap::new() }
    }

    /// The sun and sky the `.env` at `path` sets, with its cubemaps read, and a note when one of them cannot be.
    fn lighting(path: &str, files: &Files, heights: Option<&crate::level_gen::client::HeightMap>) -> Result<(Lighting, Option<String>), String> {
        let bytes = (files.one)(path).ok_or_else(|| format!("{} is not in the index, so the area is lit by the studio light.", file_name(path)))?;
        let env = crate::parsers::env::parse(&crate::parsers::utils::decode_text_lossy(&bytes)).map_err(|e| format!("{} cannot be read ({e}), so the area is lit by the studio light.", file_name(path)))?;
        let cube = |path: &Option<String>, largest: usize| path.as_ref().map(|p| (files.one)(p).ok_or_else(|| "not in the index".to_string()).and_then(|b| CubeMap::from_dds(&b, largest)));
        let (diffuse, specular) = (cube(&env.diffuse_cube, 64), cube(&env.specular_cube, 256));
        let table = env.colour_table.as_ref().map(|p| (files.one)(p).ok_or_else(|| "not in the index".to_string()).and_then(|b| ColourTable::from_dds(&b)));
        let noise = (files.one)(crate::parsers::env::NOISE_TEXTURE).ok_or_else(|| "not in the index".to_string()).and_then(|b| MeshTexture::from_dds(&b));
        let fog = match (&env.fog_object, &noise) {
            (None, _) => Ok(None),
            (Some(_), Err(_)) => Err("The area's fog is left out: it is read from the game's noise texture, which cannot be.".to_string()),
            (Some(object), Ok(_)) => screen_fog(object, heights, files).map(Some),
        };
        let notes: Vec<String> = [
            [&diffuse, &specular].iter().any(|c| matches!(c, Some(Err(_)))).then(|| format!("A sky cubemap {} names cannot be read, so the area is lit without it.", file_name(path))),
            matches!(table, Some(Err(_))).then(|| format!("The colour table {} names cannot be read, so the picture is not graded as the game grades it.", file_name(path))),
            noise.is_err().then(|| format!("The game's noise texture {} cannot be read, so the sun casts no cloud shadows.", file_name(crate::parsers::env::NOISE_TEXTURE))),
            fog.as_ref().err().cloned(),
        ]
        .into_iter()
        .flatten()
        .collect();
        let note = (!notes.is_empty()).then(|| notes.join(" "));
        Ok((Lighting { env, diffuse: diffuse.and_then(Result::ok), specular: specular.and_then(Result::ok), colour_table: table.and_then(Result::ok), lights: Vec::new(), noise: noise.ok(), fog: fog.ok().flatten(), game: std::sync::OnceLock::new() }, note))
    }

    /// The tile at `path` alone.
    pub fn tile(path: &str, files: &Files) -> Self {
        let mut hideout = Hideout { name: file_name(path), ..Self::empty() };
        match crate::parsers::tdt::read_tile(path, files.one) {
            Ok(header) => {
                hideout.graphics = if header.per_cell { header.pieces.iter().filter(|p| !p.is_empty()).cloned().collect() } else { header.tgts.clone() };
                hideout.build(&[Candidate { path: path.to_string(), header, weight: 1, orientations: 0xff }], &[Placement { tile: 0, at: [0, 0], lie: Lie::default(), height: 0 }], &[], files, &Looks::default(), &HashMap::new());
            }
            Err(why) => hideout.left_out.push(format!("The tile cannot be read: {why}.")),
        }
        hideout
    }

    fn plan(master: &str, files: &Files, room: Room) -> Result<Plan, String> {
        let text = |p: &str| (files.one)(p).map(|b| crate::parsers::utils::decode_text_lossy(&b));
        let folder = &master[..master.rfind('/').map_or(0, |i| i + 1)];
        let tsi = crate::parsers::text_formats::tsi::parse(&text(master).ok_or_else(|| format!("{} is not in the index, so the room is unknown.", file_name(master)))?).map_err(|e| format!("{} cannot be read: {e}.", file_name(master)))?;
        let setting = |key: &str| tsi.entries.iter().find(|e| e.key.eq_ignore_ascii_case(key)).map(|e| beside(folder, &e.value));
        let room_set = setting("RoomSet").ok_or("The master.tsi names no room set.")?;
        let rooms = crate::parsers::text_formats::rs::parse(&text(&room_set).unwrap_or_default()).map_err(|e| format!("The room set cannot be read: {e}."))?;
        let first = || rooms.rooms.first().map(|r| r.arm_file.clone()).ok_or("The room set names no room.".to_string());
        let read = |path: &str| crate::parsers::arm::parse(&text(path).unwrap_or_default()).map_err(|e| format!("The room cannot be read: {e}."));
        let (room, arm) = match room {
            Room::At(path) => (path.to_string(), read(path)?),
            Room::First => {
                let path = first()?;
                let arm = read(&path)?;
                (path, arm)
            }
            // A graph's node names its room by the tag the room's `.arm` carries.
            Room::Tagged(tag) => {
                let paths: Vec<String> = rooms.rooms.iter().map(|r| r.arm_file.clone()).collect();
                let tagged = paths.iter().zip((files.many)(&paths)).find_map(|(path, bytes)| {
                    let arm = crate::parsers::arm::parse(&crate::parsers::utils::decode_text_lossy(&bytes?)).ok()?;
                    arm.tag.eq_ignore_ascii_case(tag).then(|| (path.clone(), arm))
                });
                match tagged {
                    Some(found) => found,
                    None => {
                        let path = first()?;
                        let arm = read(&path)?;
                        (path, arm)
                    }
                }
            }
        };
        let tile_set = setting("TileSet").ok_or("The master.tsi names no tile set.")?;
        let entries = crate::level_gen::tiles::tile_set_entries(&tile_set, &text);
        if entries.is_empty() {
            return Err(format!("The tile set {tile_set} lists no tiles."));
        }
        let gft = setting("FillTiles").and_then(|p| text(&p)).and_then(|t| crate::parsers::text_formats::gft::parse(&t).ok());
        let fill_paths: Vec<String> = gft.iter().flat_map(|g| g.sections.iter().flat_map(|s| s.files.iter())).map(|f| f.path.clone()).filter(|p| p.to_ascii_lowercase().ends_with(".tdt")).collect();
        let mut paths: Vec<String> = entries.iter().map(|e| e.tdt_file.clone()).chain(fill_paths.iter().cloned()).collect();
        paths.sort_by_key(|p| p.to_ascii_lowercase());
        paths.dedup_by_key(|p| p.to_ascii_lowercase());
        let read: HashMap<String, Vec<u8>> = paths.iter().cloned().zip((files.many)(&paths)).filter_map(|(p, b)| Some((p.to_ascii_lowercase(), b?))).collect();
        let fetch = |p: &str| read.get(&p.to_ascii_lowercase()).cloned().or_else(|| (files.one)(p));
        let mut candidates = entries
            .into_iter()
            .filter_map(|e| {
                let header = crate::parsers::tdt::read_tile(&e.tdt_file, &fetch).ok()?;
                Some(Candidate { orientations: set_orientations(&e.rotations), path: e.tdt_file, header, weight: e.weight.unwrap_or(1) })
            })
            .collect::<Vec<_>>();
        let tile_set_len = candidates.len();
        let mut by_path: HashMap<String, usize> = HashMap::new();
        for (i, c) in candidates.iter().enumerate() {
            by_path.entry(c.path.to_ascii_lowercase()).or_insert(i);
        }
        for path in fill_paths {
            if by_path.contains_key(&path.to_ascii_lowercase()) {
                continue;
            }
            if let Ok(header) = crate::parsers::tdt::read_tile(&path, &fetch) {
                by_path.insert(path.to_ascii_lowercase(), candidates.len());
                candidates.push(Candidate { path, header, weight: 1, orientations: 0xff });
            }
        }
        let fill = gft.map(|g| FillLists::of(&g, |p| by_path.get(&p.to_ascii_lowercase()).copied()));
        let looks = Looks::of_master(&setting, &text);
        let mut named: Vec<String> = candidates.iter().flat_map(|c: &Candidate| c.header.fit.grounds.clone()).collect();
        named.extend(arm.grid.iter().flatten().filter_map(|slot| if let Slot::K(k) = slot { Some(k) } else { None }).flat_map(|k| k.corners.iter().filter_map(|c| c.ground.clone())));
        let grounds = read_grounds(named, files);
        Ok(Plan { room, arm, candidates, tile_set: tile_set_len, grounds, fill, looks })
    }

    /// The tile for each of the room's slots and how it lies. A slot the client matches by key takes the first tile its index lists, since a hideout draws no random numbers; the cells of a plain slot go to the fill step, which in a hideout takes the first tile of the cell's ground list that fits.
    fn place(&mut self, plan: &Plan) -> Vec<Placement> {
        let flags = |g: &str| plan.grounds.get(g).map(|g| g.flags);
        let loaded: Vec<(&TdtHeader, u32, u8)> = plan.candidates[..plan.tile_set].iter().map(|c| (&c.header, c.weight, c.orientations)).collect();
        let index = TileIndex::build(&loaded, &flags);
        let width = plan.arm.grid.iter().map(Vec::len).max().unwrap_or(0) as i64;
        // Slots and fill tiles both reach one cell past each side of the room.
        let origin = [-1, -1];
        let size = [width + 2, plan.arm.grid.len() as i64 + 2];
        let cell_count = (size[0] * size[1]) as usize;
        let at_cell = |[x, y]: [i64; 2]| {
            let (x, y) = (x - origin[0], y - origin[1]);
            (x >= 0 && y >= 0 && x < size[0] && y < size[1]).then(|| (y * size[0] + x) as usize)
        };
        let (mut covered, mut closed) = (vec![None; cell_count], vec![false; cell_count]);
        let (mut fill_cells, mut fill_grounds) = (Vec::new(), HashMap::new());
        let mut missing = 0;
        let mut placements = Vec::new();
        for (row, slots) in plan.arm.grid.iter().enumerate() {
            for (col, slot) in slots.iter().enumerate() {
                let k = match slot {
                    Slot::K(k) => k,
                    Slot::N => continue,
                    _ => {
                        if let Some(i) = at_cell([col as i64, row as i64]) {
                            closed[i] = true;
                        }
                        continue;
                    }
                };
                let at = corner(col, row, k);
                let cells = (0..k.height as i64).flat_map(|j| (0..k.width as i64).map(move |i| [at[0] + i, at[1] + j]));
                let tag = k.slot_tag.as_deref().unwrap_or("");
                let key = TileKey::of_slot(k);
                if key.is_fill(tag) {
                    for cell in cells {
                        fill_cells.push(FillCell { at: cell, ground: key.grounds[0].clone() });
                        fill_grounds.insert(cell, key.grounds[0].clone());
                    }
                    continue;
                }
                let found = index.candidates(tag, &key, &flags).and_then(|found| found.first().copied());
                for i in cells.filter_map(at_cell) {
                    covered[i] = found.map(|f| f.tile);
                    closed[i] = found.is_none();
                }
                match found {
                    Some(first) => placements.push(Placement { tile: first.tile, at, lie: Lie::of_orientation(first.orientation), height: 0 }),
                    None => missing += 1,
                }
            }
        }
        if missing > 0 {
            self.left_out.push(format!("{missing} slots have no tile that fits them in the tile set."));
        }
        let Some(lists) = &plan.fill else {
            if !fill_cells.is_empty() {
                self.left_out.push(format!("The master.tsi names no fill tiles, so {} plain cells are left empty.", fill_cells.len()));
            }
            return placements;
        };
        let tiles: Vec<FillTile> = plan.candidates.iter().map(|c| FillTile { size: c.header.size, grounds: c.header.fit.grounds.each_ref().map(|g| g.to_ascii_lowercase()) }).collect();
        let info = |g: &str| plan.grounds.get(g).cloned();
        let mut grid = FillGrid { origin, size, covered, closed, grounds: fill_grounds, ground_info: &info };
        let outcome = crate::level_gen::fill::fill(&mut grid, &fill_cells, lists, &tiles, &mut Rng::new(0, true));
        placements.extend(outcome.placed.iter().map(|f| Placement { tile: f.tile, at: f.at, lie: Lie::of_orientation(f.orientation), height: 0 }));
        if !outcome.unfilled.is_empty() {
            self.left_out.push(format!("{} plain cells have no fill tile that fits them.", outcome.unfilled.len()));
        }
        if outcome.rooms > 0 {
            self.left_out.push(format!("{} plain cells take a fill room, which is not placed yet.", outcome.rooms));
        }
        placements
    }

    /// Reads every placed tile's cells and every object, once each, stands the objects on the tiles' ground and joins it all into one mesh.
    fn build(&mut self, candidates: &[Candidate], placements: &[Placement], props: &[Prop], files: &Files, looks: &Looks, grounds: &HashMap<String, FillGround>) {
        let (cells, meshes) = self.read_cells(candidates, placements, files, looks, grounds);
        let parts: Vec<Part> = lay(candidates, placements, &cells, &meshes).into_iter().map(|(_, mesh, m, o)| Part::flat(mesh, m, o)).collect();
        let ground = parts.iter().any(|p| p.mesh.triangle_count() > 0).then(|| {
            let mut ground = crate::ui::mesh_preview::assemble(&parts);
            project_ground(&mut ground, self.lighting.as_ref().map_or(GROUND_SCALE, |l| l.env.ground_scale));
            ground
        });
        if ground.is_none() && !self.tiles.is_empty() {
            self.left_out.push("The tiles placed here hold no ground of their own.".to_string());
        }
        let heights = Heights::new(ground.as_ref());
        let mut empty = Vec::new();
        let props = self.judge(props, files);
        let props = self.expand(&props, files, &mut empty);
        let mut objects = self.read_objects(&props, files, &mut empty);
        self.note_empty(empty);
        let glows = effect_shapes(&mut objects, files);
        self.note_unshown_effects(&objects, &glows);
        let mut parts: Vec<Part> = ground.iter().map(|g| Part::flat(g, crate::ui::mesh_preview::UNTURNED, [0.0; 3])).collect();
        let mut uses: HashMap<&str, usize> = HashMap::new();
        let mut spots: HashMap<String, Vec<Spot>> = HashMap::new();
        let mut starts: HashMap<String, Vec<f64>> = HashMap::new();
        let mut moving: Vec<(String, Spot, f64)> = Vec::new();
        let mut lights = Vec::new();
        for prop in &props {
            let key = prop.key();
            let Some(object) = objects.get(&key) else { continue };
            *uses.entry(&prop.object).or_default() += 1;
            let base = prop.height.unwrap_or_else(|| heights.at(prop.ground));
            let spot = Spot { linear: prop.linear, at: [prop.at[0], prop.at[1], base + prop.lift] };
            let copies = spots.entry(key.clone()).or_default();
            let length = object.plays.as_ref().and_then(|(_, skeleton, clip)| skeleton.clips.get((*clip)?)).or_else(|| object.rig.as_ref().and_then(|r| r.skeleton.clips.get(r.clip))).map_or(0.0, |c| c.seconds() as f64);
            // The game draws each copy's start at random; the copies here take points of their own along the clip.
            let start = if object.random_start { ((copies.len() + 1) as f64 * 0.618_033_988_75).fract() * length } else { 0.0 };
            copies.push(spot);
            starts.entry(key.clone()).or_default().push(start);
            match (&object.mesh, &object.rig) {
                (Some(_), Some(_)) => moving.push((key, spot, start)),
                (Some(mesh), None) => parts.push(Part { mesh, linear: spot.linear, at: spot.at }),
                _ => {}
            }
            if !prop.dark {
                lights.extend(object.lights.iter().map(|l| PointLight { at: spot.point(l.at), radius: l.radius * spot.size(), ..*l }));
            }
        }
        let from: usize = parts.iter().map(|p| p.mesh.positions.len()).sum();
        let mut rig = crate::ui::mesh_preview::Rig { from, bind: Vec::new(), skin: Vec::new() };
        let mut kinds: Vec<(String, Mover)> = Vec::new();
        let mut matrices = 0;
        for (key, spot, start) in &moving {
            let object = &objects[key];
            let (Some(mesh), Some(object_rig)) = (&object.mesh, &object.rig) else { continue };
            parts.push(Part { mesh, linear: spot.linear, at: spot.at });
            rig.bind.extend_from_slice(&object_rig.bind);
            rig.skin.extend(object_rig.skin.iter().map(|skin| packed_skin(matrices, mirrors(&spot.linear), skin)));
            let copy = (*spot, *start, matrices);
            matrices += object_rig.skeleton.bind.len();
            match kinds.iter_mut().find(|(k, _)| k == key) {
                Some((_, kind)) => kind.copies.push(copy),
                None => kinds.push((key.clone(), Mover { skeleton: object_rig.skeleton.clone(), clip: object_rig.clip, looping: object_rig.looping, copies: vec![copy] })),
            }
        }
        let random: Vec<String> = {
            let mut names: Vec<String> = objects.iter().filter(|(_, o)| o.random_start && (o.rig.is_some() || o.plays.is_some())).map(|(k, _)| file_name(object_of(k))).collect();
            names.sort();
            names.dedup();
            names
        };
        if !random.is_empty() {
            self.left_out.push(format!("The game starts the clips of {} at a random point; each copy here starts at a point of its own.", random.join(", ")));
        }
        self.lights = lights.len();
        if let Some(lighting) = self.lighting.as_mut().and_then(Arc::get_mut) {
            lighting.lights = lights;
        }
        self.objects = uses.into_iter().map(|(p, n)| (p.to_string(), n)).collect();
        self.objects.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut joined = (parts.len() > 1 || !moving.is_empty()).then(|| crate::ui::mesh_preview::assemble(&parts));
        drop(parts);
        if let Some(scene) = joined.as_mut().filter(|_| !kinds.is_empty()) {
            scene.rig = Some(Arc::new(rig));
            self.movers = Some(Movers { kinds: kinds.into_iter().map(|(_, k)| k).collect(), matrices });
        }
        self.scene = joined.or(ground);
        self.note_untextured(files);
        let still = glows.into_iter().filter_map(|(object, look, mesh)| Some(Still { look, mesh, spots: spots.get(&object)?.clone() })).collect();
        let players = objects.into_iter().filter_map(|(path, object)| {
            let (effects, skeleton, clip) = object.plays?;
            Some(Player { effects, skeleton, clip, hold: object.hold, looping: object.looping, spots: spots.get(&path)?.clone(), starts: starts.remove(&path).unwrap_or_default() })
        });
        let placed = Placed::new(players.collect(), still);
        self.effects = (!placed.is_empty()).then_some(placed);
    }

    /// The props with every set replaced by the objects it holds, down to objects with models of their own.
    fn expand(&mut self, props: &[Prop], files: &Files, empty: &mut Vec<String>) -> Vec<Prop> {
        let mut looks: HashMap<String, Look> = HashMap::new();
        let mut models = Vec::new();
        let mut empty_packs: Vec<String> = Vec::new();
        let mut pending: Vec<Prop> = props.to_vec();
        for _ in 0..4 {
            let mut unknown: Vec<&str> = pending.iter().map(|p| p.object.as_str()).filter(|o| !looks.contains_key(*o)).collect();
            unknown.sort_unstable();
            unknown.dedup();
            let found: Vec<(String, Look)> = unknown.into_par_iter().map(|o| (o.to_string(), Look::of(o, files))).collect();
            looks.extend(found);
            let mut next = Vec::new();
            for prop in pending {
                match &looks[&prop.object] {
                    Look::Model(model) => models.push(Prop { object: model.clone(), ..prop }),
                    Look::Nothing => empty.push(prop.object),
                    // A hideout draws no random numbers, so a set shows its first piece unturned.
                    Look::Set { pick, fixed, .. } => {
                        if prop.script.as_ref().is_some_and(|s| s.packs != crate::ui::effects::Packs::default()) {
                            empty_packs.push(prop.object.clone());
                        }
                        next.extend(pick.first().map(|(_, chosen)| prop.holding(chosen, [0.0; 3], 0.0, 1.0)));
                        next.extend(fixed.iter().map(|(object, at, angle, scale)| prop.holding(object, *at, *angle, *scale)));
                    }
                }
            }
            pending = next;
            if pending.is_empty() {
                break;
            }
        }
        empty_packs.sort();
        empty_packs.dedup();
        if !empty_packs.is_empty() {
            let names: Vec<String> = empty_packs.iter().map(|p| file_name(p)).collect();
            self.left_out.push(format!("Effect packs their scripts add are not played on {}, which are sets of objects.", names.join(", ")));
        }
        models
    }

    /// Each object the props are drawn as, still as its clip starts, with what it plays.
    fn read_objects(&mut self, props: &[Prop], files: &Files, empty: &mut Vec<String>) -> HashMap<String, Object> {
        let mut wanted: HashMap<String, (&str, Option<&Script>)> = HashMap::new();
        for prop in props {
            wanted.entry(prop.key()).or_insert((prop.object.as_str(), prop.script.as_deref()));
        }
        let read: Vec<(String, &str, Option<Object>)> = wanted.into_par_iter().map(|(key, (path, script))| (key, path, read_object(path, script, files))).collect();
        let mut objects = HashMap::new();
        let mut unfound = std::collections::BTreeSet::new();
        for (key, path, mesh) in read {
            match mesh {
                Some(mesh) => {
                    if mesh.unfound_clip {
                        unfound.insert(file_name(path));
                    }
                    objects.insert(key, mesh);
                }
                None => empty.push(path.to_string()),
            }
        }
        if !unfound.is_empty() {
            self.left_out.push(format!("Drawn in their resting clip, as their scripts play a clip their skeletons do not have: {}.", unfound.into_iter().collect::<Vec<_>>().join(", ")));
        }
        objects
    }

    /// Notes, by reason, the objects whose effects or effect shapes have looks this view leaves out.
    fn note_unshown_effects(&mut self, objects: &HashMap<String, Object>, glows: &[(String, EffectLook, ParticleMesh)]) {
        let mut unshown: std::collections::BTreeMap<&'static str, std::collections::BTreeSet<String>> = std::collections::BTreeMap::new();
        for (path, object) in objects {
            let looks = object.plays.iter().flat_map(|(effects, ..)| &effects.looks);
            for why in looks.filter_map(|look| look.left_out) {
                unshown.entry(why).or_default().insert(file_name(object_of(path)));
            }
        }
        for (path, look, _) in glows {
            if let Some(why) = look.left_out {
                unshown.entry(why).or_default().insert(file_name(object_of(path)));
            }
        }
        for (why, names) in unshown {
            let mut shown: Vec<String> = names.iter().take(3).cloned().collect();
            if names.len() > 3 {
                shown.push(format!("{} more", names.len() - 3));
            }
            self.left_out.push(format!("Effects of {} leave out {why}.", shown.join(", ")));
        }
    }

    /// The props as they are created for the flags held, by each object type's own rules, with the lights and effect packs their scripts change; those whose scripts this view cannot follow are left out and named.
    fn judge(&mut self, props: &[Prop], files: &Files) -> Vec<Prop> {
        use crate::level_gen::story::{Rules, Seen, Shown};
        let mut rules: HashMap<&str, Rules> = HashMap::new();
        for kind in props.iter().filter_map(|p| p.kind.as_deref()) {
            rules.entry(kind).or_insert_with(|| {
                let mut loader = |p: &str| (files.one)(p);
                Rules::of(&crate::ui::animated_object_viewer::chain(&format!("{kind}.ot"), &mut loader))
            });
        }
        for kind in props.iter().filter_map(|p| p.kind.as_deref()) {
            for flag in rules[kind].flags() {
                if !self.story_flags.iter().any(|f| f == flag) {
                    self.story_flags.push(flag.to_string());
                }
            }
        }
        let held = |flag: &str| self.held.iter().any(|h| h == flag);
        let created: HashMap<&str, (Shown, Vec<String>)> = rules.iter().map(|(kind, r)| (*kind, r.created(&held))).collect();
        let reached: Vec<&str> = created.values().flat_map(|(_, reaches)| reaches.iter().map(String::as_str)).collect();
        let shown: HashMap<&str, Shown> = rules
            .iter()
            .map(|(kind, r)| {
                let shown = match r.names.iter().find(|n| reached.contains(&n.as_str())) {
                    Some(name) => Shown::Unsure(format!("another object's script reaches it as globals.{name}")),
                    None => created[kind].0.clone(),
                };
                (*kind, shown)
            })
            .collect();
        let mut unsure: Vec<(String, String)> = Vec::new();
        let mut hangs: Vec<(String, String)> = Vec::new();
        let mut resting: Vec<String> = Vec::new();
        let mut kept = Vec::new();
        for prop in props {
            let Some(kind) = prop.kind.as_deref() else {
                kept.push(prop.clone());
                continue;
            };
            match &shown[kind] {
                Shown::Yes(Seen { dark, light_state, add, remove, not_drawn, pose, unposed }) => {
                    let packs = crate::ui::effects::Packs { add: add.clone(), remove: remove.clone() };
                    let script = Script { packs, light_state: light_state.clone(), pose: pose.clone() };
                    let script = (script != Script::default()).then(|| Arc::new(script));
                    kept.push(Prop { dark: *dark, script, ..prop.clone() });
                    hangs.extend(not_drawn.iter().map(|call| (file_name(kind), call.clone())));
                    if *unposed {
                        resting.push(file_name(kind));
                    }
                }
                Shown::No => {}
                Shown::Unsure(why) => unsure.push((file_name(kind), why.clone())),
            }
        }
        let named = |mut list: Vec<(String, String)>| {
            list.sort();
            list.dedup();
            let mut named: Vec<String> = list.iter().take(4).map(|(kind, why)| format!("{kind} ({why})")).collect();
            if list.len() > 4 {
                named.push(format!("{} more", list.len() - 4));
            }
            (!list.is_empty()).then(|| named.join(", "))
        };
        if let Some(named) = named(unsure) {
            self.left_out.push(format!("Left out, as their scripts do what this view does not follow: {named}."));
        }
        if let Some(named) = named(hangs) {
            self.left_out.push(format!("Drawn without what their scripts hang on them: {named}."));
        }
        resting.sort();
        resting.dedup();
        if !resting.is_empty() {
            self.left_out.push(format!("Drawn in their resting clip, as their scripts play an animation tree or clips in an order the files do not settle: {}.", resting.join(", ")));
        }
        kept
    }

    fn note_untextured(&mut self, files: &Files) {
        use crate::ui::material_viewer::{is_depth_override, is_minimap_only, is_shadow_only, is_untextured, is_water};
        let Some(scene) = self.scene.as_ref() else { return };
        let mut paths: Vec<String> = scene.materials.iter().flatten().cloned().collect();
        paths.sort();
        paths.dedup();
        let json = |bytes: Vec<u8>| -> Option<serde_json::Value> {
            let text = crate::parsers::utils::decode_text_lossy(&bytes);
            serde_json::from_str(&text[text.find('{')?..]).ok()
        };
        let graph_blend = |graph: &str| (files.one)(graph).and_then(json).and_then(|g| g["overriden_blend_mode"].as_str().map(str::to_string));
        let mut named: Vec<String> = paths
            .iter()
            .zip((files.many)(&paths))
            .filter_map(|(path, bytes)| Some((path, json(bytes?)?)))
            .filter(|(_, doc)| is_untextured(doc) && !is_shadow_only(doc) && !is_minimap_only(doc) && !is_water(doc, graph_blend) && !is_depth_override(doc, graph_blend))
            .map(|(path, _)| file_name(path))
            .collect();
        if named.is_empty() {
            return;
        }
        if named.len() > 3 {
            let more = named.len() - 3;
            named.truncate(3);
            named.push(format!("{more} more"));
        }
        self.left_out.push(format!("Left out, as their materials name no texture and only graphs this view does not port say how they look: {}.", named.join(", ")));
    }

    fn note_empty(&mut self, mut empty: Vec<String>) {
        empty.sort();
        empty.dedup();
        if empty.is_empty() {
            return;
        }
        let mut names: Vec<String> = empty.iter().take(3).map(|p| file_name(p)).collect();
        if empty.len() > 3 {
            names.push(format!("{} more", empty.len() - 3));
        }
        let lead = if empty.len() == 1 { "1 object is a light, sound or controller that draws nothing".to_string() } else { format!("{} objects are lights, sounds or controllers that draw nothing", empty.len()) };
        self.left_out.push(format!("{lead}: {}.", names.join(", ")));
    }

    /// The cells of each tile placed, and each tile's mesh for each of its files with the tile's materials; notes the tiles that cannot be drawn.
    fn read_cells(&mut self, candidates: &[Candidate], placements: &[Placement], files: &Files, looks: &Looks, grounds: &HashMap<String, FillGround>) -> (Cells, HashMap<MeshKey, MeshData>) {
        let mut uses = vec![0usize; candidates.len()];
        placements.iter().for_each(|p| uses[p.tile] += 1);
        let mut graphics: HashMap<usize, Graphics> = HashMap::new();
        let mut pieced: HashMap<usize, Vec<Drawn>> = HashMap::new();
        let mut piece_graphics: HashMap<String, Graphics> = HashMap::new();
        for (i, candidate) in candidates.iter().enumerate().filter(|(i, _)| uses[*i] > 0) {
            let (header, name) = (&candidate.header, file_name(&candidate.path));
            if !header.per_cell {
                // The client names a tile of one piece by its whole graphics reference.
                match graphics_of(&header.pieces.join(";"), files) {
                    Ok(found) => {
                        graphics.insert(i, found);
                        self.tiles.push((candidate.path.clone(), uses[i]));
                    }
                    Err(why) => self.left_out.push(format!("{name} cannot be drawn: {why}.")),
                }
                continue;
            }
            let cells = match pieces::table(header.size, &header.cells, 0) {
                Ok(table) => table.cells,
                Err(why) => {
                    self.left_out.push(format!("{name} cannot be drawn: {why}."));
                    continue;
                }
            };
            let mut used: Vec<u8> = cells.iter().map(|d| d.piece).filter(|p| *p != NOTHING).collect();
            used.sort_unstable();
            used.dedup();
            for piece in used {
                let Some(tgt) = header.pieces.get(piece as usize) else {
                    self.left_out.push(format!("{name} names piece {} of the {} it lists.", piece + 1, header.pieces.len()));
                    continue;
                };
                if let std::collections::hash_map::Entry::Vacant(slot) = piece_graphics.entry(tgt.to_ascii_lowercase()) {
                    match graphics_of(tgt, files) {
                        Ok(found) => {
                            slot.insert(found);
                        }
                        Err(why) => self.left_out.push(format!("A piece of {name} cannot be drawn: {why}.")),
                    }
                }
            }
            pieced.insert(i, cells);
            self.tiles.push((candidate.path.clone(), uses[i]));
        }
        self.tiles.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let named = graphics.values().chain(piece_graphics.values()).flat_map(|g| &g.materials).chain(looks.overrides.values()).chain(looks.grounds.values()).chain(&looks.default_ground);
        for path in named {
            if let Some(key) = crate::ui::mesh_preview::material_key(path) {
                self.written.entry(key).or_insert_with(|| crate::ui::links::normalize(path));
            }
        }
        let mut paths: Vec<String> = graphics.values().chain(piece_graphics.values()).flat_map(|g| g.cells.iter().map(|c| c.path.clone())).collect();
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
        for cell in graphics.values_mut().flat_map(|g| g.cells.iter_mut()) {
            if whole.contains(cell.path.as_str()) {
                cell.at = [0.0, 0.0];
                cell.subtile = None;
            }
        }
        let models: HashMap<String, crate::parsers::model::ModelFile> = paths.into_par_iter().zip(bytes).filter_map(|(path, bytes)| Some((path.clone(), crate::parsers::model::parse_model(&path, &bytes?).ok()?))).collect();
        let jobs: Vec<(usize, &CellFile)> = graphics.iter().flat_map(|(&tile, g)| g.cells.iter().map(move |c| (tile, c))).collect();
        let mut meshes: HashMap<MeshKey, MeshData> = jobs
            .into_par_iter()
            .filter_map(|(tile, cell)| {
                let model = models.get(&cell.path)?;
                let g = &graphics[&tile];
                let header = &candidates[tile].header;
                let subtile = |n: usize| cell.subtile.unwrap_or(n);
                let main = |n: usize, k: usize| g.material_of(subtile(n), k).and_then(|m| looks.key(m));
                let ground = |n: usize| ground_material(header, subtile(n), looks, grounds);
                let mesh = crate::ui::mesh_preview::extract_tile(model, &main, &ground)?;
                Some((MeshKey::File(tile, cell.path.clone()), mesh))
            })
            .collect();
        let piece_jobs: Vec<(usize, &Drawn, &Graphics)> = pieced
            .iter()
            .flat_map(|(&tile, cells)| cells.iter().map(move |d| (tile, d)))
            .filter(|(_, d)| d.piece != NOTHING)
            .filter_map(|(tile, d)| Some((tile, d, piece_graphics.get(&candidates[tile].header.pieces.get(d.piece as usize)?.to_ascii_lowercase())?)))
            .collect();
        let piece_meshes: Vec<(MeshKey, MeshData)> = piece_jobs
            .into_par_iter()
            .filter_map(|(tile, d, g)| {
                let header = &candidates[tile].header;
                let [cx, cy] = d.cell.map(usize::from);
                if cx >= g.size[0] || cy >= g.size[1] {
                    return None;
                }
                let n = cy * g.size[0] + cx;
                let own_cell = d.from[1] as usize * header.size[0] as usize + d.from[0] as usize;
                let main = |_: usize, k: usize| g.material_of(n, k).and_then(|m| looks.key(m));
                let ground = |_: usize| ground_material(header, own_cell, looks, grounds);
                let file = g.cells.iter().find(|c| c.subtile == Some(n)).map(|c| c.path.as_str()).filter(|p| !whole.contains(*p));
                let mesh = match file.and_then(|p| models.get(p)) {
                    Some(model) => crate::ui::mesh_preview::extract_tile(model, &main, &ground),
                    None => {
                        let first = &g.cells.first()?.path;
                        let model = models.get(first).filter(|_| whole.contains(first))?;
                        crate::ui::mesh_preview::extract_tile_cell(model, n, &main, &ground)
                    }
                }?;
                Some((MeshKey::Cell(tile, d.from), mesh))
            })
            .collect();
        meshes.extend(piece_meshes);
        let cells = graphics.into_iter().map(|(tile, g)| (tile, g.cells.into_iter().map(|c| (c.path, c.at)).collect())).collect();
        (cells, meshes)
    }
}

// The client's scale for a ground whose area names no environment.
const GROUND_SCALE: f32 = 0.004;

/// Lays each ground shape's texture by world position, as the game's ground shader does, whatever the mesh's own coordinates say.
fn project_ground(mesh: &mut MeshData, scale: f32) {
    let mut done = vec![false; mesh.positions.len()];
    for (name, start, count) in &mesh.shapes {
        if !crate::ui::mesh_preview::is_ground_shape(name) {
            continue;
        }
        for &v in &mesh.indices[start * 3..(start + count) * 3] {
            let v = v as usize;
            if !std::mem::replace(&mut done[v], true) {
                let [x, y, _] = mesh.positions[v];
                mesh.uvs[v] = [x * scale, y * scale];
                mesh.tangents[v] = [1.0, 0.0, 0.0, 1.0];
            }
        }
    }
}

/// The material of the ground under a tile's cell: the ground of the tile's corner nearest the cell, through the room's `.mtd`.
fn ground_material(header: &TdtHeader, cell: usize, looks: &Looks, grounds: &HashMap<String, FillGround>) -> Option<String> {
    let [w, h] = header.size.map(|n| n.max(1) as usize);
    let (east, north) = ((cell % w) * 2 + 1 > w, (cell / w) * 2 + 1 > h);
    let corner = match (east, north) {
        (false, false) => 0,
        (true, false) => 1,
        (true, true) => 2,
        (false, true) => 3,
    };
    let name = grounds.get(&header.fit.grounds[corner].to_ascii_lowercase()).map(|g| g.name.as_str());
    let material = name.and_then(|n| looks.grounds.get(n)).or(looks.default_ground.as_ref())?;
    looks.key(material)
}

/// World units a cell rises per unit of its height, a 32nd of a tile, as the client places a cell (0x13fd3c0).
const HEIGHT_UNIT: f32 = TILE / 32.0;

/// Each cell of each placement with the turn and offset that put it in the room, by placement.
fn lay<'a>(candidates: &[Candidate], placements: &[Placement], cells: &Cells, meshes: &'a HashMap<MeshKey, MeshData>) -> Vec<(usize, &'a MeshData, Turn, [f32; 3])> {
    let mut parts = Vec::new();
    for (n, placement) in placements.iter().enumerate() {
        let header = &candidates[placement.tile].header;
        let corner = placement.at.map(|v| v as f32 * TILE);
        let base = placement.height as f32;
        if header.per_cell {
            // Each cell lies its own way, as the client lays the tile's cells for the way the tile lies.
            let Ok(table) = pieces::table(header.size, &header.cells, placement.lie.orientation()) else { continue };
            for (i, d) in table.cells.iter().enumerate().filter(|(_, d)| d.piece != NOTHING) {
                let Some(mesh) = meshes.get(&MeshKey::Cell(placement.tile, d.from)) else { continue };
                let (m, o) = Lie::of_orientation(d.orientation).transform(TILE, TILE);
                let [x, y] = [(i % table.size[0]) as f32 * TILE, (i / table.size[0]) as f32 * TILE];
                let raised = base + header.step_height as f32 * d.step as f32;
                parts.push((n, mesh, m, [corner[0] + x + o[0], corner[1] + y + o[1], -raised * HEIGHT_UNIT]));
            }
            continue;
        }
        let [w, h] = header.size;
        let (m, o) = placement.lie.transform(w as f32 * TILE, h as f32 * TILE);
        for (path, [x, y]) in cells.get(&placement.tile).into_iter().flatten() {
            if let Some(mesh) = meshes.get(&MeshKey::File(placement.tile, path.clone())) {
                let at = [m[0][0] * x + m[0][1] * y + o[0], m[1][0] * x + m[1][1] * y + o[1]];
                parts.push((n, mesh, m, [corner[0] + at[0], corner[1] + at[1], -base * HEIGHT_UNIT]));
            }
        }
    }
    parts
}

/// One `.tgm` of a tile and where it sits in the tile.
struct CellFile {
    path: String,
    at: [f32; 2],
    /// The cell its materials are listed under, where the file holds one cell; none where it holds the whole tile.
    subtile: Option<usize>,
}

/// What a tile is drawn from: its `.tgm` files and the materials its `.tgt` gives each cell's shapes.
struct Graphics {
    /// The `.tgt`'s width and height in cells.
    size: [usize; 2],
    cells: Vec<CellFile>,
    materials: Vec<String>,
    /// For each cell, row by row from the south-west, runs of `(material, shape count)` in shape order.
    runs: Vec<Vec<(usize, usize)>>,
}

impl Graphics {
    /// The material of a cell's shape `k`.
    fn material_of(&self, cell: usize, k: usize) -> Option<&str> {
        let mut left = k;
        for &(material, count) in self.runs.get(cell)? {
            if left < count {
                return self.materials.get(material).map(String::as_str);
            }
            left -= count;
        }
        None
    }
}

/// The `.tgm` cells of the `.tgt` at `tgt`; the cell in column c and row r (both from 1) sits c - 1 tiles east and h - r tiles north of its south-west corner.
fn graphics_of(tgt: &str, files: &Files) -> Result<Graphics, String> {
    use crate::parsers::text_formats::tgt::{parse, Section};
    if tgt.is_empty() {
        return Err("it names no graphics".into());
    }
    let text = (files.one)(tgt).map(|b| crate::parsers::utils::decode_text_lossy(&b)).ok_or_else(|| format!("{tgt} is not in the index"))?;
    match parse(&text).map_err(|e| format!("{tgt} cannot be read: {e}"))?.section {
        Section::V1(v1) => Ok(Graphics {
            size: [1, 1],
            cells: vec![CellFile { path: v1.tile_mesh, at: [0.0, 0.0], subtile: Some(0) }],
            runs: vec![v1.normal_materials.iter().enumerate().map(|(i, m)| (i, m.uint as usize)).collect()],
            materials: v1.normal_materials.into_iter().map(|m| m.mat_file).collect(),
        }),
        Section::V3(v3) => {
            let [w, h] = v3.size;
            let cells = (1..=h)
                .flat_map(|r| (1..=w).map(move |c| (c, r)))
                .map(|(c, r)| CellFile { path: format!("{}_c{c}r{r}.tgm", v3.tile_mesh_root), at: [(c - 1) as f32 * TILE, (h - r) as f32 * TILE], subtile: Some(((h - r) * w + c - 1) as usize) })
                .collect();
            let runs = v3.subtile_material_indices.unwrap_or_default().into_iter().flatten().map(|cell| cell.into_iter().map(|i| (i.uint1 as usize, i.uint2 as usize)).collect()).collect();
            Ok(Graphics { size: [w as usize, h as usize], cells, materials: v3.normal_materials, runs })
        }
    }
}

/// Something standing in the room: the object drawn, where its origin sits in world units, its turn and size, rows first, and how far above its base it stands. The base is the height the room gives the set it belongs to, else the ground at `ground`, the set's spot.
#[derive(Clone)]
struct Prop {
    object: String,
    /// The object type (`.ot`, without its ending) the room or generator names, whose rules say when it is drawn.
    kind: Option<String>,
    at: [f32; 2],
    ground: [f32; 2],
    height: Option<f32>,
    lift: f32,
    linear: [[f32; 3]; 3],
    /// Whether its scripts turn its lights off.
    dark: bool,
    /// What its scripts change in its effects and lights, which makes it an object of its own.
    script: Option<Arc<Script>>,
}

/// The effect packs an object's scripts add and stop, the state they set its lights to, and the clip they leave it in.
#[derive(Debug, Default, PartialEq)]
struct Script {
    packs: crate::ui::effects::Packs,
    light_state: Option<String>,
    pose: Option<crate::level_gen::story::Pose>,
}

impl Prop {
    /// The objects a room places, less the editor's markers.
    fn of_room(arm: &ArmFile) -> Vec<Prop> {
        let placed = arm.doodads.iter().filter(|d| !is_marker(&d.ao_file, &d.stub));
        placed
            .map(|d| {
                // Newer rooms keep each object's place in world units beside the step it falls in.
                let at = match d.float_pairs.as_deref() {
                    Some([(x, y), ..]) => [*x, *y],
                    _ => [d.x as f32 * TILE / STEPS, d.y as f32 * TILE / STEPS],
                };
                let turn = match [d.trig1, d.trig2, d.trig3, d.trig4] {
                    [Some(x), Some(y), Some(z), Some(w)] if x * x + y * y + z * z + w * w > 0.5 => rotation([x, y, z, w]),
                    _ => about_z(d.radians1),
                };
                // An object off the plain ground (on a bank, across a river, in the air) keeps its height in the room.
                Prop { object: links::normalize(&d.ao_file), kind: Some(d.stub.clone()).filter(|k| !k.is_empty()), at, ground: at, height: d.floats.first().copied(), lift: 0.0, linear: turn.map(|row| row.map(|v| v * d.scale)), dark: false, script: None }
            })
            .collect()
    }

    /// The objects the client's generator spawned, less the editor's markers.
    fn of_layout(layout: &crate::level_gen::client::Layout) -> Vec<Prop> {
        let placed = layout.objects.iter().filter(|o| !is_marker(&o.object, &o.kind));
        placed
            .map(|o| {
                let turn = o.lean.map_or_else(|| about_z(o.angle), rotation);
                Prop { object: links::normalize(&o.object), kind: Some(o.kind.clone()), at: o.at, ground: o.at, height: o.height, lift: 0.0, linear: turn.map(|row| row.map(|v| v * o.scale)), dark: false, script: None }
            })
            .collect()
    }

    /// The same prop drawn as `object`, moved by `offset` in its own frame, then turned about its up axis by `angle` and sized by `scale`.
    /// The key its object is read under: the `.ao`, and what its scripts change after a line break.
    fn key(&self) -> String {
        match &self.script {
            Some(s) => format!("{}\n+{}\n-{}\n{}\n{:?}", self.object, s.packs.add.join(","), s.packs.remove.join(","), s.light_state.as_deref().unwrap_or_default(), s.pose),
            None => self.object.clone(),
        }
    }

    fn holding(&self, object: &str, offset: [f32; 3], angle: f32, scale: f32) -> Prop {
        let [x, y, z] = apply(&self.linear, offset);
        let inner = about_z(angle).map(|row| row.map(|v| v * scale));
        Prop { object: object.to_string(), kind: self.kind.clone(), at: [self.at[0] + x, self.at[1] + y], ground: self.ground, height: self.height, lift: self.lift + z, linear: product(&self.linear, &inner), dark: self.dark, script: None }
    }
}

/// The turn a unit quaternion `[x, y, z, w]` makes, rows first.
fn rotation([x, y, z, w]: [f32; 4]) -> [[f32; 3]; 3] {
    [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ]
}

/// A turn by `angle` radians about the up axis, from x toward y.
fn about_z(angle: f32) -> [[f32; 3]; 3] {
    let (sin, cos) = angle.sin_cos();
    [[cos, -sin, 0.0], [sin, cos, 0.0], [0.0, 0.0, 1.0]]
}

fn apply(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    m.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
}

fn product(a: &[[f32; 3]; 3], b: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

/// What an object file is drawn as.
enum Look {
    /// The `.ao` model it is, or names.
    Model(String),
    /// An `AOSet`: one of `pick` by weight, and every one of `fixed` at its place, turn and size.
    Set { pick: Vec<(u32, String)>, fixed: Vec<(String, [f32; 3], f32, f32)> },
    /// Nothing of its own to draw: a light, a sound, an effect or a controller.
    Nothing,
}

impl Look {
    /// What the object at `path` is drawn as; an object type (`.ot`) is drawn as the object its `Animated` component names.
    fn of(path: &str, files: &Files) -> Look {
        let mut loader = |p: &str| (files.one)(p);
        let mut path = path.to_string();
        for _ in 0..4 {
            let chain = crate::ui::animated_object_viewer::chain(&path, &mut loader);
            if let Some(set) = chain.iter().rev().find_map(|(_, doc)| doc.components.iter().find(|c| c.name == "AOSet")) {
                return Look::set(set);
            }
            if !path.to_ascii_lowercase().ends_with(".ot") {
                return Look::Model(path);
            }
            let named = chain.iter().rev().find_map(|(_, doc)| doc.components.iter().filter(|c| c.name == "Animated").find_map(|c| c.props.iter().find(|p| p.key == "animated_object").map(|p| p.value.clone())));
            match named {
                Some(object) => path = links::normalize(&object),
                None => return Look::Nothing,
            }
        }
        Look::Nothing
    }

    /// `ao = "<weight> <file>"` lines to pick from, and `fixed_ao = "<x> <y> <z> <tilt> <tilt> <turn> <scale> <flag> <file>"` pieces.
    fn set(set: &crate::parsers::object_dsl::Component) -> Look {
        let (mut pick, mut fixed) = (Vec::new(), Vec::new());
        for prop in &set.props {
            match prop.key.as_str() {
                "ao" => {
                    if let Some((weight, file)) = prop.value.trim().split_once(char::is_whitespace) {
                        pick.push((weight.parse().unwrap_or(1), links::normalize(file.trim())));
                    }
                }
                "fixed_ao" => {
                    let words: Vec<&str> = prop.value.split_whitespace().collect();
                    let number = |i: usize| words.get(i).and_then(|w| w.parse::<f32>().ok()).unwrap_or(0.0);
                    if words.len() > 8 {
                        fixed.push((links::normalize(&words[8..].join(" ")), [number(0), number(1), number(2)], number(5), words.get(6).and_then(|w| w.parse().ok()).unwrap_or(1.0)));
                    }
                }
                _ => {}
            }
        }
        Look::Set { pick, fixed }
    }
}

/// Editor markers and blockers, which the game does not draw, and the spots where a player's portal opens, which stay empty until one does.
fn is_marker(object: &str, kind: &str) -> bool {
    object.to_ascii_lowercase().contains("/doodads/tools/") || kind.ends_with("Invisible") || kind.ends_with("/TownPortal")
}

/// An object as it stands in the level: its mesh without bones, the effects it plays on its skeleton in its clip, and its lights in its own space.
struct Object {
    mesh: Option<MeshData>,
    plays: Option<(Effects, Arc<Skeleton>, Option<usize>)>,
    /// How its mesh moves, where its clip moves it.
    rig: Option<ObjectRig>,
    /// Its clip starts at a random point in the game (`randomise_start_position`).
    random_start: bool,
    /// Its clip is held at its end.
    hold: bool,
    looping: bool,
    /// Its scripts play a clip its skeleton does not have.
    unfound_clip: bool,
    lights: Vec<PointLight>,
}

/// The `.ao` at `path`, posed as its clip starts, with the effect packs and light state its scripts set; none when it draws nothing.
fn read_object(path: &str, script: Option<&Script>, files: &Files) -> Option<Object> {
    let mut loader = |p: &str| (files.one)(p);
    let none = Script::default();
    let script = script.unwrap_or(&none);
    let lights = lights_of(&crate::ui::animated_object_viewer::chain(path, &mut loader), script.light_state.as_deref());
    let Some(object) = crate::ui::animated_object_viewer::AnimatedObject::load_playing(path, None, &script.packs, &mut loader) else {
        return (!lights.is_empty()).then_some(Object { mesh: None, plays: None, rig: None, random_start: false, hold: false, looping: true, unfound_clip: false, lights });
    };
    let scripted = object.skeleton.as_ref().and_then(|s| scripted_clip(script.pose.as_ref(), s));
    let unfound_clip = scripted.is_none() && script.pose.as_ref().is_some_and(|p| p.clip.is_some());
    let hold = !unfound_clip && script.pose.as_ref().is_some_and(|p| p.at_end);
    let clip = scripted.or_else(|| object.skeleton.as_ref().and_then(|s| resting_clip(path, s, &mut loader)));
    let looping = clip.and_then(|c| object.skeleton.as_ref()?.clips.get(c)).is_none_or(|c| !plays_once(path, &c.name, &mut loader));
    let mesh = object.mesh.as_ref().map(|mesh| {
        let skinning = match &object.skeleton {
            Some(skeleton) if mesh.is_skinned() => {
                let frame = if hold { clip.and_then(|c| skeleton.clips.get(c)).map_or(0.0, |c| c.frames) } else { 0.0 };
                skeleton.skinning(&skeleton.pose(clip, frame))
            }
            _ => Vec::new(),
        };
        mesh.still(mesh.posed(&skinning))
    });
    let skeleton = object.skeleton.map(Arc::new);
    let rig = object.mesh.as_ref().zip(skeleton.as_ref()).zip(clip).filter(|_| !hold).and_then(|((mesh, skeleton), clip)| ObjectRig::of(mesh, skeleton, clip, looping));
    let random_start = randomises_start(path, &mut loader);
    let plays = object.effects.zip(skeleton).map(|(effects, skeleton)| (effects, skeleton, clip));
    (mesh.is_some() || plays.is_some() || !lights.is_empty()).then_some(Object { mesh, plays, rig, random_start, hold, looping, unfound_clip, lights })
}

/// What a skinned object moves by: its skeleton, the clip it plays, and its mesh's bind pose and bones.
struct ObjectRig {
    skeleton: Arc<Skeleton>,
    clip: usize,
    looping: bool,
    /// Twelve floats a vertex: position, normal and tangent in the bind pose.
    bind: Vec<f32>,
    skin: Vec<([u16; 4], [u8; 4])>,
}

impl ObjectRig {
    /// The rig of a skinned mesh whose clip runs for some time; none for a mesh that does not move.
    fn of(mesh: &MeshData, skeleton: &Arc<Skeleton>, clip: usize, looping: bool) -> Option<Self> {
        let moves = skeleton.clips.get(clip).is_some_and(|c| c.frames > 0.0 && c.fps > 0.0);
        let fits = mesh.highest_bone().is_none_or(|b| (b as usize) < skeleton.bind.len());
        if !moves || !mesh.is_skinned() || !fits || skeleton.bind.is_empty() {
            return None;
        }
        let mut bind = Vec::with_capacity(mesh.positions.len() * 12);
        for ((p, n), t) in mesh.positions.iter().zip(&mesh.normals).zip(&mesh.tangents) {
            bind.extend_from_slice(&[p[0], p[1], p[2], 0.0, n[0], n[1], n[2], 0.0, t[0], t[1], t[2], t[3]]);
        }
        Some(ObjectRig { skeleton: skeleton.clone(), clip, looping, bind, skin: mesh.skin.clone() })
    }
}

/// A moving vertex's bones as the vertex shaders read them: its copy's first matrix with the mirror in the top bit, its bones two to a word, its weights a byte each.
fn packed_skin(first: usize, mirrored: bool, (bones, weights): &([u16; 4], [u8; 4])) -> [u32; 4] {
    [first as u32 | if mirrored { 1 << 31 } else { 0 }, bones[0] as u32 | (bones[1] as u32) << 16, bones[2] as u32 | (bones[3] as u32) << 16, u32::from_le_bytes(*weights)]
}

fn mirrors(m: &[[f32; 3]; 3]) -> bool {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]) < 0.0
}

/// Whether the object's `AnimationController` starts its clip at a random point.
fn randomises_start(path: &str, loader: &mut crate::ui::object_viewer::Loader<'_>) -> bool {
    let chain = crate::ui::animated_object_viewer::chain(path, loader);
    chain.iter().rev().find_map(|(_, doc)| doc.components.iter().filter(|c| c.name == "AnimationController").find_map(|c| c.props.iter().find(|p| p.key == "randomise_start_position").map(|p| p.value.trim() == "true"))).unwrap_or(false)
}

/// The objects of a level whose meshes move, each copy's bone matrices worked out for a moment.
pub struct Movers {
    kinds: Vec<Mover>,
    matrices: usize,
}

/// One object that moves, with each copy: where it stands, how far into its clip it started, and its first palette matrix.
struct Mover {
    skeleton: Arc<Skeleton>,
    clip: usize,
    looping: bool,
    copies: Vec<(Spot, f64, usize)>,
}

impl Movers {
    /// Every copy's bone matrices `t` seconds after the level was laid out, twelve floats each: the three rows that carry a bind-pose point to where it stands.
    pub fn palette(&self, t: f64) -> Vec<f32> {
        let mut out = vec![0.0; self.matrices * 12];
        for kind in &self.kinds {
            let Some(clip) = kind.skeleton.clips.get(kind.clip) else { continue };
            let seconds = clip.seconds() as f64;
            let mut posed: Vec<(u64, Vec<crate::parsers::model::pose::Mat4>)> = Vec::new();
            for (spot, start, first) in &kind.copies {
                let s = t + start;
                let s = if kind.looping { s.rem_euclid(seconds) } else { s.clamp(0.0, seconds) };
                let frame = s as f32 * clip.fps;
                let at = match posed.iter().position(|(f, _)| *f == frame.to_bits() as u64) {
                    Some(at) => at,
                    None => {
                        posed.push((frame.to_bits() as u64, kind.skeleton.skinning(&kind.skeleton.pose(Some(kind.clip), frame))));
                        posed.len() - 1
                    }
                };
                for (b, m) in posed[at].1.iter().enumerate() {
                    let point: [[f32; 4]; 3] = std::array::from_fn(|j| [m[0][j], m[1][j], m[2][j], m[3][j]]);
                    let slot = &mut out[(first + b) * 12..(first + b + 1) * 12];
                    for k in 0..3 {
                        let row: [f32; 4] = std::array::from_fn(|c| (0..3).map(|j| spot.linear[k][j] * point[j][c]).sum::<f32>() + if c == 3 { spot.at[k] } else { 0.0 });
                        slot[k * 4..k * 4 + 4].copy_from_slice(&row);
                    }
                }
            }
        }
        out
    }
}

/// The point lights in the nearest `Lights` block of an object's chain, each in the state `state` names where it has one, else as its unnamed state sets it, which is the state it starts in, else its first.
fn lights_of(chain: &[(String, ObjectFile)], state: Option<&str>) -> Vec<PointLight> {
    let Some(block) = chain.iter().rev().find_map(|(path, doc)| crate::ui::animated_object_viewer::client_components(path, doc).into_iter().find(|c| c.name == "Lights")) else { return Vec::new() };
    let numbers = |text: &str| -> Vec<f32> { text.split_whitespace().filter_map(|w| w.parse().ok()).collect() };
    let unlit = PointLight { at: [0.0; 3], colour: [1.0; 3], radius: 0.0 };
    // Each light in turn: whether it is a point light, and its states by name.
    let mut read: Vec<(bool, Vec<(String, PointLight)>)> = Vec::new();
    for prop in &block.props {
        match prop.key.as_str() {
            "light" => read.push((prop.value == "point_light", Vec::new())),
            "state" => read.last_mut().into_iter().for_each(|(_, states)| states.push((prop.value.clone(), unlit))),
            key @ ("colour" | "position" | "radius") => {
                let Some((_, light)) = read.last_mut().and_then(|(_, states)| states.last_mut()) else { continue };
                let n = numbers(&prop.value);
                match (key, n.as_slice()) {
                    ("colour", [r, g, b, ..]) => light.colour = [*r, *g, *b],
                    ("position", [x, y, z, ..]) => light.at = [*x, *y, *z],
                    ("radius", [r, ..]) => light.radius = *r,
                    _ => {}
                }
            }
            _ => {}
        }
    }
    read.into_iter()
        .filter(|(point, _)| *point)
        .filter_map(|(_, states)| {
            let named = state.and_then(|state| states.iter().find(|(name, _)| name.eq_ignore_ascii_case(state)));
            named.or_else(|| states.iter().find(|(name, _)| name.is_empty())).or(states.first()).map(|(_, light)| *light)
        })
        .filter(|l| l.radius > 0.0)
        .collect()
}

/// The fog graphs the port draws, in the order a fog material lists them.
const FOG_GRAPHS: [&str; 2] = ["metadata/effects/graphs/general/screenspacequad.fxgraph", "metadata/materials/environment/screenspacefogenv.fxgraph"];

/// The fog the `.env`'s `player_environment_ao` at `object` draws over the area laid on `heights`, from its main pass's `ScreenspaceFogEnv` material.
fn screen_fog(object: &str, heights: Option<&crate::level_gen::client::HeightMap>, files: &Files) -> Result<ScreenFog, String> {
    let left_out = |why: String| format!("The area's fog is left out: {why}.");
    let heights = heights.ok_or_else(|| left_out("it lies over the ground's height map, which only an area the game client lays out gives".to_string()))?;
    let mut loader = |p: &str| (files.one)(p);
    let chain = crate::ui::animated_object_viewer::chain(object, &mut loader);
    let passes = chain.iter().rev().find_map(|(path, doc)| {
        let render = crate::ui::animated_object_viewer::client_components(path, doc).into_iter().find(|c| c.name == "AnimatedRender")?;
        let prop = render.props.iter().find(|p| p.key == "RenderPasses")?;
        prop.json.clone().or_else(|| serde_json::from_str(prop.value.trim().trim_matches('\'')).ok())
    });
    let main = passes.as_ref().and_then(|p| p["passes"].as_array()?.iter().find(|pass| pass["is_main"].as_bool() == Some(true))?["filename"].as_str().map(crate::ui::links::normalize));
    let main = main.ok_or_else(|| left_out(format!("{} names no main render pass", file_name(object))))?;
    let json = |path: &str| -> Option<serde_json::Value> {
        let text = crate::parsers::utils::decode_text_lossy(&(files.one)(path)?);
        serde_json::from_str(&text[text.find('{')?..]).ok()
    };
    let material = json(&main).ok_or_else(|| left_out(format!("its material {} cannot be read", file_name(&main))))?;
    let instances = material["graphinstances"].as_array().cloned().unwrap_or_default();
    let graphs: Vec<String> = instances.iter().map(|g| g["parent"].as_str().unwrap_or("").to_ascii_lowercase()).collect();
    if graphs != FOG_GRAPHS {
        return Err(left_out(format!("{} is drawn with {}, and only ScreenspaceFogEnv is ported", file_name(&main), graphs.iter().map(|g| file_name(g)).collect::<Vec<_>>().join(" and "))));
    }
    let graph = json(FOG_GRAPHS[1]).ok_or_else(|| left_out("the ScreenspaceFogEnv graph cannot be read".to_string()))?;
    // A material's own value for a parameter wins, and an empty one (`{}`) stands for zero; else the graph's node holds the value.
    let parameter = |name: &str| -> Option<serde_json::Value> {
        let own = instances[1]["custom_parameters"].as_array().into_iter().flatten().find(|p| p["name"].as_str() == Some(name)).and_then(|p| p["parameters"].get(0).cloned());
        own.or_else(|| graph["nodes"].as_array()?.iter().find(|n| n["custom_parameter"].as_str() == Some(name))?["parameters"].get(0).cloned())
    };
    let texture_path = parameter("1.Fog_Texture").and_then(|p| p["path"].as_str().map(crate::ui::links::normalize)).ok_or_else(|| left_out("its material names no fog texture".to_string()))?;
    let texture = (files.one)(&texture_path).ok_or_else(|| "not in the index".to_string()).and_then(|b| MeshTexture::from_dds(&b)).map_err(|e| left_out(format!("its texture {} cannot be read ({e})", file_name(&texture_path))))?;
    let ambient = parameter("6.Ambient_Light").map_or([0.0; 3], |p| {
        let srgb = p["srgb"].as_bool() == Some(true);
        let value = |i: usize| p["value"].get(i).and_then(serde_json::Value::as_f64).map_or(0.0, |v| v as f32);
        [0, 1, 2].map(|i| if srgb { value(i).max(0.0).powf(2.2) } else { value(i) })
    });
    let number = |name: &str| parameter(name).and_then(|p| p["value"].as_f64()).map_or(0.0, |v| v as f32);
    let occlusion = number("7.Ambient_Occlusion");
    let wind_speed = number("Speed_multi");
    let fixed = parameter("7.Use_WorldPosition").and_then(|p| p["value"].as_bool()) == Some(true);
    let origin = parameter("8.Origin_WorldPosition").map(|p| [0, 1].map(|i| p["value"].get(i).and_then(serde_json::Value::as_f64).map_or(0.0, |v| v as f32)));
    let thinned_at = if fixed { origin.or(Some([0.0; 2])) } else { None };
    let span = heights.size.map(|texels| (texels / heights.per_tile) as f32 * TILE);
    Ok(ScreenFog { texture, ambient, occlusion, wind_speed, thinned_at, heights: heights.levels(), span })
}

/// The clip an object plays when nothing moves it: its controller's `default_animation`, else an idle or the first.
/// Whether the animation metadata the object's `AnimationController` names marks `clip` to play once; a clip it does not list loops.
fn plays_once(path: &str, clip: &str, loader: &mut crate::ui::object_viewer::Loader<'_>) -> bool {
    let chain = crate::ui::animated_object_viewer::chain(path, loader);
    let metadata = chain.iter().rev().find_map(|(_, doc)| doc.components.iter().filter(|c| c.name == "AnimationController").find_map(|c| c.props.iter().find(|p| p.key == "metadata").map(|p| p.value.trim().trim_matches('"').to_string())));
    let Some(amd) = metadata.and_then(|m| loader(&crate::ui::links::normalize(&m))) else { return false };
    let Ok(amd) = crate::parsers::text_formats::amd::parse(&crate::parsers::utils::decode_text_lossy(&amd)) else { return false };
    amd.groups.iter().find(|g| g.name.eq_ignore_ascii_case(clip)).is_some_and(|g| g.animation_type == "once")
}

/// The clip of `skeleton` a script left the object playing: by name, or by its place among the skeleton's clips.
fn scripted_clip(pose: Option<&crate::level_gen::story::Pose>, skeleton: &Skeleton) -> Option<usize> {
    match pose?.clip.as_ref()? {
        crate::level_gen::story::Clip::Named(name) => skeleton.clips.iter().position(|c| c.name.eq_ignore_ascii_case(name)),
        crate::level_gen::story::Clip::Numbered(n) => (*n < skeleton.clips.len()).then_some(*n),
    }
}

fn resting_clip(path: &str, skeleton: &Skeleton, loader: &mut crate::ui::object_viewer::Loader<'_>) -> Option<usize> {
    let chain = crate::ui::animated_object_viewer::chain(path, loader);
    let named = chain.iter().rev().find_map(|(_, doc)| doc.components.iter().filter(|c| c.name == "AnimationController").find_map(|c| c.props.iter().find(|p| p.key == "default_animation").map(|p| p.value.trim().to_string())));
    named.and_then(|name| skeleton.clips.iter().position(|c| c.name.eq_ignore_ascii_case(&name))).or_else(|| crate::ui::animated_object_viewer::first_clip(skeleton))
}

/// Each tile shape of `scene` with its pipelines as the client lists their graphs, by shape number; `written` gives a material's path as the files write it, and a shape whose material cannot be read has none.
pub fn tile_pipelines(scene: &MeshData, written: &HashMap<String, String>, files: &Files) -> Vec<(usize, Vec<Vec<String>>)> {
    use crate::ui::mesh_preview::MeshKind;
    let mut paths: Vec<String> = scene.materials.iter().zip(&scene.drawn).filter(|(_, d)| d.kind == MeshKind::Tile).filter_map(|(m, _)| m.clone()).collect();
    paths.sort();
    paths.dedup();
    let docs: HashMap<&str, serde_json::Value> = paths
        .iter()
        .zip((files.many)(&paths))
        .filter_map(|(path, bytes)| {
            let text = crate::parsers::utils::decode_text_lossy(&bytes?);
            Some((path.as_str(), serde_json::from_str(&text[text.find('{')?..]).ok()?))
        })
        .collect();
    scene
        .drawn
        .iter()
        .enumerate()
        .filter(|(_, d)| d.kind == MeshKind::Tile)
        .filter_map(|(i, d)| {
            let key = scene.materials.get(i)?.as_deref()?;
            Some((i, crate::shader::names::tile_graphs(written.get(key).map_or(key, String::as_str), docs.get(key)?, d.format?)))
        })
        .collect()
}

/// Gives the level's opaque, cut-out and blended tile shapes the game's own shaders: the client at `exe` names each shape's pipeline (its answers kept in `keep`), and the shipped stages are converted with the constants and textures each pipeline sets.
pub fn shade(hideout: &Hideout, exe: &[u8], source: crate::level_gen::client::Source, keep: &std::path::Path, files: &Files) -> Result<crate::ui::mesh_preview::GameShading, String> {
    use crate::shader::{cache, names, params};
    use crate::ui::mesh_preview::{texture_paths, GamePipeline, GameShading, HalfTexture, GGX_LOOKUP};
    let Some(scene) = hideout.scene.as_ref() else { return Err("the area has no ground".to_string()) };
    let shapes = tile_pipelines(scene, &hideout.written, files);
    let wanted: Vec<(Vec<String>, u64)> = shapes.iter().filter_map(|(_, lists)| lists.first()).map(|l| (l.clone(), names::OPAQUE_PASS)).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    if wanted.is_empty() {
        return Err("no tile shape names a material".to_string());
    }
    let read = |p: &str| (files.one)(p);
    let kept = names::name_all(exe, source, &keep.join("client.zst"), &keep.join("shaders.zst"), &keep.join("shader_names.json"), &wanted, &read, &|_| {})?;
    let library = params::Library::read(&read)?;
    let (mut pipelines, mut index_of, mut failed) = (Vec::new(), HashMap::new(), Vec::new());
    let mut shadowless = std::collections::HashSet::new();
    for (graphs, pass) in &wanted {
        let Some(names::Named { stages, blend, numbers }) = kept.get(graphs, *pass) else { continue };
        if !names::casts_shadow(*blend) {
            shadowless.insert(graphs);
        }
        // The rest are water, or drawn into depth or shadow alone, which this view does itself.
        if !names::DRAWN.contains(blend) {
            continue;
        }
        let built = (|| -> Result<GamePipeline, String> {
            let convert = |slot: u8| -> Result<cache::Converted, String> {
                let name = stages.iter().find(|(s, _)| *s == slot).map(|(_, n)| n.as_str()).ok_or("the client names no stage for it")?;
                let file = (files.one)(&cache::path(name)).ok_or_else(|| format!("its shader {name} is not shipped"))?;
                cache::to_glsl(&cache::spirv(&file)?)
            };
            Ok(GamePipeline { vertex: convert(0)?, pixel: convert(1)?, params: params::of_pipeline(graphs, numbers, &library, &read)?, cut: params::alpha_cut(graphs, &read)?.unwrap_or(names::default_cut(*blend)), mode: *blend })
        })();
        match built {
            Ok(pipeline) => {
                index_of.insert(graphs.clone(), pipelines.len());
                pipelines.push(pipeline);
            }
            Err(why) => failed.push(why),
        }
    }
    let mut by_shape = vec![None; scene.shapes.len()];
    for (shape, lists) in &shapes {
        if let Some(at) = lists.first().and_then(|l| index_of.get(l)) {
            by_shape[*shape] = Some(*at);
        }
    }
    let shadowless = shapes.iter().filter(|(_, lists)| lists.first().is_some_and(|l| shadowless.contains(l))).map(|(shape, _)| *shape).collect();
    let paths = texture_paths(&pipelines.iter().map(|p| p.params.clone()).collect::<Vec<_>>());
    let textures: HashMap<String, MeshTexture> = paths
        .into_par_iter()
        .filter_map(|path| {
            // PoE 2 keeps some textures only as a `.dds.header` stub of their smallest mips.
            let bytes = (files.one)(&path).or_else(|| (files.one)(&format!("{path}.header")))?;
            Some((path, MeshTexture::from_dds_largest(&bytes, GAME_TEXTURE_LARGEST).ok()?))
        })
        .collect();
    let ggx = (files.one)(GGX_LOOKUP).and_then(|b| HalfTexture::from_dds(&b).ok());
    let tried = pipelines.len() + failed.len();
    let shading = GameShading { pipelines, by_shape, textures, ggx, shadowless, notes: Default::default(), fallen: Default::default() };
    if let Some(why) = failed.first() {
        shading.note(format!("{} of the {} tile pipelines are drawn by this view's own shaders, since the game's could not be made ready: {why}.", failed.len(), tried));
    }
    Ok(shading)
}

/// The widest level of a texture the game's shaders are given; a level has hundreds, and at full size they would not fit in memory.
const GAME_TEXTURE_LARGEST: u32 = 256;

/// Takes out of each object's mesh the shapes whose materials the game draws as effects, and returns them by object as models in their looks.
fn effect_shapes(objects: &mut HashMap<String, Object>, files: &Files) -> Vec<(String, EffectLook, ParticleMesh)> {
    let mut keys: Vec<&str> = objects.values().filter_map(|o| o.mesh.as_ref()).flat_map(|m| m.materials.iter().flatten().map(String::as_str)).collect();
    keys.sort_unstable();
    keys.dedup();
    let looks: HashMap<String, EffectLook> = keys
        .into_par_iter()
        .map_init(crate::ui::effects::look::Graphs::default, |graphs, key| {
            let mut loader = |p: &str| (files.one)(p);
            EffectLook::of_effect_material(key, graphs, &mut loader).map(|look| (key.to_string(), look))
        })
        .flatten()
        .collect();
    let mut found = Vec::new();
    for (path, object) in objects.iter_mut() {
        let Some(mesh) = &mut object.mesh else { continue };
        let mut by_material: Vec<(&str, Vec<usize>)> = Vec::new();
        for (shape, key) in mesh.materials.iter().enumerate() {
            let Some((key, _)) = key.as_deref().and_then(|k| looks.get_key_value(k)) else { continue };
            match by_material.iter_mut().find(|(k, _)| *k == key.as_str()) {
                Some((_, shapes)) => shapes.push(shape),
                None => by_material.push((key, vec![shape])),
            }
        }
        let dropped: Vec<usize> = by_material.iter().flat_map(|(_, shapes)| shapes.iter().copied()).collect();
        for (key, shapes) in &by_material {
            if let Some(model) = ParticleMesh::of_shapes(mesh, shapes) {
                found.push((path.clone(), looks[*key].clone(), model));
            }
        }
        mesh.drop_shapes(&dropped);
    }
    found
}

/// The ground's triangles by the tile they reach, to stand objects on.
struct Heights {
    cells: HashMap<[i64; 2], Vec<[[f32; 3]; 3]>>,
}

impl Heights {
    fn new(ground: Option<&MeshData>) -> Self {
        let mut cells: HashMap<[i64; 2], Vec<[[f32; 3]; 3]>> = HashMap::new();
        if let Some(mesh) = ground {
            for (_, start, count) in mesh.shapes.iter().filter(|s| crate::ui::mesh_preview::is_ground_shape(&s.0)) {
                for triangle in mesh.indices[start * 3..(start + count) * 3].as_chunks::<3>().0 {
                    let corners = triangle.map(|i| mesh.positions[i as usize]);
                    let low = [0, 1].map(|k| (corners.iter().map(|c| c[k]).fold(f32::INFINITY, f32::min) / TILE).floor() as i64);
                    let high = [0, 1].map(|k| (corners.iter().map(|c| c[k]).fold(f32::NEG_INFINITY, f32::max) / TILE).floor() as i64);
                    for x in low[0]..=high[0].min(low[0] + 64) {
                        for y in low[1]..=high[1].min(low[1] + 64) {
                            cells.entry([x, y]).or_default().push(corners);
                        }
                    }
                }
            }
        }
        Heights { cells }
    }

    /// The heights of the ground under a point, highest first (the game's up is -z).
    fn under(&self, [x, y]: [f32; 2]) -> Vec<f32> {
        let cell = [(x / TILE).floor() as i64, (y / TILE).floor() as i64];
        let mut found: Vec<f32> = self
            .cells
            .get(&cell)
            .into_iter()
            .flatten()
            .filter_map(|[a, b, c]| {
                let d = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
                if d.abs() < 1e-6 {
                    return None;
                }
                let u = ((b[1] - c[1]) * (x - c[0]) + (c[0] - b[0]) * (y - c[1])) / d;
                let v = ((c[1] - a[1]) * (x - c[0]) + (a[0] - c[0]) * (y - c[1])) / d;
                (u >= 0.0 && v >= 0.0 && u + v <= 1.0).then(|| u * a[2] + v * b[2] + (1.0 - u - v) * c[2])
            })
            .collect();
        found.sort_by(f32::total_cmp);
        found
    }

    fn at(&self, point: [f32; 2]) -> f32 {
        self.under(point).first().copied().unwrap_or(0.0)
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

const SEEDED: &str = "Outside a hideout the game draws tiles at random from the level's seed; this shows the first tile that fits each slot.";

/// The `.gt` ground types named, read once each, by their lower-case path.
fn read_grounds(named: Vec<String>, files: &Files) -> HashMap<String, FillGround> {
    let mut named: Vec<String> = named.into_iter().filter(|g| !g.is_empty()).map(|g| g.to_ascii_lowercase()).collect();
    named.sort();
    named.dedup();
    named
        .iter()
        .zip((files.many)(&named))
        .filter_map(|(path, bytes)| {
            let gt = crate::parsers::text_formats::gt::parse(&crate::parsers::utils::decode_text_lossy(&bytes?)).ok()?;
            Some((path.clone(), FillGround { flags: GroundFlags::of(&gt), interchangeable: gt.bool4.unwrap_or(false), name: gt.name }))
        })
        .collect()
}

/// Which room of a room set to lay out.
enum Room<'a> {
    First,
    At(&'a str),
    Tagged(&'a str),
}

fn beside(folder: &str, file: &str) -> String {
    if file.contains('/') { file.to_string() } else { format!("{folder}{file}") }
}

fn counted(n: usize, thing: &str) -> String {
    format!("{n} {thing}{}", if n == 1 { "" } else { "s" })
}

/// The `.ao` a key of `Prop::key` reads.
fn object_of(key: &str) -> &str {
    key.split('\n').next().unwrap_or(key)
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
        // Clips and effects run from when the level is first shown, so a clip that plays once is seen playing.
        let now = ui.input(|i| i.time);
        let shown_at = ui.data_mut(|d| *d.get_temp_mut_or_insert_with(egui::Id::new(("level_shown_at", id)), || now));
        let t = now - shown_at;
        let frame = hideout.effects.as_ref().map(|effects| effects.frame(t));
        let palette = hideout.movers.as_ref().map(|movers| movers.palette(t));
        let motion = (frame.is_some() || palette.is_some()).then(|| crate::ui::mesh_preview::Motion {
            posed: None,
            joints: &[],
            links: &[],
            version: 0,
            effects: hideout.effects.as_ref().zip(frame.as_ref()).map(|(effects, frame)| crate::ui::effects::Shown { frame, looks: &effects.looks, meshes: &effects.meshes }),
            bounds: None,
            palette: palette.as_deref(),
        });
        if motion.is_some() {
            ui.ctx().request_repaint();
        }
        match &hideout.scene {
            Some(scene) => MeshPreview::show_posed(ui, id, scene, motion.as_ref(), hideout.lighting.as_ref(), preview, materials, wanted),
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
        if let Some(env) = &hideout.env {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Light").weak());
                links::labelled_link(ui, &file_name(env), env, opened);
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
        if !hideout.objects.is_empty() {
            let placed: usize = hideout.objects.iter().map(|(_, n)| n).sum();
            egui::CollapsingHeader::new(format!("{} in {}", counted(hideout.objects.len(), "object"), counted(placed, "place"))).id_salt(("hideout_objects", id)).default_open(false).show(ui, |ui| {
                for (path, uses) in &hideout.objects {
                    ui.horizontal(|ui| {
                        ui.add_sized([32.0, 16.0], egui::Label::new(RichText::new(format!("{uses}×")).weak().small()));
                        links::labelled_link(ui, &file_name(path), path, opened);
                    });
                }
            });
        }
        if hideout.lights > 0 {
            ui.label(counted(hideout.lights, "point light"));
        }
        let shading = hideout.lighting.as_ref().and_then(|l| l.game.get());
        if let Some(shading) = shading.filter(|s| !s.pipelines.is_empty()) {
            ui.label(format!("{} drawn by the game's shaders", counted(shading.drawn(), "tile shape")));
        }
        let game_notes = shading.map(|s| s.notes()).unwrap_or_default();
        if !hideout.left_out.is_empty() || !game_notes.is_empty() {
            ui.add_space(6.0);
            ui.strong("Left out");
            for line in hideout.left_out.iter().chain(&game_notes) {
                ui.label(RichText::new(line).small().color(Color32::from_rgb(245, 158, 11)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::arm::{Corner, Edge};

    #[test]
    fn an_object_lights_as_its_unnamed_state_sets_its_point_lights() {
        let torch = crate::parsers::object_dsl::parse(
            "version 3\nclient\n{\n\tLights\n\t{\n\t\tdisable_mesh_lights = true\n\t\tlight = \"point_light\"\n\t\t\tstyle_speed = 4\n\t\t\tstate = \"off\"\n\t\t\t\tcolour = \"1 1 1\"\n\t\t\t\tradius = 0\n\t\t\tstate = \"\"\n\t\t\t\tcolour = \"2.2 0.65 0.14\"\n\t\t\t\tposition = \"0.2 0 -197\"\n\t\t\t\tradius = 400\n\t\tlight = \"spot_light\"\n\t\t\tstate = \"\"\n\t\t\t\tradius = 300\n\t\tlight = \"point_light\"\n\t\t\tstate = \"lit\"\n\t\t\t\tcolour = \"1 0.2 0\"\n\t\t\t\tradius = 200\n\t}\n}\n",
        );
        let lights = lights_of(&[("torch.ao".to_string(), torch)], None);
        assert_eq!(lights, vec![PointLight { at: [0.2, 0.0, -197.0], colour: [2.2, 0.65, 0.14], radius: 400.0 }, PointLight { at: [0.0; 3], colour: [1.0, 0.2, 0.0], radius: 200.0 }]);
        let off = lights_of(&[("torch.ao".to_string(), crate::parsers::object_dsl::parse("version 3\nclient\n{\n\tLights\n\t{\n\t\tlight = \"point_light\"\n\t\t\tstate = \"off\"\n\t\t\t\tradius = 0\n\t\t\tstate = \"\"\n\t\t\t\tradius = 400\n\t}\n}\n"))], Some("off"));
        assert!(off.is_empty(), "a script that sets the off state leaves the torch unlit");
    }

    /// The vertex shaders' `bend`, step for step: where a moving vertex lands and which way its normal points.
    fn bend(palette: &[f32], bind: &[f32], skin: [u32; 4]) -> ([f32; 3], [f32; 3]) {
        let base = (skin[0] & 0x7fff_ffff) as usize;
        let bones = [skin[1] & 0xffff, skin[1] >> 16, skin[2] & 0xffff, skin[2] >> 16];
        let mut weights = skin[3].to_le_bytes().map(f32::from);
        let total: f32 = weights.iter().sum();
        if total <= 0.0 {
            weights = [1.0, 0.0, 0.0, 0.0];
        } else {
            weights = weights.map(|w| w / total);
        }
        let mut rows = [[0.0f32; 4]; 3];
        for (bone, weight) in bones.iter().zip(weights).filter(|(_, w)| *w > 0.0) {
            let m = (base + *bone as usize) * 12;
            for (k, row) in rows.iter_mut().enumerate() {
                for (c, cell) in row.iter_mut().enumerate() {
                    *cell += weight * palette[m + k * 4 + c];
                }
            }
        }
        let p = [bind[0], bind[1], bind[2], 1.0];
        let at = rows.map(|r| (0..4).map(|c| r[c] * p[c]).sum::<f32>());
        let n = rows.map(|r| (0..3).map(|c| r[c] * bind[4 + c]).sum::<f32>());
        let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-9);
        (at, n.map(|v| v / length))
    }

    #[test]
    #[ignore]
    fn a_moving_copy_bends_on_the_card_where_its_pose_puts_it_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let bundles = crate::bundles::extract::FileByFile::new(&index, Some(&reader), None);
        let mut loader = |p: &str| bundles.read(p);
        let path = "Metadata/NPC/Four_Act1/EzomyteCivilianFemale01NoPhys_Lumbermill.ao";
        let object = crate::ui::animated_object_viewer::AnimatedObject::load_playing(path, None, &crate::ui::effects::Packs::default(), &mut loader).expect("the civilian loads");
        let (mesh, skeleton) = (object.mesh.expect("it has a mesh"), Arc::new(object.skeleton.expect("it has a skeleton")));
        let clip = resting_clip(path, &skeleton, &mut loader).expect("it rests in a clip");
        let rig = ObjectRig::of(&mesh, &skeleton, clip, true).expect("its clip moves it");
        let spot = Spot { linear: [[0.0, -1.2, 0.0], [1.2, 0.0, 0.0], [0.0, 0.0, -1.2]], at: [500.0, -300.0, 20.0] };
        assert!(mirrors(&spot.linear));
        let (first, start, t) = (3, 0.25, 0.7);
        let movers = Movers { kinds: vec![Mover { skeleton: skeleton.clone(), clip, looping: true, copies: vec![(spot, start, first)] }], matrices: first + skeleton.bind.len() };
        let palette = movers.palette(t);
        let c = &skeleton.clips[clip];
        let frame = (t + start).rem_euclid(c.seconds() as f64) as f32 * c.fps;
        let posed = mesh.posed(&skeleton.skinning(&skeleton.pose(Some(clip), frame)));
        let part = Part { mesh: &mesh, linear: spot.linear, at: spot.at };
        let mut checked = 0;
        for v in (0..mesh.positions.len()).step_by(37) {
            let (at, normal) = bend(&palette, &rig.bind[v * 12..v * 12 + 12], packed_skin(first, true, &rig.skin[v]));
            let want = part.place(posed.positions[v]);
            let off = (0..3).map(|k| (at[k] - want[k]).abs()).fold(0.0f32, f32::max);
            assert!(off < 0.05, "vertex {v} lands {off} units from its pose: {at:?} against {want:?}");
            let n = posed.normals[v];
            if n != [0.0; 3] {
                let turned = spot.linear.map(|row| row[0] * n[0] + row[1] * n[1] + row[2] * n[2]);
                let length = (turned[0] * turned[0] + turned[1] * turned[1] + turned[2] * turned[2]).sqrt();
                let along = (0..3).map(|k| normal[k] * turned[k] / length).sum::<f32>();
                assert!(along > 0.999, "vertex {v}'s normal turns away from its pose's ({along})");
            }
            checked += 1;
        }
        println!("{checked} vertices of {} bend where the software pose puts them, at frame {frame:.1} of {}", mesh.positions.len(), c.name);
    }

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
    fn each_client_orientation_lies_as_its_edge_table_says() {
        for (o, from) in crate::level_gen::tiles::EDGE_FROM.iter().enumerate() {
            assert_eq!(Lie::of_orientation(o as u8).edges([0, 1, 2, 3]), *from, "orientation {o}");
        }
    }

    #[test]
    fn a_tile_of_one_piece_draws_cell_by_cell_where_it_draws_whole() {
        use crate::parsers::tdt::{Cell, FROM_SOUTH, FROM_WEST};
        let [w, h] = [3u32, 2];
        let cells: Vec<Cell> = (0..h).flat_map(|y| (0..w).map(move |x| Cell { flags: if x > 0 { FROM_WEST } else { 0 } | if y > 0 { FROM_SOUTH } else { 0 }, ..Cell::default() })).collect();
        let apply = |(m, o): (Turn, [f32; 2]), [x, y]: [f32; 2]| [m[0][0] * x + m[0][1] * y + o[0], m[1][0] * x + m[1][1] * y + o[1]];
        for lie in Lie::ALL {
            assert_eq!(Lie::of_orientation(lie.orientation()), lie);
            let whole = lie.transform(w as f32 * TILE, h as f32 * TILE);
            let table = pieces::table([w, h], &cells, lie.orientation()).unwrap();
            for (i, d) in table.cells.iter().enumerate() {
                let corner = [(i % table.size[0]) as f32 * TILE, (i / table.size[0]) as f32 * TILE];
                for point in [[10.0, 20.0], [200.0, 30.0], [125.0, 240.0]] {
                    let [x, y] = apply(Lie::of_orientation(d.orientation).transform(TILE, TILE), point);
                    let cell = d.cell.map(|n| n as f32 * TILE);
                    let expected = apply(whole, [cell[0] + point[0], cell[1] + point[1]]);
                    assert!((corner[0] + x - expected[0]).abs() < 0.01 && (corner[1] + y - expected[1]).abs() < 0.01, "{lie:?} cell {i}");
                }
            }
        }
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
    fn clearfells_fog_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let one = |p: &str| crate::bundles::extract::find_file_info_by_path(&index, p).and_then(|f| crate::bundles::extract::extract_bundle_file_sync(f, &index, Some(&reader), None));
        let many = |paths: &[String]| crate::bundles::extract::extract_many(paths, &index, Some(&reader), None);
        let files = Files { one: &one, many: &many };
        let layout = std::env::var("LEVEL_GEN_LAYOUT").expect("LEVEL_GEN_LAYOUT names Clearfell Encampment laid out by the client");
        let layout: crate::level_gen::client::Layout = serde_json::from_str(&std::fs::read_to_string(layout).unwrap()).unwrap();
        let (lighting, note) = Hideout::lighting("Metadata/EnvironmentSettings/Gallows/1_town.env", &files, Some(&layout.heights)).unwrap();
        assert_eq!(note, None);
        let fog = lighting.fog.expect("Clearfell Encampment has fog");
        assert_eq!((fog.ambient, fog.occlusion, fog.wind_speed, fog.thinned_at), ([0.0; 3], 1.0, 1.0, None));
        assert_eq!(fog.span, [33.0 * TILE, 30.0 * TILE]);
        let sizes: Vec<[usize; 2]> = fog.heights.iter().map(|(size, _)| *size).collect();
        assert_eq!((sizes.first(), sizes.last(), sizes.len()), (Some(&[330, 300]), Some(&[1, 1]), 9), "{sizes:?}");
    }

    /// `LEVEL_GEN_LAYOUT=<Clearfell Encampment's layout.json>`: the healing well's cutout only overrides depth, its walls draw after it, and its water, which only its graph describes, is named.
    #[test]
    #[ignore]
    fn clearfells_well_real_data() {
        use crate::ui::material_viewer::{is_depth_override, is_opaque_pass, is_untextured, is_water};
        let (reader, index) = crate::parsers::real_source();
        let one = |p: &str| crate::bundles::extract::find_file_info_by_path(&index, p).and_then(|f| crate::bundles::extract::extract_bundle_file_sync(f, &index, Some(&reader), None));
        let many = |paths: &[String]| crate::bundles::extract::extract_many(paths, &index, Some(&reader), None);
        let files = Files { one: &one, many: &many };
        let json = |path: &str| -> serde_json::Value {
            let text = crate::parsers::utils::decode_text_lossy(&one(path).unwrap_or_else(|| panic!("{path} is in the index")));
            serde_json::from_str(&text[text.find('{').unwrap()..]).unwrap()
        };
        let blend = |graph: &str| one(graph).and_then(|b| {
            let text = crate::parsers::utils::decode_text_lossy(&b);
            serde_json::from_str::<serde_json::Value>(&text[text.find('{')?..]).ok()?["overriden_blend_mode"].as_str().map(str::to_string)
        });
        let cutout = json("Art/Textures/Misc/cutoutc.mat");
        assert!(is_depth_override(&cutout, blend) && !is_opaque_pass(&cutout, blend));
        for wall in ["Art/Textures/Environment/Woods/Clearfell/ForestWellc.mat", "Art/Textures/Environment/Woods/Clearfell/ForestWellInner01c.mat"] {
            let wall = json(wall);
            assert!(!is_opaque_pass(&wall, blend) && !is_depth_override(&wall, blend) && !is_untextured(&wall));
        }
        let water = json("Art/Models/Misc/Shrines/Wells/Textures/WellWaterc.mat");
        assert!(is_untextured(&water) && !is_water(&water, blend));
        let layout = std::env::var("LEVEL_GEN_LAYOUT").expect("LEVEL_GEN_LAYOUT names Clearfell Encampment laid out by the client");
        let layout: crate::level_gen::client::Layout = serde_json::from_str(&std::fs::read_to_string(layout).unwrap()).unwrap();
        let graph = "Metadata/Terrain/Gallows/Act1/1_Town_ExileEncampment/Graphs/town_W_1.tgr";
        let town = Hideout::generated("Clearfell Encampment", &layout, graph, "Metadata/EnvironmentSettings/Gallows/1_town.env", &[], &files);
        let note = town.left_out.iter().find(|n| n.contains("name no texture")).unwrap_or_else(|| panic!("{:#?}", town.left_out));
        assert!(note.to_ascii_lowercase().contains("wellwaterc.mat"), "{note}");
        println!("{note}");
    }

    /// As below: Clearfell's opaque tile shapes get the game's stages, constants, textures and lookup, written to `SHADER_GLSL_OUT` when it is set.
    #[test]
    #[ignore]
    fn clearfell_shades_in_the_games_shaders_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let one = |p: &str| crate::bundles::extract::find_file_info_by_path(&index, p).and_then(|f| crate::bundles::extract::extract_bundle_file_sync(f, &index, Some(&reader), None));
        let many = |paths: &[String]| crate::bundles::extract::extract_many(paths, &index, Some(&reader), None);
        let files = Files { one: &one, many: &many };
        let layout = std::env::var("LEVEL_GEN_LAYOUT").expect("LEVEL_GEN_LAYOUT names Clearfell Encampment laid out by the client");
        let layout: crate::level_gen::client::Layout = serde_json::from_str(&std::fs::read_to_string(layout).unwrap()).unwrap();
        let graph = "Metadata/Terrain/Gallows/Act1/1_Town_ExileEncampment/Graphs/town_W_1.tgr";
        let town = Hideout::generated("Clearfell Encampment", &layout, graph, "Metadata/EnvironmentSettings/Gallows/1_town.env", &[], &files);
        let exe = std::fs::read(std::env::var("LEVEL_GEN_CLIENT").expect("LEVEL_GEN_CLIENT names the client")).unwrap();
        let started = std::path::PathBuf::from(std::env::var("LEVEL_GEN_SNAPSHOT").expect("LEVEL_GEN_SNAPSHOT names the started client"));
        let bundles = crate::bundles::extract::FileByFile::new(&index, Some(&reader), None);
        let (read, holds, list) = (|p: &str| bundles.read(p), |p: &str| bundles.holds(p), |p: &str| bundles.list(p));
        let source = crate::level_gen::client::Source { read: &read, holds: &holds, list: &list };
        let clock = std::time::Instant::now();
        let shading = shade(&town, &exe, source, started.parent().unwrap(), &files).unwrap();
        let named = texture_paths_of(&shading);
        let unread: Vec<&String> = named.iter().filter(|p| !shading.textures.keys().any(|k| k.eq_ignore_ascii_case(p))).collect();
        println!("{} pipelines for {} shapes in {:?}; {} textures named, {} unread {unread:?}; GGX lookup {}; notes {:?}", shading.pipelines.len(), shading.by_shape.iter().flatten().count(), clock.elapsed(), named.len(), unread.len(), shading.ggx.is_some(), shading.notes());
        let unmet: Vec<(usize, Vec<String>)> = shading.pipelines.iter().enumerate().map(|(i, p)| (i, p.unmet())).filter(|(_, u)| !u.is_empty()).collect();
        println!("{} pipelines need what this view does not give: {unmet:?}", unmet.len());
        let scene = town.scene.as_ref().unwrap();
        let pass = |s: &crate::shader::cache::Converted| s.blocks.iter().find(|b| b.name == "cpass_cb").map(|b| (b.size, b.fields.iter().map(|f| (f.name.clone(), f.offset)).collect::<Vec<_>>()));
        let passes: Vec<_> = shading.pipelines.iter().flat_map(|p| [pass(&p.vertex), pass(&p.pixel)]).flatten().collect();
        assert!(passes.windows(2).all(|w| w[0] == w[1]), "one pass buffer serves every pipeline");
        for (i, pipeline) in shading.pipelines.iter().enumerate() {
            let shape = shading.by_shape.iter().position(|p| *p == Some(i)).unwrap();
            let material = scene.materials[shape].as_deref().unwrap_or("none");
            assert!(pipeline.unset().is_empty() || !pipeline.unmet().is_empty(), "#{i} {material}: {:?}", pipeline.unset());
            if pipeline.mode != 7 {
                println!("#{i} {material} in mode {} cuts out below {:.3}", pipeline.mode, pipeline.cut);
            }
            // Loops run as many times as these say, so a wrong one can hang the card.
            for field in [&pipeline.vertex, &pipeline.pixel].iter().flat_map(|s| &s.blocks).filter(|b| b.name == "cpipeline_cb").flat_map(|b| &b.fields).filter(|f| f.integer && f.used) {
                if let Some(crate::shader::params::Held::Numbers(steps)) = pipeline.constant(&field.name).map(|p| &p.held) {
                    println!("#{i} {material} {} = {steps:?}", field.name);
                    assert!(steps.iter().all(|s| s.fract() == 0.0 && (0.0..=64.0).contains(s)), "#{i} {}: {steps:?}", field.name);
                }
            }
            // The client numbers this one's colour texture first, though its graph lists the normal map first.
            if material.to_ascii_lowercase().ends_with("blacksmithc.mat") {
                let first = pipeline.params.iter().find(|p| p.name == "input_texture__0").unwrap();
                assert!(matches!(&first.held, crate::shader::params::Held::Texture { path: Some(p), srgb: true } if p.ends_with("BlackSmith_colour_DXT5.dds")), "{:?}", first.held);
            }
            if std::env::var("SHADER_HELD").is_ok_and(|of| of.split(',').any(|n| n.parse() == Ok(i))) {
                println!("#{i} {material}");
                pipeline.params.iter().for_each(|p| println!("  {} = {:?} ({:?})", p.name, p.held, p.custom));
            }
        }
        if let Some(out) = std::env::var_os("SHADER_GLSL_OUT").map(std::path::PathBuf::from) {
            for (i, pipeline) in shading.pipelines.iter().enumerate() {
                std::fs::write(out.join(format!("game{i}.vert")), &pipeline.vertex.source).unwrap();
                std::fs::write(out.join(format!("game{i}.frag")), &pipeline.pixel.source).unwrap();
            }
        }
        assert!(shading.ggx.is_some());
        assert!(!shading.pipelines.is_empty());
    }

    fn texture_paths_of(shading: &crate::ui::mesh_preview::GameShading) -> Vec<String> {
        crate::ui::mesh_preview::texture_paths(&shading.pipelines.iter().map(|p| p.params.clone()).collect::<Vec<_>>())
    }

    /// `LEVEL_GEN_LAYOUT` as above, `LEVEL_GEN_CLIENT` the 1.0.0.5 client and `LEVEL_GEN_SNAPSHOT` it started: every pipeline the client names for Clearfell's tile shapes ships compiled.
    #[test]
    #[ignore]
    fn clearfells_tiles_take_shipped_shaders_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let one = |p: &str| crate::bundles::extract::find_file_info_by_path(&index, p).and_then(|f| crate::bundles::extract::extract_bundle_file_sync(f, &index, Some(&reader), None));
        let many = |paths: &[String]| crate::bundles::extract::extract_many(paths, &index, Some(&reader), None);
        let files = Files { one: &one, many: &many };
        let layout = std::env::var("LEVEL_GEN_LAYOUT").expect("LEVEL_GEN_LAYOUT names Clearfell Encampment laid out by the client");
        let layout: crate::level_gen::client::Layout = serde_json::from_str(&std::fs::read_to_string(layout).unwrap()).unwrap();
        let graph = "Metadata/Terrain/Gallows/Act1/1_Town_ExileEncampment/Graphs/town_W_1.tgr";
        let town = Hideout::generated("Clearfell Encampment", &layout, graph, "Metadata/EnvironmentSettings/Gallows/1_town.env", &[], &files);
        let scene = town.scene.as_ref().expect("Clearfell Encampment has ground");
        let pipelines = tile_pipelines(scene, &town.written, &files);
        let wanted: Vec<(Vec<String>, u64)> = pipelines.iter().flat_map(|(_, lists)| lists.iter().map(|l| (l.clone(), crate::shader::names::OPAQUE_PASS))).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        let exe = std::fs::read(std::env::var("LEVEL_GEN_CLIENT").expect("LEVEL_GEN_CLIENT names the client")).unwrap();
        let started = std::path::PathBuf::from(std::env::var("LEVEL_GEN_SNAPSHOT").expect("LEVEL_GEN_SNAPSHOT names the started client"));
        let bundles = crate::bundles::extract::FileByFile::new(&index, Some(&reader), None);
        let (read, holds, list) = (|p: &str| bundles.read(p), |p: &str| bundles.holds(p), |p: &str| bundles.list(p));
        let source = crate::level_gen::client::Source { read: &read, holds: &holds, list: &list };
        let scratch = std::env::temp_dir().join("ggpk-explorer-shader-names");
        let _ = std::fs::create_dir_all(&scratch);
        let clock = std::time::Instant::now();
        let kept = crate::shader::names::name_all(&exe, source, &started, &scratch.join("shaders.zst"), &scratch.join("names.json"), &wanted, &|p| one(p), &|s| println!("{s} at {:?}", clock.elapsed())).unwrap();
        let (mut unshipped, mut other) = (Vec::new(), Vec::new());
        for (graphs, pass) in &wanted {
            for (slot, name) in &kept.get(graphs, *pass).unwrap().stages {
                if crate::bundles::extract::find_file_info_by_path(&index, &crate::shader::cache::path(name)).is_none() {
                    let line = format!("{slot}:{name} {graphs:?}");
                    if *slot <= 1 { unshipped.push(line) } else { other.push(line) }
                }
            }
        }
        println!("{} tile shapes, {} pipelines, named in {:?}; other passes not shipped:\n{}", pipelines.len(), wanted.len(), clock.elapsed(), other.join("\n"));
        if std::env::var("SHADER_INVENTORY").is_ok() {
            use std::collections::{BTreeMap, BTreeSet};
            let mut stages: BTreeSet<&String> = BTreeSet::new();
            for (graphs, pass) in &wanted {
                stages.extend(kept.get(graphs, *pass).unwrap().stages.iter().filter(|(slot, _)| *slot <= 1).map(|(_, name)| name));
            }
            let (mut blocks, mut buffers, mut textures, mut failed) = (BTreeMap::<String, (usize, BTreeSet<String>, BTreeSet<String>)>::new(), BTreeMap::<String, usize>::new(), BTreeMap::<String, BTreeSet<String>>::new(), Vec::new());
            for name in &stages {
                let converted = one(&crate::shader::cache::path(name)).ok_or("not in the index".to_string()).and_then(|f| crate::shader::cache::spirv(&f)).and_then(|w| crate::shader::cache::to_glsl(&w));
                let converted = match converted {
                    Ok(c) => c,
                    Err(e) => {
                        failed.push(format!("{name}: {e}"));
                        continue;
                    }
                };
                for block in &converted.blocks {
                    let entry = blocks.entry(block.name.clone()).or_default();
                    entry.0 += 1;
                    entry.1.extend(block.fields.iter().filter(|f| f.used).map(|f| f.name.clone()));
                    entry.2.extend(block.fields.iter().map(|f| f.name.clone()));
                }
                for buffer in &converted.buffers {
                    *buffers.entry(buffer.name.clone()).or_default() += 1;
                }
                for texture in &converted.textures {
                    textures.entry(texture.texture.clone()).or_default().insert(texture.sampler.clone().unwrap_or_default());
                }
            }
            println!("{} stages, {} failed: {failed:?}", stages.len(), failed.len());
            for (name, (n, used, all)) in &blocks {
                println!("block {name} in {n}: used {used:?}\n  unused {:?}", all.difference(used).collect::<Vec<_>>());
            }
            println!("buffers {buffers:?}");
            for (texture, samplers) in &textures {
                println!("texture {texture} with {samplers:?}");
            }
        }
        if std::env::var("SHADER_PARAMS").is_ok() {
            let read = |p: &str| one(p);
            let library = crate::shader::params::Library::read(&read).unwrap();
            let (mut checked, mut missing, mut inlined, mut wrong) = (0, Vec::new(), 0, Vec::new());
            for (graphs, pass) in &wanted {
                let named = kept.get(graphs, *pass).unwrap();
                let params = crate::shader::params::of_pipeline(graphs, &named.numbers, &library, &read).unwrap();
                let by_name: HashMap<&str, &crate::shader::params::Param> = params.iter().map(|p| (p.name.as_str(), p)).collect();
                let mut declared = std::collections::BTreeSet::new();
                for (slot, name) in named.stages.iter().filter(|(slot, _)| *slot <= 1) {
                    let converted = one(&crate::shader::cache::path(name)).ok_or("not in the index".to_string()).and_then(|f| crate::shader::cache::spirv(&f)).and_then(|w| crate::shader::cache::to_glsl(&w)).unwrap();
                    let fields = converted.blocks.iter().filter(|b| b.name == "cpipeline_cb").flat_map(|b| b.fields.iter().map(|f| (f.name.clone(), Some(f.size))));
                    let textures = converted.textures.iter().map(|t| (t.texture.clone(), None));
                    for (field, size) in fields.chain(textures).filter(|(f, _)| f.contains("__")) {
                        checked += 1;
                        declared.insert(field.clone());
                        match by_name.get(field.as_str()) {
                            None => missing.push(format!("{slot}:{name} {field} {graphs:?}")),
                            Some(param) => {
                                let fits = match (&param.held, size) {
                                    (crate::shader::params::Held::Numbers(v), Some(size)) => v.len() * 4 == size,
                                    (crate::shader::params::Held::Bool(_), Some(size)) => size == 4,
                                    (crate::shader::params::Held::Texture { .. }, None) => true,
                                    // A spline is held as its place in `spline_lut`, which is not built.
                                    (crate::shader::params::Held::Other(ty), Some(4)) if ty.starts_with("spline") => true,
                                    _ => false,
                                };
                                if !fits {
                                    wrong.push(format!("{field} {:?} size {size:?} in {graphs:?}", param.held));
                                }
                            }
                        }
                    }
                }
                inlined += params.iter().filter(|p| !declared.contains(&p.name) && !matches!(p.held, crate::shader::params::Held::Sampler(_))).count();
                if graphs.iter().any(|g| g.ends_with("ForestWellc.mat")) {
                    println!("{graphs:?}");
                    for param in &params {
                        println!("  {} {:?} {:?} {}", param.name, param.held, param.custom, if declared.contains(&param.name) { "declared" } else { "" });
                    }
                }
            }
            println!("{checked} constants and textures checked, {} not predicted, {} of the wrong shape, {inlined} predicted constants not declared", missing.len(), wrong.len());
            for line in missing.iter().chain(&wrong).take(40) {
                println!("  {line}");
            }
            assert!(missing.is_empty() && wrong.is_empty());
        }
        assert!(unshipped.is_empty(), "{} main-pass shaders not shipped:\n{}", unshipped.len(), unshipped.join("\n"));
    }

    #[test]
    #[ignore]
    fn hideouts_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let one = |p: &str| crate::bundles::extract::find_file_info_by_path(&index, p).and_then(|f| crate::bundles::extract::extract_bundle_file_sync(f, &index, Some(&reader), None));
        let many = |paths: &[String]| crate::bundles::extract::extract_many(paths, &index, Some(&reader), None);
        let files = Files { one: &one, many: &many };
        let mut paths: Vec<String> = index.files.values().map(|f| f.path.clone()).filter(|p| p.ends_with(".hideout")).collect();
        paths.sort();
        let (mut drawn, mut triangles, mut dressed) = (0, 0, 0);
        for path in &paths {
            let started = std::time::Instant::now();
            let hideout = Hideout::load(path, &files);
            let tris = hideout.scene.as_ref().map_or(0, |g| g.triangle_count());
            if tris > 0 {
                drawn += 1;
                triangles += tris;
                let ground = hideout.scene.as_ref().unwrap();
                assert!(ground.positions.iter().all(|p| p.iter().all(|v| v.is_finite())));
                dressed += ground.shapes.iter().zip(&ground.materials).filter(|(_, m)| m.is_some()).map(|((_, _, n), _)| n).sum::<usize>();
            }
            let slots: usize = hideout.tiles.iter().map(|(_, n)| n).sum();
            println!("{:<34} {:>4} slots {:>9} tris {:>6} ms  {}", hideout.name, slots, tris, started.elapsed().as_millis(), hideout.left_out.join(" "));
        }
        println!("{} of {} hideouts draw ground, {} triangles in all, {} with a material", drawn, paths.len(), triangles, dressed);
        assert!(drawn * 10 >= paths.len() * 9, "{drawn} of {}", paths.len());
        assert!(dressed * 10 >= triangles * 9, "{dressed} of {triangles} triangles have a material");
    }
}
