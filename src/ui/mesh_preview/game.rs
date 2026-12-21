//! Shapes drawn by the game's own shaders: the Vulkan stages it ships for a shape's pipeline made into OpenGL, given the constants, lights and textures the client gives them.

use super::{Lighting, MeshTexture, PointLight};
use crate::shader::cache::{Block, Converted};
use crate::shader::params::{Held, Param};
use eframe::glow::{self, HasContext};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// A level's shapes as the game shades them.
pub struct GameShading {
    pub pipelines: Vec<GamePipeline>,
    /// Each shape's pipeline by shape number, for the shapes one draws.
    pub by_shape: Vec<Option<usize>>,
    /// The textures the pipelines' constants name, by path.
    pub textures: HashMap<String, MeshTexture>,
    /// The game's lookup of how much light a rough surface reflects, `Art/2DArt/Lookup/environment_ggx.dds`.
    pub ggx: Option<HalfTexture>,
    /// What was left to the preview's own shaders and why, a line each.
    /// The shapes whose blend mode casts no shadow, by number.
    pub shadowless: std::collections::HashSet<usize>,
    pub notes: std::sync::Mutex<Vec<String>>,
    /// The pipelines the card could not be given, by number, and what stopped each.
    pub fallen: std::sync::Mutex<std::collections::BTreeMap<usize, String>>,
}

impl GameShading {
    /// Shading that draws nothing in the game's shaders, for the reason given.
    pub fn left_out(why: String) -> Self {
        let shading = GameShading { pipelines: Vec::new(), by_shape: Vec::new(), textures: HashMap::new(), ggx: None, shadowless: Default::default(), notes: Default::default(), fallen: Default::default() };
        shading.note(format!("The game's own shaders are not used: {why}."));
        shading
    }

    pub fn note(&self, line: String) {
        self.notes.lock().unwrap_or_else(|e| e.into_inner()).push(line);
    }

    pub fn notes(&self) -> Vec<String> {
        let mut out = self.notes.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let fallen = self.fallen.lock().unwrap_or_else(|e| e.into_inner());
        let mut reasons: std::collections::BTreeMap<&str, Vec<usize>> = Default::default();
        fallen.iter().for_each(|(at, why)| reasons.entry(why).or_default().push(*at));
        for (why, pipelines) in reasons {
            let shapes = self.by_shape.iter().flatten().filter(|at| pipelines.contains(at)).count();
            out.push(match shapes {
                1 => format!("1 tile shape is drawn by this view's own shaders: the game's {why}."),
                _ => format!("{shapes} tile shapes are drawn by this view's own shaders: the game's {why}."),
            });
        }
        out
    }

    /// How many shapes the game's shaders draw.
    pub fn drawn(&self) -> usize {
        let fallen = self.fallen.lock().unwrap_or_else(|e| e.into_inner());
        self.by_shape.iter().flatten().filter(|at| !fallen.contains_key(at)).count()
    }
}

/// One pipeline's stages, with the constants the client sets in its `cpipeline_cb`.
pub struct GamePipeline {
    pub vertex: Converted,
    pub pixel: Converted,
    pub params: Vec<Param>,
    /// The alpha its shaders cut out below.
    pub cut: f32,
    /// The client's blend mode, whose order is the order it draws in.
    pub mode: u32,
}

impl GamePipeline {
    /// The pipeline's own constant a field of its `cpipeline_cb` holds; the converter may drop one of the doubled underscores the game's names carry, since OpenGL reserves them.
    pub fn constant(&self, field: &str) -> Option<&Param> {
        let named = |name: &str| self.params.iter().find(|p| p.name == name);
        named(field).or_else(|| field.rsplit_once('_').and_then(|(head, n)| named(&format!("{head}__{n}"))))
    }

