//! The preview drawn by the graphics card inside egui's OpenGL painter, with the software picture's camera, lights and materials.

use super::{Camera, ColourTable, CubeMap, Lighting, Material, MeshData, MeshTexture};
use crate::ui::effects::look::{Bend, Blend, Look, MAX_LAYERS, MAX_TEXTURES};
use crate::ui::effects::sim::{Light, INSTANCE, VERTEX};
use crate::ui::effects::ParticleMesh;
use crate::ui::material_viewer::SurfaceMap;
use eframe::egui::{self, Color32, Rect};
use eframe::glow::{self, HasContext};
use std::sync::{Arc, Mutex};

const SHADOW_SIZE: i32 = 2048;
const KEEP_MESHES: usize = 8;
const KEEP_MATERIALS: usize = 128;
/// Floats per vertex in the buffer that moves with the pose: position, normal, tangent.
const MOVING: usize = 10;

/// One run of triangles drawn with one material.
pub(super) struct Draw {
    pub first: usize,
    pub count: usize,
    pub material: Option<Arc<Material>>,
    pub tint: [f32; 3],
    pub darkest: f32,
    pub hidden: bool,
    /// The game pipeline that draws it, by its place in the area's `GameShading`.
    pub game: Option<usize>,
    /// Whether the game lets it cast no shadow.
    pub shadowless: bool,
}

/// A run of effect triangles drawn in one look, with the texture each of its layers samples.
pub(super) struct EffectDraw {
    pub first: usize,
    pub count: usize,
    /// The particle model each instance in the run is drawn as, or `None` for a run of card vertices.
    pub model: Option<usize>,
    pub blend: Blend,
    pub light: Light,
    pub look: Look,
    pub cells: [f32; 2],
    pub textures: Vec<Option<Arc<Material>>>,
}

/// The effects for one picture: cards as `effects::sim::VERTEX` floats a vertex, model particles as `INSTANCE` floats each.
pub(super) struct EffectScene {
    pub vertices: Vec<f32>,
    pub instances: Vec<f32>,
    pub models: Arc<[ParticleMesh]>,
    pub draws: Vec<EffectDraw>,
    pub time: f32,
}

/// What one picture is drawn from, borrowed from the preview.
pub(super) struct View<'a> {
    pub mesh: &'a MeshData,
    pub positions: &'a [[f32; 3]],
    pub normals: &'a [[f32; 3]],
    pub tangents: &'a [[f32; 4]],
    pub pose: u64,
    pub draws: Vec<Draw>,
    pub cam: &'a Camera,
    pub rect: Rect,
    pub lit: bool,
    pub cull: bool,
    pub wireframe: bool,
    pub dark: bool,
    pub key: [f32; 3],
    pub fill: [f32; 3],
    pub up: [f32; 3],
    pub flat_light: [f32; 3],
    pub centre: [f32; 3],
    /// The point the camera turns about.
    pub target: [f32; 3],
    pub radius: f32,
    /// How far from the centre the shadow has to reach.
    pub reach: f32,
    pub z_up: bool,
    pub floor: f32,
    pub step: f32,
    pub line: Color32,
    pub effects: Option<EffectScene>,
    pub lighting: Option<Arc<Lighting>>,
    /// Seconds since the app started, for the water's ripples.
    pub time: f32,
    /// The bone matrices the mesh's rig bends through this frame.
    pub palette: Option<&'a [f32]>,
}

/// The same, owned, for the paint callback to carry.
struct Scene {
    mesh: u64,
    geometry: Option<Arc<Geometry>>,
    pose: u64,
    moving: Option<Arc<Vec<f32>>>,
    draws: Vec<Draw>,
    clip: [f32; 16],
    /// The camera as the game's view and projection transforms, depth running 0 to 1.
    view: [[f32; 4]; 4],
    projection: [[f32; 4]; 4],
    depth_range: [f32; 2],
    light_clip: [f32; 16],
    eye: [f32; 3],
    key: [f32; 3],
    fill: [f32; 3],
    up: [f32; 3],
    flat_light: [f32; 3],
    reach: f32,
    lit: bool,
    cull: bool,
    wireframe: bool,
    dark: bool,
    ground: Ground,
    effects: Option<EffectScene>,
    lighting: Option<Arc<Lighting>>,
    time: f32,
    palette: Option<Arc<Vec<f32>>>,
}

struct Geometry {
    vertices: usize,
    uvs: Vec<f32>,
    /// What the game's vertex stages read beside the position and first UV, and each vertex's group id.
    game: Option<(Vec<f32>, Vec<u32>)>,
    indices: Vec<u32>,
    rig: Option<Arc<super::Rig>>,
}

/// The floor as an endless plane that each pixel's ray meets, so its horizon is a straight line.
struct Ground {
    eye: [f32; 3],
    /// The ray through the middle of the picture, and how it turns out to the right and top edges.
    ray: [f32; 3],
    across: [f32; 3],
    rise: [f32; 3],
    axis: i32,
    level: f32,
    step: f32,
    line: [f32; 3],
    shaded: bool,
}

struct GpuMesh {
    serial: u64,
    vao: glow::VertexArray,
    buffers: [glow::Buffer; 3],
    vertices: usize,
    pose: Option<u64>,
    rig: Option<GpuRig>,
    /// The mesh as the game's vertex stages read it, sharing its positions, UVs and indices.
    game: Option<(glow::VertexArray, [glow::Buffer; 2])>,
}

/// A mesh's moving vertices on the card: the first of them, their bind pose and their bones, which the vertex shaders read by vertex number.
struct GpuRig {
    from: usize,
    bind: glow::Texture,
    skin: glow::Texture,
}

struct GpuMaterial {
    colour: Option<glow::Texture>,
    surface: Option<glow::Texture>,
    kind: i32,
    /// The alpha its colour texture cuts holes below, 0 for none.
    cut: f32,
    glow_texture: Option<glow::Texture>,
    glow_mask: Option<glow::Texture>,
    glow_colour: [f32; 3],
    water: bool,
}

/// An area's cubemaps on the card, diffuse then specular, with the specular one's width and level count.
struct GpuSky {
    source: Arc<Lighting>,
    diffuse: Option<glow::Texture>,
    specular: Option<glow::Texture>,
    colour_table: Option<glow::Texture>,
    noise: Option<glow::Texture>,
    /// The fog's texture and the ground's height map.
    fog: Option<[glow::Texture; 2]>,
    /// Two texels a light: where it stands and its radius, then its colour.
    lights: Option<(glow::Texture, i32)>,
    specular_size: f32,
    specular_levels: f32,
}

struct Program {
    id: glow::Program,
    uniforms: Vec<(&'static str, glow::UniformLocation)>,
}

impl Program {
    fn at(&self, name: &str) -> Option<&glow::UniformLocation> {
        self.uniforms.iter().find(|(n, _)| *n == name).map(|(_, at)| at)
    }
}

struct Programs {
    mesh: Program,
    water: Program,
    shadow: Program,
    ground: Program,
    backdrop: Program,
    copy: Program,
    effect: Program,
    fog: Program,
    depth_override: Program,
}

struct Targets {
    size: (i32, i32),
    msaa: glow::Framebuffer,
    msaa_buffers: [glow::Renderbuffer; 2],
    resolve: glow::Framebuffer,
    picture: glow::Texture,
    depth: glow::Texture,
    /// The opaque scene's depth with its top row first, as the game's shaders address the screen.
    turned: (glow::Framebuffer, glow::Texture),
}

/// Particle models on the card, sent once for the effects that own them, with each model's run of corners.
struct GpuModels {
    source: Arc<[ParticleMesh]>,
    vao: glow::VertexArray,
    corners: glow::Buffer,
    instances: glow::Buffer,
    ranges: Vec<(i32, i32)>,
}

/// The graphics card's side of the preview, shared by every preview through egui's memory.
#[derive(Default)]
pub(super) struct Renderer {
    programs: Option<Programs>,
    targets: Option<Targets>,
    shadow: Option<(glow::Framebuffer, glow::Texture)>,
    empty: Option<glow::VertexArray>,
    meshes: Vec<GpuMesh>,
    materials: Vec<(Arc<Material>, GpuMaterial)>,
    effect_buffer: Option<(glow::VertexArray, glow::Buffer)>,
    effect_models: Option<GpuModels>,
    effect_textures: Vec<(Arc<Material>, glow::Texture)>,
    sky: Option<GpuSky>,
    game: Option<super::game::GpuGame>,
    /// The texture bone matrices are sent in, and how many texels it holds.
    palette: Option<(glow::Texture, usize)>,
    /// Whether the frame being drawn sent bone matrices, so a rig is not bent by another frame's.
    palette_sent: bool,
    /// Whether game pipelines the last frame wanted are still to be compiled.
    game_pending: bool,
    anisotropy: Option<f32>,
    embedded: bool,
    /// Whether the picture can hold light above 1 as half floats, which every desktop OpenGL 3.3 can.
    float_picture: bool,
    failed: Option<String>,
    requested: u64,
    painted: bool,
}

fn shared(ctx: &egui::Context) -> Arc<Mutex<Renderer>> {
    ctx.data_mut(|d| d.get_temp_mut_or_insert_with(egui::Id::new("mesh_preview_gpu"), || Arc::new(Mutex::new(Renderer::default()))).clone())
}

/// Why the graphics card cannot draw the preview, once that is known.
pub(super) fn problem(ctx: &egui::Context) -> Option<String> {
    let shared = shared(ctx);
    let renderer = shared.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(failed) = &renderer.failed {
        return Some(failed.clone());
    }
    // A painter other than OpenGL never runs the callback.
    (!renderer.painted && renderer.requested > 5).then(|| "the window is not drawn with OpenGL".to_string())
}

/// Queues the picture for egui's painter; false when the graphics card cannot draw it and the caller should.
pub(super) fn draw(painter: &egui::Painter, view: View) -> bool {
    if problem(painter.ctx()).is_some() {
        return false;
    }
    let shared = shared(painter.ctx());
    let (geometry, moving) = {
        let mut renderer = shared.lock().unwrap_or_else(|e| e.into_inner());
        renderer.requested += 1;
        if renderer.game_pending {
            painter.ctx().request_repaint();
        }
        let known = renderer.meshes.iter().find(|m| m.serial == view.mesh.serial).map(|m| m.pose);
        let geometry = known.is_none().then(|| {
            let uvs = view.mesh.uvs.iter().flatten().copied().collect();
            let game = (view.mesh.game.len() == view.mesh.positions.len()).then(|| super::game::vertex_data(&view.mesh.game));
            Arc::new(Geometry { vertices: view.mesh.positions.len(), uvs, game, indices: view.mesh.indices.clone(), rig: view.mesh.rig.clone() })
        });
        let moving = (known.flatten() != Some(view.pose)).then(|| {
            let mut data = Vec::with_capacity(view.positions.len() * MOVING);
            for ((p, n), t) in view.positions.iter().zip(view.normals).zip(view.tangents) {
                data.extend_from_slice(p);
                data.extend_from_slice(n);
                data.extend_from_slice(t);
            }
            Arc::new(data)
        });
        (geometry, moving)
    };
    let cam = view.cam;
    let (half_w, half_h) = (view.rect.width() * 0.5, view.rect.height() * 0.5);
    let pan = cam.center - view.rect.center();
    let ground = Ground {
        eye: cam.eye,
        ray: [0, 1, 2].map(|i| cam.fwd[i] + (cam.up[i] * pan.y - cam.right[i] * pan.x) / cam.focal),
        across: cam.right.map(|axis| axis * half_w / cam.focal),
        rise: cam.up.map(|axis| axis * half_h / cam.focal),
        axis: if view.z_up { 2 } else { 1 },
        level: view.floor,
        step: view.step,
        line: [view.line.r(), view.line.g(), view.line.b()].map(|channel| channel as f32 / 255.0),
        shaded: if view.z_up { cam.eye[2] < view.floor } else { cam.eye[1] > view.floor },
    };
    let scene = Scene {
        mesh: view.mesh.serial,
        geometry,
        pose: view.pose,
        moving,
        draws: view.draws,
        clip: clip_matrix(cam, view.rect, view.target, view.radius),
        view: game_view(cam),
        projection: game_projection(cam, view.rect, view.target, view.radius),
        depth_range: depth_range(cam, view.target, view.radius),
        light_clip: light_matrix(view.key, view.centre, view.reach),
        eye: cam.eye,
        key: view.key,
        fill: view.fill,
        up: view.up,
        flat_light: view.flat_light,
        reach: view.reach,
        lit: view.lit,
        cull: view.cull,
        wireframe: view.wireframe,
        dark: view.dark,
        ground,
        effects: view.effects,
        lighting: view.lighting,
        time: view.time,
        palette: view.palette.map(|p| Arc::new(p.to_vec())),
    };
    let callback = eframe::egui_glow::CallbackFn::new(move |info, painter| {
        let mut renderer = shared.lock().unwrap_or_else(|e| e.into_inner());
        renderer.paint(painter, &info, &scene);
    });
    painter.add(egui::PaintCallback { rect: view.rect, callback: Arc::new(callback) });
    true
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Rows acting on a point, laid out column by column as OpenGL reads them.
fn columns(rows: [[f32; 4]; 4]) -> [f32; 16] {
    std::array::from_fn(|i| rows[i % 4][i / 4])
}

fn row(axis: [f32; 3], scale: f32, origin: [f32; 3], shift: f32) -> [f32; 4] {
    let axis = axis.map(|a| a * scale);
    [axis[0], axis[1], axis[2], shift - dot(axis, origin)]
}

fn depth_range(cam: &Camera, centre: [f32; 3], radius: f32) -> [f32; 2] {
    let to_centre = [0, 1, 2].map(|i| centre[i] - cam.eye[i]);
    let dist = dot(to_centre, to_centre).sqrt();
    let near = (dist * 0.01).max(radius * 0.001).max(1e-4);
    let far = dist + radius * 600.0;
    [near, far]
}

/// Places points where the software picture's camera puts them, with depth spread from beside the camera out past the floor's far edge.
fn clip_matrix(cam: &Camera, rect: Rect, centre: [f32; 3], radius: f32) -> [f32; 16] {
    let (half_w, half_h) = (rect.width() * 0.5, rect.height() * 0.5);
    let pan = cam.center - rect.center();
    let [near, far] = depth_range(cam, centre, radius);
    let (a, b) = ((far + near) / (far - near), -2.0 * far * near / (far - near));
    let mix = |axis: [f32; 3], scale: f32, lean: f32| [0, 1, 2].map(|i| axis[i] * scale + cam.fwd[i] * lean);
    columns([
        row(mix(cam.right, cam.focal / half_w, pan.x / half_w), 1.0, cam.eye, 0.0),
        row(mix(cam.up, cam.focal / half_h, -pan.y / half_h), 1.0, cam.eye, 0.0),
        row(cam.fwd, a, cam.eye, b),
        row(cam.fwd, 1.0, cam.eye, 0.0),
    ])
}

/// The camera's rows as the game's view transform: right, up and forward, each through the eye.
fn game_view(cam: &Camera) -> [[f32; 4]; 4] {
    [row(cam.right, 1.0, cam.eye, 0.0), row(cam.up, 1.0, cam.eye, 0.0), row(cam.fwd, 1.0, cam.eye, 0.0), [0.0, 0.0, 0.0, 1.0]]
}

/// The projection `clip_matrix` makes, its depth running 0 to 1 as the game's does.
fn game_projection(cam: &Camera, rect: Rect, centre: [f32; 3], radius: f32) -> [[f32; 4]; 4] {
    let (half_w, half_h) = (rect.width() * 0.5, rect.height() * 0.5);
    let pan = cam.center - rect.center();
    let [near, far] = depth_range(cam, centre, radius);
    [
        [cam.focal / half_w, 0.0, pan.x / half_w, 0.0],
        [0.0, cam.focal / half_h, -pan.y / half_h, 0.0],
        [0.0, 0.0, far / (far - near), -far * near / (far - near)],
        [0.0, 0.0, 1.0, 0.0],
    ]
}

/// Looks along the key light at a square around the model, nearer the light reading as less deep.
fn light_matrix(toward: [f32; 3], centre: [f32; 3], reach: f32) -> [f32; 16] {
    let hint = if toward[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
    let right = super::norm(super::cross(hint, toward));
    let up = super::cross(toward, right);
    let (extent, depth) = (reach * 1.6, reach * 4.0);
    columns([row(right, 1.0 / extent, centre, 0.0), row(up, 1.0 / extent, centre, 0.0), row(toward, -1.0 / depth, centre, 0.0), [0.0, 0.0, 0.0, 1.0]])
}

fn floats(data: &[f32]) -> &[u8] {
    // A float has no padding, so its bytes are all initialised.
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), std::mem::size_of_val(data)) }
}

fn words(data: &[u32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), std::mem::size_of_val(data)) }
}

const RIG: &str = r#"
uniform int u_rig_from;
uniform highp sampler2D u_rig_bind;
uniform highp usampler2D u_rig_skin;
uniform highp sampler2D u_palette;
ivec2 rig_at(int i) { return ivec2(i % 2048, i / 2048); }
// A moving vertex is drawn from its bind pose through its copy's bones; a vertex with no weight follows its first bone, as the software picture does.
bool bend(inout vec3 pos, inout vec3 normal, inout vec4 tangent) {
    if (u_rig_from < 0 || gl_VertexID < u_rig_from) return false;
    int v = gl_VertexID - u_rig_from;
    uvec4 s = texelFetch(u_rig_skin, rig_at(v), 0);
    int base = int(s.x & 0x7fffffffu);
    uvec4 bones = uvec4(s.y & 0xffffu, s.y >> 16, s.z & 0xffffu, s.z >> 16);
    vec4 weights = vec4(float(s.w & 0xffu), float((s.w >> 8) & 0xffu), float((s.w >> 16) & 0xffu), float((s.w >> 24) & 0xffu));
    float total = weights.x + weights.y + weights.z + weights.w;
    if (total <= 0.0) weights = vec4(1.0, 0.0, 0.0, 0.0); else weights /= total;
    vec4 r0 = vec4(0.0), r1 = vec4(0.0), r2 = vec4(0.0);
    for (int k = 0; k < 4; k++) {
        if (weights[k] <= 0.0) continue;
        int m = (base + int(bones[k])) * 3;
        r0 += weights[k] * texelFetch(u_palette, rig_at(m), 0);
        r1 += weights[k] * texelFetch(u_palette, rig_at(m + 1), 0);
        r2 += weights[k] * texelFetch(u_palette, rig_at(m + 2), 0);
    }
    vec4 p = texelFetch(u_rig_bind, rig_at(v * 3), 0);
    vec3 n = texelFetch(u_rig_bind, rig_at(v * 3 + 1), 0).xyz;
    vec4 t = texelFetch(u_rig_bind, rig_at(v * 3 + 2), 0);
    vec4 p1 = vec4(p.xyz, 1.0);
    pos = vec3(dot(r0, p1), dot(r1, p1), dot(r2, p1));
    mat3 turn = mat3(r0.x, r1.x, r2.x, r0.y, r1.y, r2.y, r0.z, r1.z, r2.z);
    bool flipped = determinant(turn) < 0.0;
    vec3 tn = turn * n;
    normal = dot(n, n) > 0.0 && dot(tn, tn) > 1e-12 ? normalize(tn) : vec3(0.0);
    vec3 tt = turn * t.xyz;
    tangent = t.w != 0.0 && dot(tt, tt) > 1e-12 ? vec4(normalize(tt), flipped ? -t.w : t.w) : vec4(0.0);
    return true;
}
"#;

