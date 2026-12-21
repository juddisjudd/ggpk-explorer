//! What an effect material looks like, read from the graph modules it is built from.

use crate::parsers::effects::curve::{ColourCurve, Curve};
use crate::ui::object_viewer::Loader;
use serde_json::Value;
use std::collections::HashMap;

pub const MAX_LAYERS: usize = 8;
pub const MAX_TEXTURES: usize = 4;
pub const RAMP: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blend {
    Alpha,
    Additive,
    /// Half way: the colour adds while the alpha still darkens what is behind.
    Premultiplied,
}

/// A layer target past the graphs' own (albedo 0, alpha 1, glow 2): a colour texture, its colour into albedo and its alpha into alpha.
pub const BOTH: u8 = 3;
/// The shape of a layer that is how squarely the surface faces the camera: 1 face on, 0 edge on.
pub const FACING: u8 = 4;
/// The shape of a layer that reads albedo, alpha or glow as built so far, plus that channel.
pub const FROM: u8 = 5;
/// The shape of a layer that is one number per particle, picked between its first two remap values.
pub const PICKED: u8 = 8;
/// The texture channel that is its colour's luminance, weighed as the game's `Luminance` node weighs it.
pub const LUMINANCE: u8 = 7;

/// One mask or texture the material samples, and what it does with the value.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    /// A `.dds` path; `None` for a mask made from the texture coordinates.
    pub texture: Option<String>,
    pub srgb: bool,
    /// For a coordinate mask: 1 along U, 2 along V, 3 out from the middle; else `FROM` or `PICKED`.
    pub shape: u8,
    /// The texture's channel: 0 colour, 1 red, 2 green, 3 blue, 4 alpha, 5 colour times alpha, 6 the mean of red, green and blue over alpha, 7 `LUMINANCE`.
    pub channel: u8,
    pub target: u8,
    /// Add, subtract, multiply, override, max, min, erosion, threshold.
    pub op: u8,
    pub scalar: f32,
    pub tiling: [f32; 2],
    pub scroll: [f32; 2],
    pub offset: [f32; 2],
    /// How far each particle's coordinates are shifted at random, either way.
    pub jitter: [f32; 2],
    pub rotation: [f32; 2],
    pub frames: [f32; 2],
    pub remap: [f32; 8],
}

impl Layer {
    /// A layer that overrides albedo with what it reads, untiled and unremapped, to fill in.
    fn plain() -> Self {
        Self { texture: None, srgb: false, shape: 0, channel: 0, target: 0, op: 3, scalar: 0.0, tiling: [1.0; 2], scroll: [0.0; 2], offset: [0.0; 2], jitter: [0.0; 2], rotation: [0.0; 2], frames: [1.0; 2], remap: sampled(None) }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub layers: Vec<Layer>,
    pub blend: Blend,
    /// Colour read from the alpha built so far, through this ramp, as most effect materials colour a grey mask.
    pub ramp: Option<[[f32; 3]; RAMP]>,
    pub ramp_from_alpha: bool,
    pub alpha_life: Option<Curve>,
    /// How much the alpha curve eats into the mask rather than fading it evenly.
    pub erosion: f32,
    pub alpha_scale: f32,
    pub brightness_life: Option<Curve>,
    pub colour_life: Option<ColourCurve>,
    pub size_life: Vec<Curve>,
    pub size_range: [f32; 2],
    pub size_xyz: Option<[Curve; 3]>,
    pub roll: [f32; 2],
    pub lift: [f32; 3],
    /// The edge of a trail fades, from its width mask.
    pub soft_edge: bool,
    /// A flipbook that plays once over each particle's life, its cells across and down.
    pub flipbook: Option<[f32; 2]>,
    /// How many times a second the flipbook plays through, each particle from its own frame, when it loops with time instead.
    pub flipbook_loop: Option<f32>,
    /// What the colour is multiplied by.
    pub tint: [f32; 3],
    /// Alpha is also taken from how bright the colour is.
    pub luminance_alpha: bool,
    /// A trail's texture runs with distance travelled rather than along its length.
    pub standing: bool,
    /// The alpha's last step, the game's smoothstep around a centre with a steepness.
    pub alpha_step: Option<[f32; 2]>,
    /// Graph modules this view does not reproduce, by name.
    pub skipped: Vec<String>,
    /// Why the material is not drawn: it makes something this view cannot.
    pub left_out: Option<&'static str>,
    /// The material bends the picture behind it rather than drawing colour of its own.
    pub bend: Option<Bend>,
    /// The particles are joined in order into one ribbon, rather than drawn one by one.
    pub chains: bool,
    /// Fades where the particle nears what lies behind it: the gap in world units, then the smoothstep's centre and steepness.
    pub soft_particle: Option<[f32; 3]>,
    /// The scene's lights reach it: no graph it is built from sets `lighting_disabled`.
    pub lit: bool,
    /// Light of its own that its colour takes with the scene's, as the `Ambient` graph adds it.
    pub ambient: [f32; 3],
    /// A graph's `OnmiLight` lets each light reach it whole, whichever way it faces.
    pub omni_light: bool,
    /// A graph's `ForceAccurateLighting` makes it take each light as it faces it, over any other rule.
    pub accurate_light: bool,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            layers: Vec::new(),
            blend: Blend::Alpha,
            ramp: None,
            ramp_from_alpha: false,
            alpha_life: None,
            erosion: 0.0,
            alpha_scale: 1.0,
            brightness_life: None,
            colour_life: None,
            size_life: Vec::new(),
            size_range: [1.0, 1.0],
            size_xyz: None,
            roll: [0.0, 0.0],
            lift: [0.0; 3],
            soft_edge: false,
            flipbook: None,
            flipbook_loop: None,
            tint: [1.0; 3],
            luminance_alpha: false,
            standing: false,
            alpha_step: None,
            skipped: Vec::new(),
            left_out: None,
            bend: None,
            chains: false,
            soft_particle: None,
            lit: false,
            ambient: [0.0; 3],
            omni_light: false,
            accurate_light: false,
        }
    }
}

/// How a haze material moves the picture behind it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Bend {
    /// The red and green of its colour push the picture, scaled by this.
    Shimmer(f32),
    /// The picture is blurred outward from the particle's centre by this many centimetres, inward when negative.
    Blur(f32),
}

/// One graph module in a material, its parameters laid over the module's own.
pub struct Instance {
    pub name: String,
    params: HashMap<String, Value>,
    /// The blend the module's graph forces on the material.
    blend: Option<String>,
    unlit: bool,
    writes: Writes,
    light: LightSwitch,
}

/// What a graph module changes of the picture: what the material draws, or only the surface the scene's light falls on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Writes {
    picture: bool,
    surface: bool,
}

/// The engine's switches for how lights reach a particle (`FORCE_OMNILIGHT`, `FORCE_ACCURATE_LIGHTING`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct LightSwitch {
    omni: bool,
    accurate: bool,
}

/// Stage outputs that only change how the scene's light falls on a surface.
const SURFACE: &[&str] = &[
    "TbnNormal", "WorldNormal", "TbnBasis", "VertexNormal", "VertexBinormal", "VertexTangent", "IndirectColor", "SpecularColor", "SpecularPower", "Glossiness", "FresnelColor",
    "SubsurfaceColor", "SubsurfaceFrontScattering", "SubsurfaceTranslucency", "SubsurfaceTranslucency3", "FiberRoughness", "TangentRoughness", "TbnFiberDir", "WorldFiberDir",
];

/// What a graph writes, from its stage nodes, its lone switch nodes and its settings; a graph that cannot be read may change anything.
fn graph_writes(doc: Option<&Value>) -> (Writes, LightSwitch) {
    let Some(doc) = doc.and_then(Value::as_object) else { return (Writes { picture: true, surface: true }, LightSwitch::default()) };
    let (mut writes, mut light) = (Writes::default(), LightSwitch::default());
    for (key, value) in doc {
        match key.as_str() {
            "version" | "nodes" | "links" | "shader_group" | "lighting_disabled" | "effect_order" => {}
            "render_state_overwrite" if value.as_object().is_some_and(|o| o.iter().all(|(k, v)| k == "cull_mode" && v == "none")) => {}
            "overriden_lighting_model" => writes.surface = true,
            _ => writes.picture = true,
        }
    }
    let linked = |node: &Value| {
        let (ty, at) = (node.get("type"), node.get("index"));
        doc.get("links").and_then(Value::as_array).into_iter().flatten().any(|l| ["src", "dst"].iter().any(|end| l.get(end).is_some_and(|e| e.get("type") == ty && e.get("index") == at)))
    };
    for node in doc.get("nodes").and_then(Value::as_array).into_iter().flatten() {
        let ty = node.get("type").and_then(Value::as_str).unwrap_or("");
        if node.get("stage").is_some() {
            if !ty.starts_with("Input") {
                if SURFACE.contains(&ty) {
                    writes.surface = true;
                } else {
                    writes.picture = true;
                }
            }
            continue;
        }
        match ty {
            "OnmiLight" => light.omni = true,
            "ForceAccurateLighting" => light.accurate = true,
            _ if !linked(node) => writes.picture = true,
            _ => {}
        }
    }
    (writes, light)
}

