//! An `.ao` assembled the way the client builds it (skeleton, skins less hidden shapes, fixed meshes, what it holds) with its animations played on it.

use crate::parsers::model::pose::{Skeleton, IDENTITY};
use crate::parsers::object_dsl::{self, Component, ObjectFile};
use crate::ui::effects::sim::{self, Clock, Poses};
use crate::ui::effects::{Effects, Held, Shown, Socket, When};
use crate::ui::links;
use std::collections::HashMap;
use crate::ui::mesh_preview::{Materials, MeshData, MeshPreview, MeshPreviewState, Motion, Posed};
use crate::ui::object_viewer::Loader;
use eframe::egui::{self, Color32, RichText};

const MAX_CHAIN: usize = 12;

/// One file the object was built from, and what became of it.
pub struct Source {
    pub role: &'static str,
    pub path: String,
    pub problem: Option<String>,
}

pub struct AnimatedObject {
    pub sources: Vec<Source>,
    pub skeleton: Option<Skeleton>,
    pub mesh: Option<MeshData>,
    /// Shapes a `SkinMesh` hides, and how many of them the skins had.
    pub hidden: (Vec<String>, usize),
    /// Bone segments for the overlay: `(parent, child)`.
    links: Vec<(usize, usize)>,
    pub effects: Option<Effects>,
    /// The monster variety whose items it carries.
    pub variety: Option<String>,
    /// The box the model fills in the bind pose, with what it holds in place.
    rest: Option<([f32; 3], [f32; 3])>,
}

/// What a monster variety carries: its id, and each item as `(role, socket, file)`.
pub type Carried = (String, Vec<(&'static str, String, String)>);

/// What an object's components ask for, with each ancestor's laid down before its child's.
#[derive(Default, Debug, PartialEq)]
struct Recipe {
    skeleton: Option<String>,
    skins: Vec<String>,
    fixed: Vec<String>,
    hide: Vec<String>,
    /// What the object carries, as `(bone or socket, file)`.
    attached: Vec<(String, String)>,
    /// Bones that move with the holder's bones of the same name while the object is held.
    follow: Vec<String>,
    /// Where the object hangs when held, whatever the holder says.
    hang_at: Option<String>,
    sockets: Vec<Socket>,
    /// Names that stand for several shapes, each with the shapes it stands for.
    segments: Vec<(String, Vec<String>)>,
    /// Segments of the holder that the object covers while it is held.
    covers: Vec<String>,
}

impl Recipe {
    fn read(&mut self, components: &[&Component]) {
        for component in components {
            if component.name == "ClientAnimationController" {
                crate::ui::effects::read_sockets(component, &mut self.sockets);
            }
            for prop in &component.props {
                let value = prop.value.trim().trim_matches('"').to_string();
                match (component.name.as_str(), prop.key.as_str()) {
                    ("ClientAnimationController", "skeleton") if !value.is_empty() => self.skeleton = Some(value),
                    ("ClientAnimationController", "attachment_bones") => self.follow.extend(value.split_whitespace().map(str::to_string)),
                    ("SkinMesh", "skin") if !value.is_empty() && !self.skins.iter().any(|s| s.eq_ignore_ascii_case(&value)) => self.skins.push(value),
                    ("SkinMesh", "remove_skin") => self.skins.retain(|s| !s.eq_ignore_ascii_case(&value)),
                    ("SkinMesh", "hide_segments") => self.hide.extend(value.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)),
                    ("SkinMesh", "alias") => {
                        if let Some((name, shapes)) = value.split_once(char::is_whitespace) {
                            self.segments.push((name.to_string(), shapes.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()));
                        }
                    }
                    ("ObjectHiding", "hide_parent_segments") => self.covers.extend(value.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)),
                    ("FixedMesh", "fixed_mesh") if !value.is_empty() => self.fixed.push(value),
                    _ => {}
                }
            }
        }
    }

    /// What a file's own `AttachedAnimatedObject` hangs on the object; a file can take off what its ancestors hung.
    fn read_held(&mut self, doc: &ObjectFile) {
        let inherited = self.attached.len();
        let mut clear = false;
        for prop in doc.components.iter().filter(|c| c.name == "BaseAnimationEvents").flat_map(|c| &c.props).filter(|p| p.key == "attach_bone_override") {
            self.hang_at = Some(prop.value.trim().trim_matches('"').to_string()).filter(|v| !v.is_empty());
        }
        for prop in doc.components.iter().filter(|c| c.name == "AttachedAnimatedObject").flat_map(|c| &c.props) {
            let value = prop.value.trim().trim_matches('"');
            match prop.key.as_str() {
                "attached_object" => {
                    if let Some((at, path)) = value.split_once(char::is_whitespace) {
                        let path = path.split_once(" alias ").map_or(path, |(path, _)| path);
                        self.attached.push((at.to_string(), path.trim().to_string()));
                    }
                }
                "clear_inherited_attached_objects" => clear = value == "true" || value == "1",
                _ => {}
            }
        }
        if clear {
            self.attached.drain(..inherited);
        }
    }

    /// The shapes a list of segments and shapes names.
    fn shapes_of(&self, named: &[String]) -> Vec<String> {
        named.iter().flat_map(|n| self.segments.iter().rev().find(|(s, _)| s.eq_ignore_ascii_case(n)).map_or_else(|| vec![n.clone()], |(_, shapes)| shapes.clone())).collect()
    }

    fn is_empty(&self) -> bool {
        self.skeleton.is_none() && self.skins.is_empty() && self.fixed.is_empty()
    }
}

/// The most objects hung on one, so files that hang each other cannot go on for ever.
const MAX_HUNG: usize = 64;