const MESH_VERTEX: &str = r#"
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in vec4 a_tangent;
layout(location = 3) in vec2 a_uv;
uniform mat4 u_clip;
out vec3 v_world;
out vec3 v_normal;
out vec4 v_tangent;
out vec2 v_uv;
void main() {
    vec3 pos = a_pos;
    vec3 normal = a_normal;
    vec4 tangent = a_tangent;
    bend(pos, normal, tangent);
    v_world = pos;
    v_normal = normal;
    v_tangent = tangent;
    v_uv = a_uv;
    gl_Position = u_clip * vec4(pos, 1.0);
}
"#;

const SHADOW_LOOKUP: &str = r#"
uniform highp sampler2DShadow u_shadow;
uniform mat4 u_light_clip;
uniform int u_lit;
float light_reaching(vec3 p) {
    vec3 s = (u_light_clip * vec4(p, 1.0)).xyz * 0.5 + 0.5;
    if (s.x <= 0.0 || s.y <= 0.0 || s.x >= 1.0 || s.y >= 1.0 || s.z >= 1.0) return 1.0;
    vec2 cell = 1.25 / vec2(textureSize(u_shadow, 0));
    float sum = 0.0;
    for (int y = -1; y <= 1; y++) {
        for (int x = -1; x <= 1; x++) {
            sum += textureLod(u_shadow, vec3(s.xy + vec2(float(x), float(y)) * cell, s.z - 0.0006), 0.0);
        }
    }
    return sum / 9.0;
}

// The game's SmoothStep node: a power curve through the centre, steeper as steepness nears 1.
float smooth_step(float x, float centre, float steepness) {
    float c = max(centre, 1e-4);
    float power = clamp(2.0 / max(1e-3, 1.0 - steepness) - 1.0, -1e5, 1e5);
    float high = c < 1.0 ? clamp((1.0 - max(c, x)) / (1.0 - c), 0.0, 1.0) : 1.0;
    float y = 1.0 - c - pow(high, power) * (1.0 - c) + pow(clamp(min(c, x) / c, 0.0, 1.0), power) * c;
    return isnan(y) ? c : clamp(y, 0.0, 1.0);
}

uniform sampler2D u_cloud_noise;
uniform vec4 u_clouds;
uniform vec3 u_cloud_drift;
uniform vec3 u_sun_travel;
uniform int u_sun_shadows;

// The game's cloud shadow (GetCloudsIntensity), with no player near to thin it: the noise texture's alpha 1000 units up toward the sun, the clouds having drifted u_cloud_drift.z along their way.
float under_clouds(vec3 p) {
    if (u_clouds.x <= 0.0) return 1.0;
    vec3 across = vec3(u_cloud_drift.xy, 0.0);
    vec3 side = vec3(-across.y, across.x, 0.0);
    vec3 above = p - u_sun_travel / u_sun_travel.z * 1000.0;
    vec2 at = vec2(dot(across, above), dot(side, above));
    float noise = clamp(textureLod(u_cloud_noise, (at + vec2(u_cloud_drift.z, 0.0)) * u_clouds.w, 0.0).a, 0.0, 1.0);
    return mix(1.0, smooth_step(noise, u_clouds.y, u_clouds.z), u_clouds.x);
}

// How much of an area's sun reaches a point: its shadow and the clouds' only while the area casts them.
float sun_reaching(vec3 p) {
    return u_sun_shadows == 1 ? light_reaching(p) * under_clouds(p) : 1.0;
}
"#;

/// The game's own light model, shared by the mesh, the water and the effects.
const GAME_LIGHT: &str = r#"
uniform sampler2D u_lights;
uniform int u_light_count;
// The game's GGX light, with pi left in the light's colour as the game leaves it.
vec3 ggx(vec3 l, vec3 n, vec3 v, float gloss, vec3 spec) {
    float rough = clamp(1.0 - gloss, 0.0, 1.0);
    float alpha = max(rough * rough, 2e-3);
    float alpha2 = alpha * alpha;
    vec3 h = normalize(v + l);
    float nh = clamp(dot(n, h), 0.0, 1.0);
    float nl = clamp(dot(l, n), 0.0, 1.0);
    float nv = clamp(dot(v, n), 0.0, 1.0);
    float vh = clamp(dot(v, h), 0.0, 1.0);
    float d = alpha2 / pow((alpha2 - 1.0) * nh * nh + 1.0, 2.0);
    float k = alpha * 0.5;
    float g = 1.0 / ((nv * (1.0 - k) + k) * (nl * (1.0 - k) + k));
    vec3 f = mix(vec3(exp2((-5.55473 * vh - 6.98316) * vh)), vec3(1.0), spec);
    return d * f * g * nl / 4.0;
}

// Karis's fit to the split-sum table the game looks its sky reflection up in: a scale and a bias on the specular colour.
vec2 sky_brdf(float rough, float nv) {
    vec4 r = rough * vec4(-1.0, -0.0275, -0.572, 0.022) + vec4(1.0, 0.0425, 1.04, -0.04);
    float a = min(r.x * r.x, exp2(-9.28 * nv)) * r.x + r.y;
    return vec2(-1.04, 1.04) * a + r.zw;
}

// PoE 2's point light (ComputePointLightParamsNew) on shadow channel 0: cut off where a light of its colour fades, so brighter lights reach farther.
vec3 point_light(int i, vec3 p, out vec3 l) {
    vec4 place = texelFetch(u_lights, ivec2(i * 2, 0), 0);
    vec3 colour = texelFetch(u_lights, ivec2(i * 2 + 1, 0), 0).rgb;
    vec3 to_light = place.xyz - p;
    float d = length(to_light);
    l = to_light / max(d, 1e-3);
    float cutoff = place.w * sqrt(dot(abs(colour), vec3(1.0)) * 2.0);
    if (d >= cutoff) return vec3(0.0);
    float cut = clamp(1.0 - pow(d / cutoff, 4.0), 0.0, 1.0);
    float spread = d * 7.0710678 / place.w + 1.0;
    return colour * min(10.0, 10.0 * cut * cut / (spread * spread));
}

// Glow runs far above what a pixel shows, so it is brought down as a whole rather than each channel clipping to white.
vec3 keep_hue(vec3 c) {
    float peak = max(max(c.r, c.g), c.b);
    return peak > 0.8 ? c * (0.8 + 0.2 * (1.0 - exp((0.8 - peak) / 0.2))) / peak : c;
}

"#;

const MESH_FRAGMENT: &str = r#"
in vec3 v_world;
in vec3 v_normal;
in vec4 v_tangent;
in vec2 v_uv;
uniform sampler2D u_colour;
uniform sampler2D u_surface;
uniform int u_has_colour;
uniform float u_cut;
uniform int u_surface_kind;
uniform sampler2D u_glow;
uniform sampler2D u_glow_mask;
uniform int u_glow_kind;
uniform vec3 u_glow_colour;
uniform vec3 u_tint;
uniform float u_darkest;
uniform vec3 u_eye;
uniform vec3 u_key;
uniform vec3 u_fill;
uniform vec3 u_up;
uniform vec3 u_flat_light;
uniform float u_reach;
uniform int u_wire;
uniform vec4 u_wire_colour;
uniform int u_env;
uniform vec3 u_sun;
uniform float u_sky;
uniform mat3 u_cube_turn;
uniform samplerCube u_diffuse_cube;
uniform samplerCube u_specular_cube;
uniform int u_has_sky;
uniform float u_specular_size;
uniform float u_specular_levels;
uniform float u_sky_per_light;
out vec4 o_colour;

vec3 shoulder(vec3 c) {
    return min(c, 0.8) + 0.2 * (1.0 - exp(-max(c - 0.8, 0.0) / 0.2));
}

vec3 glow_light() {
    vec3 light = texture(u_glow, v_uv).rgb * u_glow_colour;
    return u_glow_kind == 2 ? light * texture(u_glow_mask, v_uv).r : light;
}

void main() {
    if (u_wire == 1) {
        o_colour = vec4(pow(u_wire_colour.rgb, vec3(2.2)), u_wire_colour.a);
        return;
    }
    vec3 dx = dFdx(v_world);
    vec3 dy = dFdy(v_world);
    vec2 uvx = dFdx(v_uv);
    vec2 uvy = dFdy(v_uv);
    vec4 texel = u_has_colour == 1 ? texture(u_colour, v_uv) : vec4(1.0);
    if (texel.a + 0.001 < u_cut) discard;
    // Winding does not say which side is out, so the face is taken to look at the camera.
    vec3 face = normalize(cross(dx, dy));
    vec3 to_eye = u_eye - v_world;
    if (dot(face, to_eye) < 0.0) face = -face;
    vec3 n = v_normal;
    float len = length(n);
    if (len < 0.01) {
        n = face;
    } else {
        n /= len;
        float agree = dot(n, face);
        n = agree < -0.2 ? -n : (agree <= 0.2 ? face : n);
    }
    if (u_lit == 0) {
        float shade = u_darkest + (1.0 - u_darkest) * (dot(n, u_flat_light) * 0.5 + 0.5);
        vec3 shown = pow(max(pow(texel.rgb, vec3(1.0 / 2.2)) * u_tint * shade, vec3(0.0)), vec3(2.2));
        if (u_glow_kind != 0) shown += glow_light();
        o_colour = vec4(shown, 1.0);
        return;
    }
    vec3 normal = n;
    float occlusion = 1.0;
    float game_gloss = 0.25;
    float specular = 0.04;
    if (u_surface_kind != 0) {
        vec4 m = texture(u_surface, v_uv);
        vec2 xy;
        if (u_surface_kind == 1 || u_surface_kind == 3) {
            xy = m.rg * 2.0 - 1.0;
            occlusion = m.b;
            game_gloss = u_surface_kind == 3 ? (1.0 - m.a) : m.a;
        } else {
            xy = vec2(m.a, m.g) * 2.0 - 1.0;
            game_gloss = m.r * 0.65;
            specular = 0.04 + 0.08 * m.r;
        }
        vec3 t = v_tangent.xyz;
        float handed = v_tangent.w;
        if (abs(handed) < 0.5) {
            // No tangent of its own: the one the texture's layout over the surface gives.
            float spread = uvx.x * uvy.y - uvy.x * uvx.y;
            t = abs(spread) > 1e-12 ? (dx * uvy.y - dy * uvx.y) / spread : vec3(0.0);
            vec3 down = abs(spread) > 1e-12 ? (dy * uvx.x - dx * uvy.x) / spread : vec3(0.0);
            handed = dot(cross(face, t), down) < 0.0 ? -1.0 : 1.0;
        }
        vec3 along = t - n * dot(t, n);
        if (dot(along, along) > 1e-12 * max(dot(t, t), 1e-12)) {
            along = normalize(along);
            vec3 down = cross(n, along) * sign(handed);
            float rise = sqrt(max(1.0 - dot(xy, xy), 0.0));
            normal = normalize(along * xy.x + down * xy.y + n * rise);
        }
    }
    vec3 view = normalize(to_eye);
    if (u_env == 1) {
        vec3 albedo = texel.rgb * u_tint;
        float facing = max(dot(normal, u_key), 0.0);
        vec3 sun = u_sun * sun_reaching(v_world + face * u_reach * 0.008);
        vec3 c = albedo * sun * facing + ggx(u_key, normal, view, game_gloss, vec3(specular)) * sun;
        // Every light that reaches the surface counts toward how brightly the sky lights it, whichever way it faces.
        vec3 total = sun;
        for (int i = 0; i < u_light_count; i++) {
            vec3 l;
            vec3 intensity = point_light(i, v_world, l);
            total += intensity;
            float nl = max(dot(normal, l), 0.0);
            if (nl <= 0.0) continue;
            c += (albedo * nl + ggx(l, normal, view, game_gloss, vec3(specular))) * intensity;
        }
        vec3 sky = u_sky + total * u_sky_per_light;
        if ((u_has_sky & 1) != 0) c += textureLod(u_diffuse_cube, u_cube_turn * normal, 0.0).rgb * sky * albedo * occlusion;
        if ((u_has_sky & 2) != 0) {
            float rough = clamp(1.0 - game_gloss, 0.0, 1.0);
            float level = clamp(log2(max(u_specular_size * rough * rough / 1.5707963, 1e-6)), 0.0, u_specular_levels - 1.0);
            vec2 brdf = sky_brdf(rough, max(dot(normal, view), 0.0));
            c += textureLod(u_specular_cube, u_cube_turn * reflect(-view, normal), level).rgb * (specular * brdf.x + brdf.y) * sky * occlusion;
        }
        if (u_glow_kind != 0) c += glow_light();
        o_colour = vec4(max(c, vec3(0.0)), 1.0);
        return;
    }
    vec3 albedo = texel.rgb * u_tint;
    float direct = max(dot(normal, u_key), 0.0);
    float reach = direct > 0.0 ? light_reaching(v_world + face * u_reach * 0.008) : 0.0;
    float sky = dot(normal, u_up) * 0.5 + 0.5;
    vec3 key_light = vec3(1.0, 0.97, 0.92) * (1.7 * reach);
    vec3 fill_light = vec3(0.37, 0.40, 0.45);
    vec3 ambient = mix(vec3(0.17, 0.16, 0.15), vec3(0.44, 0.47, 0.52), sky) * occlusion;
    vec3 diffuse = albedo * (key_light * direct + fill_light * max(dot(normal, u_fill), 0.0) + ambient);
    vec3 spec = ggx(u_key, normal, view, game_gloss, vec3(specular)) * key_light
              + ggx(u_fill, normal, view, game_gloss, vec3(specular)) * fill_light;
    float rough = clamp(1.0 - game_gloss, 0.0, 1.0);
    vec2 brdf = sky_brdf(rough, max(dot(normal, view), 0.0));
    float refl_sky = dot(reflect(-view, normal), u_up) * 0.5 + 0.5;
    vec3 env_refl = mix(vec3(0.14, 0.14, 0.15), vec3(0.46, 0.50, 0.56), refl_sky);
    spec += env_refl * (specular * brdf.x + brdf.y) * occlusion;
    vec3 c = shoulder(diffuse + spec);
    if (u_glow_kind != 0) c += glow_light();
    o_colour = vec4(max(c, vec3(0.0)), 1.0);
}
"#;

const WATER_FRAGMENT: &str = r#"
in vec3 v_world;
in vec3 v_normal;
in vec4 v_tangent;
in vec2 v_uv;
uniform sampler2D u_surface;
uniform int u_surface_kind;
uniform sampler2D u_picture;
uniform sampler2D u_depth;
uniform vec2 u_depth_range;
uniform vec2 u_screen;
uniform vec3 u_eye;
uniform vec3 u_key;
uniform vec3 u_up;
uniform float u_reach;
uniform int u_env;
uniform vec3 u_sun;
uniform float u_sky;
uniform mat3 u_cube_turn;
uniform samplerCube u_diffuse_cube;
uniform samplerCube u_specular_cube;
uniform int u_has_sky;
uniform vec4 u_water;
uniform float u_reflectiveness;
uniform float u_time;
out vec4 o_colour;

float view_depth(float d) {
    float near = u_depth_range.x;
    float far = u_depth_range.y;
    return 2.0 * near * far / ((far + near) - (d * 2.0 - 1.0) * (far - near));
}

// Two layers of the water's normal map drifting across each other, as slopes along the surface.
vec2 ripples(vec2 at) {
    if (u_surface_kind == 0) {
        // Non-axis-aligned multi-frequency waves avoid grid/polka-dot artifacts on large water planes.
        vec2 p = at * 3.2;
        vec2 g = vec2(0.0);
        vec2 d0 = vec2(0.86, 0.51);
        vec2 d1 = vec2(-0.42, 0.91);
        vec2 d2 = vec2(0.28, -0.96);
        vec2 d3 = vec2(-0.93, -0.37);
        vec2 d4 = vec2(0.67, -0.74);
        g += d0 * cos(dot(p, d0) * 1.9 + u_time * 0.75) * 0.30;
        g += d1 * cos(dot(p, d1) * 3.1 - u_time * 0.62) * 0.24;
        g += d2 * cos(dot(p, d2) * 5.3 + u_time * 0.95) * 0.16;
        g += d3 * cos(dot(p, d3) * 8.7 - u_time * 1.15) * 0.10;
        g += d4 * cos(dot(p, d4) * 13.4 + u_time * 1.40) * 0.06;
        return g * 0.018;
    }
    vec4 a = texture(u_surface, at + u_time * vec2(0.021, 0.013));
    vec4 b = texture(u_surface, at * 1.6 + u_time * vec2(-0.017, 0.024));
    vec2 slope = u_surface_kind == 1 ? a.rg + b.rg : a.ag + b.ag;
    return (slope - 1.0) * 0.5;
}