    /// The constants the stages read that the pipeline's graphs give no value this view can set.
    pub fn unset(&self) -> Vec<String> {
        [&self.vertex, &self.pixel]
            .iter()
            .flat_map(|s| s.blocks.iter().filter(|b| b.name == "cpipeline_cb").flat_map(|b| &b.fields))
            .filter(|f| f.used && f.name != "alpha_test_desc" && !matches!(self.constant(&f.name).map(|p| &p.held), Some(Held::Numbers(_) | Held::Bool(_))))
            .map(|f| f.name.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// The pass constants, buffers, blocks and textures the stages read that this view does not give.
    pub fn unmet(&self) -> Vec<String> {
        let stages = [&self.vertex, &self.pixel];
        stages
            .iter()
            .flat_map(|stage| stage.blocks.iter().filter(|b| b.name == "cpass_cb").flat_map(|b| b.fields.iter().filter(|f| f.used && !PASS_FILLED.contains(&f.name.as_str())).map(|f| f.name.clone())))
            .chain(stages.iter().flat_map(|s| &s.buffers).filter(|b| !BUFFERS_GIVEN.contains(&b.name.as_str())).map(|b| b.name.clone()))
            .chain(stages.iter().flat_map(|s| &s.textures).filter(|t| !t.texture.contains("__") && !TEXTURES_GIVEN.contains(&t.texture.as_str())).map(|t| t.texture.clone()))
            .chain(stages.iter().flat_map(|s| &s.blocks).filter(|b| !["cpass_cb", "cpipeline_cb", "cobject_cb"].contains(&b.name.as_str())).map(|b| b.name.clone()))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

/// A texture of half floats, as the game keeps its lookups.
pub struct HalfTexture {
    pub size: [usize; 2],
    pub channels: usize,
    pub halves: Vec<u16>,
}

/// The texture the game samples the light a rough surface reflects from.
pub const GGX_LOOKUP: &str = "Art/2DArt/Lookup/environment_ggx.dds";

impl HalfTexture {
    /// The top level of a `.dds` of one, two or four half floats a texel (`D3DFMT` 111, 112 and 113).
    pub fn from_dds(bytes: &[u8]) -> Result<Self, String> {
        let at = bytes.windows(4).take(256).position(|w| w == b"DDS ").ok_or("not a DDS file")?;
        let dds = &bytes[at..];
        let word = |offset: usize| dds.get(offset..offset + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or("the DDS header is cut short");
        let (height, width, fourcc) = (word(12)? as usize, word(16)? as usize, word(84)?);
        let channels = match fourcc {
            111 => 1,
            112 => 2,
            113 => 4,
            other => return Err(format!("format {other} is not half floats")),
        };
        let texels = dds.get(128..128 + width * height * channels * 2).ok_or("the texture holds fewer texels than its size says")?;
        Ok(HalfTexture { size: [width, height], channels, halves: texels.as_chunks::<2>().0.iter().map(|h| u16::from_le_bytes(*h)).collect() })
    }
}

/// The per-pass constants this view gives, by their names in the game's `cpass_cb`; a pipeline reading any other is drawn by the preview's own shaders.
const PASS_FILLED: [&str; 43] = [
    "depth_sampler_type",
    "scene_view_projection_transform",
    "scene_view_projection_transform_inv",
    "scene_view_projection_transform_nopost",
    "last_view_projection_transform",
    "scene_view_transform",
    "scene_view_transform_inv",
    "scene_projection_transform",
    "scene_projection_transform_inv",
    "scene_camera_position",
    "scene_camera_forward_vector",
    "scene_camera_right_vector",
    "scene_camera_up_vector",
    "scene_use_parabolic_projection",
    "frame_resolution",
    "frame_to_dynamic_scale",
    "pass_downscale",
    "pass_type",
    "enable_mvec",
    "time",
    "current_time",
    "cube_brightness",
    "env_map_rotation",
    "direct_light_env_ratio",
    "diffuse_cube_enabled",
    "specular_cube_enabled",
    "clouds_scale",
    "clouds_intensity",
    "clouds_midpoint",
    "clouds_sharpness",
    "clouds_velocity",
    "clouds_fade_radius",
    "clouds_pre_fade",
    "clouds_post_fade",
    "player_position",
    "sh_probe_spacing",
    "sh_atlas_size",
    "ssgi_intensity",
    "gi_self_lighting",
    "gi_env_occlusion",
    "indirect_light_multiplier",
    "ground_scalemove_uv",
    "ground_speed",
];

/// The textures this view binds by the game's names, beside the ones a pipeline's constants name.
const TEXTURES_GIVEN: [&str; 11] = ["noise_sampler", "environment_ggx_sampler", "specular_cube", "diffuse_cube", "tex_shadow_map_atlas", "screenspace_shadowmap", "light_lookup", "light_indices", "depth_sampler", "ambient_light_tex", "wetness_tex"];

const BUFFERS_GIVEN: [&str; 4] = ["scene_infos", "dynamic_light_infos", "point_light_infos", "light_indices"];

/// What one picture gives the game's shaders: its camera, size and time, and the area's light.
pub(super) struct Frame<'a> {
    /// The camera's rows: right, up and forward, each with its offset, as the game's view transform.
    pub view: [[f32; 4]; 4],
    pub projection: [[f32; 4]; 4],
    pub eye: [f32; 3],
    pub size: (i32, i32),
    pub time: f32,
    pub lighting: Option<&'a Lighting>,
    /// What turns a point into the sun's shadow map: across and up its texels from 0 to 1, and its depth from 0 to 1.
    pub sun_shadow: [[f32; 4]; 4],
    pub shadow_size: i32,
}

fn times(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|k| a[r][k] * b[k][c]).sum()))
}

/// Rows acting on a column, laid out column by column as the converted stages read a `mat4`.
fn columns(rows: &[[f32; 4]; 4]) -> [f32; 16] {
    std::array::from_fn(|i| rows[i % 4][i / 4])
}

fn inverse(rows: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let inverted = super::gpu::invert(&columns(rows)).unwrap_or(columns(&IDENTITY));
    std::array::from_fn(|r| std::array::from_fn(|c| inverted[c * 4 + r]))
}

const IDENTITY: [[f32; 4]; 4] = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

/// A block's bytes, written field by field by name.
struct Filler<'a> {
    block: &'a Block,
    bytes: Vec<u8>,
}