/// The components the client reads: those in a `client` block, and in an `.aoc` every one.
pub(crate) fn client_components<'a>(path: &str, doc: &'a ObjectFile) -> Vec<&'a Component> {
    let whole_file = path.to_ascii_lowercase().ends_with(".aoc");
    doc.components.iter().flat_map(|c| if c.name == "client" { c.children.iter().collect() } else if whole_file { vec![c] } else { Vec::new() }).collect()
}

/// The file and its ancestors, each ancestor before the files that extend it.
pub(crate) fn chain(path: &str, loader: &mut Loader<'_>) -> Vec<(String, ObjectFile)> {
    fn visit(path: &str, loader: &mut Loader<'_>, out: &mut Vec<(String, ObjectFile)>, seen: &mut Vec<String>) {
        if seen.len() > MAX_CHAIN || seen.iter().any(|s| s.eq_ignore_ascii_case(path)) {
            return;
        }
        seen.push(path.to_string());
        let Some(bytes) = loader(path) else { return };
        let doc = object_dsl::parse(&crate::parsers::utils::decode_text_lossy(&bytes));
        for parent in &doc.parents {
            visit(&object_dsl::resolve_extends(parent, path), loader, out, seen);
        }
        out.push((path.to_string(), doc));
    }
    let mut out = Vec::new();
    visit(path, loader, &mut out, &mut Vec::new());
    out
}

/// What the files say, and the files themselves; ancestors first.
fn recipe(path: &str, loader: &mut Loader<'_>) -> (Recipe, Vec<(String, ObjectFile)>) {
    let mut recipe = Recipe::default();
    let mut docs = chain(path, loader);
    for (file, doc) in &docs {
        recipe.read(&client_components(file, doc));
        recipe.read_held(doc);
    }
    // PoE 1 once kept the client half of an object in an `.aoc` beside its `.ao`.
    if recipe.is_empty() && path.to_ascii_lowercase().ends_with(".ao") {
        docs = chain(&format!("{}c", path), loader);
        for (file, doc) in &docs {
            recipe.read(&client_components(file, doc));
            recipe.read_held(doc);
        }
    }
    (recipe, docs)
}

/// The skins and fixed meshes as one mesh, less the shapes the recipe hides, and how many shapes went.
fn assemble(recipe: &Recipe, sources: &mut Vec<Source>, loader: &mut Loader<'_>) -> (Option<MeshData>, usize) {
    let mut mesh: Option<MeshData> = None;
    let mut add = |part: Result<MeshData, String>, role: &'static str, path: String, sources: &mut Vec<Source>| {
        sources.push(Source { role, path, problem: part.as_ref().err().cloned() });
        if let Ok(part) = part {
            match &mut mesh {
                Some(whole) => whole.append(part),
                None => mesh = Some(part),
            }
        }
    };
    for skin in &recipe.skins {
        let path = links::normalize(skin);
        add(read_skin(&path, loader), "skin", path, sources);
    }
    for fixed in &recipe.fixed {
        let path = links::normalize(fixed);
        add(read_mesh(&path, loader), "fixed mesh", path, sources);
    }
    let hidden = mesh.as_mut().map_or(0, |m| m.hide_shapes(&recipe.shapes_of(&recipe.hide)));
    (mesh, hidden)
}

/// Where something is hung: a bone and an offset into its space, or the model's origin for `<root>`.
fn place(skeleton: &Skeleton, sockets: &[Socket], at: &str) -> Option<(Option<usize>, [f32; 3])> {
    if at.starts_with('<') {
        return Some((None, [0.0; 3]));
    }
    let bone = |n: &str| skeleton.names.iter().position(|b| b.eq_ignore_ascii_case(n));
    if let Some(b) = bone(at) {
        return Some((Some(b), [0.0; 3]));
    }
    let (_, parent, offset) = sockets.iter().rev().find(|(s, _, _)| s.eq_ignore_ascii_case(at))?;
    if parent.is_empty() {
        return Some((None, *offset));
    }
    Some((Some(bone(parent)?), *offset))
}

/// An object hung on another: where, a short name, its files, its own skeleton, its first bone in the holder's skeleton, and for a model with no bones a stand-in blade.
struct Hung {
    at: String,
    name: String,
    docs: Vec<(String, ObjectFile)>,
    skeleton: Skeleton,
    first: usize,
    blade: Option<[[f32; 3]; 2]>,
}

/// Along the model's longest side, from 40% of the way between the grip and the far end to the far end, where weapons with blade bones put them.
fn blade_of(points: &[[f32; 3]]) -> Option<[[f32; 3]; 2]> {
    let (low, high) = bounds(points)?;
    let long = (0..3).max_by(|&a, &b| (high[a] - low[a]).total_cmp(&(high[b] - low[b])))?;
    let tip = if high[long].abs() >= low[long].abs() { high[long] } else { low[long] };
    let point = |along: f32| std::array::from_fn(|k| if k == long { along } else { 0.0 });
    (tip != 0.0).then(|| [point(0.4 * tip), point(tip)])
}