void main() {
    vec3 to_eye = u_eye - v_world;
    float dist = length(to_eye);
    vec3 view = to_eye / dist;
    vec3 face = normalize(cross(dFdx(v_world), dFdy(v_world)));
    if (dot(face, view) < 0.0) face = -face;
    vec2 slope = ripples(v_world.xy / 350.0);
    vec3 across = normalize(cross(face, abs(face.x) < 0.9 ? vec3(1.0, 0.0, 0.0) : vec3(0.0, 1.0, 0.0)));
    vec3 n = normalize(face + across * slope.x + cross(face, across) * slope.y);
    vec2 screen = gl_FragCoord.xy / u_screen;
    float here = view_depth(gl_FragCoord.z);
    vec2 bent = screen + slope * 0.02;
    float behind = view_depth(texture(u_depth, bent).r);
    // What stands in front of the water is not seen through it.
    if (behind < here) {
        bent = screen;
        behind = view_depth(texture(u_depth, screen).r);
    }
    float travel = max(behind - here, 0.0) * dist / max(here, 1e-3);
    vec3 beneath = texture(u_picture, bent).rgb;
    float clear = exp(-travel * u_water.a);
    float facing = max(dot(n, u_key), 0.0);
    vec3 lifted = v_world + face * u_reach * 0.008;
    float reach = facing <= 0.0 ? 1.0 : u_env == 1 ? sun_reaching(lifted) : u_lit == 1 ? light_reaching(lifted) : 1.0;
    vec3 sun = (u_env == 1 ? u_sun : vec3(1.6)) * reach;
    vec3 sky_light = (u_has_sky & 1) != 0 ? textureLod(u_diffuse_cube, u_cube_turn * n, 0.0).rgb * u_sky : vec3(0.35, 0.4, 0.45);
    vec3 colour = pow(clamp(u_water.rgb, 0.0, 1.0), vec3(2.2)) * (sun * facing + sky_light);
    vec3 refracted = beneath * clear + colour * (1.0 - clear);
    float nv = max(dot(n, view), 0.0);
    float fresnel = u_reflectiveness + (1.0 - u_reflectiveness) * exp2((-5.55473 * nv - 6.98316) * nv);
    vec3 r = reflect(-view, n);
    vec3 sky = (u_has_sky & 2) != 0 ? textureLod(u_specular_cube, u_cube_turn * r, u_surface_kind == 0 ? 1.5 : 0.0).rgb * u_sky : mix(vec3(0.25, 0.27, 0.3), vec3(0.55, 0.6, 0.68), clamp(dot(r, u_up), 0.0, 1.0));
    vec3 c = mix(refracted, sky, fresnel) + ggx(u_key, n, view, 0.92, vec3(u_reflectiveness)) * sun;
    o_colour = vec4(max(c, vec3(0.0)), 1.0);
}
"#;

const SHADOW_VERTEX: &str = r#"
layout(location = 0) in vec3 a_pos;
layout(location = 3) in vec2 a_uv;
uniform mat4 u_light_clip;
out vec2 v_uv;
void main() {
    vec3 pos = a_pos;
    vec3 normal = vec3(0.0);
    vec4 tangent = vec4(0.0);
    bend(pos, normal, tangent);
    v_uv = a_uv;
    gl_Position = u_light_clip * vec4(pos, 1.0);
}
"#;

// The game's OverrideDepth: the far plane wherever the shape covers, and no colour.
const DEPTH_OVERRIDE_FRAGMENT: &str = r#"
out vec4 o_colour;
void main() {
    o_colour = vec4(0.0);
    gl_FragDepth = 1.0;
}
"#;

const SHADOW_FRAGMENT: &str = r#"
in vec2 v_uv;
uniform sampler2D u_colour;
uniform float u_cut;
void main() {
    if (u_cut > 0.0 && texture(u_colour, v_uv).a + 0.001 < u_cut) discard;
}
"#;

const GROUND_VERTEX: &str = r#"
out vec2 v_screen;
void main() {
    vec2 corners[3] = vec2[3](vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    v_screen = corners[gl_VertexID];
    gl_Position = vec4(v_screen, 0.0, 1.0);
}
"#;

const GROUND_FRAGMENT: &str = r#"
in vec2 v_screen;
uniform mat4 u_clip;
uniform vec3 u_eye;
uniform vec3 u_ray;
uniform vec3 u_across;
uniform vec3 u_rise;
uniform int u_axis;
uniform float u_level;
uniform float u_step;
uniform vec3 u_line;
out vec4 o_colour;
void main() {
    vec3 ray = u_ray + u_across * v_screen.x + u_rise * v_screen.y;
    float along = (u_level - u_eye[u_axis]) / ray[u_axis];
    vec3 world = u_eye + ray * along;
    vec2 square = (u_axis == 2 ? world.xy : world.xz) / u_step;
    // Lines a few pixels apart become the even tone they average to, so no band marks where they would shimmer.
    vec2 span = max(max(abs(dFdx(square)), abs(dFdy(square))), vec2(1e-6));
    if (!(along > 0.0)) discard;
    vec2 off = abs(square - floor(square + 0.5));
    vec2 sharp = clamp(1.0 - off / span, 0.0, 1.0);
    vec2 line = mix(sharp, vec2(0.12), smoothstep(vec2(0.12), vec2(0.35), span));
    float horizon = smoothstep(0.0, 0.05, abs(u_level - u_eye[u_axis]) / along);
    float grid = max(line.x, line.y) * 0.9 * horizon;
    float shadow = u_lit == 1 ? (1.0 - light_reaching(world)) * 0.5 : 0.0;
    vec4 clip = u_clip * vec4(world, 1.0);
    gl_FragDepth = min(clip.z / clip.w * 0.5 + 0.5, 0.99999);
    o_colour = vec4(pow(u_line, vec3(2.2)) * grid, grid) * (1.0 - shadow) + vec4(0.0, 0.0, 0.0, shadow);
}
"#;

const EFFECT_VERTEX: &str = r#"
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec2 a_uv;
layout(location = 2) in vec4 a_colour;
layout(location = 3) in vec3 a_extra;
layout(location = 4) in vec3 a_centre;
layout(location = 5) in vec3 a_axis_x;
layout(location = 6) in vec3 a_axis_y;
layout(location = 7) in vec3 a_axis_z;
layout(location = 8) in vec3 a_normal;
uniform mat4 u_clip;
uniform int u_model;
out vec2 v_uv;
out vec4 v_colour;
out vec3 v_extra;
out vec4 v_centre;
out vec3 v_world;
out vec3 v_normal;
void main() {
    v_uv = a_uv;
    v_colour = a_colour;
    v_extra = a_extra;
    v_centre = u_model == 1 ? u_clip * vec4(a_centre, 1.0) : vec4(0.0, 0.0, 0.0, 1.0);
    vec3 p = u_model == 1 ? a_centre + a_pos.x * a_axis_x + a_pos.y * a_axis_y + a_pos.z * a_axis_z : a_pos;
    v_world = p;
    v_normal = u_model == 1 ? a_normal.x * a_axis_x + a_normal.y * a_axis_y + a_normal.z * a_axis_z : vec3(0.0);
    gl_Position = u_clip * vec4(p, 1.0);
}
"#;

// Each layer is a texture, a mask from the card's coordinates, a channel built so far or a number per particle, remapped by a sampled curve and written into albedo, alpha or glow.
const EFFECT_FRAGMENT: &str = r#"
in vec2 v_uv;
in vec4 v_colour;
in vec3 v_extra;
in vec4 v_centre;
in vec3 v_world;
in vec3 v_normal;
uniform vec3 u_eye;
uniform int u_model;
uniform int u_bend;
uniform float u_bend_amount;
uniform sampler2D u_picture;
uniform sampler2D u_depth;
uniform vec2 u_depth_range;
uniform vec3 u_soft_particle;
uniform vec2 u_screen;
uniform sampler2D u_tex0;
uniform sampler2D u_tex1;
uniform sampler2D u_tex2;
uniform sampler2D u_tex3;
uniform int u_layers;
uniform vec4 u_kind[8];
uniform vec4 u_how[8];
uniform vec4 u_uv[8];
uniform vec2 u_offset[8];
uniform vec4 u_turn[8];
uniform vec2 u_cells[8];
uniform float u_remap[64];
uniform vec3 u_ramp[16];
uniform int u_ramp_mode;
uniform float u_erosion;
uniform float u_alpha_scale;
uniform int u_soft_edge;
uniform int u_blend;
uniform float u_time;
uniform vec2 u_sprite_cells;
uniform int u_luminance_alpha;
uniform vec3 u_alpha_step;
uniform int u_light;
uniform vec3 u_key;
uniform vec3 u_sun;
uniform float u_sky;
uniform float u_sky_per_light;
uniform mat3 u_cube_turn;
uniform samplerCube u_diffuse_cube;
uniform int u_has_sky;
uniform vec3 u_ambient;
out vec4 o_colour;

// What a lit particle's albedo is multiplied by, summed as the game sums its lights; an omni particle takes each light whole.
vec3 light_on(vec3 n, bool omni) {
    vec3 sun = u_sun * sun_reaching(v_world);
    vec3 total = sun;
    vec3 diffuse = sun * (omni ? 1.0 : max(dot(n, u_key), 0.0));
    for (int i = 0; i < u_light_count; i++) {
        vec3 l;
        vec3 intensity = point_light(i, v_world, l);
        total += intensity;
        diffuse += intensity * (omni ? 1.0 : max(dot(n, l), 0.0));
    }
    vec3 sky = (u_has_sky & 1) != 0 ? textureLod(u_diffuse_cube, u_cube_turn * n, 0.0).rgb * (u_sky + total * u_sky_per_light) : vec3(0.0);
    return diffuse + u_ambient + sky;
}

vec4 sample_layer(int i, vec2 uv, vec2 dx, vec2 dy) {
    if (i == 0) return textureGrad(u_tex0, uv, dx, dy);
    if (i == 1) return textureGrad(u_tex1, uv, dx, dy);
    if (i == 2) return textureGrad(u_tex2, uv, dx, dy);
    return textureGrad(u_tex3, uv, dx, dy);
}

float remap(int i, float x) {
    float p = clamp(x, 0.0, 1.0) * 7.0;
    int k = int(min(floor(p), 6.0));
    return mix(u_remap[i * 8 + k], u_remap[i * 8 + k + 1], p - float(k));
}

float apply(int op, float x, float v, float s) {
    if (op == 0) return x + v;
    if (op == 1) return x - v;
    if (op == 2) return x * v;
    if (op == 3) return v;
    if (op == 4) return max(x, v);
    if (op == 5) return min(x, v);
    if (op == 6) return clamp(x - (1.0 - v), 0.0, 1.0);
    if (op == 7) return x * smoothstep(s - 0.05, s + 0.05, v);
    return x;
}

vec3 apply3(int op, vec3 x, vec3 v, float s) {
    return vec3(apply(op, x.r, v.r, s), apply(op, x.g, v.g, s), apply(op, x.b, v.b, s));
}


// From the particle's centre on screen to this pixel, in pixels: a model knows its centre, a card finds it where its coordinates are a half.
vec2 outward() {
    if (u_model == 1) return gl_FragCoord.xy - (v_centre.xy / v_centre.w * 0.5 + 0.5) * u_screen;
    vec2 across = dFdx(v_uv), down = dFdy(v_uv);
    float spread = across.x * down.y - down.x * across.y;
    if (abs(spread) < 1e-12) return vec2(0.0);
    vec2 d = v_uv - 0.5;
    return vec2(down.y * d.x - down.x * d.y, across.x * d.y - across.y * d.x) / spread;
}

float linear_depth(float d) {
    float ndc = d * 2.0 - 1.0;
    return (2.0 * u_depth_range.x * u_depth_range.y) / max(1e-5, (u_depth_range.y + u_depth_range.x) - ndc * (u_depth_range.y - u_depth_range.x));
}

void main() {
    float seed = v_extra.y;
    float seed2 = fract(seed * 13.731 + 0.27);
    float seed3 = fract(seed * 7.129 + 0.61);
    float dot_mask = clamp(1.0 - length(v_uv - 0.5) * 2.0, 0.0, 1.0);
    vec3 albedo = vec3(1.0);
    vec3 glow = vec3(0.0);
    float alpha = u_layers == 0 && !(u_bend != 0 && u_model == 1) ? dot_mask * dot_mask : 1.0;
    vec3 normal = dot(v_normal, v_normal) > 1e-12 ? v_normal : cross(dFdx(v_world), dFdy(v_world));
    float facing = dot(normal, normal) > 1e-12 ? abs(dot(normalize(normal), normalize(u_eye - v_world))) : 1.0;
    for (int i = 0; i < 8; i++) {
        if (i >= u_layers) break;
        vec4 kind = u_kind[i];
        vec4 how = u_how[i];
        vec4 turn = u_turn[i];
        float angle = mix(turn.z, turn.w, seed2);
        vec2 uv = mat2(cos(angle), sin(angle), -sin(angle), cos(angle)) * (v_uv - 0.5) + 0.5;
        uv = uv * u_uv[i].xy + u_uv[i].zw * u_time + u_offset[i] + turn.xy * (vec2(seed, seed2) * 2.0 - 1.0);
        vec4 value;
        int shape = int(kind.y + 0.5);
        if (kind.x > 0.5) {
            vec2 cells = u_cells[i].x * u_cells[i].y > 1.0 ? u_cells[i] : u_sprite_cells;
            float count = cells.x * cells.y;
            vec2 dx = dFdx(uv), dy = dFdy(uv);
            if (count > 1.0) {
                float cell = v_extra.z >= 0.0 ? mod(v_extra.z, count) : floor(seed * count);
                uv = (fract(uv) + vec2(mod(cell, cells.x), floor(cell / cells.x))) / cells;
                dx /= cells;
                dy /= cells;
            }
            vec4 t = sample_layer(int(how.w + 0.5), uv, dx, dy);
            if (how.z > 0.5) t.rgb = pow(t.rgb, vec3(2.2));
            int channel = int(kind.z + 0.5);
            vec3 c = channel == 0 ? t.rgb : channel == 1 ? vec3(t.r) : channel == 2 ? vec3(t.g) : channel == 3 ? vec3(t.b) : channel == 4 ? vec3(t.a) : channel == 6 ? vec3(min(dot(t.rgb, vec3(1.0 / 3.0)) / max(t.a, 0.01), 1.0)) : channel == 7 ? vec3(dot(t.rgb, vec3(0.299, 0.587, 0.114))) : t.rgb * t.a;
            value = vec4(remap(i, c.r), remap(i, c.g), remap(i, c.b), t.a);
            if (channel != 0) value.a = value.r;
        } else if (shape == 8) {
            value = vec4(mix(u_remap[i * 8], u_remap[i * 8 + 1], seed3));
        } else if (shape >= 5) {
            // The particle's colour carries the albedo curve over its life, which the game applies before channels are copied.
            vec3 source = shape == 5 ? albedo * v_colour.rgb : shape == 6 ? vec3(alpha) : glow;
            value = vec4(remap(i, source.r), remap(i, source.g), remap(i, source.b), remap(i, source.r));
        } else {
            float x = shape == 1 ? v_uv.x : shape == 2 ? v_uv.y : shape == 3 ? clamp(length(v_uv - 0.5) * 2.0, 0.0, 1.0) : shape == 4 ? facing : -1.0;
            value = x < 0.0 ? vec4(dot_mask) : vec4(remap(i, x));
        }
        int target = int(kind.w + 0.5);
        int op = int(how.x + 0.5);
        if (target == 3) {
            albedo = value.rgb;
            alpha *= value.a;
        } else if (target == 1) {
            alpha = apply(op, alpha, value.r, how.y);
        } else if (target == 0) {
            albedo = apply3(op, albedo, value.rgb, how.y);
        } else if (target == 2) {
            glow = apply3(op, glow, value.rgb, how.y);
        }
    }
    if (u_luminance_alpha != 0) alpha *= clamp(dot(albedo + glow, vec3(0.299, 0.587, 0.114)), 0.0, 1.0);
    alpha = clamp(alpha, 0.0, 1.0);
    float life = v_extra.x;
    alpha = mix(alpha * min(life, 1.0), clamp(alpha - (1.0 - life), 0.0, 1.0), u_erosion);
    if (u_soft_edge != 0) alpha *= smoothstep(0.0, 0.4, 1.0 - abs(v_uv.y * 2.0 - 1.0));
    vec3 colour = albedo + glow;
    if (u_ramp_mode != 0) {
        float k = u_ramp_mode == 1 ? alpha : dot(colour, vec3(0.299, 0.587, 0.114));
        float p = clamp(k, 0.0, 1.0) * 15.0;
        int j = int(min(floor(p), 14.0));
        colour = mix(u_ramp[j], u_ramp[j + 1], p - float(j));
    } else if (u_light != 0) {
        vec3 n = u_model == 1 ? v_normal : cross(dFdx(v_world), dFdy(v_world));
        n = dot(n, n) > 1e-12 ? normalize(n) : normalize(u_eye - v_world);
        // A card's normal is turned toward the camera with the card.
        if (u_model == 0 && dot(n, u_eye - v_world) < 0.0) n = -n;
        colour = albedo * light_on(n, u_light == 1) + glow;
    }
    if (u_alpha_step.x > 0.5) alpha = smooth_step(alpha, u_alpha_step.y, u_alpha_step.z);
    colour *= v_colour.rgb;
    alpha *= clamp(v_colour.a * u_alpha_scale, 0.0, 1.0);
    if (u_soft_particle.x > 0.0) {
        float scene_d = linear_depth(texture(u_depth, gl_FragCoord.xy / u_screen).r);
        float frag_d = linear_depth(gl_FragCoord.z);
        // The game's DepthDistance measures the gap along the view ray, not along the view axis.
        float gap = length(v_world - u_eye) * (scene_d / max(frag_d, 1e-5) - 1.0);
        alpha *= smooth_step(gap / u_soft_particle.x, u_soft_particle.y, u_soft_particle.z);
    }
    if (alpha < 0.002) discard;
    if (u_bend != 0) {
        vec2 push = alpha * (u_bend == 1 ? (albedo.rg * 2.0 - 1.0) * u_bend_amount * u_screen.y * 0.03 : outward() * u_bend_amount * 0.002);
        // A different start per pixel turns the steps between taps into fine grain.
        float start = fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))));
        vec3 seen = vec3(0.0);
        for (int k = 0; k < 12; k++) {
            float along = u_bend == 1 ? 0.85 + 0.025 * (float(k) + start) / 2.0 : (float(k) + start) / 12.0;
            seen += texture(u_picture, (gl_FragCoord.xy + push * along) / u_screen).rgb;
        }
        o_colour = vec4(seen / 12.0, clamp(alpha, 0.0, 1.0));
        return;
    }
    vec3 shown = max(u_blend == 0 ? colour : colour * alpha, vec3(0.0));
    if (u_blend == 0) o_colour = vec4(shown, alpha);
    else if (u_blend == 1) o_colour = vec4(shown, 0.0);
    else o_colour = vec4(shown, alpha * 0.4);
}
"#;

