//! The particles and trails an animated object carries, found through its client components and played on its bones.

pub mod look;
pub mod placed;
pub mod sim;
pub mod spec;

use crate::parsers::effects::{self as files, PackEntry};
use crate::parsers::model::pose::Skeleton;
use crate::parsers::object_dsl::{Component, ObjectFile};
use crate::ui::links;
use crate::ui::object_viewer::Loader;
use look::{Graphs, Look};
use serde_json::Value;
use spec::{Emitter, Part, Trail};
use std::collections::HashMap;

/// At most this many bone groups take one effect, so a pattern such as `*` cannot multiply it past use.
const MAX_GROUPS: usize = 12;
/// At most this many objects put on a bone are followed for one object, since one can put on another.
const MAX_OBJECTS: usize = 64;
/// A model with more triangles than this is not drawn as a particle.
const MAX_MESH_TRIANGLES: usize = 4096;

/// When an effect runs.
#[derive(Debug, Clone, PartialEq)]
pub enum When {
    Always,
    /// From `start` seconds into the clip with this name (lower case) until `end`, or for the emitter's own length.
    During { clip: String, start: f32, end: Option<f32> },
}

/// Bones in order, each with an offset in its own space.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Anchor {
    pub bones: Vec<(usize, [f32; 3])>,
}

/// One effect file the object names, and how far it could be followed.
#[derive(Debug, Clone)]
pub struct Note {
    pub path: String,
    pub on: String,
    pub when: When,
    pub drawn: usize,
    pub problem: Option<String>,
}

/// The effects at one moment, with the looks and models they are drawn in.
pub struct Shown<'a> {
    pub frame: &'a sim::Frame,
    pub looks: &'a [Look],
    pub meshes: &'a std::sync::Arc<[ParticleMesh]>,
}

/// A model particles are drawn as: three corners to a triangle, each a position and texture coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct ParticleMesh {
    pub corners: Vec<([f32; 3], [f32; 2])>,
    /// One per corner; zero where the file gives the vertex none, and the shader then takes the triangle's own.
    pub normals: Vec<[f32; 3]>,
}

impl ParticleMesh {
    fn of(mesh: crate::ui::mesh_preview::MeshData) -> Option<Self> {
        Self::of_indices(&mesh, &mesh.indices)
    }

    /// The shapes `shapes` of `mesh` as one model; `None` when they hold no triangles or too many to draw as a particle.
    pub(crate) fn of_shapes(mesh: &crate::ui::mesh_preview::MeshData, shapes: &[usize]) -> Option<Self> {
        let indices: Vec<u32> = shapes.iter().filter_map(|&s| mesh.shapes.get(s)).flat_map(|(_, start, count)| mesh.indices[start * 3..(start + count) * 3].iter().copied()).collect();
        Self::of_indices(mesh, &indices)
    }

    fn of_indices(mesh: &crate::ui::mesh_preview::MeshData, indices: &[u32]) -> Option<Self> {
        let triangles = indices.len() / 3;
        if triangles == 0 || triangles > MAX_MESH_TRIANGLES {
            return None;
        }
        let corners: Vec<_> = indices.iter().map(|&i| (mesh.positions[i as usize], mesh.uvs[i as usize])).collect();
        let normals = indices.iter().map(|&i| mesh.normals.get(i as usize).copied().unwrap_or([0.0; 3])).collect();
        Some(Self { corners, normals })
    }
}

#[derive(Default)]
pub struct Effects {
    pub looks: Vec<Look>,
    /// Shared with the graphics card's copy, which is sent again only when this changes.
    pub meshes: std::sync::Arc<[ParticleMesh]>,
    pub emitters: Vec<Emitter>,
    pub trails: Vec<Trail>,
    pub notes: Vec<Note>,
}

/// Something an object holds: where, a short name, its files, its own skeleton, and where those bones start in the holder's.
pub struct Held<'a> {
    pub at: String,
    pub name: String,
    pub docs: &'a [(String, ObjectFile)],
    pub skeleton: &'a Skeleton,
    pub first: usize,
    /// For a model with no bones, where its blade would be, in the space of the bone it hangs from, which comes just before `first`.
    pub blade: Option<[[f32; 3]; 2]>,
}

/// A named point on a bone: the name, the bone, and an offset in the bone's space.
pub(crate) type Socket = (String, String, [f32; 3]);