fn as_f32(v: &Value) -> Option<f32> {
    v.as_f64().map(|n| n as f32).or_else(|| v.as_bool().map(|b| b as u8 as f32))
}

impl Instance {
    fn value(&self, name: &str) -> Option<&Value> {
        self.params.get(name).and_then(|p| p.get("value"))
    }

    pub fn has(&self, name: &str) -> bool {
        self.params.contains_key(name)
    }

    pub fn uint(&self, name: &str) -> u32 {
        self.value(name).and_then(as_f32).map_or(0, |n| n.max(0.0) as u32)
    }

    pub fn float(&self, name: &str) -> f32 {
        self.value(name).and_then(|v| as_f32(v).or_else(|| v.get(0).and_then(as_f32))).unwrap_or(0.0)
    }

    /// A value given as `[least, most]`, or one number for both.
    pub fn range(&self, name: &str) -> [f32; 2] {
        match self.value(name) {
            Some(Value::Array(a)) => [a.first().and_then(as_f32).unwrap_or(0.0), a.get(1).and_then(as_f32).unwrap_or(0.0)],
            Some(v) => [as_f32(v).unwrap_or(0.0); 2],
            None => [0.0; 2],
        }
    }

    pub fn floats<const N: usize>(&self, name: &str) -> [f32; N] {
        let list = self.value(name).and_then(Value::as_array);
        std::array::from_fn(|i| list.and_then(|a| a.get(i)).and_then(as_f32).unwrap_or(0.0))
    }

    /// Pairs of `[least, most]` for x and then y, as a four-number parameter keeps them; each pair's middle.
    pub fn pairs_mid(&self, name: &str) -> [f32; 2] {
        let v = self.floats::<4>(name);
        [(v[0] + v[1]) * 0.5, (v[2] + v[3]) * 0.5]
    }

    pub fn curve(&self, name: &str) -> Option<Curve> {
        Curve::from_json(self.params.get(name)?)
    }

    pub fn colour(&self, name: &str) -> Option<ColourCurve> {
        ColourCurve::from_json(self.params.get(name)?)
    }

    pub fn texture(&self, name: &str) -> Option<String> {
        let path = self.params.get(name)?.get("path")?.as_str()?;
        (!path.is_empty()).then(|| path.to_string())
    }

    fn srgb(&self, name: &str) -> bool {
        self.params.get(name).and_then(|p| p.get("srgb")).and_then(Value::as_bool).unwrap_or(false)
    }
}

/// The game's SmoothStep node, as the effect shader has it.
fn smooth_step(x: f32, centre: f32, steepness: f32) -> f32 {
    let c = centre.max(1e-4);
    let power = (2.0 / (1.0 - steepness).max(1e-3) - 1.0).clamp(-1e5, 1e5);
    let high = if c < 1.0 { ((1.0 - c.max(x)) / (1.0 - c)).clamp(0.0, 1.0) } else { 1.0 };
    let y = 1.0 - c - high.powf(power) * (1.0 - c) + (c.min(x) / c).clamp(0.0, 1.0).powf(power) * c;
    if y.is_nan() { c } else { y.clamp(0.0, 1.0) }
}

/// The game's `Vibrance`: a smoothstep raised to one over each colour channel, so the weakest channels fall away first.
fn vibrance(value: f32, colour: [f32; 3]) -> [f32; 3] {
    let v = value.clamp(0.0, 1.0);
    let s = (3.0 * v * v - 2.0 * v * v * v).clamp(0.0, 1.0);
    colour.map(|c| s.powf(1.0 / (c + 1e-5)))
}

#[derive(Default)]
struct Graph {
    params: HashMap<String, Value>,
    blend: Option<String>,
    unlit: bool,
    writes: Writes,
    light: LightSwitch,
}

/// Each graph module's own parameter values, read once per load.
#[derive(Default)]
pub struct Graphs {
    defaults: HashMap<String, Graph>,
}

pub fn read_json(path: &str, loader: &mut Loader<'_>) -> Option<Value> {
    let text = crate::parsers::utils::decode_text_lossy(&loader(path)?);
    let (_, body) = crate::parsers::utils::split_json_body(&text)?;
    serde_json::from_str(body).ok()
}

impl Graphs {
    fn defaults(&mut self, graph: &str, loader: &mut Loader<'_>) -> &Graph {
        self.defaults.entry(graph.to_ascii_lowercase()).or_insert_with(|| {
            let doc = read_json(graph, loader);
            let nodes = doc.as_ref().and_then(|d| d.get("nodes")).and_then(Value::as_array);
            let params = nodes.into_iter().flatten().filter_map(|n| Some((n.get("custom_parameter")?.as_str()?.to_string(), n.pointer("/parameters/0")?.clone()))).collect();
            let blend = doc.as_ref().and_then(|d| d.get("overriden_blend_mode")).and_then(Value::as_str).map(str::to_string);
            let unlit = doc.as_ref().and_then(|d| d.get("lighting_disabled")).and_then(Value::as_bool).unwrap_or(false);
            let (writes, light) = graph_writes(doc.as_ref());
            Graph { params, blend, unlit, writes, light }
        })
    }

    /// A material's graph modules in order, each with its parameters resolved.
    pub fn instances(&mut self, material: &Value, loader: &mut Loader<'_>) -> Vec<Instance> {
        let list = material.get("graphinstances").and_then(Value::as_array);
        list.into_iter()
            .flatten()
            .filter_map(|g| {
                let parent = g.get("parent")?.as_str()?;
                let graph = self.defaults(parent, loader);
                let (mut params, blend, unlit, writes, light) = (graph.params.clone(), graph.blend.clone(), graph.unlit, graph.writes, graph.light);
                for custom in g.get("custom_parameters").and_then(Value::as_array).into_iter().flatten() {
                    let (Some(name), Some(own)) = (custom.get("name").and_then(Value::as_str), custom.pointer("/parameters/0")) else { continue };
                    // A parameter written as `{}` was left at zero, except a curve, which the file then does not carry.
                    let curve_default = params.get(name).is_some_and(|d| d.get("points").is_some() || d.get("A").is_some());
                    if own.as_object().is_some_and(|o| o.is_empty()) && curve_default {
                        continue;
                    }
                    params.insert(name.to_string(), own.clone());
                }
                let name = parent.rsplit('/').next().unwrap_or(parent).trim_end_matches(".fxgraph").to_ascii_lowercase();
                Some(Instance { name, params, blend, unlit, writes, light })
            })
            .collect()
    }
}

fn sampled(curve: Option<Curve>) -> [f32; 8] {
    std::array::from_fn(|i| curve.as_ref().map_or(i as f32 / 7.0, |c| c.at(i as f32 / 7.0)))
}

fn luminance(c: [f32; 3]) -> f32 {
    c[0] * 0.299 + c[1] * 0.587 + c[2] * 0.114
}

/// Graph modules that change nothing this view draws.
const QUIET: &[&str] = &[
    "disablezwrites",
    "disablelighting",
    "cameradepthbias",
    "zbias",
    "renderorder_01",
    "renderorder_02",
    "groupseed",
    "indirectlightmult",
    "tweak_gloss",
    "tweak_speccolour",
    "disablealphatesting",
    "addvertexcolouralpha",
    "lifetimedata_to_vertexcolor",
    "data_timedata_to_vtxc",
    "contactprojectivedecal",
    "heightterrainproject",
    "mask_contactstatic",
    "utility_muddleflowtex",
    "fxlit_init",
    "hdr",
    "nolighting",
    "renderorder_03",
    "sss_fromalbedo",
    "environmentcolor_overridesss",
    "addgrittyness_albedo",
    "postfx_trailphase_blur",
    "trail_uvselect",
    "shimmer",
    "6ptlighting",
    "6ptflattening",
    "depth_lifetime_zbias",
    "environmentcolor_override",
    "disablereprojectedlight",
    "velocityscale_xyz",
    "darkentex",
    "darkentex_byalpha",
    "darkentex_prelight",
    "muddletex_byalpha",
    "alpha_traildistance_mask",
    "alpha_trailgradient_mask",
    "scalexyz_velocity",
    "custom_chaintotrail",
    "chaintotrail",
    "custom_mainuv_actorscale",
];