const SCREEN_VERTEX: &str = r#"
out vec2 v_uv;
void main() {
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    v_uv = p;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
"#;

const BACKDROP_FRAGMENT: &str = r#"
in vec2 v_uv;
uniform vec3 u_top;
uniform vec3 u_bottom;
out vec4 o_colour;
void main() {
    o_colour = vec4(pow(mix(u_bottom, u_top, smoothstep(0.0, 1.0, v_uv.y)), vec3(2.2)), 1.0);
}
"#;

// Everything is drawn and added as light, which is brought into the screen's range once, here: an area as the game's tone mapping, grading and sRGB output do it.
const COPY_FRAGMENT: &str = r#"
in vec2 v_uv;
uniform sampler2D u_picture;
uniform sampler3D u_colour_table;
uniform int u_grade;
uniform float u_exposure;
out vec4 o_colour;

vec3 srgb(vec3 c) {
    c = clamp(c, 0.0, 1.0);
    return mix(12.92 * c, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, greaterThan(c, vec3(0.0031308)));
}

void main() {
    vec4 light = texture(u_picture, v_uv);
    if (u_grade == 0) {
        o_colour = vec4(pow(keep_hue(max(light.rgb, vec3(0.0))), vec3(1.0 / 2.2)), light.a);
        return;
    }
    vec3 c = light.rgb * max(1.0, u_exposure);
    if (u_grade == 2) {
        float l = max(max(c.r, c.g), max(c.b, 1.0));
        c = textureLod(u_colour_table, pow(clamp(c / l, 0.0, 1.0), vec3(1.0 / 2.2)), 0.0).rgb * l;
    }
    o_colour = vec4(srgb(c), light.a);
}
"#;

// The game's screen fog (ScreenspaceFog, RaymarchFogColor): layers of its texture stacked above the ground's height map, lit by the sun through its shadow and clouds, the point lights and the sky.
const FOG_FRAGMENT: &str = r#"
in vec2 v_uv;
uniform sampler2D u_depth;
uniform mat4 u_unclip;
uniform vec3 u_eye;
uniform vec2 u_screen;
uniform sampler2D u_heights;
uniform vec2 u_height_span;
uniform sampler2D u_fog_texture;
uniform vec4 u_fog_top;
uniform vec4 u_fog_bottom;
uniform vec4 u_fog_shape;
uniform vec2 u_fog_velocity;
uniform vec4 u_fog_ambient;
uniform vec4 u_fog_thinning;
uniform float u_time;
uniform vec3 u_sun;
uniform float u_sky;
uniform samplerCube u_diffuse_cube;
uniform samplerCube u_specular_cube;
uniform int u_has_sky;
out vec4 o_colour;

vec3 hash33(vec3 p) {
    p = fract(p * vec3(0.1031, 0.1030, 0.0973));
    p += dot(p, p.yxz + 19.19);
    return fract((p.xxy + p.yxx) * p.zyx);
}

const int BAYER[16] = int[16](0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5);
float bayer(vec2 pixel) {
    int index = int(fract(pixel.x / 4.0) * 4.0 - 0.5 + (fract(pixel.y / 4.0) * 4.0 - 0.5) * 4.0 + 0.5);
    return (float(BAYER[clamp(index, 0, 15)]) + 0.5) / 16.0;
}

float ground_at(vec3 p, float level) {
    return -textureLod(u_heights, p.xy / u_height_span + 0.5 / vec2(textureSize(u_heights, 0)), level).r;
}

// SampleFlowingTexMip2: two copies of the texture drifting along the flow, each fading in as the other fades out, with the variance kept.
vec4 flowing(vec2 uv, float phase, float seed, float level, vec2 flow) {
    vec2 phase_pair = vec2(0.5, 0.0) + phase * 0.5;
    vec2 phases = fract(phase_pair);
    vec2 seeds = floor(phase_pair) * 2.0 + vec2(0.0, 1.0);
    vec2 weights = min(phases, 1.0 - phases) * 2.0;
    vec4 sum = vec4(0.0);
    float moment2 = 0.0;
    for (int i = 0; i < 2; i++) {
        vec3 h = hash33(vec3(seeds[i], seed, 0.0));
        sum += textureLod(u_fog_texture, h.xy + uv + flow * (phases[i] * 2.0 - 1.0), level) * weights[i];
        moment2 += weights[i] * weights[i];
    }
    vec4 mean = textureLod(u_fog_texture, vec2(0.5), 10.0);
    return (sum - mean) / sqrt(moment2) + mean;
}

vec4 layer_colour(int index, vec2 at, float phase, vec2 flow) {
    vec3 h = hash33(vec3(0.0, float(index), 0.0));
    vec4 noise = texture(u_cloud_noise, at * 1e-3 + h.xy * 0.3);
    vec2 turbulence = (noise.xy - 0.5) * 2.0 * u_fog_shape.z + flow;
    vec4 res = flowing(at * 1e-3, phase * 0.4, float(index), 2.0, turbulence * 1e-3 / 0.4);
    return vec4(1.0, 1.0, 1.0, clamp(res.b, 0.0, 1.0));
}

// ApplyCylinderFade, which only thins anything where the material fixes its centre, there being no player.
float thinned(vec2 at, float opacity) {
    float ratio = clamp(1.0 - length(at - u_fog_thinning.xy) / max(1e-4, u_fog_thinning.z), 0.0, 1.0);
    return max(0.0, opacity - smooth_step(ratio, 0.5, 0.0) * u_fog_thinning.w);
}

const vec2 HEX[7] = vec2[7](vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.5, 0.866), vec2(-0.5, 0.866), vec2(-1.0, -0.0), vec2(-0.5, -0.866), vec2(0.5, -0.866));

// IntegrateShadowMap's seven samples along the slice, then the clouds over its near end; outside the shadow map is lit, as it is for the ground.
vec3 sun_through(vec3 p0, vec3 p1, float seed) {
    if (u_sun_shadows == 0) return u_sun;
    vec3 s0 = (u_light_clip * vec4(p0, 1.0)).xyz * 0.5 + 0.5;
    vec3 s1 = (u_light_clip * vec4(p1, 1.0)).xyz * 0.5 + 0.5;
    float shadow = 1.0;
    if (s0.x > 0.0 && s0.y > 0.0 && s0.x < 1.0 && s0.y < 1.0 && s0.z < 1.0) {
        vec2 cell = 1.25 / vec2(textureSize(u_shadow, 0));
        float sum = 0.0;
        for (int i = 0; i < 7; i++) {
            vec3 s = mix(s0, s1, (float(i) + seed) / 7.0);
            sum += textureLod(u_shadow, vec3(clamp(s.xy + HEX[i] * cell, 0.0, 1.0), s.z - 0.0006), 0.0);
        }
        shadow = sum / 7.0;
    }
    return u_sun * shadow * under_clouds(p0);
}

vec3 point_lights(vec3 p) {
    vec3 sum = vec3(0.0);
    vec3 l;
    for (int i = 0; i < u_light_count; i++) sum += point_light(i, p, l);
    return sum;
}

// GetTotalEnvLight: both cubemaps' smallest level straight up their +Y face, unturned.
vec3 sky_light() {
    vec3 sum = vec3(0.0);
    if ((u_has_sky & 1) != 0) sum += textureLod(u_diffuse_cube, vec3(0.0, 1.0, 0.0), 10.0).rgb * u_sky;
    if ((u_has_sky & 2) != 0) sum += textureLod(u_specular_cube, vec3(0.0, 1.0, 0.0), 10.0).rgb * u_sky;
    return sum;
}

void main() {
    float depth = texture(u_depth, v_uv).r;
    vec4 seen = u_unclip * vec4(v_uv * 2.0 - 1.0, depth * 2.0 - 1.0, 1.0);
    vec3 dst = seen.xyz / seen.w;
    float seed = bayer(vec2(gl_FragCoord.x, u_screen.y - gl_FragCoord.y));
    float fog_height = ground_at(dst, 3.0) - u_fog_shape.w;
    vec3 dir = normalize(dst - u_eye);
    float cos_mult = 1.0 / dir.z;
    float step_length = u_fog_shape.y * cos_mult;
    float back = length(dst - u_eye);
    int layers = int(u_fog_shape.x);
    float prev = back + (fog_height - dst.z) * cos_mult - float(layers) * step_length;
    vec3 ambient = sky_light() * u_fog_ambient.a + u_fog_ambient.rgb;
    float through = 1.0;
    vec3 emission = vec3(0.0);
    for (int i = 0; i < layers; i++) {
        float next = min(prev + step_length, back);
        float near = clamp(prev, 0.0, back);
        float far = clamp(next, 0.0, back);
        vec3 p0 = u_eye + near * dir;
        vec3 p1 = u_eye + far * dir;
        float ratio = float(i) / (float(layers) - 1.0 + 1e-7);
        vec4 colour = layer_colour(i, p0.xy, u_time, u_fog_velocity * mix(1.0, 0.5, ratio));
        colour.a = thinned(p0.xy, colour.a);
        colour *= mix(u_fog_top, u_fog_bottom, ratio);
        vec3 light = sun_through(p0, p1, seed) + point_lights(p0) + ambient;
        float slice = exp(-colour.a * (far - near));
        emission += through * (1.0 - slice) * colour.rgb * light;
        through *= slice;
        prev = next;
    }
    // Where nothing is drawn the game would still have its far plane; ours is not the game's, so nothing there is fogged.
    o_colour = depth < 1.0 ? vec4(emission, 1.0 - through) : vec4(0.0);
}
"#;

const FOG_UNIFORMS: [&str; 26] = [
    "u_depth", "u_unclip", "u_eye", "u_screen", "u_heights", "u_height_span", "u_fog_texture", "u_fog_top", "u_fog_bottom", "u_fog_shape", "u_fog_velocity", "u_fog_ambient", "u_fog_thinning", "u_time",
    "u_env", "u_sun", "u_sky", "u_sky_per_light", "u_cube_turn", "u_diffuse_cube", "u_specular_cube", "u_has_sky", "u_lights", "u_light_count", "u_specular_size", "u_specular_levels",
];

const EFFECT_UNIFORMS: [&str; 46] = [
    "u_clip", "u_eye", "u_model", "u_tex0", "u_tex1", "u_tex2", "u_tex3", "u_layers", "u_kind", "u_how", "u_uv", "u_offset", "u_turn", "u_cells", "u_remap", "u_ramp", "u_ramp_mode", "u_erosion", "u_alpha_scale", "u_soft_edge", "u_blend", "u_time", "u_sprite_cells", "u_luminance_alpha", "u_alpha_step", "u_bend", "u_bend_amount", "u_picture", "u_depth", "u_depth_range", "u_soft_particle", "u_screen",
    "u_light", "u_ambient", "u_key", "u_env", "u_sun", "u_sky", "u_sky_per_light", "u_cube_turn", "u_diffuse_cube", "u_specular_cube", "u_has_sky", "u_lights", "u_light_count", "u_specular_size",
];

const WATER_UNIFORMS: [&str; 23] = [
    "u_clip", "u_surface", "u_surface_kind", "u_picture", "u_depth", "u_depth_range", "u_screen", "u_eye", "u_key", "u_up", "u_reach", "u_env", "u_sun", "u_sky", "u_cube_turn", "u_diffuse_cube", "u_specular_cube", "u_has_sky", "u_specular_size", "u_specular_levels", "u_water", "u_reflectiveness", "u_time",
];

/// The unit the haze pass reads the picture behind it from.
const PICTURE_UNIT: u32 = 7;
const DEPTH_UNIT: u32 = 8;
const LIGHTS_UNIT: u32 = 9;
const SKY_UNITS: [u32; 2] = [5, 6];
/// The effects sample their own textures at 3 to 6, so they find the sky past every other unit.
const EFFECT_SKY_UNITS: [u32; 2] = [10, 11];
const SHADOW_UNIT: u32 = 2;
const NOISE_UNIT: u32 = 15;
const FOG_HEIGHTS_UNIT: u32 = 3;
const FOG_TEXTURE_UNIT: u32 = 4;
/// How far above the ground the fog's lowest layer ends, the graph's `start_dist`.
const FOG_ABOVE_GROUND: f32 = 100.0;

/// A 4 by 4 matrix's inverse, column by column as GL keeps it; none when it has none.
pub(super) fn invert(m: &[f32; 16]) -> Option<[f32; 16]> {
    let m: [f64; 16] = m.map(f64::from);
    let mut inv = [0.0f64; 16];
    inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15] + m[9] * m[7] * m[14] + m[13] * m[6] * m[11] - m[13] * m[7] * m[10];
    inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15] - m[8] * m[7] * m[14] - m[12] * m[6] * m[11] + m[12] * m[7] * m[10];
    inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15] + m[8] * m[7] * m[13] + m[12] * m[5] * m[11] - m[12] * m[7] * m[9];
    inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14] - m[8] * m[6] * m[13] - m[12] * m[5] * m[10] + m[12] * m[6] * m[9];
    inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15] - m[9] * m[3] * m[14] - m[13] * m[2] * m[11] + m[13] * m[3] * m[10];
    inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15] + m[8] * m[3] * m[14] + m[12] * m[2] * m[11] - m[12] * m[3] * m[10];
    inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15] - m[8] * m[3] * m[13] - m[12] * m[1] * m[11] + m[12] * m[3] * m[9];
    inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14] + m[8] * m[2] * m[13] + m[12] * m[1] * m[10] - m[12] * m[2] * m[9];
    inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15] + m[5] * m[3] * m[14] + m[13] * m[2] * m[7] - m[13] * m[3] * m[6];
    inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15] - m[4] * m[3] * m[14] - m[12] * m[2] * m[7] + m[12] * m[3] * m[6];
    inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15] + m[4] * m[3] * m[13] + m[12] * m[1] * m[7] - m[12] * m[3] * m[5];
    inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14] - m[4] * m[2] * m[13] - m[12] * m[1] * m[6] + m[12] * m[2] * m[5];
    inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11] - m[5] * m[3] * m[10] - m[9] * m[2] * m[7] + m[9] * m[3] * m[6];
    inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11] + m[4] * m[3] * m[10] + m[8] * m[2] * m[7] - m[8] * m[3] * m[6];
    inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11] - m[4] * m[3] * m[9] - m[8] * m[1] * m[7] + m[8] * m[3] * m[5];
    inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10] + m[4] * m[2] * m[9] + m[8] * m[1] * m[6] - m[8] * m[2] * m[5];
    let det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
    (det.abs() > 1e-30).then(|| inv.map(|v| (v / det) as f32))
}

unsafe fn compile(gl: &glow::Context, header: &str, vertex: &str, fragment: &str, uniforms: &[&'static str]) -> Result<Program, String> {
    let program = gl.create_program()?;
    let mut shaders = Vec::new();
    for (kind, source) in [(glow::VERTEX_SHADER, vertex), (glow::FRAGMENT_SHADER, fragment)] {
        let shader = gl.create_shader(kind)?;
        gl.shader_source(shader, &format!("{}{}", header, source));
        gl.compile_shader(shader);
        if !gl.get_shader_compile_status(shader) {
            let log = gl.get_shader_info_log(shader);
            gl.delete_shader(shader);
            gl.delete_program(program);
            return Err(format!("a shader did not compile: {}", log.trim()));
        }
        gl.attach_shader(program, shader);
        shaders.push(shader);
    }
    gl.link_program(program);
    for shader in shaders {
        gl.detach_shader(program, shader);
        gl.delete_shader(shader);
    }
    if !gl.get_program_link_status(program) {
        let log = gl.get_program_info_log(program);
        gl.delete_program(program);
        return Err(format!("a shader did not link: {}", log.trim()));
    }
    let uniforms = uniforms.iter().filter_map(|name| gl.get_uniform_location(program, name).map(|at| (*name, at))).collect();
    Ok(Program { id: program, uniforms })
}

const RIG_UNIFORMS: [&str; 4] = ["u_rig_from", "u_rig_bind", "u_rig_skin", "u_palette"];
const RIG_BIND_UNIT: u32 = 12;
const RIG_SKIN_UNIT: u32 = 13;
const PALETTE_UNIT: u32 = 14;

/// A program that bends a rig, its rig samplers set to their own units once, since samplers of two kinds may not share one.
unsafe fn rigged(gl: &glow::Context, program: Program) -> Program {
    gl.use_program(Some(program.id));
    gl.uniform_1_i32(program.at("u_rig_bind"), RIG_BIND_UNIT as i32);
    gl.uniform_1_i32(program.at("u_rig_skin"), RIG_SKIN_UNIT as i32);
    gl.uniform_1_i32(program.at("u_palette"), PALETTE_UNIT as i32);
    gl.uniform_1_i32(program.at("u_rig_from"), -1);
    gl.use_program(None);
    program
}

impl Programs {
    unsafe fn new(gl: &glow::Context, embedded: bool) -> Result<Self, String> {
        let header = if embedded { "#version 300 es\nprecision highp float;\nprecision highp int;\nprecision highp sampler3D;\n" } else { "#version 330 core\n" };
        let lookup_uniforms = ["u_shadow", "u_light_clip", "u_lit", "u_cloud_noise", "u_clouds", "u_cloud_drift", "u_sun_travel", "u_sun_shadows"];
        let mesh_uniforms = [
            "u_clip", "u_colour", "u_surface", "u_has_colour", "u_cut", "u_surface_kind", "u_glow", "u_glow_mask", "u_glow_kind", "u_glow_colour", "u_tint", "u_darkest", "u_eye", "u_key", "u_fill", "u_up", "u_flat_light", "u_reach", "u_wire", "u_wire_colour",
            "u_env", "u_sun", "u_sky", "u_sky_per_light", "u_cube_turn", "u_diffuse_cube", "u_specular_cube", "u_has_sky", "u_specular_size", "u_specular_levels", "u_lights", "u_light_count",
        ];
        let ground_uniforms = ["u_clip", "u_eye", "u_ray", "u_across", "u_rise", "u_axis", "u_level", "u_step", "u_line"];
        Ok(Self {
            mesh: rigged(gl, compile(gl, header, &format!("{RIG}{MESH_VERTEX}"), &format!("{}{}{}", SHADOW_LOOKUP, GAME_LIGHT, MESH_FRAGMENT), &[&mesh_uniforms[..], &lookup_uniforms[..], &RIG_UNIFORMS[..]].concat())?),
            water: rigged(gl, compile(gl, header, &format!("{RIG}{MESH_VERTEX}"), &format!("{}{}{}", SHADOW_LOOKUP, GAME_LIGHT, WATER_FRAGMENT), &[&WATER_UNIFORMS[..], &lookup_uniforms[..], &RIG_UNIFORMS[..]].concat())?),
            shadow: rigged(gl, compile(gl, header, &format!("{RIG}{SHADOW_VERTEX}"), SHADOW_FRAGMENT, &[&["u_light_clip", "u_colour", "u_cut"][..], &RIG_UNIFORMS[..]].concat())?),
            ground: compile(gl, header, GROUND_VERTEX, &format!("{}{}", SHADOW_LOOKUP, GROUND_FRAGMENT), &[&ground_uniforms[..], &lookup_uniforms[..]].concat())?,
            backdrop: compile(gl, header, SCREEN_VERTEX, BACKDROP_FRAGMENT, &["u_top", "u_bottom"])?,
            copy: compile(gl, header, SCREEN_VERTEX, &format!("{}{}", GAME_LIGHT, COPY_FRAGMENT), &["u_picture", "u_colour_table", "u_grade", "u_exposure"])?,
            effect: compile(gl, header, EFFECT_VERTEX, &format!("{}{}{}", SHADOW_LOOKUP, GAME_LIGHT, EFFECT_FRAGMENT), &[&EFFECT_UNIFORMS[..], &lookup_uniforms[..]].concat())?,
            fog: compile(gl, header, SCREEN_VERTEX, &format!("{}{}{}", SHADOW_LOOKUP, GAME_LIGHT, FOG_FRAGMENT), &[&FOG_UNIFORMS[..], &lookup_uniforms[..]].concat())?,
            depth_override: rigged(gl, compile(gl, header, &format!("{RIG}{SHADOW_VERTEX}"), DEPTH_OVERRIDE_FRAGMENT, &[&["u_light_clip"][..], &RIG_UNIFORMS[..]].concat())?),
        })
    }
}

pub(super) unsafe fn upload_texture(gl: &glow::Context, texture: &MeshTexture, srgb: bool, anisotropy: Option<f32>) -> Result<glow::Texture, String> {
    let id = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(id));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    let format = if srgb { glow::SRGB8_ALPHA8 } else { glow::RGBA8 } as i32;
    for (i, level) in texture.levels.iter().enumerate() {
        gl.tex_image_2d(glow::TEXTURE_2D, i as i32, format, level.width as i32, level.height as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, Some(level.pixels.as_flattened()));
    }
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, texture.levels.len() as i32 - 1);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::REPEAT as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::REPEAT as i32);
    if let Some(amount) = anisotropy {
        gl.tex_parameter_f32(glow::TEXTURE_2D, glow::TEXTURE_MAX_ANISOTROPY, amount);
    }
    Ok(id)
}