/// Adds the sockets a `ClientAnimationController` names, each `socket` line followed by its `parent` and `translation`.
pub(crate) fn read_sockets(component: &Component, sockets: &mut Vec<Socket>) {
    for prop in &component.props {
        let value = prop.value.trim().trim_matches('"');
        match prop.key.as_str() {
            "socket" => sockets.push((value.to_string(), String::new(), [0.0; 3])),
            "parent" => {
                if let Some(last) = sockets.last_mut().filter(|s| s.1.is_empty()) {
                    last.1 = value.to_string();
                }
            }
            "translation" => {
                if let Some(last) = sockets.last_mut() {
                    last.2 = numbers(value);
                }
            }
            _ => {}
        }
    }
}

/// One effect file to play: on the groups `patterns` names, moved by `offset` in each bone's space, at `when`, and on the object held at `socket` when the object's own groups do not have them.
#[derive(Debug, Clone, PartialEq)]
struct Use {
    patterns: String,
    path: String,
    when: When,
    socket: Option<String>,
    offset: [f32; 3],
}

impl Use {
    fn new(patterns: String, path: String, when: When) -> Self {
        Self { patterns, path, when, socket: None, offset: [0.0; 3] }
    }
}

/// What the object's client components say about effects, ancestors first.
#[derive(Default, Debug, PartialEq)]
struct Wiring {
    sockets: Vec<Socket>,
    groups: Vec<(String, Vec<String>)>,
    uses: Vec<Use>,
}

fn numbers<const N: usize>(text: &str) -> [f32; N] {
    let mut words = text.split_whitespace().filter_map(|w| w.parse().ok());
    std::array::from_fn(|_| words.next().unwrap_or(0.0))
}

/// `"patterns… path"`, the patterns before the file and the file last; words such as `@orphan` are dropped.
fn split_use(value: &str) -> Option<(String, String)> {
    let words: Vec<&str> = value.split_whitespace().collect();
    let (path, patterns) = words.split_last()?;
    Some((patterns.iter().filter(|w| !w.starts_with('@')).copied().collect::<Vec<_>>().join(" "), path.to_string()))
}

impl Wiring {
    /// The wiring of an object whose files, ancestors first, are `docs`.
    fn of(docs: &[(String, ObjectFile)], loader: &mut Loader<'_>) -> Self {
        let mut wiring = Wiring::default();
        // A shared rig keeps its bone groups in the animation metadata, and the object's own groups come after them.
        let mut metadata = docs.iter().flat_map(|(_, doc)| &doc.components).filter(|c| c.name == "AnimationController").flat_map(|c| &c.props).filter(|p| p.key == "metadata");
        if let Some(amd) = metadata.next_back().and_then(|p| loader(&links::normalize(p.value.trim_matches('"')))) {
            let groups = crate::parsers::text_formats::amd::parse(&crate::parsers::utils::decode_text_lossy(&amd)).ok().and_then(|f| f.bone_groups).unwrap_or_default();
            wiring.groups.extend(groups.into_iter().map(|g| (g.name, g.bones)));
        }
        for (path, doc) in docs {
            wiring.read(&crate::ui::animated_object_viewer::client_components(path, doc));
        }
        wiring
    }

    fn read(&mut self, components: &[&Component]) {
        for component in components {
            match component.name.as_str() {
                "ClientAnimationController" => read_sockets(component, &mut self.sockets),
                "BoneGroups" => {
                    for prop in component.props.iter().filter(|p| p.key == "bone_group") {
                        let mut words = prop.value.trim_matches('"').split_whitespace();
                        let Some(name) = words.next() else { continue };
                        let bones: Vec<String> = words.skip(1).map(str::to_string).collect();
                        self.groups.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
                        self.groups.push((name.to_string(), bones));
                    }
                }
                "ParticleEffects" | "TrailsEffects" | "EffectPack" => {
                    for prop in &component.props {
                        if prop.key == "animations" {
                            if let Some(list) = prop.json.as_ref().and_then(Value::as_array) {
                                self.events(list);
                            }
                        } else if let Some((patterns, path)) = split_use(prop.value.trim_matches('"')).filter(|(_, p)| is_effect(p)) {
                            self.uses.push(Use::new(patterns, path, When::Always));
                        }
                    }
                }
                "AttachedAnimatedObject" => {
                    for list in component.props.iter().filter(|p| p.key == "animations").filter_map(|p| p.json.as_ref().and_then(Value::as_array)) {
                        self.attached(list);
                    }
                }
                _ => {}
            }
        }
    }

    fn events(&mut self, animations: &[Value]) {
        for animation in animations {
            let Some(clip) = animation.get("name").and_then(Value::as_str) else { continue };
            for event in animation.get("events").and_then(Value::as_array).into_iter().flatten() {
                let Some(path) = event.get("filename").and_then(Value::as_str).filter(|p| is_effect(p)) else { continue };
                let number = |k: &str| event.get(k).and_then(Value::as_f64).map(|n| n as f32);
                let when = When::During { clip: clip.to_ascii_lowercase(), start: number("time").unwrap_or(0.0), end: number("end_time") };
                let mut patterns: Vec<String> = event.get("bone_group").and_then(Value::as_str).map(str::to_string).into_iter().collect();
                patterns.extend(event.get("bone_groups").and_then(Value::as_array).into_iter().flatten().filter_map(|g| g.as_str().map(str::to_string)));
                let socket = event.get("bone_name").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
                self.uses.push(Use { socket, ..Use::new(patterns.join(" "), path.to_string(), when) });
            }
        }
    }