/// Hangs the object or model at `path` from `at` on `skeleton`; returns its mesh, riding the new bones, and what effects on it need.
fn hang(skeleton: &mut Skeleton, sockets: &[Socket], at: &str, path: &str, loader: &mut Loader<'_>) -> Result<(Option<MeshData>, Option<Hung>), String> {
    let fixed = |at: &str, skeleton: &Skeleton| {
        let (bone, offset) = place(skeleton, sockets, at).ok_or_else(|| format!("hangs from {}, which is no bone or socket of the holder", at))?;
        let mut matrix = IDENTITY;
        matrix[3] = [offset[0], offset[1], offset[2], 1.0];
        Ok::<_, String>((bone, matrix))
    };
    let name = path.rsplit('/').next().unwrap_or(path).to_string();
    let lower = path.to_ascii_lowercase();
    if !lower.ends_with(".ao") {
        if lower.ends_with(".sm") {
            let part = read_skin(path, loader)?;
            if part.is_skinned() {
                if let Some(bone) = part.highest_bone().filter(|&b| b as usize >= skeleton.len()) {
                    return Err(format!("names bone {}, and the holder has {} bones", bone, skeleton.len()));
                }
                let mut holder = Skeleton::default();
                holder.names = skeleton.names.clone();
                return Ok((Some(part), Some(Hung { at: at.to_string(), name, docs: Vec::new(), skeleton: holder, first: 0, blade: None })));
            }
            let (bone, offset_matrix) = fixed(at, skeleton)?;
            let mut part = part;
            let socket = skeleton.attach(&format!("{} at {}", name, at), &Skeleton::default(), bone, offset_matrix, &[]);
            let blade = blade_of(&part.positions);
            part.ride(socket + 1, socket);
            return Ok((Some(part), Some(Hung { at: at.to_string(), name, docs: Vec::new(), skeleton: Skeleton::default(), first: socket + 1, blade })));
        }
        let (bone, offset_matrix) = fixed(at, skeleton)?;
        let mut part = read_mesh(path, loader)?;
        let socket = skeleton.attach(&format!("{} at {}", name, at), &Skeleton::default(), bone, offset_matrix, &[]);
        let blade = blade_of(&part.positions);
        part.ride(socket + 1, socket);
        return Ok((Some(part), Some(Hung { at: at.to_string(), name, docs: Vec::new(), skeleton: Skeleton::default(), first: socket + 1, blade })));
    }
    let (held, docs) = recipe(path, loader);
    if held.is_empty() {
        return Err("names no model".to_string());
    }
    let at = held.hang_at.as_deref().unwrap_or(at);
    let (bone, offset_matrix) = fixed(at, skeleton)?;
    let own = match &held.skeleton {
        Some(p) => read_skeleton(&links::normalize(p), loader).map_err(|e| format!("has a skeleton that {}", e))?,
        None => Skeleton::default(),
    };
    let (mut part, _) = assemble(&held, &mut Vec::new(), loader);
    if held.skeleton.is_none() && part.as_ref().is_some_and(MeshData::is_skinned) {
        // With no skeleton of its own, a skinned part names the holder's bones, wherever it is said to hang.
        if let Some(bone) = part.as_ref().and_then(MeshData::highest_bone).filter(|&b| b as usize >= skeleton.len()) {
            return Err(format!("has no skeleton of its own and names bone {}, and the holder has {} bones", bone, skeleton.len()));
        }
        let mut holder = Skeleton::default();
        holder.names = skeleton.names.clone();
        return Ok((part, Some(Hung { at: at.to_string(), name, docs, skeleton: holder, first: 0, blade: None })));
    }
    let roots: Vec<String> = own.names.iter().zip(&own.parents).filter(|(_, p)| p.is_none()).map(|(n, _)| n.clone()).collect();
    let mut follow = held.follow.clone();
    // Hung at the origin, its root moves with the holder's root of the same name, so the holder's own movement carries it; hung at a bone, it is modelled in that bone's space.
    match bone {
        None => follow.extend(roots),
        Some(_) => follow.retain(|f| !roots.iter().any(|r| r.eq_ignore_ascii_case(f))),
    }
    let socket = skeleton.attach(&format!("{} at {}", name, at), &own, bone, offset_matrix, &follow);
    let blade = if own.is_empty() { part.as_ref().and_then(|p| blade_of(&p.positions)) } else { None };
    if let Some(part) = part.as_mut() {
        part.ride(socket + 1, socket);
    }
    Ok((part, Some(Hung { at: at.to_string(), name, docs, skeleton: own, first: socket + 1, blade })))
}