/// The ground's height map as the client keeps it: halves, every level it fills, wrapping as its sampler does.
unsafe fn upload_heights(gl: &glow::Context, levels: &[([usize; 2], Vec<u16>)]) -> Result<glow::Texture, String> {
    let id = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(id));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 2);
    for (i, ([w, h], halves)) in levels.iter().enumerate() {
        let bytes: Vec<u8> = halves.iter().flat_map(|h| h.to_le_bytes()).collect();
        gl.tex_image_2d(glow::TEXTURE_2D, i as i32, glow::R16F as i32, *w as i32, *h as i32, 0, glow::RED, glow::HALF_FLOAT, Some(&bytes));
    }
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, levels.len().max(1) as i32 - 1);
    for (parameter, value) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::REPEAT), (glow::TEXTURE_WRAP_T, glow::REPEAT)] {
        gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
    }
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    Ok(id)
}

unsafe fn upload_cube(gl: &glow::Context, cube: &CubeMap) -> Result<glow::Texture, String> {
    let id = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_CUBE_MAP, Some(id));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
    for (level, faces) in cube.levels.iter().enumerate() {
        let side = (cube.size >> level).max(1) as i32;
        for (face, texels) in faces.iter().enumerate() {
            gl.tex_image_2d(glow::TEXTURE_CUBE_MAP_POSITIVE_X + face as u32, level as i32, glow::RGBA16F as i32, side, side, 0, glow::RGBA, glow::FLOAT, Some(floats(texels)));
        }
    }
    for (parameter, value) in [
        (glow::TEXTURE_BASE_LEVEL, 0),
        (glow::TEXTURE_MAX_LEVEL, cube.levels.len() as i32 - 1),
        (glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR as i32),
        (glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32),
        (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32),
        (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32),
        (glow::TEXTURE_WRAP_R, glow::CLAMP_TO_EDGE as i32),
    ] {
        gl.tex_parameter_i32(glow::TEXTURE_CUBE_MAP, parameter, value);
    }
    gl.bind_texture(glow::TEXTURE_CUBE_MAP, None);
    Ok(id)
}

/// The colour table as a volume the card decodes from sRGB before it blends neighbouring texels, as the game's identity table needs.
unsafe fn upload_colour_table(gl: &glow::Context, table: &ColourTable) -> Result<glow::Texture, String> {
    let id = gl.create_texture()?;
    let side = table.side as i32;
    gl.bind_texture(glow::TEXTURE_3D, Some(id));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
    gl.tex_image_3d(glow::TEXTURE_3D, 0, glow::SRGB8_ALPHA8 as i32, side, side, side, 0, glow::RGBA, glow::UNSIGNED_BYTE, Some(&table.texels));
    for (parameter, value) in [
        (glow::TEXTURE_BASE_LEVEL, 0),
        (glow::TEXTURE_MAX_LEVEL, 0),
        (glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32),
        (glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32),
        (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32),
        (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32),
        (glow::TEXTURE_WRAP_R, glow::CLAMP_TO_EDGE as i32),
    ] {
        gl.tex_parameter_i32(glow::TEXTURE_3D, parameter, value);
    }
    gl.bind_texture(glow::TEXTURE_3D, None);
    Ok(id)
}

/// The most lights a picture is lit by, which fit in one row of a texture any OpenGL 3.3 card takes.
const MAX_LIGHTS: usize = 512;

unsafe fn upload_lights(gl: &glow::Context, lights: &[crate::ui::mesh_preview::PointLight]) -> Result<(glow::Texture, i32), String> {
    let lights = &lights[..lights.len().min(MAX_LIGHTS)];
    let texels: Vec<f32> = lights.iter().flat_map(|l| [l.at[0], l.at[1], l.at[2], l.radius, l.colour[0], l.colour[1], l.colour[2], 0.0]).collect();
    let texture = gl.create_texture()?;
    gl.active_texture(glow::TEXTURE0 + LIGHTS_UNIT);
    gl.bind_texture(glow::TEXTURE_2D, Some(texture));
    gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA32F as i32, (lights.len() * 2) as i32, 1, 0, glow::RGBA, glow::FLOAT, Some(floats(&texels)));
    for (parameter, value) in [(glow::TEXTURE_MIN_FILTER, glow::NEAREST), (glow::TEXTURE_MAG_FILTER, glow::NEAREST), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
        gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
    }
    gl.bind_texture(glow::TEXTURE_2D, None);
    gl.active_texture(glow::TEXTURE0);
    Ok((texture, lights.len() as i32))
}

/// Texels a row of the rig and palette textures, which every card can hold.
const RIG_WIDTH: usize = 2048;

/// Data laid four numbers to a texel in rows of `RIG_WIDTH`, padded to the last row; none when it is taller than the card allows.
unsafe fn data_texture(gl: &glow::Context, bytes: &[u8], integer: bool) -> Result<Option<(glow::Texture, i32)>, String> {
    let texels = bytes.len() / 16;
    let rows = texels.div_ceil(RIG_WIDTH).max(1);
    if rows as i32 > gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) {
        return Ok(None);
    }
    let mut padded = bytes.to_vec();
    padded.resize(rows * RIG_WIDTH * 16, 0);
    let texture = gl.create_texture()?;
    gl.bind_texture(glow::TEXTURE_2D, Some(texture));
    let (internal, format, kind) = if integer { (glow::RGBA32UI, glow::RGBA_INTEGER, glow::UNSIGNED_INT) } else { (glow::RGBA32F, glow::RGBA, glow::FLOAT) };
    gl.tex_image_2d(glow::TEXTURE_2D, 0, internal as i32, RIG_WIDTH as i32, rows as i32, 0, format, kind, Some(&padded));
    for (parameter, value) in [(glow::TEXTURE_MIN_FILTER, glow::NEAREST), (glow::TEXTURE_MAG_FILTER, glow::NEAREST), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
        gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
    }
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(Some((texture, rows as i32)))
}

/// The rig's bind pose and bones on the card; none when they are too many for it, so the mesh stays still.
unsafe fn upload_rig(gl: &glow::Context, rig: &super::Rig) -> Result<Option<GpuRig>, String> {
    let skin: Vec<u32> = rig.skin.iter().flatten().copied().collect();
    let Some((bind, _)) = data_texture(gl, floats(&rig.bind), false)? else { return Ok(None) };
    let Some((skin, _)) = data_texture(gl, words(&skin), true)? else {
        gl.delete_texture(bind);
        return Ok(None);
    };
    Ok(Some(GpuRig { from: rig.from, bind, skin }))
}

unsafe fn check_framebuffer(gl: &glow::Context, what: &str) -> Result<(), String> {
    match gl.check_framebuffer_status(glow::FRAMEBUFFER) {
        glow::FRAMEBUFFER_COMPLETE => Ok(()),
        status => Err(format!("the {} could not be made (status {:#x})", what, status)),
    }
}

impl Renderer {
    fn paint(&mut self, painter: &eframe::egui_glow::Painter, info: &egui::PaintCallbackInfo, scene: &Scene) {
        self.painted = true;
        if self.failed.is_some() {
            return;
        }
        let gl = painter.gl().clone();
        let viewport = info.viewport_in_pixels();
        unsafe {
            gl.bind_vertex_array(None);
            match self.render(&gl, (viewport.width_px.clamp(1, 8192), viewport.height_px.clamp(1, 8192)), scene) {
                Ok(()) => {
                    gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo());
                    gl.viewport(viewport.left_px, viewport.from_bottom_px, viewport.width_px, viewport.height_px);
                    let clip = info.clip_rect_in_pixels();
                    gl.enable(glow::SCISSOR_TEST);
                    gl.scissor(clip.left_px, clip.from_bottom_px, clip.width_px, clip.height_px);
                    if let (Some(programs), Some(targets), Some(empty)) = (&self.programs, &self.targets, self.empty) {
                        gl.disable(glow::BLEND);
                        gl.disable(glow::DEPTH_TEST);
                        gl.use_program(Some(programs.copy.id));
                        gl.active_texture(glow::TEXTURE0);
                        gl.bind_texture(glow::TEXTURE_2D, Some(targets.picture));
                        gl.uniform_1_i32(programs.copy.at("u_picture"), 0);
                        let table = scene.lighting.as_ref().and_then(|lighting| self.sky.as_ref().filter(|s| Arc::ptr_eq(&s.source, lighting))).and_then(|s| s.colour_table);
                        let grade = match (&scene.lighting, table) {
                            (None, _) => 0,
                            (Some(_), None) => 1,
                            (Some(_), Some(_)) => 2,
                        };
                        gl.uniform_1_i32(programs.copy.at("u_grade"), grade);
                        gl.uniform_1_f32(programs.copy.at("u_exposure"), scene.lighting.as_ref().map_or(1.0, |l| l.env.exposure));
                        gl.active_texture(glow::TEXTURE1);
                        gl.bind_texture(glow::TEXTURE_3D, table);
                        gl.uniform_1_i32(programs.copy.at("u_colour_table"), 1);
                        gl.bind_vertex_array(Some(empty));
                        gl.draw_arrays(glow::TRIANGLES, 0, 3);
                        gl.bind_texture(glow::TEXTURE_3D, None);
                        gl.active_texture(glow::TEXTURE0);
                    }
                }
                Err(problem) => self.failed = Some(problem),
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo());
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            gl.disable(glow::POLYGON_OFFSET_FILL);
            gl.disable(glow::POLYGON_OFFSET_LINE);
            if !self.embedded {
                gl.polygon_mode(glow::FRONT_AND_BACK, glow::FILL);
            }
            gl.depth_mask(true);
            gl.depth_func(glow::LESS);
            for unit in [glow::TEXTURE6, glow::TEXTURE5] {
                gl.active_texture(unit);
                gl.bind_texture(glow::TEXTURE_CUBE_MAP, None);
            }
            if !self.embedded {
                gl.disable(glow::TEXTURE_CUBE_MAP_SEAMLESS);
            }
            for unit in [glow::TEXTURE6, glow::TEXTURE5, glow::TEXTURE4, glow::TEXTURE3, glow::TEXTURE2, glow::TEXTURE1, glow::TEXTURE0] {
                gl.active_texture(unit);
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
        }
    }

    unsafe fn setup(&mut self, gl: &glow::Context) -> Result<(), String> {
        if self.programs.is_some() {
            return Ok(());
        }
        let version = gl.version();
        self.embedded = version.is_embedded;
        if (version.major, version.minor) < (3, if version.is_embedded { 0 } else { 3 }) {
            return Err(format!("OpenGL {}.{} is older than this view needs", version.major, version.minor));
        }
        let extensions = gl.supported_extensions();
        if extensions.contains("GL_EXT_texture_filter_anisotropic") || extensions.contains("GL_ARB_texture_filter_anisotropic") {
            self.anisotropy = Some(gl.get_parameter_f32(glow::MAX_TEXTURE_MAX_ANISOTROPY).min(8.0)).filter(|a| *a > 1.0);
        }
        self.float_picture = !self.embedded || extensions.contains("GL_EXT_color_buffer_float");
        self.programs = Some(Programs::new(gl, self.embedded)?);
        self.empty = Some(gl.create_vertex_array()?);
        let (shadow, depth) = (gl.create_framebuffer()?, gl.create_texture()?);
        gl.bind_texture(glow::TEXTURE_2D, Some(depth));
        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::DEPTH_COMPONENT24 as i32, SHADOW_SIZE, SHADOW_SIZE, 0, glow::DEPTH_COMPONENT, glow::UNSIGNED_INT, None);
        // One level, so the game's samplers that filter between levels still find it whole.
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
        for (parameter, value) in [
            (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
            (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
            (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
            (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            (glow::TEXTURE_COMPARE_MODE, glow::COMPARE_REF_TO_TEXTURE),
            (glow::TEXTURE_COMPARE_FUNC, glow::LEQUAL),
        ] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
        }
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(shadow));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::DEPTH_ATTACHMENT, glow::TEXTURE_2D, Some(depth), 0);
        gl.draw_buffers(&[glow::NONE]);
        gl.read_buffer(glow::NONE);
        check_framebuffer(gl, "shadow map")?;
        self.shadow = Some((shadow, depth));
        Ok(())
    }