impl<'a> Filler<'a> {
    fn new(block: &'a Block, size: usize) -> Self {
        Filler { block, bytes: vec![0; size.max(block.size)] }
    }

    fn at(&mut self, path: &[&str], base: usize, words: &[u32]) {
        if let Some((field, offset)) = self.block.find(path) {
            let start = base + offset as usize;
            for (i, w) in words.iter().take(field.size / 4).enumerate() {
                if let Some(slot) = self.bytes.get_mut(start + 4 * i..start + 4 * i + 4) {
                    slot.copy_from_slice(&w.to_le_bytes());
                }
            }
        }
    }

    /// Numbers for one field, whole ones where it holds integers: a loop count given as a float's bits runs a billion times and hangs the card.
    fn floats(&mut self, name: &str, values: &[f32]) {
        let integer = self.block.find(&[name]).is_some_and(|(field, _)| field.integer);
        self.at(&[name], 0, &values.iter().map(|v| if integer { v.round() as i32 as u32 } else { v.to_bits() }).collect::<Vec<_>>());
    }

    fn words(&mut self, name: &str, values: &[u32]) {
        self.at(&[name], 0, values);
    }

    fn matrix(&mut self, name: &str, rows: &[[f32; 4]; 4]) {
        self.floats(name, &columns(rows));
    }
}

fn bool_word(on: bool) -> u32 {
    on as u32
}