    /// Objects a clip puts on a bone for a while, such as a glow on the chest as the monster dies.
    fn attached(&mut self, animations: &[Value]) {
        for animation in animations {
            let Some(clip) = animation.get("name").and_then(Value::as_str) else { continue };
            for event in animation.get("events").and_then(Value::as_array).into_iter().flatten() {
                let Some(path) = event.get("filename").and_then(Value::as_str).filter(|p| p.to_ascii_lowercase().ends_with(".ao")) else { continue };
                let number = |k: &str| event.get(k).and_then(Value::as_f64).map(|n| n as f32);
                let bone = ["/from/parent_bone", "/from/socket", "/from/bone"].iter().find_map(|at| event.pointer(at).and_then(Value::as_str)).unwrap_or("<root>");
                let offset = event.pointer("/offset/translation").and_then(Value::as_array).map(|a| std::array::from_fn(|i| a.get(i).and_then(Value::as_f64).unwrap_or(0.0) as f32)).unwrap_or([0.0; 3]);
                let when = When::During { clip: clip.to_ascii_lowercase(), start: number("time").unwrap_or(0.0), end: number("end_time") };
                self.uses.push(Use { offset, ..Use::new(bone.to_string(), path.to_string(), when) });
            }
        }
    }
}

fn is_effect(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".pet", ".trl", ".epk"].iter().any(|e| lower.ends_with(e))
}

/// When an object something starts at `outer` plays its own `inner` event: the event's time counts from the start of the outer window.
fn within(outer: &When, inner: &When) -> When {
    match (outer, inner) {
        (When::During { clip, start, end }, When::During { start: s, end: e, .. }) => When::During { clip: clip.clone(), start: start + s, end: e.map(|e| start + e).or(*end) },
        (When::Always, When::During { .. }) => When::Always,
        _ => outer.clone(),
    }
}

/// A bone-group pattern: `*` stands for any run of letters, and case is ignored.
fn matches(pattern: &str, name: &str) -> bool {
    fn go(p: &[u8], n: &[u8]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some((b'*', rest)) => (0..=n.len()).any(|i| go(rest, &n[i..])),
            Some((c, rest)) => n.first().is_some_and(|d| d.eq_ignore_ascii_case(c)) && go(rest, &n[1..]),
        }
    }
    go(pattern.as_bytes(), name.as_bytes())
}

struct Resolver<'a> {
    skeleton: &'a Skeleton,
    wiring: &'a Wiring,
}

impl Resolver<'_> {
    /// A bone or socket by name, as a bone and an offset from it; `<root>` and the like name the first bone.
    fn point(&self, name: &str) -> Option<(usize, [f32; 3])> {
        if name.starts_with('<') {
            return (!self.skeleton.is_empty()).then_some((0, [0.0; 3]));
        }
        let bone = |n: &str| self.skeleton.names.iter().position(|b| b.eq_ignore_ascii_case(n));
        if let Some(b) = bone(name) {
            return Some((b, [0.0; 3]));
        }
        let (_, parent, offset) = self.wiring.sockets.iter().rev().find(|(s, _, _)| s.eq_ignore_ascii_case(name))?;
        if parent.is_empty() {
            return (!self.skeleton.is_empty()).then_some((0, *offset));
        }
        Some((bone(parent)?, *offset))
    }

    /// Each bone and socket a `bone-` pattern names, as an anchor of its own.
    fn bones(&self, pattern: &str, out: &mut Vec<(String, Anchor)>) {
        let names = self.skeleton.names.iter().chain(self.wiring.sockets.iter().map(|s| &s.0));
        for name in names.filter(|n| matches(pattern, n)) {
            if out.len() >= MAX_GROUPS {
                return;
            }
            if out.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)) {
                continue;
            }
            if let Some(point) = self.point(name) {
                out.push((name.clone(), Anchor { bones: vec![point] }));
            }
        }
    }

    /// Every group the patterns name, as anchors; a pattern that names no group may name a bone or socket itself.
    fn anchors(&self, patterns: &str) -> Vec<(String, Anchor)> {
        let mut out: Vec<(String, Anchor)> = Vec::new();
        for pattern in patterns.split([' ', ',']).filter(|p| !p.is_empty()) {
            if let Some(bones) = pattern.strip_prefix("bone-") {
                self.bones(bones, &mut out);
                continue;
            }
            let mut found = false;
            for (name, bones) in self.wiring.groups.iter().filter(|(n, _)| matches(pattern, n)) {
                found = true;
                if out.iter().any(|(n, _)| n == name) || out.len() >= MAX_GROUPS {
                    continue;
                }
                let anchor = Anchor { bones: bones.iter().filter_map(|b| self.point(b)).collect() };
                if !anchor.bones.is_empty() {
                    out.push((name.clone(), anchor));
                }
            }
            if let (false, Some(point)) = (found, self.point(pattern)) {
                out.push((pattern.to_string(), Anchor { bones: vec![point] }));
            }
        }
        out
    }
}