fn bending_texture(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    ["distort", "shimmer", "refract"].iter().any(|w| path.contains(w))
}

pub const BENDS: &str = "a haze or blur that bends the picture behind it";
pub const SHADOW_ONLY: &str = "a shadow cast with nothing drawn";
pub const LIQUID: &str = "liquid the game shapes from a field as it plays";
pub const SIMULATED: &str = "a flame or smoke the game plays from a simulated flipbook";
pub const UNREAD: &str = "a material whose look depends on graph modules this view does not read";
/// A layer that sets its channel to a number picked per particle, here always zero.
fn zero() -> Layer {
    Layer { shape: PICKED, remap: [0.0; 8], ..Layer::plain() }
}

/// A graph's albedo, alpha and glow by number; the rest are channels this view does not draw.
fn drawn(channel: u32) -> Option<u8> {
    (channel <= 2).then_some(channel as u8)
}

impl Look {
    /// The look of a material from its graph modules, in the order the material lists them.
    pub fn from_instances(instances: &[Instance]) -> Self {
        let mut look = Look {
            lit: !instances.iter().any(|g| g.unlit),
            omni_light: instances.iter().any(|g| g.light.omni),
            accurate_light: instances.iter().any(|g| g.light.accurate),
            ..Look::default()
        };
        let mut layers = Vec::new();
        let (mut warps, mut shadow_only, mut liquid, mut simulated) = (false, false, false, false);
        let (mut blur, mut shimmering, mut shimmer) = (None, false, 1.0);
        let (mut uv_tiling, mut uv_move) = ([1.0_f32; 2], [0.0_f32; 2]);
        let (mut albedo_glows, mut glow) = (false, 1.0);
        // The coordinates after the UV setup stage, as `uv * scale + shift`, and the layers that sample them.
        let (mut setup_scale, mut setup_shift, mut setup_layers) = ([1.0_f32; 2], [0.0_f32; 2], Vec::new());
        for (at, g) in instances.iter().enumerate() {
            // Saturation and hue shifts, which this view does not draw.
            if g.name.starts_with("mask_") && g.uint("Operation on Channel") > 7 {
                look.skipped.push(g.name.clone());
                continue;
            }
            let forced = match g.blend.as_deref() {
                Some("Shimmer") => {
                    if g.name.contains("blur") || g.name.ends_with("_centerobject") {
                        let intensity = g.float("Blur Intensity");
                        blur = Some(if intensity == 0.0 { 100.0 } else { intensity });
                    } else if g.name.contains("shimmer") {
                        shimmering = true;
                    } else {
                        warps = true;
                    }
                    true
                }
                Some(mode) if mode.contains("ShadowOnly") => {
                    shadow_only = true;
                    true
                }
                Some("Additive") => {
                    look.blend = Blend::Additive;
                    true
                }
                Some("Addablend" | "DownScaledAddablend" | "PremultipliedAlphaBlend") => {
                    look.blend = Blend::Premultiplied;
                    true
                }
                Some("AlphaBlend" | "NoZWriteAlphaBlend" | "DownScaledAlphaBlend" | "ForegroundAlphaBlend" | "AlphaBlendNoGI") => {
                    look.blend = Blend::Alpha;
                    true
                }
                _ => false,
            };
            match g.name.as_str() {
                "forceadditive" => look.blend = Blend::Additive,
                "forceaddablend" => look.blend = Blend::Premultiplied,
                "forcealpha" | "forcedownscaledalphablend" | "forcenozwritealphablend" => look.blend = Blend::Alpha,
                "basiccolour" | "basiccolourlod" | "dielectricspecgloss" => {
                    let texture = g.texture("base_color_texture").or_else(|| g.texture("AlbedoTransparency_TEX"));
                    if let Some(texture) = texture {
                        layers.push(Layer { texture: Some(texture), srgb: true, target: BOTH, ..Layer::plain() });
                    }
                }
                "mask_texturestatic" | "mask_texturestatic_atlas" | "mask_dispersedtexturestatic" => {
                    let (Some(texture), Some(target)) = (g.texture("Texture"), drawn(g.uint("Channel to Affect"))) else { continue };
                    let multiplier = if g.has("UV Tiling Multiplier") { g.range("UV Tiling Multiplier") } else { [1.0, 1.0] };
                    let tiling = g.pairs_mid("UV Tiling");
                    let offset = g.floats::<4>("UV Offset");
                    let frames = if g.has("Number of Frames") { g.floats::<2>("Number of Frames").map(|f| f.max(1.0)) } else { [1.0; 2] };
                    layers.push(Layer {
                        texture: Some(texture),
                        srgb: g.srgb("Texture"),
                        shape: 0,
                        channel: g.uint("Texture Channel") as u8,
                        target,
                        op: g.uint("Operation on Channel") as u8,
                        scalar: g.float("Operations Scalar"),
                        tiling: [tiling[0] * (multiplier[0] + multiplier[1]) * 0.5, tiling[1] * (multiplier[0] + multiplier[1]) * 0.5],
                        scroll: g.pairs_mid("UV Scrolling"),
                        offset: [(offset[0] + offset[1]) * 0.5, (offset[2] + offset[3]) * 0.5],
                        jitter: [(offset[1] - offset[0]).abs() * 0.5, (offset[3] - offset[2]).abs() * 0.5],
                        rotation: g.range("UV Rotation"),
                        frames,
                        remap: sampled(g.curve("Texture Remap")),
                    });
                }
                "mask_uvs_static" | "mask_animated_particle" => {
                    let Some(target) = drawn(g.uint("Channel to Affect")) else { continue };
                    let scale = g.floats::<2>("Scale Adjustment");
                    layers.push(Layer {
                        shape: 1 + g.uint("Mask Type").min(2) as u8,
                        channel: 1,
                        target,
                        op: g.uint("Operation on Channel") as u8,
                        scalar: g.float("Operations Scalar"),
                        tiling: [if scale[0] == 0.0 { 1.0 } else { scale[0] }, if scale[1] == 0.0 { 1.0 } else { scale[1] }],
                        remap: sampled(g.curve("Mask Shape")),
                        ..Layer::plain()
                    });
                }
                "trail_sampler" | "alpha_texture_mask" => {
                    let Some(texture) = g.texture("00. Mask Texture ( GRAYSCALE )") else { continue };
                    look.standing = matches!(g.uint("- UV Selection"), 3 | 4);
                    let turn = g.float("- Rotate UV") * std::f32::consts::PI;
                    layers.push(Layer {
                        texture: Some(texture),
                        channel: 1,
                        target: if g.name == "trail_sampler" { BOTH } else { 1 },
                        op: if g.name == "trail_sampler" { 3 } else { 2 },
                        tiling: if g.has("02. Texture Tile") { g.floats::<2>("02. Texture Tile") } else { [1.0; 2] },
                        scroll: g.floats::<2>("03. Texture Scrolling"),
                        rotation: [turn, turn],
                        ..Layer::plain()
                    });
                }
                "basic_flipbook" => {
                    let Some(texture) = g.texture("00. Flipbook Texture") else { continue };
                    let frames = g.floats::<2>("01. Number of Frames X & Y").map(|f| f.max(1.0));
                    if g.float("- Random Frame per Particle") == 0.0 {
                        look.flipbook = Some(frames);
                    }
                    setup_layers.push(layers.len());
                    layers.push(Layer { texture: Some(texture), srgb: g.srgb("00. Flipbook Texture"), channel: 0, target: 0, op: 3, frames, ..Layer::plain() });
                }
                "mask_fresnelstatic" => {
                    let Some(target) = drawn(g.uint("Channel to Affect")) else { continue };
                    let shape = g.curve("Mask Shape");
                    let ramp = g.float("Fresnel Ramp");
                    let remap = std::array::from_fn(|i| {
                        let facing = (i as f32 / 7.0).powf(ramp);
                        shape.as_ref().map_or(facing, |c| c.at(facing))
                    });
                    layers.push(Layer { shape: FACING, channel: 1, target, op: g.uint("Operation on Channel") as u8, scalar: g.float("Operations Scalar"), remap, ..Layer::plain() });
                }
                "lightning_main" => {
                    let Some(texture) = g.texture("00. Lightning Texture ( 4x1 )") else { continue };
                    layers.push(Layer { texture: Some(texture), channel: 1, target: 1, op: 3, frames: [4.0, 1.0], ..Layer::plain() });
                    let [steepness, floor] = g.floats::<2>("01. Lightning Steepness & Vibrance Range");
                    let colour = g.floats::<3>("02. Lightning Color");
                    look.alpha_step = Some([0.0, steepness]);
                    look.ramp_from_alpha = true;
                    look.ramp = Some(std::array::from_fn(|i| {
                        let alpha = smooth_step(i as f32 / (RAMP - 1) as f32, 0.0, steepness);
                        let lit = vibrance(alpha * (1.0 - floor) + floor, colour);
                        std::array::from_fn(|k| lit[k] * colour[k] * 100.0)
                    }));
                }
                "6ptinputs_flipbook" => {
                    let Some(texture) = g.texture("6pt MDC1 + Albedo").or_else(|| g.texture("6pt MDC1 + Emissive")) else { continue };
                    let frames = g.floats::<2>("FlipbookSize(X,Y)").map(|f| if f < 1.0 { 6.0 } else { f });
                    look.flipbook = Some(frames);
                    let albedo = g.floats::<3>("Albedo Color");
                    if albedo != [0.0; 3] {
                        look.tint = std::array::from_fn(|i| look.tint[i] * albedo[i]);
                    }
                    // Red, green and blue hold the light from three sides, premultiplied by the density in alpha; the game lights them by the sun's direction.
                    layers.push(Layer { texture: Some(texture.clone()), channel: 4, target: 1, op: 3, frames, ..Layer::plain() });
                    layers.push(Layer { texture: Some(texture), channel: 6, target: 0, op: 3, frames, ..Layer::plain() });
                }
                "col_rgb_mult" | "rgbmult_albedo_hdr" | "rgbmult_albedo_hdr_prelight" => {
                    let (colour, intensity) = if g.name == "col_rgb_mult" { ("Col_RGB_Mult", "Multiplier") } else { ("00. Albedo Multiplier ( R G B )", "01. Final Intensity") };
                    let c = if g.has(colour) { g.floats::<3>(colour) } else { [1.0; 3] };
                    let k = if g.has(intensity) { g.float(intensity) } else { 1.0 };
                    look.tint = std::array::from_fn(|i| look.tint[i] * c[i] * k);
                }
                "vibrance_albedo" | "vibrance_albedo_prelightfinal" => {
                    let hue = if g.has("- Hue") { g.floats::<3>("- Hue") } else { [1.0; 3] };
                    let boost = if g.has("- RGB Channel Boost") { g.floats::<3>("- RGB Channel Boost") } else { [1.0; 3] };
                    let k = if g.has("- Intensity") { g.float("- Intensity") } else { 1.0 };
                    look.tint = std::array::from_fn(|i| look.tint[i] * hue[i] * boost[i] * k);
                }
                // It moves the vertex coordinates, which only the colour texture samples; masks read the coordinates before it.
                "scalemoveuv" => {
                    let tiling = if g.has("UV_tiling") { g.floats::<2>("UV_tiling") } else { [1.0; 2] };
                    uv_tiling = std::array::from_fn(|i| uv_tiling[i] * tiling[i]);
                    let step = g.floats::<2>("UV_move");
                    uv_move = std::array::from_fn(|i| uv_move[i] + step[i]);
                }
                "addmaskmuddletex" => {
                    let Some(texture) = g.texture("Mask_tex") else { continue };
                    // Each channel flag in turn replaces what the mask reads, so the last one set wins.
                    let Some(channel) = (1..=4u8).rev().find(|c| g.float(["Use_R_channel", "Use_G_channel", "Use_B_channel", "Use_A_channel"][*c as usize - 1]) > 0.5) else { continue };
                    layers.push(Layer { texture: Some(texture), srgb: g.srgb("Mask_tex"), channel, target: 1, op: 2, ..Layer::plain() });
                }
                // Red from one cell of a square flipbook, picked per particle, at the card's own coordinates.
                "addmaskmuddletex_randompick_tex" => {
                    let Some(texture) = g.texture("1.Mask_tex") else { continue };
                    let n = if g.has("2.Flipbook_Size(XY)") { g.float("2.Flipbook_Size(XY)").max(1.0) } else { 2.0 };
                    layers.push(Layer { texture: Some(texture), srgb: g.srgb("1.Mask_tex"), channel: 1, target: 1, op: 2, frames: [n, n], ..Layer::plain() });
                }
                // Both fade by the particle's vertex alpha, which a particle no update module colours keeps at 1.
                "luminancealphasmoothstep2" => {
                    let Some(texture) = g.texture("1.AlbedoTexture") else { continue };
                    let srgb = g.srgb("1.AlbedoTexture");
                    setup_layers.extend([layers.len(), layers.len() + 1]);
                    layers.push(Layer { texture: Some(texture.clone()), srgb, ..Layer::plain() });
                    layers.push(Layer { texture: Some(texture), srgb, channel: LUMINANCE, target: 1, ..Layer::plain() });
                }
                "luminancealphasmoothstep" => {
                    let Some(texture) = g.texture("1.AlbedoTexture") else { continue };
                    let srgb = g.srgb("1.AlbedoTexture");
                    let steepness = if g.has("3.AlphaSS_Max") { g.float("3.AlphaSS_Max") } else { -1.0 };
                    setup_layers.extend([layers.len(), layers.len() + 1]);
                    layers.push(Layer { texture: Some(texture.clone()), srgb, channel: LUMINANCE, ..Layer::plain() });
                    let remap = std::array::from_fn(|i| smooth_step(i as f32 / 7.0, 1.0, steepness));
                    layers.push(Layer { texture: Some(texture), srgb, channel: LUMINANCE, target: 1, remap, ..Layer::plain() });
                }
                "uv_ctrls" => {
                    let [x, y, shift_x, shift_y] = g.floats::<4>("00. Scale & Move UV");
                    let pivot = g.floats::<2>("- Pivot Fix");
                    let (scale, pivot, shift) = ([1.0 + x, 1.0 + y], [pivot[0], 1.0 - pivot[1]], [shift_x, shift_y]);
                    for i in 0..2 {
                        setup_scale[i] *= scale[i];
                        setup_shift[i] = setup_shift[i] * scale[i] + pivot[i] * (1.0 - scale[i]) + shift[i];
                    }
                }
                "fresnelfade" => {
                    let zero = g.float("FresnelFactor");
                    let power = if g.has("FresnelFade") { g.float("FresnelFade") } else { 1.0 };
                    let strength = if g.has("FresnelFade_Intensity") { g.float("FresnelFade_Intensity") } else { 1.0 };
                    let invert = g.float("InvertMask") > 0.5;
                    let remap = std::array::from_fn(|i| {
                        let facing = i as f32 / 7.0;
                        let fresnel = (zero + (1.0 - zero) * (1.0 - facing).powi(5)).clamp(1e-5, 1.0 - 1e-5);
                        let edge = fresnel.powf(power) * strength;
                        (if invert { edge } else { 1.0 - edge }).clamp(0.0, 1.0)
                    });
                    layers.push(Layer { shape: FACING, channel: 1, target: 1, op: 2, remap, ..Layer::plain() });
                }
                "addalbedocoltoemissive" => albedo_glows = true,
                "emissive_mult" => glow *= if g.has("Emissive_Mult") { g.float("Emissive_Mult") } else { 1.0 },
                "luminancealpha" => look.luminance_alpha = true,
                "alpha_trailphase_mask" => {
                    look.alpha_life = g.curve("00. Alpha Curve");
                    look.erosion = g.float("01. Erosion Intensity");
                }
                "alpha_lifetime_mask_texturing" => {
                    look.alpha_life = g.curve("Alpha Mask Curve");
                    look.erosion = g.float("Erosion Intensity");
                }
                "vtx_trailphase_scale" => look.size_life.extend(g.curve("00. Scale Curve")),
                "alpha_trailwidth_mask" => look.soft_edge = true,
                "color_lifetime_albedomulti_texturing" | "color_lifetime_albedomulti_prelighting" => look.brightness_life = g.curve("Albedo Multiplier Curve"),
                "color_lifetime_emissivemulti_texturing" => look.brightness_life = g.curve("Emissive Multiplier Curve"),
                "colour" => look.colour_life = g.colour("Colour"),
                "ambient" => look.ambient = std::array::from_fn(|i| look.ambient[i] + g.floats::<3>("ambient")[i]),
                "omnilight" | "forcecorrectlighting" => {}
                "alpha_multiply" => look.alpha_scale *= g.float("- Intensity"),
                "channeltochannel" => match (g.uint("From Channel"), drawn(g.uint("To Channel"))) {
                    (1, Some(target @ (0 | 2))) => {
                        let adjust = g.curve("Adjustment Curve");
                        look.ramp_from_alpha = true;
                        look.ramp = Some(std::array::from_fn(|i| [adjust.as_ref().map_or(i as f32 / (RAMP - 1) as f32, |c| c.at(i as f32 / (RAMP - 1) as f32)); 3]));
                        // The ramp colours the end result, so the copy is made as a layer too only when a later module reads it back.
                        if instances[at + 1..].iter().any(|later| later.name == "channeltochannel" && later.uint("From Channel") == target as u32) {
                            layers.push(Layer { shape: FROM + 1, target, op: g.uint("Operation") as u8, remap: sampled(adjust), ..Layer::plain() });
                        }
                    }
                    (from, Some(target)) if from <= 2 => layers.push(Layer { shape: FROM + from as u8, target, op: g.uint("Operation") as u8, remap: sampled(g.curve("Adjustment Curve")), ..Layer::plain() }),
                    _ => look.skipped.push(g.name.clone()),
                },
                "channel_randomness" => match drawn(g.uint("Channel to Affect")) {
                    Some(target) => {
                        let [least, most] = g.range("Randomness Value");
                        let mut remap = [0.0; 8];
                        remap[..2].copy_from_slice(&[least, most]);
                        layers.push(Layer { shape: PICKED, target, op: g.uint("Operation on Channel") as u8, remap, ..Layer::plain() });
                    }
                    None => look.skipped.push(g.name.clone()),
                },
                // The newer graph of this name steps the alpha where it stands among the modules, and its centre defaults to a half.
                "alpha_smoothstep" if g.has("Center_value") || g.has("Steepness_value") => {
                    let centre = if g.has("Center_value") { g.float("Center_value") } else { 0.5 };
                    let steepness = g.float("Steepness_value");
                    let remap = std::array::from_fn(|i| smooth_step(i as f32 / 7.0, centre, steepness));
                    layers.push(Layer { shape: FROM + 1, target: 1, op: 3, remap, ..Layer::plain() });
                }
                "alpha_smoothstep" => look.alpha_step = Some(g.floats::<2>("00. Smoothstep")),
                "custom_rune_engrave" => {
                    let Some(texture) = g.texture("Rune Texture") else { continue };
                    layers.push(Layer { texture: Some(texture), shape: 0, channel: 1, target: 1, op: 2, ..Layer::plain() });
                }
                "channel_lookupcolor" => {
                    let Some(colours) = g.colour("Color Look Up RGB") else { continue };
                    let multiplier = if g.has("Final Color Multiplier") { g.float("Final Color Multiplier") } else { 1.0 };
                    look.recolour(|x| {
                        let c = colours.at(x);
                        [c[0] * multiplier, c[1] * multiplier, c[2] * multiplier]
                    });
                }
                "channel_vibrance" | "particle_channel_vibrance" => {
                    let adjust = g.curve("Adjustment Curve");
                    let has_mult = g.has("Vibrance RGB Multiplier");
                    let has_colour = g.has("Vibrance Color");
                    let mult = if has_mult { g.floats::<3>("Vibrance RGB Multiplier") } else { [1.0; 3] };
                    let base = if has_colour { g.floats::<3>("Vibrance Color") } else { [1.0; 3] };
                    look.recolour(|x| {
                        let k = adjust.as_ref().map_or(x, |c| c.at(x));
                        if has_colour && base != [0.0; 3] {
                            let v = vibrance(k, base);
                            if has_mult && mult != [0.0; 3] {
                                std::array::from_fn(|i| v[i] * mult[i])
                            } else {
                                std::array::from_fn(|i| v[i] * base[i])
                            }
                        } else {
                            mult.map(|t| t * k)
                        }
                    });
                }
                "scale" => look.size_life.extend(g.curve("Scale")),
                "scale_overlife" => {
                    look.size_range = if g.has("Scale") { g.range("Scale") } else { [1.0; 2] };
                    if let Some(curve) = g.curve("Over-Life Multiplier") {
                        look.size_life.push(curve);
                    }
                }
                "scalexyz" => look.size_xyz = Some(["Scale X", "Scale Y", "Scale Z"].map(|n| g.curve(n).unwrap_or_else(|| Curve::constant(1.0)))),
                "scale_xyz_overlife" => {
                    let axis = |scale: &str, life: &str| {
                        let r = if g.has(scale) { g.range(scale) } else { [1.0; 2] };
                        let mut c = g.curve(life).unwrap_or_else(|| Curve::constant(1.0));
                        c.keys.iter_mut().for_each(|k| k.value *= (r[0] + r[1]) * 0.5);
                        c
                    };
                    look.size_xyz = Some([axis("X Scale", "Over-Life Multiplier ( X )"), axis("Y Scale", "Over-Life Multiplier ( Y )"), axis("Z Scale", "Over-Life Multiplier ( Z )")]);
                }
                "offsetlocal" | "translate_local" => {
                    look.lift = ["Offset X", "Offset Y", "Offset Z"].map(|n| {
                        let r = g.range(n);
                        (r[0] + r[1]) * 0.5
                    });
                    if g.has("Rotate Z") {
                        look.roll = g.range("Rotate Z");
                    }
                }
                "rotate_local" => look.roll = g.range("Rotate Z"),
                "softalphaparticle" | "softalphaparticle_prelight" => {
                    let [centre, steepness] = g.floats::<2>("Distance Center & Steepness");
                    let gap = g.float("Distance");
                    look.soft_particle = (gap > 0.0).then_some([gap, centre, steepness]);
                }
                "chaintotrail" | "custom_chaintotrail" => look.chains = true,
                "shimmermulti" => shimmer *= g.float("- Shimmer Multi"),
                name if name.contains("shimmer") => shimmering = true,
                name if name.contains("distort") || name.contains("refract") => warps = true,
                name if name.starts_with("field_") => liquid = true,
                // Smoke keeps a normal in red and green, its thickness in blue and its density in alpha, played once over life; the game lights the thickness as grey that light passes through.
                "sim_smoke" | "sim_smoke2" | "sim_smoke_samplegroundalbedo" => {
                    let Some(texture) = g.texture("- SIMULATION TEXTURE") else {
                        simulated = true;
                        continue;
                    };
                    let n = if g.has("00. Number of Frames") { g.float("00. Number of Frames").max(1.0) } else { 4.0 };
                    let grey = if g.has("04. SSS Color ( Main Color )") { g.floats::<3>("04. SSS Color ( Main Color )") } else { [0.5; 3] };
                    look.flipbook = Some([n, n]);
                    look.tint = std::array::from_fn(|i| look.tint[i] * grey[i]);
                    layers.push(Layer { texture: Some(texture.clone()), channel: 4, target: 1, op: 3, frames: [n, n], ..Layer::plain() });
                    layers.push(Layer { texture: Some(texture), channel: 3, target: 0, op: 3, frames: [n, n], ..Layer::plain() });
                }
                // A flame keeps its density in blue, which is both its alpha and its glow, looping with time; it has no colour of its own.
                "sim_fire_loop_texinit" | "sim_fire_texinit" => {
                    let Some(texture) = g.texture("02.MVDensity_Tex") else {
                        simulated = true;
                        continue;
                    };
                    let n = if g.has("01.FlipbookSize(X,Y)") { g.float("01.FlipbookSize(X,Y)").max(1.0) } else { 8.0 };
                    look.flipbook_loop = Some(if g.has("Time Multi") { g.float("Time Multi") } else { 1.0 });
                    layers.push(Layer { texture: Some(texture.clone()), channel: 3, target: 1, op: 3, frames: [n, n], ..Layer::plain() });
                    layers.push(Layer { texture: Some(texture), channel: 3, target: 2, op: 3, frames: [n, n], ..Layer::plain() });
                    layers.push(Layer { target: 0, op: 3, ..zero() });
                }
                name if name.starts_with("sim_") => {
                    simulated = true;
                    look.skipped.push(name.to_string());
                }
                _ if forced => {}
                name if QUIET.contains(&name) => {}
                name => look.skipped.push(name.to_string()),
            }
        }
        for layer in layers.iter_mut().filter(|l: &&mut Layer| l.target == BOTH) {
            layer.tiling = std::array::from_fn(|i| layer.tiling[i] * uv_tiling[i]);
            layer.scroll = std::array::from_fn(|i| layer.scroll[i] + uv_move[i]);
        }
        for &i in &setup_layers {
            let layer = &mut layers[i];
            layer.offset = std::array::from_fn(|k| layer.offset[k] + setup_shift[k] * layer.tiling[k]);
            layer.tiling = std::array::from_fn(|k| layer.tiling[k] * setup_scale[k]);
        }
        // What an added material shows is its glow, which these modules make its colour times the multiplier.
        if albedo_glows && look.blend == Blend::Additive {
            look.tint = look.tint.map(|t| t * glow);
        }
        let bending = shimmering || layers.iter().any(|l: &Layer| l.texture.as_deref().is_some_and(bending_texture));
        look.bend = blur.map(Bend::Blur).or_else(|| bending.then_some(Bend::Shimmer(shimmer)));
        look.left_out = if shadow_only {
            Some(SHADOW_ONLY)
        } else if liquid {
            Some(LIQUID)
        } else if simulated && !layers.iter().any(|l: &Layer| l.texture.is_some()) {
            Some(SIMULATED)
        } else if warps && look.bend.is_none() {
            Some(BENDS)
        } else {
            None
        };
        let mut textures = 0;
        look.layers = layers
            .into_iter()
            .filter(|l| {
                textures += l.texture.is_some() as usize;
                l.texture.is_none() || textures <= MAX_TEXTURES
            })
            .take(MAX_LAYERS)
            .collect();
        look
    }