/// What each monster carries, by the objects it is drawn with, lower case: the first variety drawn with an object that carries anything.
pub fn carried_items(source: &dyn crate::dat::relational::FileSource, schema: &crate::dat::schema::Schema, is_poe2: bool) -> HashMap<String, Carried> {
    let tables = crate::dat::relational::RelationalReader::new(source, schema, is_poe2);
    let (Some(varieties), Some(visuals)) = (tables.table("MonsterVarieties"), tables.table("ItemVisualIdentity")) else { return HashMap::new() };
    if varieties.fit.is_broken() || visuals.fit.is_broken() {
        return HashMap::new();
    }
    // The second file is the item as it is held; the first is how it lies on the ground.
    let file = |k: usize| visuals.row(k).and_then(|r| [r.str("AOFile2"), r.str("AOFile")].into_iter().find(|f| !f.is_empty()).map(str::to_string));
    let slots: [(&'static str, [&str; 2], &str, bool); 4] = [
        ("main hand", ["Weapon1_ItemVisualIdentity", "Weapon1_ItemVisualIdentityKeys"], "R_Weapon", true),
        ("off hand", ["Weapon2_ItemVisualIdentity", "Weapon2_ItemVisualIdentityKeys"], "L_Weapon", true),
        ("back", ["Back_ItemVisualIdentity", "Back_ItemVisualIdentityKey"], "Back", false),
        ("helmet", ["Helmet_ItemVisualIdentity", "Helmet_ItemVisualIdentityKey"], "Head_Attachment", false),
    ];
    let columns: Vec<_> = slots.iter().filter_map(|(role, names, socket, list)| varieties.pick(names).map(|c| (*role, c, *socket, *list))).collect();
    let mut out: HashMap<String, Carried> = HashMap::new();
    for row in varieties.rows() {
        let items: Vec<(&'static str, String, String)> = columns
            .iter()
            .filter_map(|(role, column, socket, list)| {
                let key = if *list { row.list_keys(column).first().copied() } else { row.key(column) };
                key.and_then(file).map(|f| (*role, socket.to_string(), f))
            })
            .collect();
        if items.is_empty() {
            continue;
        }
        for object in row.list_str("AOFiles") {
            out.entry(object.to_ascii_lowercase()).or_insert_with(|| (row.id().to_string(), items.clone()));
        }
    }
    out
}

fn read_mesh(path: &str, loader: &mut Loader<'_>) -> Result<MeshData, String> {
    let bytes = loader(path).ok_or_else(|| "not in the index".to_string())?;
    let model = crate::parsers::model::parse_model(path, &bytes)?;
    crate::ui::mesh_preview::extract(&model).ok_or_else(|| "has no vertices".to_string())
}

fn read_skin(path: &str, loader: &mut Loader<'_>) -> Result<MeshData, String> {
    let bytes = loader(path).ok_or_else(|| "not in the index".to_string())?;
    let sm = crate::parsers::sm::parse(&crate::parsers::utils::decode_text_lossy(&bytes))?;
    let smd = links::normalize(&sm.smd_file);
    let mut mesh = read_mesh(&smd, loader).map_err(|e| format!("{} {}", smd, e))?;
    mesh.set_materials(sm.materials.iter().map(|m| (m.mat_file.as_deref(), m.shape_count as usize)));
    Ok(mesh)
}

fn read_skeleton(path: &str, loader: &mut Loader<'_>) -> Result<Skeleton, String> {
    let bytes = loader(path).ok_or_else(|| "not in the index".to_string())?;
    match crate::parsers::model::parse_model(path, &bytes)? {
        crate::parsers::model::ModelFile::Ast(ast) => Ok(Skeleton::from_ast(&ast)),
        _ => Err("is not a skeleton".to_string()),
    }
}

fn bounds(points: &[[f32; 3]]) -> Option<([f32; 3], [f32; 3])> {
    let (mut low, mut high) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for p in points {
        for k in 0..3 {
            low[k] = low[k].min(p[k]);
            high[k] = high[k].max(p[k]);
        }
    }
    low[0].is_finite().then_some((low, high))
}

fn bone_links(skeleton: &Skeleton) -> Vec<(usize, usize)> {
    skeleton.parents.iter().enumerate().filter_map(|(child, parent)| parent.map(|p| (p, child))).collect()
}

impl AnimatedObject {
    /// The object at `path` as the client would draw it, holding what its files and its monster variety hang on it; `None` when it names no skeleton and no mesh.
    pub fn load_carrying(path: &str, carried: Option<&Carried>, loader: &mut Loader<'_>) -> Option<Self> {
        let (recipe, docs) = recipe(path, loader);
        if recipe.is_empty() {
            return None;
        }
        let mut sources = Vec::new();
        let mut skeleton = recipe.skeleton.as_ref().and_then(|p| {
            let path = links::normalize(p);
            let read = read_skeleton(&path, loader);
            sources.push(Source { role: "skeleton", path, problem: read.as_ref().err().cloned() });
            read.ok()
        });
        let (mut mesh, hidden) = assemble(&recipe, &mut sources, loader);
        if let (Some(mesh), Some(skeleton)) = (&mesh, &skeleton) {
            if let Some(bone) = mesh.highest_bone().filter(|b| *b as usize >= skeleton.len()) {
                if let Some(source) = sources.iter_mut().find(|s| s.role == "skeleton") {
                    source.problem = Some(format!("has {} bones, and the mesh names bone {}", skeleton.len(), bone));
                }
            }
        }
        let mut hung = Vec::new();
        if let Some(skeleton) = skeleton.as_mut() {
            let attached = recipe.attached.iter().map(|(at, item)| ("attached", at.clone(), item.clone()));
            let items = carried.into_iter().flat_map(|(_, items)| items.iter().cloned());
            let mut waiting: std::collections::VecDeque<_> = attached.chain(items).collect();
            let mut covered = Vec::new();
            while let Some((role, at, item)) = waiting.pop_front().filter(|_| hung.len() < MAX_HUNG) {
                let item = links::normalize(&item);
                match hang(skeleton, &recipe.sockets, &at, &item, loader) {
                    Err(problem) => sources.push(Source { role, path: item, problem: Some(problem) }),
                    Ok((part, object)) => {
                        if item.to_ascii_lowercase().ends_with(".ao") {
                            let (held, _) = self::recipe(&item, loader);
                            covered.extend(recipe.shapes_of(&held.covers));
                            // A part with no skeleton names the holder's bones, and so does what hangs on it.
                            if held.skeleton.is_none() {
                                waiting.extend(held.attached.into_iter().map(|(at, item)| (role, at, item)));
                            }
                        }
                        sources.push(Source { role, path: item, problem: None });
                        hung.extend(object);
                        match (&mut mesh, part) {
                            (Some(whole), Some(part)) => whole.append(part),
                            (None, part) => mesh = part,
                            _ => {}
                        }
                    }
                }
            }
            if let Some(mesh) = mesh.as_mut().filter(|_| !covered.is_empty()) {
                mesh.hide_shapes(&covered);
            }
        }
        let links = skeleton.as_ref().map(bone_links).unwrap_or_default();
        let held: Vec<Held> = hung.iter().map(|h| Held { at: h.at.clone(), name: h.name.clone(), docs: &h.docs, skeleton: &h.skeleton, first: h.first, blade: h.blade }).collect();
        let effects = skeleton.as_ref().map(|s| Effects::load(&docs, s, &held, loader)).filter(|e| !e.is_empty());
        let rest = match (&mesh, &skeleton) {
            (Some(m), Some(s)) if m.is_skinned() => bounds(&m.posed(&s.skinning(&s.bind)).positions),
            (Some(m), _) => Some((m.min, m.max)),
            _ => None,
        };
        Some(Self { sources, skeleton, mesh, hidden: (recipe.hide, hidden), links, effects, variety: carried.map(|(id, _)| id.clone()), rest })
    }

    /// A bare skeleton, played on its bones.
    pub fn from_skeleton(path: &str, ast: &crate::parsers::model::ast::AstFile) -> Self {
        let skeleton = Skeleton::from_ast(ast);
        let links = bone_links(&skeleton);
        Self { sources: vec![Source { role: "skeleton", path: path.to_string(), problem: None }], skeleton: Some(skeleton), mesh: None, hidden: (Vec::new(), 0), links, effects: None, variety: None, rest: None }
    }
}

/// A moment of an animation, worked out once and kept while it is on screen.
struct Frame {
    key: (Option<usize>, u32),
    posed: Option<Posed>,
    joints: Vec<[f32; 3]>,
    version: u64,
}

pub struct AnimationState {
    pub clip: Option<usize>,
    /// Seconds into the clip.
    pub time: f32,
    pub playing: bool,
    pub speed: f32,
    pub looping: bool,
    pub filter: String,
    pub effects: bool,
    picked: bool,
    frame: Option<Frame>,
    frames_made: u64,
    /// Times the clip has wrapped, so effects carry on across a loop.
    laps: i64,
    poses: Poses,
    effect_frame: Option<(Clock, sim::Frame)>,
    /// The box the camera frames: the bind pose and the clip's first pose together, since some objects are posed far from where they are modelled.
    view: Option<([f32; 3], [f32; 3])>,
}

impl Default for AnimationState {
    fn default() -> Self {
        Self {
            clip: None,
            time: 0.0,
            playing: true,
            speed: 1.0,
            looping: true,
            filter: String::new(),
            effects: true,
            picked: false,
            frame: None,
            frames_made: 0,
            laps: 0,
            poses: Poses::default(),
            effect_frame: None,
            view: None,
        }
    }
}

impl AnimationState {
    fn pick(&mut self, clip: Option<usize>) {
        self.clip = clip;
        self.time = 0.0;
        self.laps = 0;
        self.view = None;
    }
}

/// The clip to start on: an idle if there is one, else something that moves on the spot, else the first.
fn first_clip(skeleton: &Skeleton) -> Option<usize> {
    let named = |words: &[&str]| skeleton.clips.iter().position(|c| words.iter().any(|w| c.name.to_ascii_lowercase().contains(w)) && c.base.is_none());
    named(&["idle"]).or_else(|| named(&["walk", "run"])).or_else(|| (!skeleton.clips.is_empty()).then_some(0))
}

pub struct AnimatedObjectViewer;

impl AnimatedObjectViewer {
    /// Returns a path when a link is clicked.
    #[allow(clippy::too_many_arguments)]
    pub fn show(ui: &mut egui::Ui, id: u64, object: &AnimatedObject, anim: &mut AnimationState, preview: &mut MeshPreviewState, materials: &Materials, wanted: &mut Vec<String>) -> Option<String> {
        let mut opened = None;
        if let (false, Some(skeleton)) = (anim.picked, &object.skeleton) {
            anim.picked = true;
            anim.clip = first_clip(skeleton);
        }
        let on_card = MeshPreview::draws_on_card(ui.ctx(), preview);
        egui::SidePanel::left(egui::Id::new(("anim_details", id))).resizable(true).default_width(300.0).show_inside(ui, |ui| {
            Self::details(ui, id, object, anim, on_card, &mut opened);
        });
        if let Some(skeleton) = &object.skeleton {
            egui::TopBottomPanel::bottom(egui::Id::new(("anim_transport", id))).show_inside(ui, |ui| {
                Self::transport(ui, skeleton, anim);
            });
            Self::advance(ui, skeleton, anim);
        }

        let skeleton_mesh;
        let mesh = match (&object.mesh, &object.skeleton) {
            (Some(mesh), _) => mesh,
            (None, Some(skeleton)) => {
                skeleton_mesh = MeshData::bones(skeleton.bind.iter().map(|m| [m[3][0], m[3][1], m[3][2]]).collect(), object.links.clone());
                &skeleton_mesh
            }
            (None, None) => {
                ui.label(RichText::new("Nothing to draw.").weak());
                return opened;
            }
        };
        if let Some(skeleton) = &object.skeleton {
            Self::refresh(skeleton, object.mesh.as_ref(), object.rest, anim);
            Self::refresh_effects(ui, skeleton, object.effects.as_ref(), anim);
        }
        let motion = anim.frame.as_ref().map(|frame| Motion {
            posed: frame.posed.as_ref(),
            joints: &frame.joints,
            links: &object.links,
            version: frame.version,
            effects: object.effects.as_ref().zip(anim.effect_frame.as_ref()).map(|(effects, (_, frame))| Shown { frame, looks: &effects.looks, meshes: &effects.meshes }),
            bounds: anim.view,
        });
        MeshPreview::show_posed(ui, id, mesh, motion.as_ref(), preview, materials, wanted);
        opened
    }

    /// The pose on screen, made again only when the clip or the frame changes.
    fn refresh(skeleton: &Skeleton, mesh: Option<&MeshData>, rest: Option<([f32; 3], [f32; 3])>, anim: &mut AnimationState) {
        let at = anim.clip.and_then(|c| skeleton.clips.get(c)).map_or(0.0, |c| anim.time * c.fps);
        let key = (anim.clip, at.to_bits());
        if anim.frame.as_ref().is_none_or(|f| f.key != key) {
            let world = skeleton.pose(anim.clip, at);
            let posed = mesh.filter(|m| m.is_skinned()).map(|m| m.posed(&skeleton.skinning(&world)));
            let joints: Vec<[f32; 3]> = world.iter().map(|m| [m[3][0], m[3][1], m[3][2]]).collect();
            if anim.view.is_none() {
                let (mut low, mut high) = rest.unwrap_or(([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]));
                for p in posed.as_ref().map_or(&joints[..], |p| &p.positions[..]) {
                    for k in 0..3 {
                        low[k] = low[k].min(p[k]);
                        high[k] = high[k].max(p[k]);
                    }
                }
                anim.view = low[0].is_finite().then_some((low, high));
            }
            anim.frames_made += 1;
            anim.frame = Some(Frame { key, posed, joints, version: anim.frames_made });
        }
    }

    /// The effects at this moment; in the bind pose, where nothing plays, they run on the clock.
    fn refresh_effects(ui: &egui::Ui, skeleton: &Skeleton, effects: Option<&Effects>, anim: &mut AnimationState) {
        let Some(effects) = effects.filter(|_| anim.effects) else {
            anim.effect_frame = None;
            return;
        };
        let clock = match anim.clip.and_then(|c| skeleton.clips.get(c)) {
            Some(clip) => Clock { clip: anim.clip, length: clip.seconds(), looping: anim.looping, now: anim.laps as f64 * clip.seconds() as f64 + anim.time as f64 },
            None => {
                ui.ctx().request_repaint();
                Clock { clip: None, length: 0.0, looping: false, now: ui.input(|i| i.time) }
            }
        };
        if anim.effect_frame.as_ref().is_none_or(|(known, _)| *known != clock) {
            anim.effect_frame = Some((clock, sim::frame(effects, skeleton, &clock, &mut anim.poses)));
        }
    }

    fn advance(ui: &egui::Ui, skeleton: &Skeleton, anim: &mut AnimationState) {
        let Some(clip) = anim.clip.and_then(|c| skeleton.clips.get(c)) else { return };
        let length = clip.seconds();
        if !anim.playing || length <= 0.0 {
            return;
        }
        anim.time += ui.input(|i| i.stable_dt).min(0.1) * anim.speed;
        if anim.time > length {
            if anim.looping {
                anim.laps += (anim.time / length).floor() as i64;
                anim.time %= length;
            } else {
                anim.time = length;
                anim.playing = false;
            }
        }
        ui.ctx().request_repaint();
    }

    fn transport(ui: &mut egui::Ui, skeleton: &Skeleton, anim: &mut AnimationState) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let clip = anim.clip.and_then(|c| skeleton.clips.get(c));
            let length = clip.map_or(0.0, |c| c.seconds());
            ui.add_enabled_ui(clip.is_some(), |ui| {
                let label = if anim.playing { "Pause" } else { "Play" };
                let space = !ui.ctx().wants_keyboard_input() && ui.input(|i| i.key_pressed(egui::Key::Space));
                if ui.add_sized([56.0, 22.0], egui::Button::new(label)).clicked() || space {
                    if !anim.playing && anim.time >= length {
                        anim.time = 0.0;
                    }
                    anim.playing = !anim.playing;
                }
                ui.toggle_value(&mut anim.looping, "Loop");
                egui::ComboBox::from_id_salt("anim_speed").width(64.0).selected_text(format!("{}×", anim.speed)).show_ui(ui, |ui| {
                    for speed in [0.1, 0.25, 0.5, 1.0, 1.5, 2.0] {
                        ui.selectable_value(&mut anim.speed, speed, format!("{}×", speed));
                    }
                });
            });
            let fps = clip.map_or(30.0, |c| c.fps);
            let text = format!("{:.2} / {:.2} s · frame {:.0}", anim.time, length, anim.time * fps);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(text).monospace().weak());
                ui.spacing_mut().slider_width = ui.available_width().max(80.0);
                let slider = ui.add_enabled(clip.is_some(), egui::Slider::new(&mut anim.time, 0.0..=length.max(0.001)).show_value(false));
                if slider.dragged() {
                    anim.playing = false;
                }
            });
        });
        ui.add_space(2.0);
    }

    fn effects(ui: &mut egui::Ui, id: u64, effects: &Effects, anim: &mut AnimationState, on_card: bool, opened: &mut Option<String>) {
        let amber = Color32::from_rgb(245, 158, 11);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.strong("Effects");
            ui.checkbox(&mut anim.effects, "Show");
            if let Some((_, frame)) = anim.effect_frame.as_ref().filter(|_| anim.effects) {
                ui.label(RichText::new(format!("{} particles", frame.particles)).weak().small());
            }
        });
        if !on_card {
            ui.label(RichText::new("Effects are drawn only with the GPU renderer.").weak().small());
        }
        let drawn = effects.notes.iter().filter(|n| n.drawn > 0).count();
        egui::CollapsingHeader::new(format!("{} of {} effect files drawn", drawn, effects.notes.len())).id_salt(("fx_notes", id)).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt(("fx_list", id)).max_height(240.0).show(ui, |ui| {
                for note in &effects.notes {
                    links::maybe_link(ui, &note.path, true, opened);
                    let when = match &note.when {
                        When::Always => "always".to_string(),
                        When::During { clip, start, end: Some(end) } => format!("in {} from {:.2} to {:.2} s", clip, start, end),
                        When::During { clip, start, end: None } => format!("in {} at {:.2} s", clip, start),
                    };
                    let on = if note.on.is_empty() { "its bones" } else { &note.on };
                    ui.label(RichText::new(format!("on {} · {}", on, when)).weak().small());
                    if let Some(problem) = &note.problem {
                        ui.label(RichText::new(format!("It {}.", problem)).small().color(amber));
                    }
                    ui.add_space(2.0);
                }
            });
        });
    }

    fn details(ui: &mut egui::Ui, id: u64, object: &AnimatedObject, anim: &mut AnimationState, on_card: bool, opened: &mut Option<String>) {
        ui.horizontal_wrapped(|ui| {
            if let Some(skeleton) = &object.skeleton {
                crate::ui::components::badge(ui, &format!("{} bones", skeleton.len()));
                crate::ui::components::badge(ui, &format!("{} animations", skeleton.clips.len()));
            }
            if let Some(mesh) = &object.mesh {
                crate::ui::components::badge(ui, &format!("{} shapes", mesh.shapes.len()));
            }
        });
        ui.add_space(4.0);
        for source in &object.sources {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(source.role).weak());
                links::maybe_link(ui, &source.path, true, opened);
            });
            if let Some(problem) = &source.problem {
                ui.colored_label(Color32::from_rgb(245, 158, 11), format!("Could not use it: it {}.", problem));
            }
        }
        if let Some(variety) = &object.variety {
            ui.label(RichText::new(format!("Carrying the items of monster variety {}", variety)).weak().small());
        }
        let (names, hidden) = &object.hidden;
        if !names.is_empty() {
            ui.label(RichText::new(format!("{} of {} hidden shapes found in the skins", hidden, names.len())).weak().small()).on_hover_text(names.join("\n"));
        }
        let Some(skeleton) = &object.skeleton else { return };
        if let Some(effects) = &object.effects {
            Self::effects(ui, id, effects, anim, on_card, opened);
        }
        ui.add_space(8.0);
        ui.strong("Animations");
        if skeleton.clips.is_empty() {
            ui.label(RichText::new("The skeleton has none.").weak());
            return;
        }
        ui.add(egui::TextEdit::singleline(&mut anim.filter).hint_text("Filter").desired_width(f32::INFINITY));
        let needle = anim.filter.to_ascii_lowercase();
        let with_effects: Vec<&str> = object.effects.iter().flat_map(|e| &e.notes).filter(|n| n.drawn > 0).filter_map(|n| if let When::During { clip, .. } = &n.when { Some(clip.as_str()) } else { None }).collect();
        egui::ScrollArea::vertical().id_salt(("anim_list", id)).auto_shrink([false, false]).show(ui, |ui| {
            let selected = anim.clip.is_none();
            if ui.selectable_label(selected, RichText::new("Bind pose").italics()).on_hover_text("The pose the mesh was made in").clicked() {
                anim.pick(None);
            }
            for (i, clip) in skeleton.clips.iter().enumerate().filter(|(_, c)| needle.is_empty() || c.name.to_ascii_lowercase().contains(&needle)) {
                let base = clip.base.and_then(|b| skeleton.clips.get(b)).map(|b| format!(" · on {}", b.name)).unwrap_or_default();
                let marked = if with_effects.iter().any(|c| c.eq_ignore_ascii_case(&clip.name)) { " · effects" } else { "" };
                let label = format!("{}  {:.2} s{}{}", clip.name, clip.seconds(), base, marked);
                if ui.selectable_label(anim.clip == Some(i), label).clicked() {
                    anim.pick(Some(i));
                    anim.playing = true;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> ObjectFile {
        object_dsl::parse(text)
    }

    #[test]
    fn a_blade_runs_from_near_the_grip_to_the_far_end_of_the_longest_side() {
        let cleaver = [[-6.0, -3.0, 20.0], [6.0, 3.0, -100.0]];
        assert_eq!(blade_of(&cleaver), Some([[0.0, 0.0, -40.0], [0.0, 0.0, -100.0]]));
        assert_eq!(blade_of(&[[0.0; 3]]), None);
    }

    #[test]
    fn the_client_block_names_the_skeleton_skins_and_fixed_meshes() {
        let ao = doc("version 3\nextends \"Metadata/Parent\"\nclient\n{\n\tClientAnimationController\n\t{\n\t\tskeleton = \"Art/a/rig.ast\"\n\t\tsocket = Back\n\t}\n\tSkinMesh\n\t{\n\t\tskin = \"Art/a/body.sm\"\n\t\thide_segments = \"LoinA_Shape, LoinB_Shape\"\n\t}\n\tFixedMesh\n\t{\n\t\tfixed_mesh = \"Art/a/club.fmt\"\n\t}\n}\nHull\n{\n}\n");
        let mut recipe = Recipe::default();
        recipe.read(&client_components("Metadata/Monsters/A.ao", &ao));
        assert_eq!(
            recipe,
            Recipe {
                skeleton: Some("Art/a/rig.ast".into()),
                skins: vec!["Art/a/body.sm".into()],
                fixed: vec!["Art/a/club.fmt".into()],
                hide: vec!["LoinA_Shape".into(), "LoinB_Shape".into()],
                sockets: vec![("Back".into(), String::new(), [0.0; 3])],
                ..Recipe::default()
            }
        );
    }

    #[test]
    fn a_file_hangs_objects_on_bones_and_can_take_off_what_its_parent_hung() {
        let parent = doc("AttachedAnimatedObject\n{\n\tattached_object = \"head_jntBnd Metadata/Hair.ao\"\n}\n");
        let child = doc("AttachedAnimatedObject\n{\n\tclear_inherited_attached_objects = true\n\tattached_object = \"<root> Metadata/Cloak.ao\"\n}\n");
        let mut recipe = Recipe::default();
        recipe.read_held(&parent);
        assert_eq!(recipe.attached, vec![("head_jntBnd".to_string(), "Metadata/Hair.ao".to_string())]);
        recipe.read_held(&child);
        assert_eq!(recipe.attached, vec![("<root>".to_string(), "Metadata/Cloak.ao".to_string())]);
    }

    #[test]
    fn a_model_hung_on_a_socket_rides_the_socket() {
        let mut skeleton = Skeleton::default();
        let socket = skeleton.attach("hand", &Skeleton::default(), None, IDENTITY, &[]);
        let sockets = vec![("R_Weapon".to_string(), "hand".to_string(), [0.0, 0.0, -10.0])];
        assert_eq!(place(&skeleton, &sockets, "r_weapon"), Some((Some(socket), [0.0, 0.0, -10.0])));
        assert_eq!(place(&skeleton, &sockets, "<root>"), Some((None, [0.0; 3])));
        assert_eq!(place(&skeleton, &sockets, "L_Weapon"), None);
        let loose = vec![("aux_ground".to_string(), String::new(), [0.0, 20.0, 0.0])];
        assert_eq!(place(&skeleton, &loose, "aux_ground"), Some((None, [0.0, 20.0, 0.0])));
    }

    #[test]
    fn a_child_adds_and_removes_the_skins_its_parent_gave() {
        let parent = doc("client\n{\n\tSkinMesh\n\t{\n\t\tskin = \"Art/body.sm\"\n\t\tskin = \"Art/hair.sm\"\n\t}\n\tClientAnimationController\n\t{\n\t\tskeleton = \"Art/old.ast\"\n\t}\n}\n");
        let child = doc("client\n{\n\tSkinMesh\n\t{\n\t\tremove_skin = \"Art/hair.sm\"\n\t\tskin = \"Art/hat.sm\"\n\t}\n\tClientAnimationController\n\t{\n\t\tskeleton = \"Art/new.ast\"\n\t}\n}\n");
        let mut recipe = Recipe::default();
        recipe.read(&client_components("p.ao", &parent));
        recipe.read(&client_components("c.ao", &child));
        assert_eq!(recipe.skins, vec!["Art/body.sm".to_string(), "Art/hat.sm".to_string()]);
        assert_eq!(recipe.skeleton.as_deref(), Some("Art/new.ast"));
    }

    #[test]
    fn an_aoc_is_client_side_throughout() {
        let aoc = doc("version 2\nSkinMesh\n{\n\tskin = \"Art/x.sm\"\n}\n");
        assert_eq!(client_components("Metadata/X.aoc", &aoc).len(), 1);
        assert!(client_components("Metadata/X.ao", &aoc).is_empty());
    }

    #[test]
    fn ancestors_come_before_the_files_that_extend_them() {
        let files: std::collections::HashMap<&str, &str> = [
            ("Metadata/Child.ao", "extends \"Metadata/Mid\"\n"),
            ("Metadata/Mid.ao", "extends \"Metadata/Parent\"\n"),
            ("Metadata/Parent.ao", "version 3\n"),
        ]
        .into_iter()
        .collect();
        let mut loader = |p: &str| files.get(p).map(|t| t.as_bytes().to_vec());
        let order: Vec<String> = chain("Metadata/Child.ao", &mut loader).into_iter().map(|(p, _)| p).collect();
        assert_eq!(order, vec!["Metadata/Parent.ao", "Metadata/Mid.ao", "Metadata/Child.ao"]);
    }

    /// `cargo test --release animated_objects_real_data -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn animated_objects_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let mut objects: Vec<_> = index.files.values().filter(|f| { let p = f.path.to_ascii_lowercase(); p.starts_with("metadata/monsters/") && p.ends_with(".ao") }).collect();
        objects.sort_by(|a, b| a.path.cmp(&b.path));
        let fetch = |p: &str| crate::bundles::extract::find_file_info_by_path(&index, p).and_then(|f| crate::bundles::extract::extract_bundle_file_sync(f, &index, Some(&reader), None));
        let mut loader = |p: &str| fetch(p);
        let schema: crate::dat::schema::Schema = serde_json::from_str(&std::fs::read_to_string(crate::settings::AppSettings::get_app_data_dir().join("schema.min.json")).expect("schema.min.json (run the app once first)")).unwrap();
        let carried = carried_items(&fetch, &schema, crate::settings::AppSettings::load().game.is_poe2());
        let (mut tried, mut drawn, mut animated, mut holding, mut problems) = (0, 0, 0, 0, Vec::new());
        let mut stretch = Vec::new();
        for f in objects.iter().step_by((objects.len() / 150).max(1)) {
            tried += 1;
            let Some(object) = AnimatedObject::load_carrying(&f.path, carried.get(&f.path.to_ascii_lowercase()), &mut loader) else { continue };
            holding += object.sources.iter().any(|s| matches!(s.role, "attached" | "main hand" | "off hand" | "back" | "helmet") && s.problem.is_none()) as usize;
            problems.extend(object.sources.iter().filter_map(|s| s.problem.as_ref().map(|p| format!("{}: {} {}", f.path, s.path, p))));
            let (Some(mesh), Some(skeleton)) = (&object.mesh, &object.skeleton) else { continue };
            drawn += 1;
            let Some(clip) = first_clip(skeleton) else { continue };
            animated += 1;
            // Rigid parts keep their shape when posed: the share edges stretch by says the bones and the mesh agree.
            let posed = mesh.posed(&skeleton.skinning(&skeleton.pose(Some(clip), skeleton.clips[clip].frames * 0.5)));
            let (mut moved, mut length) = (0.0_f64, 0.0_f64);
            for tri in mesh.indices.chunks(3) {
                for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
                    let gap = |p: &[[f32; 3]]| (0..3).map(|k| (p[a as usize][k] - p[b as usize][k]).powi(2)).sum::<f32>().sqrt() as f64;
                    let (before, after) = (gap(&mesh.positions), gap(&posed.positions));
                    moved += (after - before).abs();
                    length += before;
                }
            }
            stretch.push((moved / length.max(1e-9), f.path.clone()));
        }
        stretch.sort_by(|a, b| b.0.total_cmp(&a.0));
        println!("{} objects: {} drawn with a skeleton, {} animated, {} holding something; {} varieties carry items", tried, drawn, animated, holding, carried.len());
        for p in problems.iter().take(10) {
            println!("   problem {}", p);
        }
        for (s, path) in stretch.iter().take(8) {
            println!("   stretch {:.3} {}", s, path);
        }
        let median = stretch.get(stretch.len() / 2).map_or(0.0, |s| s.0);
        println!("median stretch {:.4}", median);
        assert!(drawn * 2 >= tried, "only {} of {} objects drew", drawn, tried);
        // Measured 0.019 on PoE 2; reading rotations the other way round gives 0.089.
        assert!(median < 0.04, "half the posed meshes stretch more than 4%: {:.4}", median);
    }
}