/// Whose bones an effect plays on: the object's own, or those of something it holds, which start at `first` among the holder's bones.
struct Target<'a> {
    resolver: Resolver<'a>,
    first: usize,
    at: Option<&'a str>,
    name: Option<&'a str>,
    /// A held model's stand-in blade, among the holder's bones.
    blade: Option<Anchor>,
}

impl Target<'_> {
    fn anchors(&self, patterns: &str, offset: [f32; 3]) -> Vec<(String, Anchor)> {
        let shift = |o: [f32; 3]| [o[0] + offset[0], o[1] + offset[1], o[2] + offset[2]];
        let found: Vec<(String, Anchor)> = self.resolver.anchors(patterns).into_iter().map(|(name, a)| (name, Anchor { bones: a.bones.into_iter().map(|(bone, o)| (bone + self.first, shift(o))).collect() })).collect();
        match &self.blade {
            Some(blade) if found.is_empty() && patterns.split([' ', ',']).any(|p| !p.is_empty() && matches(p, "blade")) => {
                vec![("blade (the model's length)".to_string(), Anchor { bones: blade.bones.iter().map(|&(bone, o)| (bone, shift(o))).collect() })]
            }
            _ => found,
        }
    }
}

/// Effect files read once each, with the looks and models their materials and meshes make.
struct Library<'l, 'a> {
    loader: &'l mut Loader<'a>,
    graphs: Graphs,
    looks: Vec<Look>,
    known_looks: HashMap<String, Option<usize>>,
    meshes: Vec<ParticleMesh>,
    known_meshes: HashMap<String, Option<usize>>,
    parts: HashMap<String, Result<Vec<Part>, String>>,
    packs: HashMap<String, Option<files::EffectPack>>,
}

impl Library<'_, '_> {
    fn look(&mut self, path: &str) -> Option<usize> {
        let key = path.to_ascii_lowercase();
        if let Some(known) = self.known_looks.get(&key) {
            return *known;
        }
        let look = Look::read(&links::normalize(path), &mut self.graphs, self.loader).map(|look| {
            self.looks.push(look);
            self.looks.len() - 1
        });
        self.known_looks.insert(key, look);
        look
    }

    pub(crate) fn mesh(&mut self, path: &str) -> Option<usize> {
        let path = links::normalize(path);
        let key = path.to_ascii_lowercase();
        if let Some(known) = self.known_meshes.get(&key) {
            return *known;
        }
        let mesh = (self.loader)(&path).and_then(|bytes| crate::parsers::model::parse_model(&path, &bytes).ok()).and_then(|model| crate::ui::mesh_preview::extract(&model)).and_then(ParticleMesh::of);
        let found = mesh.map(|mesh| {
            self.meshes.push(mesh);
            self.meshes.len() - 1
        });
        self.known_meshes.insert(key, found);
        found
    }

    fn parts(&mut self, path: &str) -> Result<Vec<Part>, String> {
        let key = path.to_ascii_lowercase();
        if let Some(known) = self.parts.get(&key) {
            return known.clone();
        }
        let read = match (self.loader)(path) {
            None => Err("is not in the index".to_string()),
            Some(bytes) => {
                let file = files::parse(&crate::parsers::utils::decode_text_lossy(&bytes));
                let parts = if key.ends_with(".trl") { spec::trails(&file, self) } else { spec::emitters(&file, self) };
                if parts.is_empty() { Err("has nothing this view can draw".to_string()) } else { Ok(parts) }
            }
        };
        self.parts.insert(key, read.clone());
        read
    }

    fn pack(&mut self, path: &str) -> Option<files::EffectPack> {
        let key = path.to_ascii_lowercase();
        if !self.packs.contains_key(&key) {
            let pack = (self.loader)(path).map(|bytes| files::parse_pack(&crate::parsers::utils::decode_text_lossy(&bytes)));
            self.packs.insert(key.clone(), pack);
        }
        self.packs[&key].clone()
    }

