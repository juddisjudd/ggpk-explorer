//! Emitters and trails as the preview plays them, read from both generations of `.pet` and from `.trl`.

use super::look::{Blend, Instance};
use super::{Anchor, Library, When};
use crate::parsers::effects::curve::{ColourCurve, Curve};
use crate::parsers::effects::{Block, EffectText};
use serde_json::Value;

/// How a particle's card turns.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Face {
    Camera,
    /// Stretched along its motion, turned about it toward the camera.
    Motion,
    /// Lying on the ground.
    Ground,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    /// At a point along the bones, `lerp` of the way from the first to the last.
    Point { lerp: [f32; 2] },
    /// Anywhere along the bones between the two fractions, within `radius` of them.
    Line { from: [f32; 2], to: [f32; 2], radius: f32 },
    Sphere { radius: f32, filled: f32 },
    /// A ring on the ground around the first bone.
    Circle { radius: f32, filled: f32 },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Count {
    /// Particles a second, over the emitter's cycle.
    Rate(Curve),
    /// Between `min` and `max` particles a cycle, `burst` of them at its start and the rest spread over it.
    PerCycle { min: f32, max: f32, burst: f32 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Emitter {
    pub note: usize,
    pub when: When,
    pub anchor: Anchor,
    pub looks: Vec<usize>,
    pub blend: Option<Blend>,
    pub face: Face,
    pub shape: Shape,
    pub count: Count,
    /// Seconds an emitter cycle lasts; a continuous emitter starts another when it ends.
    pub cycle: f32,
    pub continuous: bool,
    pub life: [f32; 2],
    /// Speed out along the shape, over the cycle, in centimetres a second.
    pub along: Curve,
    /// Velocity in the first bone's space and in the world's, over the cycle.
    pub local: Option<[Curve; 3]>,
    pub world: Option<[Curve; 3]>,
    /// How far, in radians, a launch strays from its direction.
    pub cone: f32,
    pub accel: [f32; 3],
    pub drag: f32,
    pub wind: [f32; 3],
    pub turbulence: f32,
    /// Size at birth over the cycle, a multiple of a card's own size.
    pub size: Curve,
    pub tint: Option<ColourCurve>,
    pub life_size: Option<Curve>,
    pub life_colour: Option<ColourCurve>,
    pub stretch: Option<Curve>,
    pub spin: [f32; 2],
    pub roll: [f32; 2],
    /// Atlas cells across and down, and how many times the atlas plays over a life; 0 for a cell picked at random.
    pub frames: [f32; 2],
    pub frame_rate: f32,
    /// Particles move with the bone after birth.
    pub locked: bool,
    pub offset: [[f32; 2]; 3],
    pub floor: bool,
    /// The model each particle is drawn as, in place of a card.
    pub mesh: Option<usize>,
    /// Each model particle starts turned a random way and keeps turning about a random axis.
    pub tumble: bool,
    /// Centimetres either side of a card's middle at size 1.
    pub card: f32,
    /// Lit from every side alike, as the client lights a legacy card (`render_downscale.fxgraph`, 0x1556860).
    pub omni: bool,
    /// Update modules this view does not reproduce.
    pub unhandled: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Trail {
    pub note: usize,
    pub when: When,
    pub anchor: Anchor,
    pub look: Option<usize>,
    /// Seconds a stretch of trail lasts.
    pub duration: f32,
    pub colour: ColourCurve,
    pub scale: Curve,
    /// Width, in centimetres, of a trail that runs from a single bone when its material gives no size.
    pub width: f32,
    pub texture_stretch: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Emitter(Box<Emitter>),
    Trail(Box<Trail>),
    Skipped(String),
}

/// A GPU emitter's card is this many centimetres either side of its middle at size 1.
pub const CARD: f32 = 10.0;
/// A legacy emitter's card is one centimetre across at size 1: its sizes run to hundreds.
const LEGACY_CARD: f32 = 0.5;
const GRAVITY: f32 = 981.0;

impl Default for Emitter {
    fn default() -> Self {
        Self {
            note: 0,
            when: When::Always,
            anchor: Anchor::default(),
            looks: Vec::new(),
            blend: None,
            face: Face::Camera,
            shape: Shape::Point { lerp: [0.0; 2] },
            count: Count::Rate(Curve::constant(10.0)),
            cycle: 1.0,
            continuous: true,
            life: [1.0, 1.0],
            along: Curve::constant(0.0),
            local: None,
            world: None,
            cone: 0.0,
            accel: [0.0; 3],
            drag: 0.0,
            wind: [0.0; 3],
            turbulence: 0.0,
            size: Curve::constant(1.0),
            tint: None,
            life_size: None,
            life_colour: None,
            stretch: None,
            spin: [0.0; 2],
            roll: [0.0; 2],
            frames: [1.0, 1.0],
            frame_rate: 0.0,
            locked: false,
            offset: [[0.0; 2]; 3],
            floor: false,
            mesh: None,
            tumble: false,
            card: CARD,
            omni: false,
            unhandled: Vec::new(),
        }
    }
}

fn mid(r: [f32; 2]) -> f32 {
    (r[0] + r[1]) * 0.5
}

fn face(lock: &str) -> Face {
    let lock = lock.to_ascii_lowercase();
    if lock.contains("velocity") || lock == "along_camera" {
        Face::Motion
    } else if lock == "none" || lock == "along" {
        Face::Ground
    } else {
        Face::Camera
    }
}

/// The update modules of a GPU emitter, laid over what its JSON says.
fn update(e: &mut Emitter, modules: &[Instance]) -> Vec<String> {
    let mut skipped = Vec::new();
    let (mut falls, mut breathes, mut preset, mut gravity_scale, mut air_scale) = (false, false, 6, 1.0, 1.0);
    let (mut wind_along, mut size_mult) = (0.0_f32, 1.0_f32);
    for g in modules {
        let radius = |name: &str, fallback: f32| g.curve(name).map_or(fallback, |c| c.at(0.5));
        match g.name.as_str() {
            "bonepointemitter" => {
                let lerp = g.range("Bone Lerp");
                e.shape = Shape::Point { lerp };
            }
            "bonelineemitter" | "bonetubeemitter" => {
                let to = if g.has("End Offset") { g.range("End Offset") } else { [1.0; 2] };
                let r = if g.name == "bonetubeemitter" { radius("Radius", 10.0) } else { 0.0 };
                e.shape = Shape::Line { from: g.range("Start Offset"), to, radius: r };
            }
            "bonesphereemitter" | "sphereemitter" => {
                let fallback = if g.name == "sphereemitter" { 100.0 } else { 1.0 };
                e.shape = Shape::Sphere { radius: radius("Radius", fallback), filled: radius("Filled Emitter", 0.0) };
            }
            "circleemitter" => e.shape = Shape::Circle { radius: radius("Radius", 100.0), filled: radius("Filled Emitter", 0.0) },
            "offsetlocal" | "emitteroffsetlocal" => e.offset = ["Offset X", "Offset Y", "Offset Z"].map(|n| g.range(n)),
            "emitvelocityalong" => {
                e.along = g.curve("Velocity").unwrap_or_else(|| Curve::constant(0.0));
                e.cone = e.cone.max(g.curve("Cone Size").map_or(0.0, |c| c.at(0.5)));
            }
            "emitvelocitylocalxyz" | "emitvelocityworldxyz" => {
                let axes = ["X", "Y", "Z"].map(|n| g.curve(n).unwrap_or_else(|| Curve::constant(0.0)));
                if g.name.contains("local") { e.local = Some(axes) } else { e.world = Some(axes) }
                e.cone = e.cone.max(g.curve("Cone Size").map_or(0.0, |c| c.at(0.5)));
            }
            "customgravity" => e.accel = if g.has("Gravity") { g.floats::<3>("Gravity") } else { [0.0, 0.0, GRAVITY] },
            "gravity" => falls = true,
            "objectpreset" => preset = g.uint("Material"),
            "curlnoise_wind" => e.turbulence += g.float("Amplitude") * g.curve("Dampening Curve").map_or(1.0, |c| c.at(0.5)) * 0.5,
            "gravitymultiplier" => gravity_scale = if g.has("Factor") { g.float("Factor") } else { 1.0 },
            "customwindalong" => wind_along += g.curve("Wind Velocity").map_or(0.0, |c| c.at(0.5)),
            "emitmasssize" => size_mult *= g.curve("Size").map_or(CARD, |c| c.at(0.5)) / CARD,
            "drag" => e.drag += mid(if g.has("Coefficient Multiplier") { g.range("Coefficient Multiplier") } else { [1.0; 2] }) * g.curve("Additional Drag Coefficient").map_or(1.0, |c| c.at(0.5)),
            "air" => breathes = true,
            "airresistancemultiplier" => air_scale = g.curve("Air Resistance Multiplier").map_or(1.0, |c| c.at(0.5)),
            "customwindturbulence" => e.turbulence = mid(if g.has("Turbulence Velocity") { g.range("Turbulence Velocity") } else { [500.0; 2] }),
            "customwindlocalxyz" | "customwindworldxyz" => {
                let axes = if g.name.contains("local") { ["X Axis (Local)", "Y Axis (Local)", "Z Axis (Local)"] } else { ["X Axis (World)", "Y Axis (World)", "Z Axis (World)"] };
                let add_wind = axes.map(|n| g.curve(n).map_or(0.0, |c| c.at(0.5)));
                e.wind = std::array::from_fn(|i| e.wind[i] + add_wind[i]);
            }
            "emitscale" => e.size = g.curve("Emit Scale").unwrap_or_else(|| Curve::constant(1.0)),
            "emitscalexyz" => {
                let x = g.curve("Emit Scale X");
                let y = g.curve("Emit Scale Y");
                let z = g.curve("Emit Scale Z");
                e.size = x.or(y).or(z).unwrap_or_else(|| Curve::constant(1.0));
            }
            "emitcolour" => e.tint = g.colour("Emit Colour"),
            "scale" => e.life_size = g.curve("Scale"),
            "colour" => e.life_colour = g.colour("Colour"),
            "bouncegroundbox" | "bouncegroundsphere" => e.floor = true,
            "forceemitonground" => e.offset[2] = [0.0; 2],
            "meshparticle_randomorientation" => e.tumble = true,
            name if name.starts_with("condition") || name.contains("interrupt") || name.contains("inertia") || ["collision", "windvelocitymultiplier", "environmentwind", "customwindomni", "customwindattraction", "emitspeedscale", "custom_emitscale_tlp", "syncedspawn", "updatespeedondeath", "emitmassmultiplier"].contains(&name) => {}
            name => skipped.push(name.to_string()),
        }
    }
    if wind_along != 0.0 {
        e.along.keys.iter_mut().for_each(|k| k.value += wind_along);
    }
    if (size_mult - 1.0).abs() > 1e-6 {
        e.size.keys.iter_mut().for_each(|k| k.value *= size_mult);
    }
    // The preset says how heavy a particle is against the air it falls through; rock unless one is chosen.
    let (weight, air) = match preset {
        11 => (-0.25, 3.0),
        4 => (0.0, 3.0),
        1 | 5 | 7 | 15 => (0.2, 2.0),
        2 | 3 | 16 => (1.0, 0.2),
        _ => (1.0, 0.05),
    };
    if falls {
        e.accel = [0.0, 0.0, GRAVITY * weight * gravity_scale];
    }
    if breathes {
        e.drag += air * air_scale;
    }
    skipped
}

fn gpu_emitter(json: &Value, library: &mut Library) -> Part {
    let number = |k: &str| json.get(k).and_then(Value::as_f64).map(|n| n as f32);
    let text = |k: &str| json.get(k).and_then(Value::as_str).unwrap_or("");
    if json.get("apply_weapon_mesh").and_then(Value::as_bool).unwrap_or(false) {
        return Part::Skipped("particles drawn as the held weapon".to_string());
    }
    let mesh = match text("particle_mesh") {
        "" => None,
        path => match library.mesh(path) {
            None => return Part::Skipped(format!("particles drawn as the mesh {}, which could not be read", path)),
            found => found,
        },
    };
    let mut e = Emitter {
        mesh,
        life: [number("particle_duration_min").unwrap_or(1.0), number("particle_duration_max").unwrap_or(1.0)],
        cycle: mid([number("emitter_duration_min").unwrap_or(1.0), number("emitter_duration_max").unwrap_or(1.0)]).max(0.05),
        continuous: json.get("is_continuous").and_then(Value::as_bool).unwrap_or(true) && !json.get("emit_once").and_then(Value::as_bool).unwrap_or(false),
        locked: json.get("lock_translation_to_bone").and_then(Value::as_bool).unwrap_or(false) || json.get("lock_translation").and_then(Value::as_bool).unwrap_or(false),
        ..Emitter::default()
    };
    let kind = json.get("count_type").or_else(|| json.get("count_tye")).and_then(Value::as_str).unwrap_or("PPS");
    let burst = number("emit_burst").unwrap_or(0.0) / 100.0;
    e.count = match kind {
        "Fixed" => {
            let n = number("particles_count").unwrap_or(1.0);
            Count::PerCycle { min: n, max: n, burst }
        }
        "Random" => Count::PerCycle { min: number("particles_count_min").unwrap_or(1.0), max: number("particles_count_max").unwrap_or(1.0), burst },
        _ => Count::Rate(json.get("particles_per_second").and_then(Curve::from_json).unwrap_or_else(|| Curve::constant(10.0))),
    };
    for pass in json.get("render_passes").and_then(Value::as_array).into_iter().flatten() {
        if let Some(material) = pass.get("render_material").and_then(Value::as_str).filter(|m| !m.is_empty()) {
            if e.looks.is_empty() {
                e.face = face(pass.get("face_lock").and_then(Value::as_str).unwrap_or("Camera"));
            }
            e.looks.extend(library.look(material));
        }
    }
    if e.looks.is_empty() {
        return Part::Skipped("an emitter with no material to draw".to_string());
    }
    if e.mesh.is_some() && e.looks.iter().all(|&l| library.looks[l].chains) {
        return Part::Skipped("particles joined into one ribbon".to_string());
    }
    let modules = library.update(text("update_material"));
    e.unhandled = update(&mut e, &modules);
    Part::Emitter(Box::new(e))
}

fn legacy_emitter(block: &Block, library: &mut Library) -> Part {
    let number = |k: &str| block.number(k);
    let curve = |k: &str| block.curve(k, 0).map(|mut c| {
        c.variance = number(&format!("{}_variance", k)).unwrap_or(0.0);
        c
    });
    let mesh = match block.text("mesh_filename").filter(|m| !m.is_empty()) {
        None => None,
        Some(path) => match library.mesh(path) {
            None => return Part::Skipped(format!("particles drawn as the mesh {}, which could not be read", path)),
            found => found,
        },
    };
    let Some(look) = block.material.as_deref().and_then(|m| library.look(m)) else {
        return Part::Skipped("an emitter whose material could not be read".to_string());
    };
    let life = number("particle_duration").unwrap_or(1.0);
    let spread = number("particle_duration_variance").unwrap_or(0.0);
    let duration = number("emitter_duration").or_else(|| number("max_emitter_duration")).unwrap_or(1.0).max(0.05);
    let blend = block.text("blend_type").or_else(|| block.text("blend_mode")).map(|b| match b.to_ascii_lowercase().as_str() {
        "additive" | "additiveblend" | "add" => Blend::Additive,
        "premultipliedalphablend" | "addablend" => Blend::Premultiplied,
        _ => Blend::Alpha,
    });
    let channel = |k: &str, i: usize| block.curve(k, i).unwrap_or_else(|| Curve::constant(1.0));
    let colour = |k: &str| block.words(k).filter(|w| w.first() == Some(&"4")).map(|_| ColourCurve([0, 1, 2, 3].map(|i| channel(k, i))));
    let speed = |k: &str| block.curve(k, 0).map_or(0.0, |c| c.at(0.5));
    let spin = speed("rotation_speed").to_radians();
    let shape = match block.kind.as_deref().unwrap_or("PointEmitter") {
        "LineEmitter" | "CylinderEmitter" => Shape::Line { from: [0.0; 2], to: [1.0; 2], radius: if block.kind.as_deref() == Some("CylinderEmitter") { 10.0 } else { 0.0 } },
        "SphereEmitter" | "SphereSurfaceEmitter" | "AxisAlignedBoxEmitter" => Shape::Sphere { radius: 20.0, filled: (block.kind.as_deref() != Some("SphereSurfaceEmitter")) as u8 as f32 },
        "CircleEmitter" | "CircleAxisEmitter" => Shape::Circle { radius: 20.0, filled: 0.0 },
        _ => Shape::Point { lerp: [0.0; 2] },
    };
    let face_type = block.text("face_type").unwrap_or("FaceCamera").to_ascii_lowercase();
    let face = if block.text("rotation_lock_type").is_some_and(|r| r.eq_ignore_ascii_case("Velocity")) {
        Face::Motion
    } else if face_type.contains("xy") || face_type.contains("xz") {
        Face::Ground
    } else {
        Face::Camera
    };
    let offset = block.words("particle_offset").map(|w| std::array::from_fn(|i| [w.get(i).and_then(|v| v.parse().ok()).unwrap_or(0.0); 2])).unwrap_or([[0.0; 2]; 3]);
    let frames = [number("number_of_frames").unwrap_or(1.0).max(1.0), number("number_of_frames_y").unwrap_or(1.0).max(1.0)];
    let up = block.curve("velocity_up", 0).unwrap_or_else(|| Curve::constant(0.0));
    let e = Emitter {
        looks: vec![look],
        blend,
        face,
        shape,
        count: Count::Rate(curve("particles_per_second").unwrap_or_else(|| Curve::constant(10.0))),
        cycle: duration,
        continuous: block.flag("is_infinite") || block.number("is_infinite").is_none(),
        life: [(life - spread).max(0.05), life + spread],
        along: curve("velocity_along").unwrap_or_else(|| Curve::constant(0.0)),
        world: Some([Curve::constant(0.0), Curve::constant(0.0), Curve { keys: up.keys.iter().map(|k| crate::parsers::effects::curve::Key { value: -k.value, ..k.clone() }).collect(), variance: number("velocity_up_variance").unwrap_or(0.0) }]),
        cone: block.curve("scatter_cone_size", 0).map_or(0.0, |c| c.at(0.5)).to_radians().min(std::f32::consts::PI),
        accel: [0.0, 0.0, -speed("up_acceleration_graph")],
        size: curve("emit_scale").unwrap_or_else(|| Curve::constant(1.0)),
        tint: colour("emit_colour"),
        life_size: curve("scale"),
        life_colour: colour("colour"),
        stretch: block.curve("stretch", 0),
        spin: if number("rotation_direction").unwrap_or(0.0) == 0.0 { [-spin, spin] } else { [spin, spin] },
        roll: if block.text("rotation_lock_type").is_some_and(|r| r.eq_ignore_ascii_case("Random")) { [0.0, std::f32::consts::TAU] } else { [0.0; 2] },
        frames,
        frame_rate: if frames[0] * frames[1] > 1.0 { number("anim_speed").unwrap_or(1.0) } else { 0.0 },
        locked: block.flag("is_locked_to_bone") || block.flag("is_locked_movement_to_bone"),
        offset,
        mesh,
        tumble: mesh.is_some() && block.words("instance_rotation_offset_max").is_some_and(|w| w.iter().any(|v| v.parse::<f32>().is_ok_and(|x| x != 0.0))),
        card: LEGACY_CARD,
        omni: mesh.is_none(),
        ..Emitter::default()
    };
    Part::Emitter(Box::new(e))
}

pub(super) fn emitters(file: &EffectText, library: &mut Library) -> Vec<Part> {
    let mut parts: Vec<Part> = file.blocks.iter().map(|b| legacy_emitter(b, library)).collect();
    for json in file.json.as_ref().and_then(|j| j.get("gpu_emitters")).and_then(Value::as_array).into_iter().flatten() {
        parts.push(gpu_emitter(json, library));
    }
    parts
}

pub(super) fn trails(file: &EffectText, library: &mut Library) -> Vec<Part> {
    file.blocks
        .iter()
        .map(|block| {
            let channel = |names: &[&str]| names.iter().find_map(|n| block.curve(n, 0)).unwrap_or_else(|| Curve::constant(1.0));
            let look = block.material.as_deref().and_then(|m| library.look(m));
            Part::Trail(Box::new(Trail {
                note: 0,
                when: When::Always,
                anchor: Anchor::default(),
                look,
                duration: block.number("segment_duration").unwrap_or(0.3).max(0.02),
                colour: ColourCurve([channel(&["color_r", "r", "color"]), channel(&["color_g", "g", "color"]), channel(&["color_b", "b", "color"]), channel(&["color_a", "opacity", "a"])]),
                scale: channel(&["scale"]),
                width: 20.0,
                texture_stretch: block.number("texture_stretch").unwrap_or(1.0),
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn face_locks_sort_into_three_ways_of_turning() {
        assert_eq!(face("Old_Velocity_Camera"), Face::Motion);
        assert_eq!(face("Camera_Fixed"), Face::Camera);
        assert_eq!(face("None"), Face::Ground);
    }

    #[test]
    fn a_legacy_emitter_reads_its_card_size_and_blend() {
        let pet = "version 2\n1\n{\n\tPointEmitter\n\t\"a.mat\"\n\tmesh_filename \"\"\n\tblend_type AdditiveBlend\n\tscale 1 2 0 100 \"Linear\" 1 100 \"Linear\"\n}\n";
        let mut loader = |p: &str| p.ends_with(".mat").then(|| b"{\"version\": 4, \"graphinstances\": []}".to_vec());
        let mut library = Library { loader: &mut loader, graphs: Default::default(), looks: Vec::new(), known_looks: Default::default(), meshes: Vec::new(), known_meshes: Default::default(), parts: Default::default(), packs: Default::default() };
        let parts = emitters(&crate::parsers::effects::parse(pet), &mut library);
        let Some(Part::Emitter(e)) = parts.first() else { panic!("no emitter") };
        assert_eq!((e.card, e.life_size.as_ref().map(|c| c.at(0.5))), (LEGACY_CARD, Some(100.0)));
        assert_eq!(e.card * 100.0, 50.0, "a scale of 100 is a card a metre across");
        assert_eq!(e.blend, Some(Blend::Additive));
    }
}