    unsafe fn targets(&mut self, gl: &glow::Context, size: (i32, i32)) -> Result<(), String> {
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return Ok(());
        }
        if let Some(old) = self.targets.take() {
            gl.delete_framebuffer(old.msaa);
            old.msaa_buffers.into_iter().for_each(|b| gl.delete_renderbuffer(b));
            gl.delete_framebuffer(old.resolve);
            gl.delete_texture(old.picture);
            gl.delete_texture(old.depth);
            gl.delete_framebuffer(old.turned.0);
            gl.delete_texture(old.turned.1);
        }
        let samples = gl.get_parameter_i32(glow::MAX_SAMPLES).clamp(0, 4);
        let msaa = gl.create_framebuffer()?;
        let msaa_buffers = [gl.create_renderbuffer()?, gl.create_renderbuffer()?];
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(msaa));
        let colour = if self.float_picture { glow::RGBA16F } else { glow::RGBA8 };
        for (buffer, format, attachment) in [(msaa_buffers[0], colour, glow::COLOR_ATTACHMENT0), (msaa_buffers[1], glow::DEPTH_COMPONENT24, glow::DEPTH_ATTACHMENT)] {
            gl.bind_renderbuffer(glow::RENDERBUFFER, Some(buffer));
            gl.renderbuffer_storage_multisample(glow::RENDERBUFFER, samples, format, size.0, size.1);
            gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, attachment, glow::RENDERBUFFER, Some(buffer));
        }
        gl.bind_renderbuffer(glow::RENDERBUFFER, None);
        let (resolve, picture, depth) = (gl.create_framebuffer()?, gl.create_texture()?, gl.create_texture()?);
        let turned = (gl.create_framebuffer()?, gl.create_texture()?);
        self.targets = Some(Targets { size, msaa, msaa_buffers, resolve, picture, depth, turned });
        check_framebuffer(gl, "picture")?;
        gl.bind_texture(glow::TEXTURE_2D, Some(picture));
        gl.tex_image_2d(glow::TEXTURE_2D, 0, colour as i32, size.0, size.1, 0, glow::RGBA, if self.float_picture { glow::HALF_FLOAT } else { glow::UNSIGNED_BYTE }, None);
        for (parameter, value) in [(glow::TEXTURE_MIN_FILTER, glow::NEAREST), (glow::TEXTURE_MAG_FILTER, glow::NEAREST), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
        }
        for texture in [depth, turned.1] {
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::DEPTH_COMPONENT24 as i32, size.0, size.1, 0, glow::DEPTH_COMPONENT, glow::UNSIGNED_INT, None);
            for (parameter, value) in [(glow::TEXTURE_MIN_FILTER, glow::NEAREST), (glow::TEXTURE_MAG_FILTER, glow::NEAREST), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
            }
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, 0);
        }
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(turned.0));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::DEPTH_ATTACHMENT, glow::TEXTURE_2D, Some(turned.1), 0);
        gl.draw_buffers(&[glow::NONE]);
        gl.read_buffer(glow::NONE);
        check_framebuffer(gl, "turned depth")?;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(resolve));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(picture), 0);
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::DEPTH_ATTACHMENT, glow::TEXTURE_2D, Some(depth), 0);
        check_framebuffer(gl, "resolved picture")
    }

    /// The mesh's buffers, sent first if the card has not seen it, and moved to the scene's pose.
    unsafe fn mesh(&mut self, gl: &glow::Context, scene: &Scene) -> Result<Option<usize>, String> {
        if let Some(at) = self.meshes.iter().position(|m| m.serial == scene.mesh) {
            let mesh = self.meshes.remove(at);
            self.meshes.push(mesh);
        } else if let Some(geometry) = &scene.geometry {
            let vao = gl.create_vertex_array()?;
            let buffers = [gl.create_buffer()?, gl.create_buffer()?, gl.create_buffer()?];
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffers[0]));
            gl.buffer_data_size(glow::ARRAY_BUFFER, (geometry.vertices * MOVING * 4) as i32, glow::DYNAMIC_DRAW);
            for (index, size, offset) in [(0, 3, 0), (1, 3, 12), (2, 4, 24)] {
                gl.enable_vertex_attrib_array(index);
                gl.vertex_attrib_pointer_f32(index, size, glow::FLOAT, false, (MOVING * 4) as i32, offset);
            }
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffers[1]));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, floats(&geometry.uvs), glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(3);
            gl.vertex_attrib_pointer_f32(3, 2, glow::FLOAT, false, 8, 0);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(buffers[2]));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, words(&geometry.indices), glow::STATIC_DRAW);
            gl.bind_vertex_array(None);
            let game = match &geometry.game {
                Some((floats_of, groups)) => {
                    let (vao, extra) = (gl.create_vertex_array()?, [gl.create_buffer()?, gl.create_buffer()?]);
                    gl.bind_vertex_array(Some(vao));
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffers[0]));
                    gl.enable_vertex_attrib_array(0);
                    gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, (MOVING * 4) as i32, 0);
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffers[1]));
                    gl.enable_vertex_attrib_array(3);
                    gl.vertex_attrib_pointer_f32(3, 2, glow::FLOAT, false, 8, 0);
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(extra[0]));
                    gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, floats(floats_of), glow::STATIC_DRAW);
                    let stride = (super::game::GAME_VERTEX * 4) as i32;
                    for (index, size, offset) in [(1, 4, 0), (2, 4, 16), (5, 2, 32), (4, 4, 40)] {
                        gl.enable_vertex_attrib_array(index);
                        gl.vertex_attrib_pointer_f32(index, size, glow::FLOAT, false, stride, offset);
                    }
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(extra[1]));
                    gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, words(groups), glow::STATIC_DRAW);
                    gl.enable_vertex_attrib_array(6);
                    gl.vertex_attrib_pointer_i32(6, 1, glow::UNSIGNED_INT, 4, 0);
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(buffers[2]));
                    gl.bind_vertex_array(None);
                    Some((vao, extra))
                }
                None => None,
            };
            let rig = match &geometry.rig {
                Some(rig) => upload_rig(gl, rig)?,
                None => None,
            };
            self.meshes.push(GpuMesh { serial: scene.mesh, vao, buffers, vertices: geometry.vertices, pose: None, rig, game });
            while self.meshes.len() > KEEP_MESHES {
                let old = self.meshes.remove(0);
                gl.delete_vertex_array(old.vao);
                old.buffers.into_iter().for_each(|b| gl.delete_buffer(b));
                if let Some((vao, extra)) = old.game {
                    gl.delete_vertex_array(vao);
                    extra.into_iter().for_each(|b| gl.delete_buffer(b));
                }
                if let Some(rig) = old.rig {
                    gl.delete_texture(rig.bind);
                    gl.delete_texture(rig.skin);
                }
            }
        } else {
            return Ok(None);
        }
        let mesh = self.meshes.last_mut().expect("the mesh was just placed last");
        if let Some(moving) = scene.moving.as_ref().filter(|m| m.len() == mesh.vertices * MOVING && mesh.pose != Some(scene.pose)) {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(mesh.buffers[0]));
            gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, 0, floats(moving));
            mesh.pose = Some(scene.pose);
        }
        Ok(mesh.pose.is_some().then_some(self.meshes.len() - 1))
    }

    /// The area's cubemaps on the card, sent when the area changes.
    unsafe fn sky(&mut self, gl: &glow::Context, lighting: Option<&Arc<Lighting>>) -> Result<(), String> {
        let Some(lighting) = lighting else { return Ok(()) };
        if self.sky.as_ref().is_some_and(|s| Arc::ptr_eq(&s.source, lighting)) {
            return Ok(());
        }
        if let Some(old) = self.sky.take() {
            [old.diffuse, old.specular, old.colour_table, old.noise, old.lights.map(|(t, _)| t)].into_iter().flatten().chain(old.fog.into_iter().flatten()).for_each(|t| gl.delete_texture(t));
        }
        let diffuse = lighting.diffuse.as_ref().map(|c| upload_cube(gl, c)).transpose()?;
        let specular = lighting.specular.as_ref().map(|c| upload_cube(gl, c)).transpose()?;
        let (specular_size, specular_levels) = lighting.specular.as_ref().map_or((1.0, 1.0), |c| (c.size as f32, c.levels.len() as f32));
        let colour_table = lighting.colour_table.as_ref().map(|t| upload_colour_table(gl, t)).transpose()?;
        let noise = lighting.noise.as_ref().map(|t| upload_texture(gl, t, false, None)).transpose()?;
        let lights = (!lighting.lights.is_empty()).then(|| upload_lights(gl, &lighting.lights)).transpose()?;
        let fog = match &lighting.fog {
            Some(fog) => Some([upload_texture(gl, &fog.texture, false, None)?, upload_heights(gl, &fog.heights)?]),
            None => None,
        };
        self.sky = Some(GpuSky { source: lighting.clone(), diffuse, specular, colour_table, noise, fog, lights, specular_size, specular_levels });
        Ok(())
    }

    /// The card's copy of each draw's material, sent the first time it is drawn.
    unsafe fn materials(&mut self, gl: &glow::Context, draws: &[Draw]) -> Result<Vec<Option<usize>>, String> {
        let mut found = Vec::with_capacity(draws.len());
        for draw in draws {
            let Some(material) = &draw.material else {
                found.push(None);
                continue;
            };
            if !self.materials.iter().any(|(m, _)| Arc::ptr_eq(m, material)) {
                let colour = material.colour.as_ref().map(|t| upload_texture(gl, t, true, self.anisotropy)).transpose()?;
                let surface = material.surface.as_ref().map(|(t, _)| upload_texture(gl, t, false, self.anisotropy)).transpose()?;
                let kind = match material.surface.as_ref().map(|(_, packing)| *packing) {
                    Some(SurfaceMap::NormalGlossAo) => 1,
                    Some(SurfaceMap::NormalSpec) => 2,
                    Some(SurfaceMap::NormalRoughAo) => 3,
                    None => 0,
                };
                let cut = material.colour.as_ref().and_then(|t| t.cut_out).unwrap_or(0.0);
                let glow_texture = material.glow.as_ref().map(|g| upload_texture(gl, &g.texture, true, self.anisotropy)).transpose()?;
                let glow_mask = material.glow.as_ref().and_then(|g| g.mask.as_ref()).map(|t| upload_texture(gl, t, false, self.anisotropy)).transpose()?;
                let glow_colour = material.glow.as_ref().map_or([0.0; 3], |g| g.colour);
                self.materials.push((material.clone(), GpuMaterial { colour, surface, kind, cut, glow_texture, glow_mask, glow_colour, water: material.water }));
            }
            found.push(Some(material));
        }
        // Dropping a material this frame still draws would send it again every frame and draw it untextured meanwhile.
        let drawn: std::collections::HashSet<*const Material> = found.iter().flatten().map(|m| Arc::as_ptr(m)).collect();
        while self.materials.len() > KEEP_MATERIALS {
            let Some(at) = self.materials.iter().position(|(m, _)| !drawn.contains(&Arc::as_ptr(m))) else { break };
            let (_, old) = self.materials.remove(at);
            [old.colour, old.surface, old.glow_texture, old.glow_mask].into_iter().flatten().for_each(|t| gl.delete_texture(t));
        }
        Ok(found.into_iter().map(|m| m.and_then(|m| self.materials.iter().position(|(known, _)| Arc::ptr_eq(known, m)))).collect())
    }

    /// Sends the effects' vertices, and any texture the card has not seen, returning each draw's textures by layer.
    unsafe fn effect_inputs(&mut self, gl: &glow::Context, scene: &Scene) -> Result<Vec<[Option<glow::Texture>; MAX_LAYERS]>, String> {
        let Some(effects) = scene.effects.as_ref().filter(|e| !e.vertices.is_empty() || !e.instances.is_empty()) else { return Ok(Vec::new()) };
        if !effects.instances.is_empty() {
            self.effect_models(gl, effects)?;
        }
        if self.effect_buffer.is_none() {
            let (vao, buffer) = (gl.create_vertex_array()?, gl.create_buffer()?);
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
            for (index, size, offset) in [(0, 3, 0), (1, 2, 12), (2, 4, 20), (3, 3, 36)] {
                gl.enable_vertex_attrib_array(index);
                gl.vertex_attrib_pointer_f32(index, size, glow::FLOAT, false, (VERTEX * 4) as i32, offset);
            }
            gl.bind_vertex_array(None);
            self.effect_buffer = Some((vao, buffer));
        }
        if let Some((_, buffer)) = self.effect_buffer {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, floats(&effects.vertices), glow::STREAM_DRAW);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
        let mut out = Vec::with_capacity(effects.draws.len());
        for draw in &effects.draws {
            let mut units = [None; MAX_LAYERS];
            for (unit, material) in units.iter_mut().zip(&draw.textures) {
                let Some(material) = material.as_ref().filter(|m| m.colour.is_some()) else { continue };
                if let Some((_, known)) = self.effect_textures.iter().find(|(m, _)| Arc::ptr_eq(m, material)) {
                    *unit = Some(*known);
                    continue;
                }
                let texture = upload_texture(gl, material.colour.as_ref().expect("checked above"), false, self.anisotropy)?;
                self.effect_textures.push((material.clone(), texture));
                *unit = Some(texture);
            }
            out.push(units);
        }
        // Only a texture this picture does not draw is dropped, however many it draws.
        let drawn: Vec<glow::Texture> = out.iter().flatten().flatten().copied().collect();
        while self.effect_textures.len() > KEEP_MATERIALS {
            let Some(at) = self.effect_textures.iter().position(|(_, t)| !drawn.contains(t)) else { break };
            let (_, old) = self.effect_textures.remove(at);
            gl.delete_texture(old);
        }
        Ok(out)
    }

    /// Sends the particle models when the effects have changed, then this picture's instances.
    unsafe fn effect_models(&mut self, gl: &glow::Context, effects: &EffectScene) -> Result<(), String> {
        if self.effect_models.as_ref().is_none_or(|m| !Arc::ptr_eq(&m.source, &effects.models)) {
            if let Some(old) = self.effect_models.take() {
                gl.delete_vertex_array(old.vao);
                gl.delete_buffer(old.corners);
                gl.delete_buffer(old.instances);
            }
            let (vao, corners, instances) = (gl.create_vertex_array()?, gl.create_buffer()?, gl.create_buffer()?);
            let mut data = Vec::new();
            let mut ranges = Vec::with_capacity(effects.models.len());
            for model in effects.models.iter() {
                ranges.push(((data.len() / 8) as i32, model.corners.len() as i32));
                for (k, (p, uv)) in model.corners.iter().enumerate() {
                    data.extend_from_slice(p);
                    data.extend_from_slice(uv);
                    data.extend_from_slice(&model.normals.get(k).copied().unwrap_or([0.0; 3]));
                }
            }
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(corners));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, floats(&data), glow::STATIC_DRAW);
            for (index, size, offset) in [(0, 3, 0), (1, 2, 12), (8, 3, 20)] {
                gl.enable_vertex_attrib_array(index);
                gl.vertex_attrib_pointer_f32(index, size, glow::FLOAT, false, 32, offset);
            }
            for index in 2..8 {
                gl.enable_vertex_attrib_array(index);
                gl.vertex_attrib_divisor(index, 1);
            }
            gl.bind_vertex_array(None);
            self.effect_models = Some(GpuModels { source: effects.models.clone(), vao, corners, instances, ranges });
        }
        let models = self.effect_models.as_ref().expect("the models were just sent");
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(models.instances));
        gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, floats(&effects.instances), glow::STREAM_DRAW);
        gl.bind_buffer(glow::ARRAY_BUFFER, None);
        Ok(())
    }

    /// Draws the effects; haze comes last, over a copy of everything drawn before it.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_effects(&self, gl: &glow::Context, program: &Program, scene: &Scene, effects: &EffectScene, cards: Option<glow::VertexArray>, textures: &[[Option<glow::Texture>; MAX_LAYERS]], targets: &Targets, shadow_map: glow::Texture) {
        gl.use_program(Some(program.id));
        gl.uniform_matrix_4_f32_slice(program.at("u_clip"), false, &scene.clip);
        gl.active_texture(glow::TEXTURE0 + SHADOW_UNIT);
        gl.bind_texture(glow::TEXTURE_2D, Some(shadow_map));
        gl.uniform_1_i32(program.at("u_shadow"), SHADOW_UNIT as i32);
        gl.uniform_matrix_4_f32_slice(program.at("u_light_clip"), false, &scene.light_clip);
        gl.uniform_3_f32(program.at("u_key"), scene.key[0], scene.key[1], scene.key[2]);
        self.bind_sky(gl, program, scene.lighting.as_deref(), EFFECT_SKY_UNITS, scene.time);
        let lit = scene.lit && scene.lighting.is_some();
        gl.uniform_1_f32(program.at("u_time"), effects.time);
        for (i, name) in ["u_tex0", "u_tex1", "u_tex2", "u_tex3"].into_iter().enumerate() {
            gl.uniform_1_i32(program.at(name), 3 + i as i32);
        }
        gl.uniform_1_i32(program.at("u_picture"), PICTURE_UNIT as i32);
        gl.uniform_1_i32(program.at("u_depth"), DEPTH_UNIT as i32);
        gl.uniform_2_f32(program.at("u_depth_range"), scene.depth_range[0], scene.depth_range[1]);
        gl.uniform_3_f32(program.at("u_eye"), scene.eye[0], scene.eye[1], scene.eye[2]);
        gl.uniform_2_f32(program.at("u_screen"), targets.size.0 as f32, targets.size.1 as f32);
        gl.depth_mask(false);
        gl.enable(glow::DEPTH_TEST);
        gl.depth_func(glow::LESS);
        gl.enable(glow::BLEND);
        let soft = effects.draws.iter().any(|d| d.look.soft_particle.is_some());
        if soft {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(targets.msaa));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(targets.resolve));
            gl.blit_framebuffer(0, 0, targets.size.0, targets.size.1, 0, 0, targets.size.0, targets.size.1, glow::DEPTH_BUFFER_BIT, glow::NEAREST);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(targets.msaa));
            gl.active_texture(glow::TEXTURE0 + DEPTH_UNIT);
            gl.bind_texture(glow::TEXTURE_2D, Some(targets.depth));
        }
        let haze = effects.draws.iter().any(|d| d.look.bend.is_some());
        for bending in [false, true] {
            if bending {
                if !haze {
                    break;
                }
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(targets.msaa));
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(targets.resolve));
                gl.blit_framebuffer(0, 0, targets.size.0, targets.size.1, 0, 0, targets.size.0, targets.size.1, glow::COLOR_BUFFER_BIT, glow::NEAREST);
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(targets.msaa));
                gl.active_texture(glow::TEXTURE0 + PICTURE_UNIT);
                gl.bind_texture(glow::TEXTURE_2D, Some(targets.picture));
            }
            self.draw_effect_pass(gl, program, effects, cards, textures, bending, lit);
        }
        if soft {
            gl.active_texture(glow::TEXTURE0 + DEPTH_UNIT);
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
        for unit in EFFECT_SKY_UNITS {
            gl.active_texture(glow::TEXTURE0 + unit);
            gl.bind_texture(glow::TEXTURE_CUBE_MAP, None);
        }
        gl.active_texture(glow::TEXTURE0 + PICTURE_UNIT);
        gl.bind_texture(glow::TEXTURE_2D, None);
        gl.bind_buffer(glow::ARRAY_BUFFER, None);
        gl.active_texture(glow::TEXTURE0);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_effect_pass(&self, gl: &glow::Context, program: &Program, effects: &EffectScene, cards: Option<glow::VertexArray>, textures: &[[Option<glow::Texture>; MAX_LAYERS]], bending: bool, lit: bool) {
        for (draw, units) in effects.draws.iter().zip(textures).filter(|(d, _)| d.look.bend.is_some() == bending) {
            let look = &draw.look;
            let light = match draw.light {
                _ if !(lit && look.lit) => 0,
                Light::None => 0,
                Light::Omni => 1,
                Light::Facing => 2,
            };
            gl.uniform_1_i32(program.at("u_light"), light);
            gl.uniform_3_f32(program.at("u_ambient"), look.ambient[0], look.ambient[1], look.ambient[2]);
            let (mut kind, mut how, mut uv, mut offset, mut turn, mut cells, mut remap) = ([0.0_f32; MAX_LAYERS * 4], [0.0_f32; MAX_LAYERS * 4], [0.0_f32; MAX_LAYERS * 4], [0.0_f32; MAX_LAYERS * 2], [0.0_f32; MAX_LAYERS * 4], [1.0_f32; MAX_LAYERS * 2], [0.0_f32; MAX_LAYERS * 8]);
            let mut unit = 0;
            for (i, layer) in look.layers.iter().enumerate().take(MAX_LAYERS) {
                let loaded = units[i].is_some() && unit < MAX_TEXTURES;
                // A texture still on its way, or one that could not be read, is drawn as a soft dot, which no layer kind names.
                let shape = if layer.texture.is_some() && !loaded { -2.0 } else { layer.shape as f32 };
                kind[i * 4..i * 4 + 4].copy_from_slice(&[loaded as u8 as f32, shape, layer.channel as f32, layer.target as f32]);
                how[i * 4..i * 4 + 4].copy_from_slice(&[layer.op as f32, layer.scalar, layer.srgb as u8 as f32, unit as f32]);
                uv[i * 4..i * 4 + 4].copy_from_slice(&[layer.tiling[0], layer.tiling[1], layer.scroll[0], layer.scroll[1]]);
                offset[i * 2..i * 2 + 2].copy_from_slice(&layer.offset);
                turn[i * 4..i * 4 + 4].copy_from_slice(&[layer.jitter[0], layer.jitter[1], layer.rotation[0], layer.rotation[1]]);
                cells[i * 2..i * 2 + 2].copy_from_slice(&layer.frames);
                remap[i * 8..i * 8 + 8].copy_from_slice(&layer.remap);
                if loaded {
                    gl.active_texture(glow::TEXTURE3 + unit as u32);
                    gl.bind_texture(glow::TEXTURE_2D, units[i]);
                    unit += 1;
                }
            }
            gl.uniform_1_i32(program.at("u_layers"), look.layers.len().min(MAX_LAYERS) as i32);
            gl.uniform_4_f32_slice(program.at("u_kind"), &kind);
            gl.uniform_4_f32_slice(program.at("u_how"), &how);
            gl.uniform_4_f32_slice(program.at("u_uv"), &uv);
            gl.uniform_2_f32_slice(program.at("u_offset"), &offset);
            gl.uniform_4_f32_slice(program.at("u_turn"), &turn);
            gl.uniform_2_f32_slice(program.at("u_cells"), &cells);
            gl.uniform_1_f32_slice(program.at("u_remap"), &remap);
            let ramp_mode = match (&look.ramp, look.ramp_from_alpha) {
                (None, _) => 0,
                (Some(_), true) => 1,
                (Some(_), false) => 2,
            };
            if let Some(ramp) = &look.ramp {
                gl.uniform_3_f32_slice(program.at("u_ramp"), ramp.as_flattened());
            }
            gl.uniform_1_i32(program.at("u_ramp_mode"), ramp_mode);
            gl.uniform_1_f32(program.at("u_erosion"), look.erosion.clamp(0.0, 1.0));
            gl.uniform_1_f32(program.at("u_alpha_scale"), look.alpha_scale);
            gl.uniform_1_i32(program.at("u_soft_edge"), look.soft_edge as i32);
            let soft = look.soft_particle.unwrap_or([0.0; 3]);
            gl.uniform_3_f32(program.at("u_soft_particle"), soft[0], soft[1], soft[2]);
            gl.uniform_1_i32(program.at("u_luminance_alpha"), look.luminance_alpha as i32);
            let step = look.alpha_step.map_or([0.0; 3], |[centre, steepness]| [1.0, centre, steepness]);
            gl.uniform_3_f32(program.at("u_alpha_step"), step[0], step[1], step[2]);
            gl.uniform_2_f32(program.at("u_sprite_cells"), draw.cells[0], draw.cells[1]);
            let (bend, amount) = match look.bend {
                None => (0, 0.0),
                Some(Bend::Shimmer(strength)) => (1, strength),
                Some(Bend::Blur(intensity)) => (2, intensity),
            };
            gl.uniform_1_i32(program.at("u_bend"), bend);
            gl.uniform_1_f32(program.at("u_bend_amount"), amount);
            let (mode, source, dest) = match (bend, draw.blend) {
                (1.., _) | (_, Blend::Alpha) => (0, glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA),
                (_, Blend::Additive) => (1, glow::ONE, glow::ONE),
                (_, Blend::Premultiplied) => (2, glow::ONE, glow::ONE_MINUS_SRC_ALPHA),
            };
            gl.uniform_1_i32(program.at("u_blend"), mode);
            gl.blend_func_separate(source, dest, glow::ZERO, glow::ONE);
            match (draw.model, &self.effect_models, cards) {
                (Some(model), Some(models), _) => {
                    let Some(&(first, corners)) = models.ranges.get(model) else { continue };
                    gl.bind_vertex_array(Some(models.vao));
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(models.instances));
                    // GL 3.3 has no base instance, so the instance attributes start at this run instead.
                    let base = (draw.first * INSTANCE * 4) as i32;
                    for (index, size, offset) in [(2, 4, 0), (3, 3, 16), (4, 3, 28), (5, 3, 40), (6, 3, 52), (7, 3, 64)] {
                        gl.vertex_attrib_pointer_f32(index, size, glow::FLOAT, false, (INSTANCE * 4) as i32, base + offset);
                    }
                    gl.uniform_1_i32(program.at("u_model"), 1);
                    gl.draw_arrays_instanced(glow::TRIANGLES, first, corners, draw.count as i32);
                }
                (None, _, Some(vao)) => {
                    gl.bind_vertex_array(Some(vao));
                    gl.uniform_1_i32(program.at("u_model"), 0);
                    gl.draw_arrays(glow::TRIANGLES, draw.first as i32, draw.count as i32);
                }
                _ => {}
            }
        }
    }

    fn is_water(&self, material: Option<usize>) -> bool {
        material.and_then(|at| self.materials.get(at)).is_some_and(|(_, m)| m.water)
    }

    /// The shapes the game draws only into depth, set to the far plane over what is drawn before them so what is drawn after shows through.
    unsafe fn override_depth(&self, gl: &glow::Context, program: &Program, scene: &Scene, mesh: usize) {
        let overrides: Vec<&Draw> = scene.draws.iter().filter(|d| d.material.as_ref().is_some_and(|m| m.depth_override)).collect();
        if overrides.is_empty() {
            return;
        }
        gl.use_program(Some(program.id));
        self.bind_rig(gl, program, Some(mesh));
        gl.uniform_matrix_4_f32_slice(program.at("u_light_clip"), false, &scene.clip);
        let culled = gl.is_enabled(glow::CULL_FACE);
        gl.disable(glow::CULL_FACE);
        gl.color_mask(false, false, false, false);
        gl.depth_func(glow::ALWAYS);
        for draw in overrides {
            gl.draw_elements(glow::TRIANGLES, draw.count as i32, glow::UNSIGNED_INT, (draw.first * 4) as i32);
        }
        gl.depth_func(glow::LESS);
        gl.color_mask(true, true, true, true);
        if culled {
            gl.enable(glow::CULL_FACE);
        }
    }

    /// The area's screen fog over everything drawn so far, read back from the picture's depth.
    unsafe fn draw_fog(&self, gl: &glow::Context, program: &Program, scene: &Scene, targets: &Targets, shadow_map: glow::Texture, empty: glow::VertexArray) {
        let (Some(lighting), Some(sky)) = (scene.lighting.as_deref(), self.sky.as_ref()) else { return };
        let (Some(fog), Some([texture, heights])) = (lighting.fog.as_ref(), sky.fog) else { return };
        let Some(unclip) = invert(&scene.clip) else { return };
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(targets.msaa));
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(targets.resolve));
        gl.blit_framebuffer(0, 0, targets.size.0, targets.size.1, 0, 0, targets.size.0, targets.size.1, glow::DEPTH_BUFFER_BIT, glow::NEAREST);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(targets.msaa));
        gl.use_program(Some(program.id));
        gl.active_texture(glow::TEXTURE0 + SHADOW_UNIT);
        gl.bind_texture(glow::TEXTURE_2D, Some(shadow_map));
        gl.uniform_1_i32(program.at("u_shadow"), SHADOW_UNIT as i32);
        gl.uniform_matrix_4_f32_slice(program.at("u_light_clip"), false, &scene.light_clip);
        gl.uniform_1_i32(program.at("u_lit"), 1);
        self.bind_sky(gl, program, Some(lighting), SKY_UNITS, scene.time);
        for (unit, name, id) in [(DEPTH_UNIT, "u_depth", targets.depth), (FOG_HEIGHTS_UNIT, "u_heights", heights), (FOG_TEXTURE_UNIT, "u_fog_texture", texture)] {
            gl.active_texture(glow::TEXTURE0 + unit);
            gl.bind_texture(glow::TEXTURE_2D, Some(id));
            gl.uniform_1_i32(program.at(name), unit as i32);
        }
        gl.uniform_matrix_4_f32_slice(program.at("u_unclip"), false, &unclip);
        gl.uniform_3_f32(program.at("u_eye"), scene.eye[0], scene.eye[1], scene.eye[2]);
        gl.uniform_2_f32(program.at("u_screen"), targets.size.0 as f32, targets.size.1 as f32);
        gl.uniform_2_f32(program.at("u_height_span"), fog.span[0], fog.span[1]);
        let env = &lighting.env;
        let [r, g, b, alpha] = env.fog.colour;
        // The wind's burn map, which only the game's simulation fills, is empty: it neither moves the fog nor thins it.
        let opacity = 1.0;
        gl.uniform_4_f32(program.at("u_fog_top"), r, g, b, alpha * opacity * 0.02);
        gl.uniform_4_f32(program.at("u_fog_bottom"), r / 3.5, g / 3.5, b / 3.5, alpha * opacity * 0.1);
        let layers = (env.fog.layers + 0.5).floor().clamp(0.0, 10.0);
        gl.uniform_4_f32(program.at("u_fog_shape"), layers, env.fog.thickness, env.fog.turbulence, FOG_ABOVE_GROUND);
        let strength = env.wind[3] * fog.wind_speed;
        gl.uniform_2_f32(program.at("u_fog_velocity"), env.wind[0] * strength, env.wind[1] * strength);
        gl.uniform_4_f32(program.at("u_fog_ambient"), fog.ambient[0], fog.ambient[1], fog.ambient[2], fog.occlusion);
        let [x, y] = fog.thinned_at.unwrap_or_default();
        let feathering = if fog.thinned_at.is_some() { env.fog.disperse[1] } else { 0.0 };
        gl.uniform_4_f32(program.at("u_fog_thinning"), x, y, env.fog.disperse[0], feathering);
        gl.uniform_1_f32(program.at("u_time"), scene.time);
        gl.disable(glow::DEPTH_TEST);
        gl.depth_mask(false);
        gl.enable(glow::BLEND);
        gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
        gl.bind_vertex_array(Some(empty));
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
        for unit in [DEPTH_UNIT, FOG_HEIGHTS_UNIT, FOG_TEXTURE_UNIT] {
            gl.active_texture(glow::TEXTURE0 + unit);
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
        gl.active_texture(glow::TEXTURE0);
        gl.enable(glow::DEPTH_TEST);
    }

    /// Draws the water over a copy of the picture and depth beneath it, which it looks through.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_water(&self, gl: &glow::Context, program: &Program, scene: &Scene, materials: &[Option<usize>], vao: glow::VertexArray, targets: &Targets, shadow_map: glow::Texture) {
        let waters: Vec<(&Draw, Option<usize>)> = scene.draws.iter().zip(materials.iter().copied()).filter(|(d, m)| !d.hidden && self.is_water(*m)).collect();
        if waters.is_empty() {
            return;
        }
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(targets.msaa));
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(targets.resolve));
        gl.blit_framebuffer(0, 0, targets.size.0, targets.size.1, 0, 0, targets.size.0, targets.size.1, glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT, glow::NEAREST);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(targets.msaa));
        gl.disable(glow::BLEND);
        gl.enable(glow::DEPTH_TEST);
        gl.depth_func(glow::LESS);
        gl.depth_mask(true);
        gl.use_program(Some(program.id));
        gl.active_texture(glow::TEXTURE2);
        gl.bind_texture(glow::TEXTURE_2D, Some(shadow_map));
        gl.uniform_1_i32(program.at("u_shadow"), 2);
        gl.uniform_matrix_4_f32_slice(program.at("u_light_clip"), false, &scene.light_clip);
        gl.uniform_1_i32(program.at("u_lit"), scene.lit as i32);
        gl.uniform_matrix_4_f32_slice(program.at("u_clip"), false, &scene.clip);
        for (name, v) in [("u_eye", scene.eye), ("u_key", scene.key), ("u_up", scene.up)] {
            gl.uniform_3_f32(program.at(name), v[0], v[1], v[2]);
        }
        gl.uniform_1_f32(program.at("u_reach"), scene.reach);
        gl.uniform_2_f32(program.at("u_depth_range"), scene.depth_range[0], scene.depth_range[1]);
        gl.uniform_2_f32(program.at("u_screen"), targets.size.0 as f32, targets.size.1 as f32);
        gl.uniform_1_f32(program.at("u_time"), scene.time);
        self.bind_sky(gl, program, scene.lighting.as_deref(), SKY_UNITS, scene.time);
        let default = crate::parsers::env::Environment::default();
        let env = scene.lighting.as_ref().map_or(&default, |l| &l.env);
        let water = env.open_water;
        gl.uniform_4_f32(program.at("u_water"), water[0], water[1], water[2], water[3]);
        gl.uniform_1_f32(program.at("u_reflectiveness"), env.reflectiveness);
        gl.uniform_1_i32(program.at("u_surface"), 1);
        gl.uniform_1_i32(program.at("u_picture"), PICTURE_UNIT as i32);
        gl.uniform_1_i32(program.at("u_depth"), DEPTH_UNIT as i32);
        gl.active_texture(glow::TEXTURE0 + PICTURE_UNIT);
        gl.bind_texture(glow::TEXTURE_2D, Some(targets.picture));
        gl.active_texture(glow::TEXTURE0 + DEPTH_UNIT);
        gl.bind_texture(glow::TEXTURE_2D, Some(targets.depth));
        gl.bind_vertex_array(Some(vao));
        for (draw, material) in waters {
            let material = material.and_then(|at| self.materials.get(at)).map(|(_, m)| m);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, material.and_then(|m| m.surface));
            gl.uniform_1_i32(program.at("u_surface_kind"), material.filter(|m| m.surface.is_some()).map_or(0, |m| m.kind));
            gl.draw_elements(glow::TRIANGLES, draw.count as i32, glow::UNSIGNED_INT, (draw.first * 4) as i32);
        }
        for unit in [PICTURE_UNIT, DEPTH_UNIT] {
            gl.active_texture(glow::TEXTURE0 + unit);
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
        gl.active_texture(glow::TEXTURE0);
        gl.depth_mask(false);
    }

    /// Binds the sky's two cubemaps at `cubes`, the area's point lights and the environment's light, its clouds as they lie `time` seconds in.
    unsafe fn bind_sky(&self, gl: &glow::Context, program: &Program, lighting: Option<&Lighting>, cubes: [u32; 2], time: f32) {
        let sky = self.sky.as_ref().filter(|_| lighting.is_some());
        gl.uniform_1_i32(program.at("u_env"), lighting.is_some() as i32);
        gl.uniform_1_i32(program.at("u_diffuse_cube"), cubes[0] as i32);
        gl.uniform_1_i32(program.at("u_specular_cube"), cubes[1] as i32);
        gl.active_texture(glow::TEXTURE0 + cubes[0]);
        gl.bind_texture(glow::TEXTURE_CUBE_MAP, sky.and_then(|s| s.diffuse));
        gl.active_texture(glow::TEXTURE0 + cubes[1]);
        gl.bind_texture(glow::TEXTURE_CUBE_MAP, sky.and_then(|s| s.specular));
        let lights = sky.and_then(|s| s.lights);
        gl.active_texture(glow::TEXTURE0 + LIGHTS_UNIT);
        gl.bind_texture(glow::TEXTURE_2D, lights.map(|(t, _)| t));
        gl.uniform_1_i32(program.at("u_lights"), LIGHTS_UNIT as i32);
        gl.uniform_1_i32(program.at("u_light_count"), lights.map_or(0, |(_, n)| n));
        let noise = sky.and_then(|s| s.noise);
        gl.active_texture(glow::TEXTURE0 + NOISE_UNIT);
        gl.bind_texture(glow::TEXTURE_2D, noise);
        gl.uniform_1_i32(program.at("u_cloud_noise"), NOISE_UNIT as i32);
        gl.active_texture(glow::TEXTURE0);
        let shadowed = lighting.is_some_and(|l| l.env.shadows);
        gl.uniform_1_i32(program.at("u_sun_shadows"), shadowed as i32);
        let clouds = lighting.map(|l| l.env.clouds).filter(|_| shadowed && noise.is_some());
        let [intensity, midpoint, sharpness, frequency] = clouds.map_or([0.0; 4], |c| [c.intensity, c.midpoint, c.sharpness, c.frequency]);
        gl.uniform_4_f32(program.at("u_clouds"), intensity, midpoint, sharpness, frequency);
        let [vx, vy] = clouds.map_or([0.0; 2], |c| c.velocity);
        let speed = vx.hypot(vy);
        let (across_x, across_y) = if speed > 0.1 { (vx / speed, vy / speed) } else { (1.0, 0.0) };
        gl.uniform_3_f32(program.at("u_cloud_drift"), across_x, across_y, speed * time);
        let Some(lighting) = lighting else { return };
        let toward = lighting.env.sun_toward;
        gl.uniform_3_f32(program.at("u_sun_travel"), toward[0], toward[1], toward[2]);
        if !self.embedded {
            gl.enable(glow::TEXTURE_CUBE_MAP_SEAMLESS);
        }
        let env = &lighting.env;
        gl.uniform_3_f32(program.at("u_sun"), env.sun[0], env.sun[1], env.sun[2]);
        gl.uniform_1_f32(program.at("u_sky"), env.sky);
        gl.uniform_1_f32(program.at("u_sky_per_light"), env.sky_per_light);
        let turn = crate::parsers::env::cube_turn(env.cube_angles);
        // Rows go in as columns, so the shader's matrix times a direction is that direction times the game's matrix.
        gl.uniform_matrix_3_f32_slice(program.at("u_cube_turn"), false, turn.as_flattened());
        let has = sky.map_or(0, |s| s.diffuse.is_some() as i32 | (s.specular.is_some() as i32) << 1);
        gl.uniform_1_i32(program.at("u_has_sky"), has);
        gl.uniform_1_f32(program.at("u_specular_size"), sky.map_or(1.0, |s| s.specular_size));
        gl.uniform_1_f32(program.at("u_specular_levels"), sky.map_or(1.0, |s| s.specular_levels));
    }

    /// Sends this frame's bone matrices, into a texture kept while it is big enough.
    unsafe fn palette(&mut self, gl: &glow::Context, palette: Option<&Vec<f32>>) -> Result<(), String> {
        self.palette_sent = false;
        let Some(palette) = palette else { return Ok(()) };
        let texels = palette.len() / 4;
        let rows = texels.div_ceil(RIG_WIDTH).max(1);
        let mut padded = palette.clone();
        padded.resize(rows * RIG_WIDTH * 4, 0.0);
        gl.active_texture(glow::TEXTURE0 + PALETTE_UNIT);
        match self.palette {
            Some((texture, held)) if held >= rows * RIG_WIDTH => {
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, RIG_WIDTH as i32, rows as i32, glow::RGBA, glow::FLOAT, glow::PixelUnpackData::Slice(floats(&padded)));
            }
            old => {
                if let Some((texture, _)) = old {
                    gl.delete_texture(texture);
                }
                self.palette = None;
                gl.active_texture(glow::TEXTURE0);
                if let Some((texture, rows)) = data_texture(gl, floats(&padded), false)? {
                    self.palette = Some((texture, rows as usize * RIG_WIDTH));
                }
            }
        }
        gl.active_texture(glow::TEXTURE0);
        self.palette_sent = self.palette.is_some();
        Ok(())
    }

    /// Binds the mesh's rig and the frame's bone matrices to a program that bends them; a mesh with no rig, or no matrices this frame, is drawn still.
    unsafe fn bind_rig(&self, gl: &glow::Context, program: &Program, mesh: Option<usize>) {
        let rig = mesh.and_then(|m| self.meshes.get(m)).and_then(|m| m.rig.as_ref()).zip(self.palette.filter(|_| self.palette_sent));
        gl.uniform_1_i32(program.at("u_rig_from"), rig.map_or(-1, |(r, _)| r.from as i32));
        if let Some((rig, (palette, _))) = rig {
            for (unit, texture) in [(RIG_BIND_UNIT, rig.bind), (RIG_SKIN_UNIT, rig.skin), (PALETTE_UNIT, palette)] {
                gl.active_texture(glow::TEXTURE0 + unit);
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            }
            gl.active_texture(glow::TEXTURE0);
        }
    }

    unsafe fn bind_material(&self, gl: &glow::Context, program: &Program, material: Option<usize>) {
        let material = material.and_then(|at| self.materials.get(at)).map(|(_, m)| m);
        let colour = material.and_then(|m| m.colour);
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, colour);
        gl.uniform_1_i32(program.at("u_has_colour"), colour.is_some() as i32);
        gl.uniform_1_f32(program.at("u_cut"), material.map_or(0.0, |m| m.cut));
        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, material.and_then(|m| m.surface));
        gl.uniform_1_i32(program.at("u_surface_kind"), material.filter(|m| m.surface.is_some()).map_or(0, |m| m.kind));
        let glow = material.filter(|m| m.glow_texture.is_some());
        gl.active_texture(glow::TEXTURE3);
        gl.bind_texture(glow::TEXTURE_2D, glow.and_then(|m| m.glow_texture));
        gl.active_texture(glow::TEXTURE4);
        gl.bind_texture(glow::TEXTURE_2D, glow.and_then(|m| m.glow_mask));
        gl.active_texture(glow::TEXTURE0);
        gl.uniform_1_i32(program.at("u_glow_kind"), glow.map_or(0, |m| if m.glow_mask.is_some() { 2 } else { 1 }));
        let colour = glow.map_or([0.0; 3], |m| m.glow_colour);
        gl.uniform_3_f32(program.at("u_glow_colour"), colour[0], colour[1], colour[2]);
    }

    unsafe fn render(&mut self, gl: &glow::Context, size: (i32, i32), scene: &Scene) -> Result<(), String> {
        self.setup(gl)?;
        self.targets(gl, size)?;
        let mesh = self.mesh(gl, scene)?;
        self.palette(gl, scene.palette.as_deref())?;
        let materials = self.materials(gl, &scene.draws)?;
        self.sky(gl, scene.lighting.as_ref())?;
        let effect_textures = self.effect_inputs(gl, scene)?;
        let shading = scene.lighting.as_ref().and_then(|l| l.game.get().cloned()).filter(|s| !s.pipelines.is_empty());
        if !matches!((&self.game, &shading), (Some(game), Some(source)) if Arc::ptr_eq(&game.source, source)) {
            if let Some(old) = self.game.take() {
                old.delete(gl);
            }
            if let Some(source) = shading {
                self.game = Some(super::game::GpuGame::new(gl, source, self.anisotropy)?);
            }
        }
        let game_vao = mesh.and_then(|m| self.meshes[m].game.map(|(vao, _)| vao));
        let ready = match (&mut self.game, game_vao) {
            (Some(game), Some(_)) => {
                let wanted: Vec<usize> = scene.draws.iter().filter(|d| !d.hidden).filter_map(|d| d.game).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
                let ready = game.prepare(gl, &wanted);
                self.game_pending = !game.settled(&wanted);
                ready
            }
            _ => {
                self.game_pending = false;
                Vec::new()
            }
        };
        let by_game = |draw: &Draw| draw.game.is_some_and(|at| ready.get(at).copied().unwrap_or(false));
        let (Some(programs), Some(targets), Some((shadow_fbo, shadow_map)), Some(empty)) = (&self.programs, &self.targets, self.shadow, self.empty) else {
            return Ok(());
        };
        gl.disable(glow::SCISSOR_TEST);
        gl.disable(glow::BLEND);
        gl.color_mask(true, true, true, true);

        if let (Some(mesh), true) = (mesh, scene.lit) {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(shadow_fbo));
            gl.viewport(0, 0, SHADOW_SIZE, SHADOW_SIZE);
            gl.depth_mask(true);
            gl.clear_depth_f32(1.0);
            gl.clear(glow::DEPTH_BUFFER_BIT);
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LESS);
            gl.disable(glow::CULL_FACE);
            gl.enable(glow::POLYGON_OFFSET_FILL);
            gl.polygon_offset(2.0, 4.0);
            let program = &programs.shadow;
            gl.use_program(Some(program.id));
            self.bind_rig(gl, program, Some(mesh));
            gl.uniform_matrix_4_f32_slice(program.at("u_light_clip"), false, &scene.light_clip);
            gl.uniform_1_i32(program.at("u_colour"), 0);
            gl.bind_vertex_array(Some(self.meshes[mesh].vao));
            // A material the game draws only as a shadow still casts one.
            for (draw, material) in scene.draws.iter().zip(&materials) {
                let material = material.and_then(|at| self.materials.get(at)).map(|(_, m)| m);
                if draw.shadowless || material.is_some_and(|m| m.water) || draw.material.as_ref().is_some_and(|m| m.minimap_only || m.depth_override) {
                    continue;
                }
                let cut = material.map_or(0.0, |m| m.cut);
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, material.and_then(|m| m.colour).filter(|_| cut > 0.0));
                gl.uniform_1_f32(program.at("u_cut"), cut);
                gl.draw_elements(glow::TRIANGLES, draw.count as i32, glow::UNSIGNED_INT, (draw.first * 4) as i32);
            }
            gl.disable(glow::POLYGON_OFFSET_FILL);
        }

        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(targets.msaa));
        gl.viewport(0, 0, size.0, size.1);
        gl.depth_mask(true);
        gl.clear_depth_f32(1.0);
        gl.clear(glow::DEPTH_BUFFER_BIT);
        gl.disable(glow::DEPTH_TEST);
        gl.disable(glow::CULL_FACE);
        let (top, bottom) = if scene.dark { ([0.125, 0.13, 0.165], [0.06, 0.06, 0.075]) } else { ([0.975, 0.975, 0.99], [0.87, 0.87, 0.9]) };
        gl.use_program(Some(programs.backdrop.id));
        gl.uniform_3_f32(programs.backdrop.at("u_top"), top[0], top[1], top[2]);
        gl.uniform_3_f32(programs.backdrop.at("u_bottom"), bottom[0], bottom[1], bottom[2]);
        gl.bind_vertex_array(Some(empty));
        gl.draw_arrays(glow::TRIANGLES, 0, 3);

        let shadow_uniforms = |program: &Program| {
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, Some(shadow_map));
            gl.uniform_1_i32(program.at("u_shadow"), 2);
            gl.uniform_matrix_4_f32_slice(program.at("u_light_clip"), false, &scene.light_clip);
            gl.uniform_1_i32(program.at("u_lit"), scene.lit as i32);
        };
        gl.enable(glow::DEPTH_TEST);
        gl.depth_func(glow::LESS);
        let cull = |on: bool| {
            if on && scene.cull {
                gl.enable(glow::CULL_FACE);
                gl.cull_face(glow::BACK);
                gl.front_face(glow::CW);
            } else {
                gl.disable(glow::CULL_FACE);
            }
        };
        // Shapes the game's shaders draw, in the client's order: before its depth overrides, after them, and blended below and over the water.
        let mut stages: [Vec<(usize, usize, usize)>; 4] = Default::default();
        if let Some(game) = &self.game {
            for draw in scene.draws.iter().filter(|d| !d.hidden && by_game(d)) {
                let Some(at) = draw.game else { continue };
                let stage = match game.source.pipelines[at].mode {
                    0..=8 => 0,
                    13 => 2,
                    17 => 3,
                    _ => 1,
                };
                stages[stage].push((draw.first, draw.count, at));
            }
        }
        let mut shared = None;
        if let Some(mesh) = mesh {
            let program = &programs.mesh;
            gl.use_program(Some(program.id));
            self.bind_rig(gl, program, Some(mesh));
            shadow_uniforms(program);
            gl.uniform_matrix_4_f32_slice(program.at("u_clip"), false, &scene.clip);
            gl.uniform_1_i32(program.at("u_colour"), 0);
            gl.uniform_1_i32(program.at("u_surface"), 1);
            gl.uniform_1_i32(program.at("u_glow"), 3);
            gl.uniform_1_i32(program.at("u_glow_mask"), 4);
            for (name, v) in [("u_eye", scene.eye), ("u_key", scene.key), ("u_fill", scene.fill), ("u_up", scene.up), ("u_flat_light", scene.flat_light)] {
                gl.uniform_3_f32(program.at(name), v[0], v[1], v[2]);
            }
            gl.uniform_1_f32(program.at("u_reach"), scene.reach);
            gl.uniform_1_i32(program.at("u_wire"), 0);
            self.bind_sky(gl, program, scene.lighting.as_deref(), SKY_UNITS, scene.time);
            cull(true);
            gl.bind_vertex_array(Some(self.meshes[mesh].vao));
            let opaque = |draw: &Draw| draw.material.as_ref().is_none_or(|m| m.opaque);
            for later in [false, true] {
                if later {
                    if let (Some(game), Some(vao)) = (self.game.as_mut().filter(|_| stages.iter().any(|s| !s.is_empty())), game_vao) {
                        let lighting = scene.lighting.as_deref();
                        let sky = self.sky.as_ref().filter(|s| lighting.is_some_and(|l| std::ptr::eq(Arc::as_ptr(&s.source), l)));
                        let light_rows: [[f32; 4]; 4] = std::array::from_fn(|r| std::array::from_fn(|c| scene.light_clip[c * 4 + r]));
                        let to_texels = [[0.5, 0.0, 0.0, 0.5], [0.0, 0.5, 0.0, 0.5], [0.0, 0.0, 0.5, 0.5], [0.0, 0.0, 0.0, 1.0]];
                        let sun_shadow = std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|k| to_texels[r][k] * light_rows[k][c]).sum()));
                        let frame = super::game::Frame { view: scene.view, projection: scene.projection, eye: scene.eye, size, time: scene.time, lighting, sun_shadow, shadow_size: SHADOW_SIZE };
                        game.send_frame(gl, &frame, [sky.is_some_and(|s| s.diffuse.is_some()), sky.is_some_and(|s| s.specular.is_some())]);
                        let given = super::game::Shared { noise: sky.and_then(|s| s.noise), diffuse: sky.and_then(|s| s.diffuse), specular: sky.and_then(|s| s.specular), shadow: shadow_map, depth: targets.turned.1 };
                        game.draw(gl, vao, &stages[0], &given);
                        shared = Some((vao, given));
                    }
                    gl.bind_vertex_array(Some(self.meshes[mesh].vao));
                    self.override_depth(gl, &programs.depth_override, scene, mesh);
                    if let (Some(game), Some((vao, given))) = (&self.game, &shared) {
                        game.draw(gl, *vao, &stages[1], given);
                        gl.bind_vertex_array(Some(self.meshes[mesh].vao));
                    }
                    gl.use_program(Some(program.id));
                }
                for (draw, material) in scene.draws.iter().zip(&materials).filter(|(d, m)| !d.hidden && !self.is_water(**m) && opaque(d) != later && !by_game(d)) {
                    self.bind_material(gl, program, *material);
                    gl.uniform_3_f32(program.at("u_tint"), draw.tint[0], draw.tint[1], draw.tint[2]);
                    gl.uniform_1_f32(program.at("u_darkest"), draw.darkest);
                    gl.draw_elements(glow::TRIANGLES, draw.count as i32, glow::UNSIGNED_INT, (draw.first * 4) as i32);
                }
            }
            if scene.wireframe && !self.embedded {
                let ink = if scene.dark { [1.0, 1.0, 1.0, 0.27] } else { [0.0, 0.0, 0.0, 0.27] };
                gl.uniform_1_i32(program.at("u_wire"), 1);
                gl.uniform_4_f32(program.at("u_wire_colour"), ink[0], ink[1], ink[2], ink[3]);
                gl.polygon_mode(glow::FRONT_AND_BACK, glow::LINE);
                gl.enable(glow::POLYGON_OFFSET_LINE);
                gl.polygon_offset(-1.0, -1.0);
                gl.depth_func(glow::LEQUAL);
                gl.depth_mask(false);
                gl.enable(glow::BLEND);
                gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                for draw in scene.draws.iter().filter(|d| !d.hidden) {
                    gl.draw_elements(glow::TRIANGLES, draw.count as i32, glow::UNSIGNED_INT, (draw.first * 4) as i32);
                }
                gl.polygon_mode(glow::FRONT_AND_BACK, glow::FILL);
                gl.disable(glow::POLYGON_OFFSET_LINE);
                gl.depth_func(glow::LESS);
            }
            cull(false);
        }
        let blended = |runs: &[(usize, usize, usize)], keeps_depth: bool| {
            let (Some(game), Some((vao, given)), false) = (&self.game, &shared, runs.is_empty()) else { return };
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LEQUAL);
            gl.depth_mask(keeps_depth);
            gl.enable(glow::BLEND);
            gl.blend_func_separate(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA, glow::ONE_MINUS_DST_ALPHA, glow::ONE);
            cull(true);
            game.draw(gl, *vao, runs, given);
            cull(false);
            gl.depth_func(glow::LESS);
            gl.depth_mask(false);
        };
        if !stages[2].is_empty() || !stages[3].is_empty() {
            let (w, h) = size;
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(targets.msaa));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(targets.resolve));
            gl.blit_framebuffer(0, 0, w, h, 0, 0, w, h, glow::DEPTH_BUFFER_BIT, glow::NEAREST);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(targets.resolve));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(targets.turned.0));
            gl.blit_framebuffer(0, 0, w, h, 0, h, w, 0, glow::DEPTH_BUFFER_BIT, glow::NEAREST);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(targets.msaa));
        }
        blended(&stages[2], false);

        let (program, ground) = (&programs.ground, &scene.ground);
        gl.use_program(Some(program.id));
        shadow_uniforms(program);
        gl.uniform_1_i32(program.at("u_lit"), (scene.lit && ground.shaded) as i32);
        gl.uniform_matrix_4_f32_slice(program.at("u_clip"), false, &scene.clip);
        for (name, v) in [("u_eye", ground.eye), ("u_ray", ground.ray), ("u_across", ground.across), ("u_rise", ground.rise), ("u_line", ground.line)] {
            gl.uniform_3_f32(program.at(name), v[0], v[1], v[2]);
        }
        gl.uniform_1_i32(program.at("u_axis"), ground.axis);
        gl.uniform_1_f32(program.at("u_level"), ground.level);
        gl.uniform_1_f32(program.at("u_step"), ground.step);
        gl.depth_mask(false);
        gl.enable(glow::BLEND);
        gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
        gl.bind_vertex_array(Some(empty));
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
        if let Some(mesh) = mesh {
            self.draw_water(gl, &programs.water, scene, &materials, self.meshes[mesh].vao, targets, shadow_map);
        }
        blended(&stages[3], true);
        if scene.lit {
            self.draw_fog(gl, &programs.fog, scene, targets, shadow_map, empty);
        }
        if let Some(effects) = &scene.effects {
            self.draw_effects(gl, &programs.effect, scene, effects, self.effect_buffer.map(|(vao, _)| vao), &effect_textures, targets, shadow_map);
        }
        gl.disable(glow::BLEND);
        gl.depth_mask(true);
        gl.disable(glow::DEPTH_TEST);

        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(targets.msaa));
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(targets.resolve));
        gl.blit_framebuffer(0, 0, size.0, size.1, 0, 0, size.0, size.1, glow::COLOR_BUFFER_BIT, glow::NEAREST);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(m: &[f32; 16], p: [f32; 3]) -> [f32; 4] {
        std::array::from_fn(|r| m[r] * p[0] + m[4 + r] * p[1] + m[8 + r] * p[2] + m[12 + r])
    }

    #[test]
    fn a_picture_point_goes_back_to_where_it_was_seen() {
        let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let cam = Camera::orbit(&super::super::navigate::Pose::default(), true, [120.0, -40.0, 30.0], 900.0, rect);
        let clip = clip_matrix(&cam, rect, [120.0, -40.0, 30.0], 400.0);
        let unclip = invert(&clip).unwrap();
        for p in [[0.0, 0.0, 0.0], [300.0, 120.0, -80.0], [-50.0, 400.0, 20.0]] {
            let seen = apply(&clip, p);
            let ndc = [seen[0] / seen[3], seen[1] / seen[3], seen[2] / seen[3]];
            let back = apply(&unclip, ndc);
            let back = [back[0] / back[3], back[1] / back[3], back[2] / back[3]];
            assert!(back.iter().zip(p).all(|(b, p)| (b - p).abs() < 0.05), "{back:?} for {p:?}");
        }
    }

    #[test]
    fn the_card_puts_points_where_the_software_camera_does() {
        let rect = Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(640.0, 480.0));
        let mut cam = Camera::orbit(&super::super::navigate::Pose::default(), true, [5.0, -3.0, -40.0], 260.0, rect);
        cam.center += egui::vec2(30.0, -12.0);
        let m = clip_matrix(&cam, rect, [5.0, -3.0, -40.0], 100.0);
        for p in [[0.0, 0.0, 0.0], [40.0, -25.0, -90.0], [-60.0, 10.0, 5.0]] {
            let (screen, depth) = cam.project(p).expect("in front of the camera");
            let c = apply(&m, p);
            let (x, y) = (c[0] / c[3], c[1] / c[3]);
            let expected = ((screen.x - rect.center().x) / (rect.width() * 0.5), -(screen.y - rect.center().y) / (rect.height() * 0.5));
            assert!((x - expected.0).abs() < 1e-4 && (y - expected.1).abs() < 1e-4, "{:?} went to {:?}, not {:?}", p, (x, y), expected);
            assert!((c[3] - depth).abs() < 1e-3);
            assert!((-1.0..1.0).contains(&(c[2] / c[3])));
        }
    }

    #[test]
    fn the_shadow_map_sees_points_nearer_the_light_as_shallower() {
        let toward = super::super::norm([0.3, -0.2, -0.9]);
        let m = light_matrix(toward, [1.0, 2.0, 3.0], 50.0);
        let near = apply(&m, [1.0 + toward[0] * 20.0, 2.0 + toward[1] * 20.0, 3.0 + toward[2] * 20.0]);
        let far = apply(&m, [1.0 - toward[0] * 20.0, 2.0 - toward[1] * 20.0, 3.0 - toward[2] * 20.0]);
        assert!(near[2] < far[2]);
        assert!(near[0].abs() < 1e-5 && near[1].abs() < 1e-5);
    }

    #[test]
    fn linear_depth_recovers_view_depth_from_clip_z() {
        let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(640.0, 480.0));
        let cam = Camera::orbit(&super::super::navigate::Pose::default(), true, [0.0, 0.0, 0.0], 200.0, rect);
        let m = clip_matrix(&cam, rect, [0.0, 0.0, 0.0], 100.0);
        let [near, far] = depth_range(&cam, [0.0, 0.0, 0.0], 100.0);
        for p in [[0.0, 0.0, 0.0], [30.0, -20.0, -50.0], [-40.0, 15.0, 10.0]] {
            let c = apply(&m, p);
            let d = c[2] / c[3] * 0.5 + 0.5;
            let ndc = d * 2.0 - 1.0;
            let recovered = (2.0 * near * far) / ((far + near) - ndc * (far - near));
            assert!((recovered - c[3]).abs() < 1e-2, "{:?}: recovered {}, expected {}", p, recovered, c[3]);
        }
    }
}