    pub(crate) fn update(&mut self, path: &str) -> Vec<look::Instance> {
        let doc = look::read_json(&links::normalize(path), self.loader);
        doc.map(|doc| self.graphs.instances(&doc, self.loader)).unwrap_or_default()
    }
}

/// The `.epk` files an object's scripts add as it is created, and those of its own they stop.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Packs {
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

impl Effects {
    /// The effects of an object whose files, ancestors first, are `docs`, with `packs` added and stopped, and of what it holds, played on `skeleton`, which carries the held objects' bones after its own.
    pub fn load(docs: &[(String, ObjectFile)], skeleton: &Skeleton, held: &[Held], packs: &Packs, loader: &mut Loader<'_>) -> Self {
        let mut wirings: Vec<Wiring> = std::iter::once(docs).chain(held.iter().map(|h| h.docs)).map(|d| Wiring::of(d, loader)).collect();
        wirings[0].uses.retain(|u| !packs.remove.iter().any(|r| r.eq_ignore_ascii_case(&links::normalize(&u.path))));
        wirings[0].uses.extend(packs.add.iter().map(|p| Use::new(String::new(), p.clone(), When::Always)));
        let mut targets = vec![Target { resolver: Resolver { skeleton, wiring: &wirings[0] }, first: 0, at: None, name: None, blade: None }];
        targets.extend(held.iter().zip(&wirings[1..]).map(|(h, wiring)| Target {
            resolver: Resolver { skeleton: h.skeleton, wiring },
            first: h.first,
            at: Some(h.at.as_str()),
            name: Some(h.name.as_str()),
            blade: h.blade.filter(|_| h.first > 0).map(|ends| Anchor { bones: ends.iter().map(|&end| (h.first - 1, end)).collect() }),
        }));
        let mut library = Library { loader, graphs: Graphs::default(), looks: Vec::new(), known_looks: HashMap::new(), meshes: Vec::new(), known_meshes: HashMap::new(), parts: HashMap::new(), packs: HashMap::new() };
        let mut out = Effects::default();
        for (own, wiring) in wirings.iter().enumerate() {
            out.play(wiring.uses.clone(), own, &targets, &mut library);
        }
        out.looks = library.looks;
        out.meshes = library.meshes.into();
        out
    }