    /// Passes the colour built so far through `map`, which takes its brightness.
    fn recolour(&mut self, map: impl Fn(f32) -> [f32; 3]) {
        let base = self.ramp.unwrap_or_else(|| std::array::from_fn(|i| [i as f32 / (RAMP - 1) as f32; 3]));
        self.ramp = Some(base.map(|c| map(luminance(c).clamp(0.0, 1.0))));
    }

    /// The look of a model's material that the game draws as an effect, added over the scene or bending it, rather than as a solid surface; `None` for any other.
    pub fn of_effect_material(path: &str, graphs: &mut Graphs, loader: &mut Loader<'_>) -> Option<Self> {
        let doc = read_json(path, loader)?;
        let instances = graphs.instances(&doc, loader);
        draws_as_effect(&instances).then(|| Self::of_doc(&doc, &instances))
    }

    /// The look of a material file; `None` when it cannot be read.
    pub fn read(path: &str, graphs: &mut Graphs, loader: &mut Loader<'_>) -> Option<Self> {
        let doc = read_json(path, loader)?;
        let instances = graphs.instances(&doc, loader);
        Some(Self::of_doc(&doc, &instances))
    }

    fn of_doc(doc: &Value, instances: &[Instance]) -> Self {
        let mut look = Self::from_instances(instances);
        if look.layers.is_empty() {
            if let Some(texture) = crate::ui::material_viewer::colour_texture(doc) {
                if bending_texture(&texture) {
                    look.bend = Some(Bend::Shimmer(1.0));
                }
                look.layers.push(Layer { texture: Some(texture), srgb: true, target: BOTH, ..Layer::plain() });
            }
        }
        if look.layers.is_empty() && look.bend.is_none() && look.left_out.is_none() && !look.skipped.is_empty() {
            look.left_out = Some(UNREAD);
        }
        let unread = instances.iter().filter(|g| look.skipped.contains(&g.name)).fold(Writes::default(), |a, g| Writes { picture: a.picture || g.writes.picture, surface: a.surface || g.writes.surface });
        let lit = look.lit && look.ramp.is_none();
        if look.left_out.is_none() && (unread.picture || (lit && unread.surface)) {
            look.left_out = Some(UNREAD);
        }
        look
    }
}