/// The game's sampler by its name in the stage: the filter, the wrap and whether it compares depth, read from the name since the client's sampler table is not traced.
fn sampler_of(gl: &glow::Context, name: &str, anisotropy: Option<f32>) -> Result<glow::Sampler, String> {
    unsafe {
        let sampler = gl.create_sampler()?;
        let point = name.contains("Point") || name.contains("Dummy");
        let (min, mag) = if point { (glow::NEAREST_MIPMAP_NEAREST, glow::NEAREST) } else { (glow::LINEAR_MIPMAP_LINEAR, glow::LINEAR) };
        let wrap = if name.contains("Wrap") {
            glow::REPEAT
        } else if name.contains("Mirror") {
            glow::MIRRORED_REPEAT
        } else {
            glow::CLAMP_TO_EDGE
        };
        for (parameter, value) in [(glow::TEXTURE_MIN_FILTER, min), (glow::TEXTURE_MAG_FILTER, mag), (glow::TEXTURE_WRAP_S, wrap), (glow::TEXTURE_WRAP_T, wrap), (glow::TEXTURE_WRAP_R, wrap)] {
            gl.sampler_parameter_i32(sampler, parameter, value as i32);
        }
        if name.contains("Depth") {
            gl.sampler_parameter_i32(sampler, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.sampler_parameter_i32(sampler, glow::TEXTURE_COMPARE_MODE, glow::COMPARE_REF_TO_TEXTURE as i32);
            gl.sampler_parameter_i32(sampler, glow::TEXTURE_COMPARE_FUNC, glow::LEQUAL as i32);
        }
        if let (true, Some(amount)) = (name.contains("Dynamic"), anisotropy) {
            gl.sampler_parameter_f32(sampler, glow::TEXTURE_MAX_ANISOTROPY, amount);
        }
        Ok(sampler)
    }
}

/// What a texture unit of a program is given.
#[derive(Clone)]
enum Given {
    Material(String),
    /// A texture constant the pipeline leaves unset.
    Unset,
    Noise,
    Ggx,
    SpecularCube,
    DiffuseCube,
    ShadowAtlas,
    Depth,
    White,
    Black,
    Lookup,
}

struct GameProgram {
    id: glow::Program,
    pipeline: Option<glow::Buffer>,
    units: Vec<(glow::UniformLocation, Given, Option<String>)>,
}

/// The textures of the sky and the shadow map the preview already keeps on the card.
pub(super) struct Shared {
    pub noise: Option<glow::Texture>,
    pub diffuse: Option<glow::Texture>,
    pub specular: Option<glow::Texture>,
    pub shadow: glow::Texture,
    /// What the blended shapes fade against.
    pub depth: glow::Texture,
}

/// The game's shading on the card for one level.
pub(super) struct GpuGame {
    pub source: Arc<GameShading>,
    programs: Vec<Option<Result<GameProgram, String>>>,
    textures: HashMap<String, glow::Texture>,
    ggx: Option<glow::Texture>,
    white: glow::Texture,
    black: glow::Texture,
    white_cube: glow::Texture,
    lookup: Option<(glow::Texture, (i32, i32))>,
    samplers: HashMap<String, glow::Sampler>,
    pass: glow::Buffer,
    object: glow::Buffer,
    scene: glow::Buffer,
    sun: glow::Buffer,
    points: glow::Buffer,
    indices: glow::Buffer,
    lights_sent: Option<usize>,
    anisotropy: Option<f32>,
}

/// The first texture unit the game's stages are given, past the ones the preview's own shaders keep bound.
const FIRST_UNIT: u32 = 16;

/// How long a frame spends compiling programs, since each costs tens of milliseconds and a level has hundreds.
const COMPILING_PER_FRAME: std::time::Duration = std::time::Duration::from_millis(40);

impl GpuGame {
    pub(super) unsafe fn new(gl: &glow::Context, source: Arc<GameShading>, anisotropy: Option<f32>) -> Result<Self, String> {
        let textures = HashMap::new();
        let ggx = match &source.ggx {
            Some(lookup) => Some(upload_halves(gl, lookup)?),
            None => None,
        };
        let white = gl.create_texture()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(white));
        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, 1, 1, 0, glow::RGBA, glow::UNSIGNED_BYTE, Some(&[255, 255, 255, 255]));
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
        let black = gl.create_texture()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(black));
        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, 1, 1, 0, glow::RGBA, glow::UNSIGNED_BYTE, Some(&[0, 0, 0, 0]));
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
        let white_cube = gl.create_texture()?;
        gl.bind_texture(glow::TEXTURE_CUBE_MAP, Some(white_cube));
        for face in 0..6 {
            gl.tex_image_2d(glow::TEXTURE_CUBE_MAP_POSITIVE_X + face, 0, glow::RGBA8 as i32, 1, 1, 0, glow::RGBA, glow::UNSIGNED_BYTE, Some(&[0, 0, 0, 255]));
        }
        gl.tex_parameter_i32(glow::TEXTURE_CUBE_MAP, glow::TEXTURE_MAX_LEVEL, 0);
        gl.bind_texture(glow::TEXTURE_CUBE_MAP, None);
        gl.bind_texture(glow::TEXTURE_2D, None);
        let programs = (0..source.pipelines.len()).map(|_| None).collect();
        Ok(GpuGame {
            source,
            programs,
            textures,
            ggx,
            white,
            black,
            white_cube,
            lookup: None,
            samplers: HashMap::new(),
            pass: gl.create_buffer()?,
            object: gl.create_buffer()?,
            scene: gl.create_buffer()?,
            sun: gl.create_buffer()?,
            points: gl.create_buffer()?,
            indices: gl.create_buffer()?,
            lights_sent: None,
            anisotropy,
        })
    }

    pub(super) unsafe fn delete(self, gl: &glow::Context) {
        for program in self.programs.into_iter().flatten().flatten() {
            gl.delete_program(program.id);
            if let Some(buffer) = program.pipeline {
                gl.delete_buffer(buffer);
            }
        }
        self.textures.into_values().chain(self.ggx).chain([self.white, self.black, self.white_cube]).chain(self.lookup.map(|(t, _)| t)).for_each(|t| gl.delete_texture(t));
        self.samplers.into_values().for_each(|s| gl.delete_sampler(s));
        [self.pass, self.object, self.scene, self.sun, self.points, self.indices].into_iter().for_each(|b| gl.delete_buffer(b));
    }

    /// Compiles what this frame's draws need, a few a frame; true for each pipeline ready to draw.
    pub(super) unsafe fn prepare(&mut self, gl: &glow::Context, wanted: &[usize]) -> Vec<bool> {
        let started = std::time::Instant::now();
        for &at in wanted {
            if self.programs.get(at).is_some_and(Option::is_none) && started.elapsed() < COMPILING_PER_FRAME {
                let built = self.build(gl, at);
                if let Err(why) = &built {
                    self.source.fallen.lock().unwrap_or_else(|e| e.into_inner()).insert(at, why.clone());
                }
                self.programs[at] = Some(built);
            }
        }
        (0..self.programs.len()).map(|at| matches!(self.programs[at], Some(Ok(_)))).collect()
    }

    /// Whether every pipeline a frame wants has been tried.
    pub(super) fn settled(&self, wanted: &[usize]) -> bool {
        wanted.iter().all(|at| self.programs.get(*at).is_none_or(Option::is_some))
    }

    unsafe fn build(&mut self, gl: &glow::Context, at: usize) -> Result<GameProgram, String> {
        let source = self.source.clone();
        let pipeline = &source.pipelines[at];
        let missing: Vec<String> = pipeline.unmet().into_iter().chain(pipeline.unset()).collect();
        match missing.as_slice() {
            [] => {}
            [one] => return Err(format!("needs `{one}`, which this view does not make")),
            [first, rest @ ..] => return Err(format!("needs `{first}` and {} more inputs this view does not make", rest.len())),
        }
        let id = gl.create_program()?;
        let mut shaders = Vec::new();
        for (kind, stage) in [(glow::VERTEX_SHADER, &pipeline.vertex), (glow::FRAGMENT_SHADER, &pipeline.pixel)] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, &stage.source);
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                let log = gl.get_shader_info_log(shader);
                gl.delete_shader(shader);
                shaders.into_iter().for_each(|s| gl.delete_shader(s));
                gl.delete_program(id);
                return Err(format!("did not compile: {}", log.lines().next().unwrap_or("").trim()));
            }
            gl.attach_shader(id, shader);
            shaders.push(shader);
        }
        gl.link_program(id);
        for shader in shaders {
            gl.detach_shader(id, shader);
            gl.delete_shader(shader);
        }
        if !gl.get_program_link_status(id) {
            let log = gl.get_program_info_log(id);
            gl.delete_program(id);
            return Err(format!("did not link: {}", log.lines().next().unwrap_or("").trim()));
        }
        let by_name: HashMap<&str, &Param> = pipeline.params.iter().map(|p| (p.name.as_str(), p)).collect();
        let constants = pipeline.pixel.blocks.iter().chain(&pipeline.vertex.blocks).find(|b| b.name == "cpipeline_cb");
        let buffer = match constants {
            Some(block) => {
                let mut filler = Filler::new(block, block.size);
                for field in &block.fields {
                    // The converter drops one of the doubled underscores the game's names carry, since OpenGL reserves them.
                    let name = field.name.rsplit_once('_').map(|(head, n)| format!("{head}__{n}")).filter(|n| by_name.contains_key(n.as_str())).unwrap_or_else(|| field.name.clone());
                    match by_name.get(name.as_str()).map(|p| &p.held) {
                        Some(Held::Numbers(values)) => filler.floats(&field.name, values),
                        Some(Held::Bool(on)) => filler.words(&field.name, &[bool_word(*on)]),
                        _ => {}
                    }
                }
                filler.floats("alpha_test_desc", &[1.0, pipeline.cut, 0.001, 1.0]);
                let buffer = gl.create_buffer()?;
                gl.bind_buffer(glow::UNIFORM_BUFFER, Some(buffer));
                gl.buffer_data_u8_slice(glow::UNIFORM_BUFFER, &filler.bytes, glow::STATIC_DRAW);
                gl.bind_buffer(glow::UNIFORM_BUFFER, None);
                Some(buffer)
            }
            None => None,
        };
        let mut units = Vec::new();
        let most = gl.get_parameter_i32(glow::MAX_COMBINED_TEXTURE_IMAGE_UNITS).max(0) as usize;
        for texture in pipeline.vertex.textures.iter().chain(&pipeline.pixel.textures).filter(|t| t.sampler.is_some()) {
            let Some(location) = gl.get_uniform_location(id, &texture.uniform) else { continue };
            let given = match texture.texture.as_str() {
                "noise_sampler" => Given::Noise,
                "environment_ggx_sampler" => Given::Ggx,
                "specular_cube" => Given::SpecularCube,
                "diffuse_cube" => Given::DiffuseCube,
                "tex_shadow_map_atlas" => Given::ShadowAtlas,
                "light_lookup" => Given::Lookup,
                "depth_sampler" => Given::Depth,
                "screenspace_shadowmap" | "ambient_light_tex" => Given::White,
                "wetness_tex" => Given::Black,
                name => match by_name.get(name).map(|p| &p.held) {
                    Some(Held::Texture { path: Some(path), srgb }) => Given::Material(if *srgb { format!("{}|srgb", path.to_ascii_lowercase()) } else { path.to_ascii_lowercase() }),
                    _ => Given::Unset,
                },
            };
            if let Given::Material(key) = &given {
                if !self.textures.contains_key(key) {
                    let path = key.trim_end_matches("|srgb");
                    let image = source.textures.iter().find(|(p, _)| p.eq_ignore_ascii_case(path)).map(|(_, t)| t).ok_or_else(|| format!("names {path}, which could not be read"))?;
                    let uploaded = super::gpu::upload_texture(gl, image, key.ends_with("|srgb"), self.anisotropy)?;
                    self.textures.insert(key.clone(), uploaded);
                }
            }
            if matches!(given, Given::Unset) {
                return Err(format!("leaves its texture {} unset", texture.texture));
            }
            let sampler = texture.sampler.clone().filter(|s| !s.is_empty());
            if let Some(name) = &sampler {
                if !self.samplers.contains_key(name) {
                    let made = sampler_of(gl, name, self.anisotropy)?;
                    self.samplers.insert(name.clone(), made);
                }
            }
            units.push((location, given, sampler));
        }
        if FIRST_UNIT as usize + units.len() > most {
            gl.delete_program(id);
            return Err(format!("samples {} textures, more than this card binds at once", units.len()));
        }
        Ok(GameProgram { id, pipeline: buffer, units })
    }

    /// Sends the per-pass, per-object and light data for this frame.
    pub(super) unsafe fn send_frame(&mut self, gl: &glow::Context, frame: &Frame, has: [bool; 2]) {
        let Some(block) = self.source.pipelines.iter().flat_map(|p| p.vertex.blocks.iter().chain(&p.pixel.blocks)).find(|b| b.name == "cpass_cb") else { return };
        let mut pass = Filler::new(block, block.size);
        let clip = times(&frame.projection, &frame.view);
        for (name, rows) in [
            ("scene_view_projection_transform", clip),
            ("scene_view_projection_transform_nopost", clip),
            ("last_view_projection_transform", clip),
            ("scene_view_projection_transform_inv", inverse(&clip)),
            ("scene_view_transform", frame.view),
            ("scene_view_transform_inv", inverse(&frame.view)),
            ("scene_projection_transform", frame.projection),
            ("scene_projection_transform_inv", inverse(&frame.projection)),
        ] {
            pass.matrix(name, &rows);
        }
        pass.floats("scene_camera_position", &frame.eye);
        for (name, row) in [("scene_camera_right_vector", 0), ("scene_camera_up_vector", 1), ("scene_camera_forward_vector", 2)] {
            pass.floats(name, &frame.view[row][..3]);
        }
        let (w, h) = (frame.size.0 as f32, frame.size.1 as f32);
        pass.floats("frame_resolution", &[w, h, 1.0 / w, 1.0 / h]);
        pass.floats("frame_to_dynamic_scale", &[1.0; 4]);
        pass.words("pass_downscale", &[1]);
        pass.words("pass_type", &[3]);
        // What the client's passes are made with (0x14582f0, 0x1476880).
        pass.floats("depth_sampler_type", &[1.0]);
        pass.floats("time", &[frame.time]);
        pass.floats("current_time", &[frame.time]);
        pass.floats("indirect_light_multiplier", &[1.0]);
        // No player stands in the level, so nothing thins the clouds around one.
        pass.floats("player_position", &[1.0e9, 1.0e9, 0.0, 0.0]);
        pass.floats("clouds_fade_radius", &[1.0]);
        if let Some(lighting) = frame.lighting {
            let env = &lighting.env;
            pass.floats("cube_brightness", &[env.sky, 0.0, 0.0, 0.0]);
            let turn = crate::parsers::env::cube_turn(env.cube_angles);
            let rows: [[f32; 4]; 4] = std::array::from_fn(|r| if r < 3 { [turn[r][0], turn[r][1], turn[r][2], 0.0] } else { [0.0, 0.0, 0.0, 1.0] });
            // The game's matrix acts on a row, which the stage reads as acting on a column of its transpose.
            pass.floats("env_map_rotation", &rows.concat());
            pass.floats("direct_light_env_ratio", &[env.sky_per_light]);
            pass.words("diffuse_cube_enabled", &[bool_word(has[0])]);
            pass.words("specular_cube_enabled", &[bool_word(has[1])]);
            let clouds = env.clouds;
            pass.floats("clouds_scale", &[clouds.frequency / 0.001]);
            pass.floats("clouds_intensity", &[clouds.intensity]);
            pass.floats("clouds_midpoint", &[clouds.midpoint]);
            pass.floats("clouds_sharpness", &[clouds.sharpness]);
            pass.floats("clouds_velocity", &[clouds.velocity[0], clouds.velocity[1], 0.0, 0.0]);
            let scroll = env.ground_scroll;
            pass.floats("ground_scalemove_uv", &[env.ground_scale, env.ground_scale, scroll[0] * frame.time, scroll[1] * frame.time]);
            pass.floats("ground_speed", &scroll);
        }
        gl.bind_buffer(glow::UNIFORM_BUFFER, Some(self.pass));
        gl.buffer_data_u8_slice(glow::UNIFORM_BUFFER, &pass.bytes, glow::STREAM_DRAW);

        if let Some(block) = self.source.pipelines.iter().flat_map(|p| p.vertex.blocks.iter().chain(&p.pixel.blocks)).find(|b| b.name == "cobject_cb") {
            let mut object = Filler::new(block, block.size);
            object.words("instance_count", &[1]);
            object.words("batch_size", &[1]);
            let instance = |filler: &mut Filler, path: &[&str], words: &[u32]| filler.at(&[&["instances"][..], path].concat(), 0, words);
            let identity: Vec<u32> = columns(&IDENTITY).iter().map(|v| v.to_bits()).collect();
            instance(&mut object, &["world_transform"], &identity);
            instance(&mut object, &["prev_world_transform"], &identity);
            let sun = frame.lighting.is_some() as u32;
            instance(&mut object, &["num_dynamic_lights"], &[sun]);
            instance(&mut object, &["dynamic_light_indices"], &[0, 0, 0, 0]);
            // A roof fades only over a player, and a fade of 1 draws all of it.
            instance(&mut object, &["roof_fade"], &[1.0f32.to_bits()]);
            instance(&mut object, &["flip_tangent"], &[1.0f32.to_bits()]);
            gl.bind_buffer(glow::UNIFORM_BUFFER, Some(self.object));
            gl.buffer_data_u8_slice(glow::UNIFORM_BUFFER, &object.bytes, glow::STREAM_DRAW);
        }
        gl.bind_buffer(glow::UNIFORM_BUFFER, None);

        if let Some(block) = self.source.pipelines.iter().flat_map(|p| p.vertex.buffers.iter()).find(|b| b.name == "scene_infos") {
            let mut scene = Filler::new(block, block.size);
            scene.matrix("subscene_transform", &IDENTITY);
            scene.matrix("subscene_transform_inv", &IDENTITY);
            gl.bind_buffer(glow::SHADER_STORAGE_BUFFER, Some(self.scene));
            gl.buffer_data_u8_slice(glow::SHADER_STORAGE_BUFFER, &scene.bytes, glow::STREAM_DRAW);
        }
        if let (Some(block), Some(lighting)) = (self.source.pipelines.iter().flat_map(|p| p.pixel.buffers.iter()).find(|b| b.name == "dynamic_light_infos"), frame.lighting) {
            let env = &lighting.env;
            let mut sun = Filler::new(block, block.size);
            sun.matrix("light_matrix", &frame.sun_shadow);
            let travel = env.sun_toward.map(|v| -v);
            sun.floats("light_direction", &[travel[0], travel[1], travel[2], 0.0]);
            sun.floats("light_color", &[env.sun[0], env.sun[1], env.sun[2], 0.0]);
            sun.floats("light_type", &[0.0; 4]);
            let texel = 1.0 / frame.shadow_size as f32;
            sun.floats("shadow_scale", &[texel, texel, 0.0, 0.0]);
            sun.floats("shadow_atlas_offset_scale", &[0.0, 0.0, 1.0, 1.0]);
            sun.floats("shadow_enabled", &[if env.shadows { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0]);
            gl.bind_buffer(glow::SHADER_STORAGE_BUFFER, Some(self.sun));
            gl.buffer_data_u8_slice(glow::SHADER_STORAGE_BUFFER, &sun.bytes, glow::STREAM_DRAW);
        }
        let lights: &[PointLight] = frame.lighting.map_or(&[], |l| &l.lights);
        if self.lights_sent != Some(lights.len()) {
            if let Some(block) = self.source.pipelines.iter().flat_map(|p| p.pixel.buffers.iter()).find(|b| b.name == "point_light_infos") {
                let mut bytes = Vec::with_capacity(block.size * lights.len().max(1));
                for light in lights {
                    let mut one = Filler::new(block, block.size);
                    one.floats("position", &light.at);
                    one.floats("channel_index", &[0.0]);
                    one.floats("color", &light.colour);
                    one.floats("median_radius", &[light.radius]);
                    bytes.extend(one.bytes);
                }
                if bytes.is_empty() {
                    bytes.resize(block.size, 0);
                }
                gl.bind_buffer(glow::SHADER_STORAGE_BUFFER, Some(self.points));
                gl.buffer_data_u8_slice(glow::SHADER_STORAGE_BUFFER, &bytes, glow::STATIC_DRAW);
                // Every light reaches every tile of the screen; one past its reach adds nothing, so listing them all draws what the game's binning draws.
                let indices: Vec<u8> = (0..lights.len().max(1) as u32).flat_map(|i| i.to_le_bytes()).collect();
                gl.bind_buffer(glow::SHADER_STORAGE_BUFFER, Some(self.indices));
                gl.buffer_data_u8_slice(glow::SHADER_STORAGE_BUFFER, &indices, glow::STATIC_DRAW);
                self.lights_sent = Some(lights.len());
                if let Some((texture, _)) = self.lookup.take() {
                    gl.delete_texture(texture);
                }
            }
        }
        gl.bind_buffer(glow::SHADER_STORAGE_BUFFER, None);
        let tiles = ((frame.size.0 >> 6) + 1, (frame.size.1 >> 6) + 1);
        if self.lookup.as_ref().is_none_or(|(_, size)| *size != tiles) {
            if let Some((texture, _)) = self.lookup.take() {
                gl.delete_texture(texture);
            }
            if let Ok(texture) = gl.create_texture() {
                let count = lights.len() as u32;
                let texels: Vec<u8> = (0..tiles.0 * tiles.1).flat_map(|_| [0u32, count]).flat_map(|w| w.to_le_bytes()).collect();
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RG32UI as i32, tiles.0, tiles.1, 0, glow::RG_INTEGER, glow::UNSIGNED_INT, Some(&texels));
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
                gl.bind_texture(glow::TEXTURE_2D, None);
                self.lookup = Some((texture, tiles));
            }
        }
    }

    /// Draws each run of triangles in its pipeline, which must be ready; the vertex array is the mesh's game one.
    pub(super) unsafe fn draw(&self, gl: &glow::Context, vao: glow::VertexArray, runs: &[(usize, usize, usize)], shared: &Shared) {
        gl.bind_vertex_array(Some(vao));
        gl.bind_buffer_base(glow::UNIFORM_BUFFER, 0, Some(self.pass));
        gl.bind_buffer_base(glow::UNIFORM_BUFFER, 2, Some(self.object));
        for (index, buffer) in [(0, self.scene), (1, self.sun), (2, self.points), (4, self.indices)] {
            gl.bind_buffer_base(glow::SHADER_STORAGE_BUFFER, index, Some(buffer));
        }
        let mut current = None;
        let mut used_units = 0;
        for &(first, count, at) in runs {
            let Some(Some(Ok(program))) = self.programs.get(at) else { continue };
            if current != Some(at) {
                gl.use_program(Some(program.id));
                gl.bind_buffer_base(glow::UNIFORM_BUFFER, 1, program.pipeline);
                for (unit, (location, given, sampler)) in program.units.iter().enumerate() {
                    let unit = FIRST_UNIT + unit as u32;
                    gl.active_texture(glow::TEXTURE0 + unit);
                    let (target, texture) = match given {
                        Given::Material(key) => (glow::TEXTURE_2D, self.textures.get(key).copied()),
                        Given::Noise => (glow::TEXTURE_2D, shared.noise.or(Some(self.white))),
                        Given::Ggx => (glow::TEXTURE_2D, self.ggx.or(Some(self.white))),
                        Given::SpecularCube => (glow::TEXTURE_CUBE_MAP, shared.specular.or(Some(self.white_cube))),
                        Given::DiffuseCube => (glow::TEXTURE_CUBE_MAP, shared.diffuse.or(Some(self.white_cube))),
                        Given::ShadowAtlas => (glow::TEXTURE_2D, Some(shared.shadow)),
                        Given::Depth => (glow::TEXTURE_2D, Some(shared.depth)),
                        Given::Lookup => (glow::TEXTURE_2D, self.lookup.map(|(t, _)| t)),
                        Given::Black => (glow::TEXTURE_2D, Some(self.black)),
                        Given::White | Given::Unset => (glow::TEXTURE_2D, Some(self.white)),
                    };
                    gl.bind_texture(target, texture);
                    gl.bind_sampler(unit, sampler.as_ref().and_then(|s| self.samplers.get(s)).copied());
                    gl.uniform_1_i32(Some(location), unit as i32);
                }
                used_units = used_units.max(program.units.len());
                current = Some(at);
            }
            gl.draw_elements(glow::TRIANGLES, count as i32, glow::UNSIGNED_INT, (first * 4) as i32);
        }
        for unit in FIRST_UNIT..FIRST_UNIT + used_units as u32 {
            gl.active_texture(glow::TEXTURE0 + unit);
            gl.bind_sampler(unit, None);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.bind_texture(glow::TEXTURE_CUBE_MAP, None);
        }
        gl.active_texture(glow::TEXTURE0);
        for index in 0..3 {
            gl.bind_buffer_base(glow::UNIFORM_BUFFER, index, None);
        }
        for index in [0, 1, 2, 4] {
            gl.bind_buffer_base(glow::SHADER_STORAGE_BUFFER, index, None);
        }
    }
}