    /// Where a use plays: on the groups it names among its own object's bones, else on the object held at its socket, else at the socket itself.
    fn anchor<'t>(u: &Use, own: usize, targets: &'t [Target]) -> (Option<&'t str>, Vec<(String, Anchor)>) {
        let found = targets[own].anchors(&u.patterns, u.offset);
        if !found.is_empty() {
            return (targets[own].name, found);
        }
        let Some(socket) = &u.socket else { return (None, found) };
        if let Some(target) = targets.iter().find(|t| t.at.is_some_and(|at| at.eq_ignore_ascii_case(socket))) {
            let found = target.anchors(if u.patterns.is_empty() { "<root>" } else { &u.patterns }, u.offset);
            if !found.is_empty() {
                return (target.name, found);
            }
        }
        if u.patterns.is_empty() {
            return (targets[own].name, targets[own].anchors(socket, u.offset));
        }
        (None, Vec::new())
    }

    fn play(&mut self, mut queue: Vec<Use>, own: usize, targets: &[Target], library: &mut Library) {
        queue.dedup();
        let mut objects = 0;
        while let Some(u) = (!queue.is_empty()).then(|| queue.remove(0)) {
            let path = links::normalize(&u.path);
            let lower = path.to_ascii_lowercase();
            if lower.ends_with(".epk") {
                let Some(pack) = library.pack(&path) else {
                    self.notes.push(Note { path, on: u.patterns, when: u.when, drawn: 0, problem: Some("is not in the index".to_string()) });
                    continue;
                };
                for entry in pack.entries {
                    let (patterns, inner) = match entry {
                        PackEntry::Particles { groups, path } | PackEntry::Trail { groups, path } => (groups, path),
                        PackEntry::Object { at, path } => (at, path),
                    };
                    queue.push(Use { patterns, path: inner, ..u.clone() });
                }
                continue;
            }
            if lower.ends_with(".ao") {
                objects += 1;
                if objects <= MAX_OBJECTS {
                    // An object put on a bone plays what it carries at that bone, its own bones not being loaded.
                    let docs = crate::ui::animated_object_viewer::chain(&path, library.loader);
                    for inner in Wiring::of(&docs, library.loader).uses {
                        queue.push(Use { path: inner.path, when: within(&u.when, &inner.when), ..u.clone() });
                    }
                }
                continue;
            }
            let (holder, anchors) = Self::anchor(&u, own, targets);
            let mut note = Note { path: path.clone(), on: u.patterns.clone(), when: u.when.clone(), drawn: 0, problem: None };
            if anchors.is_empty() {
                note.problem = Some(match &u.socket {
                    Some(socket) => format!("is drawn on {} of the object held at {}, and nothing is held there in this view", if u.patterns.is_empty() { "the bones" } else { &u.patterns }, socket),
                    None if u.patterns.is_empty() => "names no bone group".to_string(),
                    None => format!("names {}, which matches no bone group or bone", u.patterns),
                });
                self.notes.push(note);
                continue;
            }
            match library.parts(&path) {
                Err(problem) => note.problem = Some(problem),
                Ok(parts) => {
                    let id = self.notes.len();
                    let has_drawn_look = |part: &Part, looks: &[Look]| -> bool {
                        match part {
                            Part::Emitter(e) => e.looks.iter().any(|&at| looks[at].left_out.is_none()),
                            Part::Trail(t) => t.look.is_some_and(|at| looks[at].left_out.is_none()),
                            Part::Skipped(_) => false,
                        }
                    };
                    for (_, anchor) in &anchors {
                        for part in &parts {
                            let visible = has_drawn_look(part, &library.looks);
                            match part.clone() {
                                Part::Emitter(mut e) => {
                                    if visible {
                                        note.drawn += 1;
                                    }
                                    (e.note, e.when, e.anchor) = (id, u.when.clone(), anchor.clone());
                                    self.emitters.push(*e);
                                }
                                Part::Trail(mut t) => {
                                    if visible {
                                        note.drawn += 1;
                                    }
                                    (t.note, t.when, t.anchor) = (id, u.when.clone(), anchor.clone());
                                    self.trails.push(*t);
                                }
                                Part::Skipped(_) => {}
                            }
                        }
                    }
                    let mut skipped: Vec<String> = parts.iter().filter_map(|p| if let Part::Skipped(why) = p { Some(why.clone()) } else { None }).collect();
                    for part in &parts {
                        let looks = match part {
                            Part::Emitter(e) => &e.looks[..],
                            Part::Trail(t) => t.look.as_slice(),
                            Part::Skipped(_) => &[],
                        };
                        let reasons: Vec<&str> = looks.iter().filter_map(|&at| library.looks[at].left_out).collect();
                        if !looks.is_empty() && reasons.len() == looks.len() && !skipped.iter().any(|s| s == reasons[0]) {
                            skipped.push(reasons[0].to_string());
                        }
                    }
                    if !skipped.is_empty() {
                        note.problem = Some(format!("has parts this view leaves out: {}", skipped.join("; ")));
                    }
                    note.on = anchors.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ");
                    if let Some(holder) = holder {
                        note.on = format!("{} of {}", note.on, holder);
                    }
                }
            }
            self.notes.push(note);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::object_dsl;

    #[test]
    fn patterns_match_groups_by_wildcard_and_ignore_case() {
        assert!(matches("grp_*", "GRP_chest"));
        assert!(matches("*grp*", "fx_grp_tail"));
        assert!(matches("FX_*_eye", "fx_left_eye"));
        assert!(!matches("grp_*", "frameupper"));
        assert!(matches("frameupper", "FrameUpper"));
    }

    #[test]
    fn bone_patterns_name_bones_and_sockets_and_a_socket_with_no_parent_hangs_from_the_root() {
        let mut skeleton = Skeleton::default();
        for name in ["root_jntBnd", "R_arm_jntBnd", "R_hand_jntBnd", "L_arm_jntBnd"] {
            skeleton.attach(name, &Skeleton::default(), None, crate::parsers::model::pose::IDENTITY, &[]);
        }
        let wiring = Wiring { sockets: vec![("aux_spot".into(), String::new(), [0.0, 50.0, 0.0]), ("Head_Attachment".into(), "R_hand_jntBnd".into(), [1.0, 0.0, 0.0])], ..Wiring::default() };
        let resolver = Resolver { skeleton: &skeleton, wiring: &wiring };
        let names = |found: Vec<(String, Anchor)>| found.into_iter().map(|(n, a)| (n, a.bones)).collect::<Vec<_>>();
        assert_eq!(names(resolver.anchors("bone-r_*")), vec![("R_arm_jntBnd".into(), vec![(1, [0.0; 3])]), ("R_hand_jntBnd".into(), vec![(2, [0.0; 3])])]);
        assert_eq!(names(resolver.anchors("bone-Head_Attachment")), vec![("Head_Attachment".into(), vec![(2, [1.0, 0.0, 0.0])])]);
        assert_eq!(names(resolver.anchors("aux_spot")), vec![("aux_spot".into(), vec![(0, [0.0, 50.0, 0.0])])]);
        assert!(resolver.anchors("bone-tail_*").is_empty());
    }

    #[test]
    fn a_held_model_with_no_bones_offers_its_length_as_the_blade() {
        let (skeleton, wiring) = (Skeleton::default(), Wiring::default());
        let blade = Anchor { bones: vec![(4, [0.0, 0.0, -40.0]), (4, [0.0, 0.0, -100.0])] };
        let target = Target { resolver: Resolver { skeleton: &skeleton, wiring: &wiring }, first: 5, at: Some("R_Weapon"), name: Some("Cleaver.ao"), blade: Some(blade) };
        let found = target.anchors("blade", [1.0, 0.0, 0.0]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1.bones, vec![(4, [1.0, 0.0, -40.0]), (4, [1.0, 0.0, -100.0])]);
        assert!(target.anchors("hand_*", [0.0; 3]).is_empty(), "only a blade is made up");
    }

    #[test]
    fn the_client_block_names_sockets_groups_and_effects() {
        let ao = object_dsl::parse(concat!(
            "client\n{\n",
            "\tClientAnimationController\n\t{\n\t\tsocket = \"Mouth\"\n\t\tparent = \"jaw\"\n\t\ttranslation = \"0 0 -5\"\n\t}\n",
            "\tBoneGroups\n\t{\n\t\tbone_group = \"frameupper false jaw\"\n\t\tbone_group = \"grp_arm false upper lower\"\n\t}\n",
            "\tParticleEffects\n\t{\n\t\tcontinuous_effect = \"frameupper @orphan Metadata/a.pet\"\n",
            "\t\tanimations = '[{\"name\": \"Attack\", \"events\": [{\"type\": \"ParticleEffectEventType\", \"time\": 0.25, \"end_time\": 0.5, \"filename\": \"Metadata/b.pet\", \"bone_groups\": [\"grp_*\"]}]}]'\n\t}\n",
            "\tEffectPack\n\t{\n\t\tanimations = '[{\"name\": \"run\", \"events\": [{\"type\": \"EffectPackEventType\", \"time\": 0, \"filename\": \"Metadata/c.epk\", \"bone_name\": \"Mouth\"}]}]'\n\t}\n",
            "\tAttachedAnimatedObject\n\t{\n\t\tanimations = '[{\"name\": \"death\", \"events\": [{\"type\": \"AttachedAnimatedObjectEventType\", \"time\": 1.5, \"filename\": \"Metadata/glow.ao\", \"from\": {\"parent_bone\": \"chest\"}, \"offset\": {\"translation\": [0, 0, -25]}}]}]'\n\t}\n",
            "}\n"
        ));
        let mut wiring = Wiring::default();
        wiring.read(&crate::ui::animated_object_viewer::client_components("x.ao", &ao));
        assert_eq!(wiring.sockets, vec![("Mouth".to_string(), "jaw".to_string(), [0.0, 0.0, -5.0])]);
        assert_eq!(wiring.groups[1], ("grp_arm".to_string(), vec!["upper".to_string(), "lower".to_string()]));
        assert_eq!(wiring.uses[0], Use::new("frameupper".to_string(), "Metadata/a.pet".to_string(), When::Always));
        assert_eq!(wiring.uses[1].when, When::During { clip: "attack".to_string(), start: 0.25, end: Some(0.5) });
        assert_eq!(wiring.uses[1].patterns, "grp_*");
        assert_eq!(wiring.uses[2].socket.as_deref(), Some("Mouth"));
        assert_eq!((wiring.uses[3].patterns.as_str(), wiring.uses[3].offset), ("chest", [0.0, 0.0, -25.0]));
    }

    #[test]
    fn an_event_inside_an_attached_object_counts_from_when_it_was_put_on() {
        let outer = When::During { clip: "death".to_string(), start: 1.5, end: Some(3.0) };
        let inner = When::During { clip: "animate".to_string(), start: 0.25, end: None };
        assert_eq!(within(&outer, &inner), When::During { clip: "death".to_string(), start: 1.75, end: Some(3.0) });
        assert_eq!(within(&When::Always, &inner), When::Always);
    }

    /// `cargo test --release effects_real_data -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn effects_real_data() {
        use crate::ui::animated_object_viewer::AnimatedObject;
        let (reader, index) = crate::parsers::real_source();
        let fetch = |p: &str| crate::bundles::extract::find_file_info_by_path(&index, p).and_then(|f| crate::bundles::extract::extract_bundle_file_sync(f, &index, Some(&reader), None));
        let mut loader = |p: &str| fetch(p);
        let schema: crate::dat::schema::Schema = serde_json::from_str(&std::fs::read_to_string(crate::settings::AppSettings::get_app_data_dir().join("schema.min.json")).expect("schema.min.json (run the app once first)")).unwrap();
        let carried = crate::ui::animated_object_viewer::carried_items(&fetch, &schema, crate::settings::AppSettings::load().game.is_poe2());
        let mut objects: Vec<String> = index.files.values().map(|f| f.path.clone()).filter(|p| { let p = p.to_ascii_lowercase(); p.starts_with("metadata/monsters/") && p.ends_with(".ao") }).collect();
        objects.sort();
        let mut picked: Vec<String> = objects.iter().step_by((objects.len() / 150).max(1)).cloned().collect();
        picked.insert(0, "Metadata/Monsters/SummonRagingSpirit/SummonedGreatSkeletonSpirit.ao".to_string());
        let (mut with, mut notes, mut drawn, mut particles, mut meshes, mut holding, mut held_drawn) = (0, 0, 0, 0, 0, 0, 0);
        let mut problems: HashMap<String, usize> = HashMap::new();
        let mut unhandled: HashMap<String, usize> = HashMap::new();
        let started = std::time::Instant::now();
        let mut slowest = (0.0_f64, String::new());
        for (i, path) in picked.iter().enumerate() {
            let Some(object) = AnimatedObject::load_carrying(path, carried.get(&path.to_ascii_lowercase()), &mut loader) else { continue };
            holding += object.sources.iter().any(|s| matches!(s.role, "attached" | "main hand" | "off hand" | "back" | "helmet") && s.problem.is_none()) as usize;
            let (Some(effects), Some(skeleton)) = (&object.effects, &object.skeleton) else { continue };
            with += 1;
            notes += effects.notes.len();
            drawn += effects.notes.iter().filter(|n| n.drawn > 0).count();
            held_drawn += effects.notes.iter().filter(|n| n.drawn > 0 && n.on.contains(" of ")).count();
            meshes += effects.emitters.iter().filter(|e| e.mesh.is_some()).count();
            for note in effects.notes.iter().filter_map(|n| n.problem.as_ref()) {
                let kind = note.split_whitespace().take(6).collect::<Vec<_>>().join(" ");
                *problems.entry(kind).or_default() += 1;
            }
            for name in effects.looks.iter().flat_map(|l| l.skipped.iter()).chain(effects.emitters.iter().flat_map(|e| e.unhandled.iter())) {
                *unhandled.entry(name.clone()).or_default() += 1;
            }
            let clip = (!skeleton.clips.is_empty()).then_some(0);
            let length = clip.map_or(0.0, |c| skeleton.clips[c].seconds());
            let mut poses = sim::Poses::default();
            let timer = std::time::Instant::now();
            let mut count = 0;
            for step in 0..30 {
                let clock = sim::Clock { clip, length, looping: true, now: 1.0 + step as f64 / 30.0 };
                let frame = sim::frame(effects, skeleton, &clock, &mut poses);
                let _ = sim::triangles(&frame, &effects.meshes, [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [0.0, -500.0, -100.0]);
                count = frame.particles;
            }
            let spent = timer.elapsed().as_secs_f64() / 30.0;
            if spent > slowest.0 {
                slowest = (spent, path.clone());
            }
            particles += count;
            if i == 0 {
                println!("raging spirit: {} notes, {} emitters, {} trails, {} particles", effects.notes.len(), effects.emitters.len(), effects.trails.len(), count);
                for n in &effects.notes {
                    println!("   {} on {} {:?} drawn {} {:?}", n.path, n.on, n.when, n.drawn, n.problem);
                }
                assert!(count > 0 && !effects.trails.is_empty(), "the raging spirit draws nothing");
            }
        }
        println!("{} of {} objects have effects; {} of {} effect files drawn, {} of them on held objects; {} emitters drawn as models; {} objects hold something; {} particles at one second; {:.1} s", with, picked.len(), drawn, notes, held_drawn, meshes, holding, particles, started.elapsed().as_secs_f64());
        println!("slowest frame {:.2} ms in {}", slowest.0 * 1000.0, slowest.1);
        let mut problems: Vec<_> = problems.into_iter().collect();
        problems.sort_by_key(|p| std::cmp::Reverse(p.1));
        for (p, n) in problems.iter().take(12) {
            println!("   problem x{} {}", n, p);
        }
        let mut unhandled: Vec<_> = unhandled.into_iter().collect();
        unhandled.sort_by_key(|p| std::cmp::Reverse(p.1));
        println!("   unhandled modules: {}", unhandled.iter().take(30).map(|(n, c)| format!("{} x{}", n, c)).collect::<Vec<_>>().join(", "));
        assert!(drawn * 2 >= notes, "only {} of {} effect files drew", drawn, notes);
    }
}