/// Whether a material's graph modules make it draw as an effect: added or premultiplied over the scene, or bending the picture behind it.
pub fn draws_as_effect(instances: &[Instance]) -> bool {
    instances.iter().any(|g| {
        matches!(g.blend.as_deref(), Some("Additive" | "Addablend" | "DownScaledAddablend" | "PremultipliedAlphaBlend" | "Shimmer")) || matches!(g.name.as_str(), "forceadditive" | "forceaddablend" | "forcepremulalphablend")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instance(name: &str, params: &str) -> Instance {
        Instance { name: name.to_string(), params: serde_json::from_str(params).unwrap(), blend: None, unlit: false, writes: Writes::default(), light: LightSwitch::default() }
    }

    #[test]
    fn a_material_draws_as_an_effect_when_a_graph_adds_it_over_the_scene_or_bends_it() {
        let colour = || instance("basiccolour", "{}");
        assert!(!draws_as_effect(&[colour()]), "a plain colour is a solid surface");
        assert!(draws_as_effect(&[colour(), instance("forceadditive", "{}")]));
        let bending = Instance { blend: Some("Shimmer".into()), ..instance("shimmer_tex", "{}") };
        assert!(draws_as_effect(&[colour(), bending]));
        let blended = Instance { blend: Some("AlphaBlend".into()), ..instance("alpha_blend", "{}") };
        assert!(!draws_as_effect(&[colour(), blended]), "an alpha-blended surface such as foliage is still drawn and lit as a surface");
    }

    #[test]
    fn a_grey_mask_coloured_through_a_ramp() {
        let look = Look::from_instances(&[
            instance("forceaddablend", "{}"),
            instance(
                "mask_texturestatic",
                r#"{"Texture": {"path": "Art/n.dds"}, "Channel to Affect": {"value": 1}, "Operation on Channel": {"value": 2}, "Texture Channel": {"value": 1},
                   "UV Tiling": {"value": [1.0, 1.0, 1.4, 1.4]}, "UV Scrolling": {"value": [0.0, 0.0, -0.9, -0.5]}, "UV Offset": {"value": [-10.0, 10.0, -10.0, 10.0]}}"#,
            ),
            instance("channeltochannel", r#"{"From Channel": {"value": 1}}"#),
            instance("channel_vibrance", r#"{"Vibrance Color": {"value": [1.0, 0.74, 0.5]}, "Vibrance RGB Multiplier": {"value": [10.0, 7.1, 5.0]}}"#),
            instance("softalphaparticle", "{}"),
            instance("warp_tunnel", "{}"),
        ]);
        assert_eq!(look.blend, Blend::Premultiplied);
        let layer = &look.layers[0];
        assert_eq!((layer.channel, layer.target, layer.op), (1, 1, 2));
        assert_eq!(layer.tiling, [1.0, 1.4]);
        assert_eq!(layer.scroll, [0.0, -0.7]);
        assert_eq!(layer.jitter, [10.0, 10.0]);
        assert!(look.ramp_from_alpha);
        let ramp = look.ramp.unwrap();
        assert!((ramp[RAMP - 1][0] - 10.0).abs() < 1e-3 && (ramp[RAMP - 1][2] - 5.0).abs() < 1e-3);
        assert_eq!(ramp[0], [0.0; 3]);
        assert_eq!(look.skipped, vec!["warp_tunnel".to_string()]);
    }

    #[test]
    fn a_light_ray_scrolls_its_colour_masks_its_alpha_fades_at_its_edges_and_glows_by_its_multiplier() {
        let look = Look::from_instances(&[
            instance("basiccolour", r#"{"base_color_texture": {"path": "rays.dds"}}"#),
            instance("forceadditive", "{}"),
            instance("scalemoveuv", r#"{"UV_move": {"value": [0.005, -0.5]}, "UV_tiling": {"value": [3.0, 1.0]}}"#),
            instance("addmaskmuddletex", r#"{"Mask_tex": {"path": "mask.dds"}, "Use_R_channel": {"value": 1.0}}"#),
            instance("alpha_smoothstep", r#"{"Center_value": {"value": 0.9}, "Steepness_value": {"value": 0.58}}"#),
            instance("fresnelfade", r#"{"FresnelFade": {"value": 0.3}, "FresnelFade_Intensity": {"value": 2.0}}"#),
            instance("col_rgb_mult", r#"{"Col_RGB_Mult": {"value": [0.5, 1.0, 1.0]}, "Multiplier": {"value": 2.0}}"#),
            instance("addalbedocoltoemissive", "{}"),
            instance("emissive_mult", r#"{"Emissive_Mult": {"value": 0.25}}"#),
        ]);
        assert!(look.skipped.is_empty(), "{:?}", look.skipped);
        let [colour, mask, step, edge] = &look.layers[..] else { panic!("{:?}", look.layers) };
        assert_eq!((step.shape, step.target, step.op, look.alpha_step), (FROM + 1, 1, 3, None));
        assert!(step.remap[3] < 0.1 && step.remap[7] == 1.0, "the step keeps only the strongest mask: {:?}", step.remap);
        assert_eq!((colour.tiling, colour.scroll), ([3.0, 1.0], [0.005, -0.5]));
        assert_eq!((mask.texture.as_deref(), mask.channel, mask.target, mask.op, mask.tiling), (Some("mask.dds"), 1, 1, 2, [1.0, 1.0]), "the mask reads the coordinates before they move");
        assert_eq!((edge.shape, edge.target, edge.op), (FACING, 1, 2));
        assert!(edge.remap[7] > 0.9 && edge.remap[0] < 0.01, "face on it stays, edge on it fades: {:?}", edge.remap);
        assert_eq!(look.tint, [0.25, 0.5, 0.5]);
    }

    #[test]
    fn smoke_plays_its_density_once_over_life_and_fire_loops_its_density_as_glow() {
        let smoke = Look::from_instances(&[instance("sim_smoke", r#"{"- SIMULATION TEXTURE": {"path": "wisp.dds"}, "00. Number of Frames": {"value": 6.0}}"#)]);
        assert_eq!(smoke.flipbook, Some([6.0, 6.0]));
        assert_eq!(kinds(&smoke), vec![(0, 1, 3), (0, 0, 3)]);
        assert_eq!((smoke.layers[0].channel, smoke.layers[1].channel, smoke.tint), (4, 3, [0.5; 3]));
        let fire = Look::from_instances(&[instance("sim_fire_loop_texinit", r#"{"02.MVDensity_Tex": {"path": "flame.dds"}, "01.FlipbookSize(X,Y)": {"value": 4.0}, "Time Multi": {"value": 2.0}}"#)]);
        assert_eq!((fire.flipbook, fire.flipbook_loop, fire.left_out), (None, Some(2.0), None));
        assert_eq!(kinds(&fire), vec![(0, 1, 3), (0, 2, 3), (PICKED, 0, 3)]);
        assert!(fire.layers[..2].iter().all(|l| l.channel == 3 && l.frames == [4.0, 4.0]));
        assert!(fire.skipped.is_empty());
    }

    #[test]
    fn scale_modules_multiply_and_a_colour_texture_fills_both_channels() {
        let look = Look::from_instances(&[
            instance("basiccolour", r#"{"base_color_texture": {"path": "Art/fire_2X2.dds"}}"#),
            instance("scale", r#"{"Scale": {"points": [{"time": 0.0, "type": "Linear", "value": 0.0}, {"time": 1.0, "type": "Linear", "value": 5.4}]}}"#),
            instance("scale_overlife", r#"{"Scale": {"value": [2.0, 4.0]}, "Over-Life Multiplier": {"A": {"points": [{"time": 0.0, "type": "Linear", "value": 1.0}]}}}"#),
        ]);
        assert_eq!(look.layers[0].target, BOTH);
        assert!(look.layers[0].srgb);
        assert_eq!(look.size_life.len(), 2);
        assert_eq!(look.size_range, [2.0, 4.0]);
    }

    fn kinds(look: &Look) -> Vec<(u8, u8, u8)> {
        look.layers.iter().map(|l| (l.shape, l.target, l.op)).collect()
    }

    #[test]
    fn alpha_copied_from_the_colour_and_picked_per_particle_is_drawn_in_order() {
        let look = Look::from_instances(&[
            instance("dielectricspecgloss", r#"{"AlbedoTransparency_TEX": {"path": "Art/liquid_color.dds"}}"#),
            instance("channeltochannel", r#"{"To Channel": {"value": 1}, "Operation": {"value": 3}}"#),
            instance("channel_randomness", r#"{"Channel to Affect": {"value": 1}, "Operation on Channel": {"value": 2}, "Randomness Value": {"value": [1.0, 2.0]}}"#),
            instance("channel_randomness", r#"{"Channel to Affect": {"value": 3}, "Randomness Value": {"value": [0.5, 1.0]}}"#),
            instance("alpha_smoothstep", r#"{"00. Smoothstep": {"value": [0.5, 0.81]}}"#),
        ]);
        assert_eq!(kinds(&look), vec![(0, BOTH, 3), (FROM, 1, 3), (PICKED, 1, 2)]);
        assert_eq!(look.layers[2].remap[..2], [1.0, 2.0]);
        assert_eq!(look.alpha_step, Some([0.5, 0.81]));
        assert_eq!(look.skipped, vec!["channel_randomness".to_string()]);
    }

    #[test]
    fn a_copy_into_the_ramp_is_also_a_layer_when_read_back() {
        let look = Look::from_instances(&[
            instance("channeltochannel", r#"{"From Channel": {"value": 1}, "To Channel": {"value": 2}, "Operation": {"value": 3}}"#),
            instance("channeltochannel", r#"{"From Channel": {"value": 2}, "To Channel": {"value": 1}, "Operation": {"value": 2}}"#),
            instance("mask_uvs_static", r#"{"Channel to Affect": {"value": 2}, "Operation on Channel": {"value": 9}}"#),
            instance("mask_uvs_static", r#"{"Channel to Affect": {"value": 3}, "Operation on Channel": {"value": 2}}"#),
        ]);
        assert!(look.ramp_from_alpha);
        assert_eq!(kinds(&look), vec![(FROM + 1, 2, 3), (FROM + 2, 1, 2)]);
        assert_eq!(look.skipped, vec!["mask_uvs_static".to_string()]);
    }

    #[test]
    fn a_luminance_fade_takes_its_alpha_from_the_textures_brightness_at_full_vertex_alpha() {
        let gas = Look::from_instances(&[
            instance("forcealpha", "{}"),
            instance("uv_ctrls", r#"{"00. Scale & Move UV": {"value": [1.0, 0.0, 0.02, 0.02]}, "- Pivot Fix": {}}"#),
            instance("luminancealphasmoothstep2", r#"{"1.AlbedoTexture": {"path": "smoke.dds", "srgb": true}}"#),
            instance("addmaskmuddletex_randompick_tex", r#"{"1.Mask_tex": {"path": "puffs_2x2.dds"}, "2.Flipbook_Size(XY)": {"value": 2.0}}"#),
        ]);
        assert!(gas.skipped.is_empty(), "{:?}", gas.skipped);
        let [colour, alpha, mask] = &gas.layers[..] else { panic!("{:?}", gas.layers) };
        assert_eq!((colour.channel, colour.target, colour.op, colour.srgb), (0, 0, 3, true));
        assert_eq!((alpha.channel, alpha.target, alpha.op), (LUMINANCE, 1, 3));
        assert_eq!((colour.tiling, alpha.tiling, colour.offset), ([2.0, 1.0], [2.0, 1.0], [0.02, 0.02]), "scaled about the pivot at the top left, then moved");
        assert_eq!((mask.channel, mask.target, mask.op, mask.frames, mask.tiling, mask.offset), (1, 1, 2, [2.0, 2.0], [1.0, 1.0], [0.0, 0.0]), "the mask reads the card's own coordinates");
        let spore = Look::from_instances(&[instance("luminancealphasmoothstep", r#"{"1.AlbedoTexture": {"path": "sparks.dds"}, "3.AlphaSS_Max": {}}"#)]);
        assert_eq!(kinds(&spore), vec![(0, 0, 3), (0, 1, 3)]);
        assert!(spore.layers.iter().all(|l| l.channel == LUMINANCE));
        assert!(spore.layers[1].remap.iter().enumerate().all(|(i, r)| (r - i as f32 / 7.0).abs() < 1e-4), "no steepness leaves the brightness as it is: {:?}", spore.layers[1].remap);
        let solid = Look::from_instances(&[instance("luminancealphasmoothstep", r#"{"1.AlbedoTexture": {"path": "sparks.dds"}}"#)]);
        assert!(solid.layers[1].remap.iter().all(|r| *r == 1.0), "the graph's own steepness of -1 is solid at full vertex alpha");
    }

    #[test]
    fn only_four_layers_carry_textures() {
        let mut instances: Vec<Instance> = (0..5).map(|_| instance("mask_texturestatic", r#"{"Texture": {"path": "Art/n.dds"}, "Channel to Affect": {"value": 1}}"#)).collect();
        instances.push(instance("channeltochannel", r#"{"To Channel": {"value": 1}}"#));
        let look = Look::from_instances(&instances);
        assert_eq!(look.layers.iter().filter(|l| l.texture.is_some()).count(), MAX_TEXTURES);
        assert_eq!(look.layers.last().map(|l| l.shape), Some(FROM));
    }

    #[test]
    fn a_graph_that_forces_a_blend_sets_it_or_leaves_the_material_out() {
        let forcing = |name: &str, mode: &str| Instance { name: name.to_string(), params: HashMap::new(), blend: Some(mode.to_string()), unlit: false, writes: Writes::default(), light: LightSwitch::default() };
        assert_eq!(Look::from_instances(&[forcing("forcepremulalphablend", "PremultipliedAlphaBlend")]).blend, Blend::Premultiplied);
        let blur = Look::from_instances(&[forcing("blur_centerobject", "Shimmer")]);
        assert_eq!((blur.left_out, blur.bend, blur.skipped.len()), (None, Some(Bend::Blur(100.0)), 0));
        let haze = Look::from_instances(&[forcing("shimmer", "Shimmer"), instance("shimmermulti", r#"{"- Shimmer Multi": {"value": 0.5}}"#)]);
        assert_eq!((haze.left_out, haze.bend), (None, Some(Bend::Shimmer(0.5))));
        assert_eq!(Look::from_instances(&[instance("subsurfacerefraction", "{}")]).left_out, Some(BENDS));
        assert_eq!(Look::from_instances(&[forcing("forcealphatestshadowonly", "ShadowOnlyAlphaTest")]).left_out, Some(SHADOW_ONLY));
        assert_eq!(Look::from_instances(&[instance("field_liquid_init", "{}")]).left_out, Some(LIQUID));
        assert_eq!(Look::from_instances(&[instance("sim_fire_loop_texinit", "{}")]).left_out, Some(SIMULATED));
        assert_eq!(Look::from_instances(&[instance("sim_smokecontactfade", "{}")]).left_out, Some(SIMULATED));
        assert_eq!(Look::from_instances(&[forcing("cutout", "DepthOverride")]).skipped, vec!["cutout".to_string()]);
    }

    #[test]
    fn the_ambient_graph_gives_a_card_light_of_its_own() {
        let card = Look::from_instances(&[instance("basiccolour", "{}"), instance("ambient", r#"{"ambient": {"value": [0.15, 0.15, 0.15, 0.0]}}"#)]);
        assert_eq!((card.ambient, card.lit, card.skipped.len()), ([0.15; 3], true, 0));
        assert_eq!(Look::from_instances(&[instance("ambient", "{}")]).ambient, [0.0; 3]);
    }

    #[test]
    fn a_material_drawn_only_by_graphs_this_view_does_not_read_is_left_out() {
        let none = serde_json::json!({});
        assert_eq!(Look::of_doc(&none, &[instance("fogcard", "{}"), instance("softalphaparticle", "{}")]).left_out, Some(UNREAD));
        assert_eq!(Look::of_doc(&none, &[instance("fogcard", "{}"), instance("mask_uvs_static", r#"{"Channel to Affect": {"value": 1}}"#)]).left_out, None);
        assert_eq!(Look::of_doc(&none, &[instance("forceadditive", "{}")]).left_out, None);
    }

    #[test]
    fn a_fresnel_mask_reads_how_squarely_the_surface_faces_the_camera() {
        let look = Look::from_instances(&[instance(
            "mask_fresnelstatic",
            r#"{"Channel to Affect": {"value": 1}, "Operation on Channel": {"value": 2}, "Fresnel Ramp": {"value": 2.0}, "Mask Shape": {"A": {"points": [{"time": 0.0, "value": 0.0}, {"time": 1.0, "value": 1.0}]}}}"#,
        )]);
        let layer = &look.layers[0];
        assert_eq!((layer.shape, layer.target, layer.op), (FACING, 1, 2));
        assert!((layer.remap[7] - 1.0).abs() < 1e-4 && (layer.remap[3] - (3.0f32 / 7.0).powi(2)).abs() < 0.02, "{:?}", layer.remap);
    }

    #[test]
    fn lightning_picks_one_of_four_bolts_and_colours_it_by_its_alpha() {
        let look = Look::from_instances(&[instance(
            "lightning_main",
            r#"{"00. Lightning Texture ( 4x1 )": {"path": "Art/strike.dds"}, "01. Lightning Steepness & Vibrance Range": {"value": [0.75, 0.8]}, "02. Lightning Color": {"value": [0.04, 0.04, 0.27]}}"#,
        )]);
        assert_eq!((look.layers[0].frames, look.layers[0].target, look.alpha_step), ([4.0, 1.0], 1, Some([0.0, 0.75])));
        let ramp = look.ramp.expect("lightning colours itself");
        assert!(look.ramp_from_alpha && ramp[RAMP - 1][2] > 20.0 && ramp[RAMP - 1][2] > ramp[RAMP - 1][0] * 5.0, "{:?}", ramp[RAMP - 1]);
    }

    #[test]
    fn a_basic_flipbook_plays_over_life_unless_each_particle_picks_a_frame() {
        let book = |random: bool| Look::from_instances(&[instance("basic_flipbook", &format!(r#"{{"00. Flipbook Texture": {{"path": "Art/tuft.dds"}}, "01. Number of Frames X & Y": {{"value": [4.0, 4.0]}}, "- Random Frame per Particle": {{"value": {random}}}}}"#))]);
        assert_eq!((book(false).flipbook, book(false).layers[0].frames, book(false).layers[0].target), (Some([4.0, 4.0]), [4.0, 4.0], 0));
        assert_eq!(book(true).flipbook, None);
    }

    #[test]
    fn asymmetric_uv_offset_splits_into_midpoint_offset_and_half_jitter() {
        let look = Look::from_instances(&[instance(
            "mask_texturestatic",
            r#"{"Texture": {"path": "Art/n.dds"}, "Channel to Affect": {"value": 1}, "UV Offset": {"value": [0.2, 0.6, -0.4, 0.0]}}"#,
        )]);
        let layer = &look.layers[0];
        assert!((layer.offset[0] - 0.4).abs() < 1e-5 && (layer.offset[1] - -0.2).abs() < 1e-5, "{:?}", layer.offset);
        assert!((layer.jitter[0] - 0.2).abs() < 1e-5 && (layer.jitter[1] - 0.2).abs() < 1e-5, "{:?}", layer.jitter);
    }

    #[test]
    fn soft_particles_fade_over_their_distance_through_a_smoothstep() {
        let soft = |name: &str, params: &str| Look::from_instances(&[instance(name, params)]).soft_particle;
        assert_eq!(soft("softalphaparticle", r#"{"Distance": {"value": 40.0}, "Distance Center & Steepness": {"value": [2.0, 0.1]}}"#), Some([40.0, 2.0, 0.1]));
        assert_eq!(soft("softalphaparticle_prelight", r#"{"Distance": {"value": 20.0}, "Distance Center & Steepness": {}}"#), Some([20.0, 0.0, 0.0]));
        assert_eq!(soft("softalphaparticle", r#"{"Distance": {}}"#), None);
    }

    #[test]
    fn smooth_step_matches_the_game_node_with_its_centre_past_one() {
        assert!((smooth_step(0.3, 0.5, 0.0) - 0.3).abs() < 1e-5, "no steepness is a straight line");
        let power = 2.0 / 0.9 - 1.0;
        assert!((smooth_step(0.5, 2.0, 0.1) - 2.0 * 0.25_f32.powf(power)).abs() < 1e-5);
        assert_eq!(smooth_step(3.0, 2.0, 0.1), 1.0);
    }

    #[test]
    #[ignore]
    fn skipped_modules_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let bundles = crate::bundles::extract::FileByFile::new(&index, Some(&reader), None);
        let mut loader = |p: &str| bundles.read(p);
        let mut paths: Vec<String> = index.files.values().map(|f| f.path.clone()).filter(|p| { let p = p.to_ascii_lowercase(); p.ends_with(".mat") && (p.contains("particles") || p.starts_with("metadata/effects")) }).collect();
        paths.sort();
        let (mut graphs, mut read, mut drawn, mut unread, mut whole) = (Graphs::default(), 0, 0, 0, 0);
        let mut by_name: HashMap<String, (usize, usize, String)> = HashMap::new();
        for path in &paths {
            let Some(doc) = read_json(path, &mut loader) else { continue };
            read += 1;
            let look = Look::of_doc(&doc, &graphs.instances(&doc, &mut loader));
            if look.left_out.is_some() {
                unread += (look.left_out == Some(UNREAD)) as usize;
                continue;
            }
            drawn += 1;
            whole += look.skipped.is_empty() as usize;
            for name in &look.skipped {
                let parent = doc.get("graphinstances").and_then(Value::as_array).into_iter().flatten().filter_map(|g| g.get("parent")?.as_str()).find(|p| p.to_ascii_lowercase().trim_end_matches(".fxgraph").ends_with(name.as_str())).unwrap_or("").to_string();
                let entry = by_name.entry(name.clone()).or_insert((0, 0, parent));
                entry.0 += 1;
                entry.1 += (look.skipped.len() == 1) as usize;
            }
        }
        let mut names: Vec<_> = by_name.into_iter().collect();
        names.sort_by_key(|n| std::cmp::Reverse(n.1 .0));
        println!("{} materials read, {} drawn ({} with every module read), {} left out as unread", read, drawn, whole, unread);
        for (name, (count, alone, parent)) in &names {
            let doc = read_json(parent, &mut loader);
            let nodes = doc.as_ref().and_then(|d| d.get("nodes")).and_then(Value::as_array);
            let mut outputs: Vec<String> = nodes.into_iter().flatten().filter(|n| n.get("stage").is_some()).filter_map(|n| n.get("type")?.as_str()).filter(|t| !t.starts_with("Input")).map(str::to_string).collect();
            outputs.sort();
            outputs.dedup();
            let flags: Vec<String> = doc.as_ref().and_then(Value::as_object).into_iter().flatten().map(|(k, _)| k.clone()).filter(|k| !matches!(k.as_str(), "version" | "nodes" | "links" | "shader_group")).collect();
            println!("{count:6} {alone:6} {name} | {} | {}", outputs.join(","), flags.join(","));
        }
    }
}