unsafe fn upload_halves(gl: &glow::Context, texture: &HalfTexture) -> Result<glow::Texture, String> {
    let id = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(id));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 2);
    let (internal, format) = match texture.channels {
        1 => (glow::R16F, glow::RED),
        2 => (glow::RG16F, glow::RG),
        _ => (glow::RGBA16F, glow::RGBA),
    };
    let bytes: Vec<u8> = texture.halves.iter().flat_map(|h| h.to_le_bytes()).collect();
    gl.tex_image_2d(glow::TEXTURE_2D, 0, internal as i32, texture.size[0] as i32, texture.size[1] as i32, 0, format, glow::HALF_FLOAT, Some(&bytes));
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(id)
}

/// Floats a vertex in the buffer of what the game's vertex stages read beside the position and first UV: normal, tangent, second UV and colour.
pub(super) const GAME_VERTEX: usize = 14;

/// The game's vertex data of a mesh as the buffer lays it out, with each vertex's group id apart since it is read as an integer.
pub(super) fn vertex_data(game: &[super::GameVertex]) -> (Vec<f32>, Vec<u32>) {
    let mut floats = Vec::with_capacity(game.len() * GAME_VERTEX);
    for g in game {
        floats.extend_from_slice(&g.normal);
        floats.extend_from_slice(&g.tangent);
        floats.extend_from_slice(&g.uv2);
        floats.extend_from_slice(&g.colour);
    }
    (floats, game.iter().map(|g| g.group).collect())
}

/// The textures a set of pipelines' constants name, each once.
pub fn texture_paths(params: &[Vec<Param>]) -> Vec<String> {
    let mut seen = HashSet::new();
    params
        .iter()
        .flatten()
        .filter_map(|p| match &p.held {
            Held::Texture { path: Some(path), .. } => Some(path.clone()),
            _ => None,
        })
        .filter(|p| seen.insert(p.to_ascii_lowercase()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader::cache::Field;

    #[test]
    fn a_whole_number_field_is_not_given_a_floats_bits() {
        let field = |name: &str, offset, integer| Field { name: name.to_string(), offset, size: 4, stride: None, fields: Vec::new(), integer, used: true };
        let block = Block { name: "cpipeline_cb".to_string(), binding: 1, size: 8, fields: vec![field("steps", 0, true), field("offset", 4, false)] };
        let mut filler = Filler::new(&block, 8);
        filler.floats("steps", &[2.0]);
        filler.floats("offset", &[2.0]);
        assert_eq!(filler.bytes[..4], 2i32.to_le_bytes());
        assert_eq!(filler.bytes[4..], 2.0f32.to_le_bytes());
    }
}
