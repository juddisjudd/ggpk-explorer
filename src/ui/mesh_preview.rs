//! 3D preview for `.fmt`/`.tgm`/`.smd` meshes and `.ast` skeletons, projected in
//! software into a picture with a depth test per pixel: orbit/zoom/pan camera, each shape's colour
//! texture, and a lit view from its normal and gloss maps with a shadow; optional wireframe.

use crate::parsers::model::dolm::{Dolm, IndexBuffer};
use crate::parsers::model::{ast, fmt, smd, tgm, ModelFile};
use crate::ui::material_viewer::SurfaceMap;
use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

mod game;
mod gpu;
mod navigate;

pub use game::{texture_paths, GamePipeline, GameShading, HalfTexture, GGX_LOOKUP};

const MAX_TRIS: usize = 300_000;
const MAX_WIRE_TRIS: usize = 60_000;

/// What each material gives the preview, by material path (`None` = the material could not be read).
pub type Materials = HashMap<String, Option<Arc<Material>>>;

/// A material as the preview draws it.
pub struct Material {
    pub colour: Option<MeshTexture>,
    /// The map the lit picture reads surface detail from, and how its channels are packed.
    pub surface: Option<(MeshTexture, SurfaceMap)>,
    pub glow: Option<GlowMap>,
    /// A material the game never draws in the world, since it only casts a shadow or shows on the minimap, so its shapes are left out.
    pub hidden: bool,
    /// Shown only on the minimap, so it casts no shadow either.
    pub minimap_only: bool,
    /// A water surface, which the graphics card draws over what lies beneath it.
    pub water: bool,
    /// Drawn by the game only into depth, as the far plane, after its opaque shapes and before the rest, so what is drawn after shows through them (`DepthOverride`).
    pub depth_override: bool,
    /// Drawn in the game's opaque pass, which comes before its depth overrides.
    pub opaque: bool,
}

/// What a material adds after lighting: its texture, the texture whose red masks it, and its colour times its intensity.
pub struct GlowMap {
    pub texture: MeshTexture,
    pub mask: Option<MeshTexture>,
    pub colour: [f32; 3],
}

/// A texture at each halving of its size, so a triangle drawn small reads texels near its own size.
pub struct MeshTexture {
    levels: Vec<Level>,
    /// The alpha it cuts holes below, when any texel is under it.
    cut_out: Option<f32>,
}

/// Whether the game drops a texel of this alpha: its shaders test `alpha - cut + 0.001 < 0`.
fn dropped(alpha: f32, cut: f32) -> bool {
    alpha / 255.0 + 0.001 < cut
}

struct Level {
    width: usize,
    height: usize,
    pixels: Vec<[u8; 4]>,
}

impl MeshTexture {
    pub fn new(image: &image::RgbaImage) -> Self {
        Self::cut_at(image, crate::ui::material_viewer::ALPHA_CUT)
    }

    /// A texture that cuts holes where its alpha is below `cut`.
    pub fn cut_at(image: &image::RgbaImage, cut: f32) -> Self {
        let mut levels = vec![Level { width: image.width().max(1) as usize, height: image.height().max(1) as usize, pixels: image.pixels().map(|p| p.0).collect() }];
        while let Some(smaller) = levels.last().filter(|l| l.width > 1 || l.height > 1).map(Level::halved) {
            levels.push(smaller);
        }
        Self { cut_out: image.pixels().any(|p| dropped(p.0[3] as f32, cut)).then_some(cut), levels }
    }

    /// A texture read as numbers rather than seen, at the levels its `.dds` keeps.
    pub fn from_dds(bytes: &[u8]) -> Result<Self, String> {
        let at = bytes.windows(4).take(64).position(|w| w == b"DDS ").unwrap_or(0);
        let dds = ddsfile::Dds::read(&mut std::io::Cursor::new(&bytes[at..])).map_err(|e| e.to_string())?;
        let surface = image_dds::Surface::from_dds(&dds).map_err(|e| e.to_string())?;
        let texels = surface.decode_rgba8().map_err(|e| e.to_string())?.data;
        let (width, height) = (surface.width as usize, surface.height as usize);
        let mut levels = Vec::new();
        let mut start = 0;
        for mip in 0..surface.mipmaps as usize {
            let (w, h) = ((width >> mip).max(1), (height >> mip).max(1));
            let Some(level) = texels.get(start..start + w * h * 4) else { break };
            levels.push(Level { width: w, height: h, pixels: level.as_chunks::<4>().0.to_vec() });
            start += w * h * 4;
        }
        if levels.is_empty() {
            return Err("the texture holds no texels".to_string());
        }
        Ok(Self { levels, cut_out: None })
    }

    /// The texture in a `.dds` from its first level no wider or taller than `largest`, decoding only that one.
    pub fn from_dds_largest(bytes: &[u8], largest: u32) -> Result<Self, String> {
        let at = bytes.windows(4).take(64).position(|w| w == b"DDS ").unwrap_or(0);
        let dds = ddsfile::Dds::read(&mut std::io::Cursor::new(&bytes[at..])).map_err(|e| e.to_string())?;
        let mips = dds.get_num_mipmap_levels().max(1);
        let (mut mip, mut side) = (0, dds.get_width().max(dds.get_height()));
        while side > largest && mip + 1 < mips {
            mip += 1;
            side /= 2;
        }
        Ok(Self::new(&image_dds::image_from_dds(&dds, mip).map_err(|e| e.to_string())?))
    }

    /// The level for a triangle that spends `share` of the texture's area on each pixel it fills.
    fn level(&self, share: f32) -> &Level {
        let full = &self.levels[0];
        let halvings = ((share * (full.width * full.height) as f32).max(1.0).log2() * 0.5).round() as usize;
        &self.levels[halvings.min(self.levels.len() - 1)]
    }
}

impl Level {
    fn halved(&self) -> Level {
        let (width, height) = ((self.width / 2).max(1), (self.height / 2).max(1));
        let at = |x: usize, y: usize| self.pixels[y.min(self.height - 1) * self.width + x.min(self.width - 1)];
        let pixels = (0..width * height)
            .map(|i| {
                let (x, y) = (i % width * 2, i / width * 2);
                let quad = [at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1)];
                std::array::from_fn(|channel| (quad.iter().map(|p| p[channel] as u32).sum::<u32>() / 4) as u8)
            })
            .collect();
        Level { width, height, pixels }
    }

    /// Blends the four texels around a point, wrapping at the edges the way the game's samplers do.
    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        let (x, y) = (u * self.width as f32 - 0.5, v * self.height as f32 - 0.5);
        let (left, top) = (x.floor(), y.floor());
        let (across, down) = (x - left, y - top);
        let wrap = |i: f32, n: usize| (i as i64).rem_euclid(n as i64) as usize;
        let (xa, xb, ya, yb) = (wrap(left, self.width), wrap(left + 1.0, self.width), wrap(top, self.height), wrap(top + 1.0, self.height));
        let texel = |x: usize, y: usize| self.pixels[y * self.width + x];
        let (a, b, c, d) = (texel(xa, ya), texel(xb, ya), texel(xa, yb), texel(xb, yb));
        std::array::from_fn(|i| {
            let upper = a[i] as f32 + (b[i] as f32 - a[i] as f32) * across;
            let lower = c[i] as f32 + (d[i] as f32 - c[i] as f32) * across;
            upper + (lower - upper) * down
        })
    }
}

/// A cube of sky light in linear floats, its faces in the order +X, -X, +Y, -Y, +Z, -Z, from its largest kept level down.
pub struct CubeMap {
    pub size: usize,
    /// Each level's six faces, four floats a texel, row by row.
    pub levels: Vec<[Vec<f32>; 6]>,
}

impl CubeMap {
    /// The cubemap in a `.dds`, without the levels wider than `largest`.
    pub fn from_dds(bytes: &[u8], largest: usize) -> Result<Self, String> {
        let at = bytes.windows(4).take(64).position(|w| w == b"DDS ").unwrap_or(0);
        let dds = ddsfile::Dds::read(&mut std::io::Cursor::new(&bytes[at..])).map_err(|e| e.to_string())?;
        let surface = image_dds::Surface::from_dds(&dds).map_err(|e| e.to_string())?;
        if surface.layers != 6 || surface.width != surface.height {
            return Err(format!("not a cubemap: {} layers of {}×{}", surface.layers, surface.width, surface.height));
        }
        let (size, mips) = (surface.width as usize, surface.mipmaps as usize);
        let floats = surface.decode_rgbaf32().map_err(|e| e.to_string())?.data;
        let side = |mip: usize| (size >> mip).max(1);
        let layer_len: usize = (0..mips).map(|m| side(m) * side(m) * 4).sum();
        if floats.len() < layer_len * 6 {
            return Err("the cubemap holds fewer texels than its size says".to_string());
        }
        let first = (0..mips).find(|m| side(*m) <= largest).unwrap_or(mips - 1);
        let levels = (first..mips)
            .map(|mip| {
                let start: usize = (0..mip).map(|m| side(m) * side(m) * 4).sum();
                std::array::from_fn(|face| floats[face * layer_len + start..][..side(mip) * side(mip) * 4].to_vec())
            })
            .collect();
        Ok(CubeMap { size: side(first), levels })
    }
}

/// An area's colour table: a cube of colours the finished picture is looked up in, red across, green down and blue deep.
#[derive(Debug, Clone, PartialEq)]
pub struct ColourTable {
    pub side: usize,
    /// Red, green, blue and alpha bytes, sRGB-encoded, red changing fastest.
    pub texels: Vec<u8>,
}

impl ColourTable {
    /// The table in a `.post.dds`: a volume of four-byte texels, red or blue in the low byte.
    pub fn from_dds(bytes: &[u8]) -> Result<Self, String> {
        let at = bytes.windows(4).take(64).position(|w| w == b"DDS ").ok_or("not a DDS file")?;
        let dds = &bytes[at..];
        let word = |offset: usize| dds.get(offset..offset + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or("the DDS header is cut short");
        let (height, width, depth) = (word(12)? as usize, word(16)? as usize, word(24)? as usize);
        let masks = [word(92)?, word(96)?, word(100)?];
        let blue_first = match masks {
            [0xff, 0xff00, 0xff_0000] => false,
            [0xff_0000, 0xff00, 0xff] => true,
            _ => return Err(format!("not a table of four-byte colours: masks {masks:x?}")),
        };
        if word(88)? != 32 {
            return Err(format!("not a table of four-byte colours: {} bits", word(88)?));
        }
        if width == 0 || width != height || width != depth {
            return Err(format!("not a cube of colours: {width}×{height}×{depth}"));
        }
        let mut texels = dds.get(128..128 + width * width * width * 4).ok_or("the table holds fewer colours than its size says")?.to_vec();
        if blue_first {
            texels.as_chunks_mut::<4>().0.iter_mut().for_each(|texel| texel.swap(0, 2));
        }
        Ok(ColourTable { side: width, texels })
    }
}

/// The light an area is drawn in, from its `.env`: the sun and the sky's cubemaps, which only the graphics card draws.
pub struct Lighting {
    pub env: crate::parsers::env::Environment,
    pub diffuse: Option<CubeMap>,
    pub specular: Option<CubeMap>,
    /// What the graphics card grades the finished picture through, as the game does.
    pub colour_table: Option<ColourTable>,
    /// Lamps, torches and fires; only the graphics card draws them.
    pub lights: Vec<PointLight>,
    /// The game's noise texture, which the cloud shadows and the fog are read from.
    pub noise: Option<MeshTexture>,
    pub fog: Option<ScreenFog>,
    /// The game's own shaders for the area's shapes, set once they are found after the area is shown.
    pub game: std::sync::OnceLock<Arc<GameShading>>,
}

/// An area's screen fog as its `ScreenspaceFogEnv` material draws it: the layer texture, the light it adds of its own, how much of the sky reaches it, and the ground it lies over.
pub struct ScreenFog {
    pub texture: MeshTexture,
    pub ambient: [f32; 3],
    pub occlusion: f32,
    /// What the wind's strength is multiplied by, `Speed_multi`.
    pub wind_speed: f32,
    /// Where the fog thins as it does around the player, when the material fixes it in the world rather than on the player.
    pub thinned_at: Option<[f32; 2]>,
    /// The client's height map as halves, every level of it.
    pub heights: Vec<([usize; 2], Vec<u16>)>,
    /// The world the height map spans, in units.
    pub span: [f32; 2],
}

/// A light at a point, as the game's point light: ten times its colour where it stands, fading to nothing at its radius.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointLight {
    pub at: [f32; 3],
    pub colour: [f32; 3],
    pub radius: f32,
}

/// A colour byte as the amount of light it stands for, and that amount back as a byte.
static LINEAR: LazyLock<[f32; 256]> = LazyLock::new(|| std::array::from_fn(|i| (i as f32 / 255.0).powf(2.2)));
static DISPLAY: LazyLock<[u8; 1025]> = LazyLock::new(|| std::array::from_fn(|i| ((i as f32 / 1024.0).powf(1.0 / 2.2) * 255.0 + 0.5) as u8));

const SHADOW_SIZE: usize = 1024;

/// How far toward the key light the model reaches, over a square that faces that light.
struct ShadowMap {
    right: [f32; 3],
    up: [f32; 3],
    toward: [f32; 3],
    centre: [f32; 3],
    radius: f32,
    reach: Vec<f32>,
}

impl ShadowMap {
    fn new(triangles: impl Iterator<Item = [[f32; 3]; 3]>, toward: [f32; 3], centre: [f32; 3], radius: f32) -> Self {
        let right = norm(cross(if toward[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] }, toward));
        let mut map = Self { right, up: cross(toward, right), toward, centre, radius, reach: vec![f32::NEG_INFINITY; SHADOW_SIZE * SHADOW_SIZE] };
        let edge = SHADOW_SIZE as f32 - 1.0;
        for corners in triangles {
            let [a, b, c] = corners.map(|p| map.place(p));
            let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            let (min_x, max_x) = (a[0].min(b[0]).min(c[0]).floor().max(0.0), a[0].max(b[0]).max(c[0]).ceil().min(edge));
            let (min_y, max_y) = (a[1].min(b[1]).min(c[1]).floor().max(0.0), a[1].max(b[1]).max(c[1]).ceil().min(edge));
            if area == 0.0 || !area.is_finite() || min_x > max_x || min_y > max_y {
                continue;
            }
            for y in min_y as usize..=max_y as usize {
                for x in min_x as usize..=max_x as usize {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let wa = ((b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px)) / area;
                    let wb = ((c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px)) / area;
                    let wc = 1.0 - wa - wb;
                    if wa >= 0.0 && wb >= 0.0 && wc >= 0.0 {
                        let cell = &mut map.reach[y * SHADOW_SIZE + x];
                        *cell = cell.max(wa * a[2] + wb * b[2] + wc * c[2]);
                    }
                }
            }
        }
        map
    }

    /// Where a point falls on the map, and how far toward the light it is.
    fn place(&self, p: [f32; 3]) -> [f32; 3] {
        let from_centre = [p[0] - self.centre[0], p[1] - self.centre[1], p[2] - self.centre[2]];
        let half = SHADOW_SIZE as f32 * 0.5;
        [half + dot(from_centre, self.right) / self.radius * half, half + dot(from_centre, self.up) / self.radius * half, dot(from_centre, self.toward)]
    }

    /// The share of the key light that reaches a point, judged over the nine cells around it for a soft edge.
    fn light(&self, p: [f32; 3]) -> f32 {
        let [x, y, height] = self.place(p);
        let clear = height + self.radius * 0.012;
        let mut open = 0;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (cx, cy) = (x as i32 + dx, y as i32 + dy);
                let outside = cx < 0 || cy < 0 || cx >= SHADOW_SIZE as i32 || cy >= SHADOW_SIZE as i32;
                open += (outside || self.reach[cy as usize * SHADOW_SIZE + cx as usize] <= clear) as u32;
            }
        }
        open as f32 / 9.0
    }
}

/// The lit picture's lights: a key light fixed to the model that casts the shadow, a fill beside the camera, and sky over ground.
struct Lights {
    key: [f32; 3],
    fill: [f32; 3],
    eye: [f32; 3],
    up: [f32; 3],
    shadow: Arc<ShadowMap>,
}

/// A triangle in picture pixels, with what the fill needs at each corner.
struct ScreenTriangle<'a> {
    points: [[f32; 2]; 3],
    inv_depth: [f32; 3],
    uv: [[f32; 2]; 3],
    /// How lit each corner is, from 0 to 1, for the picture that is not lit per pixel.
    shade: [f32; 3],
    tint: [f32; 3],
    texture: Option<&'a Level>,
    cut_out: Option<f32>,
    /// For the lit picture: where each corner is, which way it faces, and which way its texture runs across and down.
    world: [[f32; 3]; 3],
    normal: [[f32; 3]; 3],
    tangent: [[f32; 4]; 3],
    surface: Option<(&'a Level, SurfaceMap)>,
    glow: Option<(&'a Level, Option<&'a Level>, [f32; 3])>,
}

/// The ground under the model, drawn out to the horizon: a grid that fades as its squares shrink, and the model's shadow.
struct Ground {
    eye: [f32; 3],
    corner: [f32; 3],
    across: [f32; 3],
    down: [f32; 3],
    /// How far along its ray a point is for each unit of depth, which is the picture's focal length in pixels.
    reach: f32,
    /// The axis that is up, and the ground's height on it.
    axis: usize,
    level: f32,
    step: f32,
    line: Color32,
    /// False from below the ground, where the shadow would only darken the model.
    shaded: bool,
}

impl Ground {
    /// Where the ray through a pixel meets the ground, counted in grid squares, and one over its depth; `None` when it never does.
    fn meet(&self, x: f32, y: f32) -> Option<([f32; 3], [f32; 2], f32)> {
        let ray = [0, 1, 2].map(|i| self.corner[i] + self.across[i] * x + self.down[i] * y);
        let along = (self.level - self.eye[self.axis]) / ray[self.axis];
        let point = [0, 1, 2].map(|i| self.eye[i] + ray[i] * along);
        let flat = if self.axis == 2 { [point[0], point[1]] } else { [point[0], point[2]] };
        (along > 0.0 && along.is_finite()).then_some((point, flat.map(|side| side / self.step), 1.0 / (along * self.reach)))
    }

    /// The ground's colour over a pixel, alpha already multiplied in, with one over its depth.
    fn colour(&self, x: f32, y: f32, lights: Option<&Lights>) -> Option<([f32; 4], f32)> {
        let (point, square, inv_depth) = self.meet(x, y)?;
        let (right, below) = (self.meet(x + 1.0, y)?.1, self.meet(x, y + 1.0)?.1);
        let line = [0, 1].map(|side| {
            // How many squares one pixel spans here: lines a few pixels apart become the even tone they average to, so no band marks where they would shimmer.
            let span = (right[side] - square[side]).abs().max((below[side] - square[side]).abs()).max(1e-6);
            let off = (square[side] - square[side].round()).abs();
            let sharp = (1.0 - off / span).clamp(0.0, 1.0);
            sharp + (FAR_TONE - sharp) * smoothstep(0.12, 0.35, span)
        });
        // Depth is the same along a row of the picture, so the ground fades into a level horizon.
        let horizon = smoothstep(0.0, 0.05, (self.level - self.eye[self.axis]).abs() * inv_depth);
        let grid = line[0].max(line[1]) * 0.9 * horizon;
        let shadow = lights.filter(|_| self.shaded).map_or(0.0, |lights| (1.0 - lights.shadow.light(point)) * 0.41);
        let ink = [self.line.r(), self.line.g(), self.line.b()].map(|channel| channel as f32 * grid * (1.0 - shadow));
        Some(([ink[0], ink[1], ink[2], (grid + shadow - grid * shadow) * 255.0], inv_depth))
    }
}

/// The share of a pixel the grid covers where its lines are too close to draw one by one.
const FAR_TONE: f32 = 0.12;

fn smoothstep(low: f32, high: f32, x: f32) -> f32 {
    let t = ((x - low) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Brings light above what a pixel shows down to it without washing its hue out to white.
fn keep_hue(light: [f32; 3]) -> [f32; 3] {
    let peak = light[0].max(light[1]).max(light[2]);
    if peak <= 0.8 {
        return light;
    }
    let scale = (0.8 + 0.2 * (1.0 - (-(peak - 0.8) / 0.2).exp())) / peak;
    light.map(|c| c * scale)
}

fn mix<const N: usize>(corners: [[f32; N]; 3], share: [f32; 3]) -> [f32; N] {
    std::array::from_fn(|i| corners[0][i] * share[0] + corners[1][i] * share[1] + corners[2][i] * share[2])
}

impl ScreenTriangle<'_> {
    /// Each corner's share of a point on the triangle itself, from its share on screen: nearer corners count for more.
    fn shares(&self, screen: [f32; 3]) -> [f32; 3] {
        let near = [screen[0] * self.inv_depth[0], screen[1] * self.inv_depth[1], screen[2] * self.inv_depth[2]];
        near.map(|share| share / (near[0] + near[1] + near[2]))
    }

    fn texel(&self, share: [f32; 3]) -> [f32; 4] {
        let [u, v] = mix(self.uv, share);
        self.texture.map_or([255.0; 4], |level| level.sample(u, v))
    }

    /// The light the material's glow adds over a point.
    fn glow(&self, share: [f32; 3]) -> Option<[f32; 3]> {
        let (texture, mask, colour) = self.glow?;
        let [u, v] = mix(self.uv, share);
        let texel = texture.sample(u, v);
        let masked = mask.map_or(1.0, |mask| mask.sample(u, v)[0] / 255.0);
        Some([0, 1, 2].map(|i| LINEAR[texel[i] as usize] * colour[i] * masked))
    }

    fn colour(&self, share: [f32; 3], lights: Option<&Lights>) -> Color32 {
        let texel = self.texel(share);
        let Some(lights) = lights else {
            let shade = share[0] * self.shade[0] + share[1] * self.shade[1] + share[2] * self.shade[2];
            let shown = [0, 1, 2].map(|i| texel[i] * self.tint[i] * shade);
            if let Some(glow) = self.glow(share) {
                let light = keep_hue([0, 1, 2].map(|i| (shown[i] / 255.0).max(0.0).powf(2.2) + glow[i]));
                let lit = light.map(|c| DISPLAY[(c.clamp(0.0, 1.0) * 1024.0) as usize]);
                return Color32::from_rgb(lit[0], lit[1], lit[2]);
            }
            return Color32::from_rgb(shown[0] as u8, shown[1] as u8, shown[2] as u8);
        };
        let point = mix(self.world, share);
        let facing = norm(mix(self.normal, share));
        let (mut normal, mut occlusion, mut gloss, mut specular) = (facing, 1.0, 0.25, 0.04);
        if let Some((level, packing)) = self.surface {
            let [u, v] = mix(self.uv, share);
            let map = level.sample(u, v).map(|channel| channel / 255.0);
            let (x, y) = match packing {
                SurfaceMap::NormalGlossAo | SurfaceMap::NormalRoughAo => (map[0] * 2.0 - 1.0, map[1] * 2.0 - 1.0),
                SurfaceMap::NormalSpec => (map[3] * 2.0 - 1.0, map[1] * 2.0 - 1.0),
            };
            (occlusion, gloss, specular) = match packing {
                SurfaceMap::NormalGlossAo => (map[2], map[3], 0.04),
                SurfaceMap::NormalRoughAo => (map[2], 1.0 - map[3], 0.04),
                SurfaceMap::NormalSpec => (1.0, map[0] * 0.65, 0.04 + 0.08 * map[0]),
            };
            let tangent = mix(self.tangent, share);
            let along = [0, 1, 2].map(|i| tangent[i] - facing[i] * (tangent[0] * facing[0] + tangent[1] * facing[1] + tangent[2] * facing[2]));
            if dot(along, along) > 1e-6 {
                let along = norm(along);
                let down = cross(facing, along).map(|axis| axis * tangent[3].signum());
                let out = (1.0 - x * x - y * y).max(0.0).sqrt();
                normal = norm([0, 1, 2].map(|i| along[i] * x + down[i] * y + facing[i] * out));
            }
        }
        let view = norm([lights.eye[0] - point[0], lights.eye[1] - point[1], lights.eye[2] - point[2]]);
        let direct = dot(normal, lights.key).max(0.0);
        // The lookup starts a little off the surface, or a face would shadow itself through the map's coarse cells.
        let lifted = [0, 1, 2].map(|i| point[i] + facing[i] * lights.shadow.radius * 0.01);
        let reach = if direct > 0.0 { lights.shadow.light(lifted) } else { 0.0 };
        let sky = dot(normal, lights.up) * 0.5 + 0.5;
        let spread = 1.7 * direct * reach + 0.4 * dot(normal, lights.fill).max(0.0) + (0.16 + 0.3 * sky) * occlusion;
        let rough = (1.0 - gloss).clamp(0.0, 1.0);
        let alpha = (rough * rough).max(2e-3);
        let alpha2 = alpha * alpha;
        let half = norm([lights.key[0] + view[0], lights.key[1] + view[1], lights.key[2] + view[2]]);
        let nh = dot(normal, half).clamp(0.0, 1.0);
        let nv = dot(normal, view).clamp(0.0, 1.0);
        let vh = dot(view, half).clamp(0.0, 1.0);
        let d = alpha2 / ((alpha2 - 1.0) * nh * nh + 1.0).powi(2);
        let k = alpha * 0.5;
        let g = 1.0 / ((nv * (1.0 - k) + k) * (direct * (1.0 - k) + k));
        let fresnel = specular + (1.0 - specular) * ((-5.55473 * vh - 6.98316) * vh).exp2();
        let glint = d * fresnel * g * direct * 0.25 * 1.7 * reach;
        let rim = (1.0 - nv).powi(3) * (0.04 + 0.06 * gloss) * occlusion * sky;
        let mut light = [0, 1, 2].map(|i| (LINEAR[texel[i] as usize] * self.tint[i] * spread + glint + rim).clamp(0.0, 1.0));
        if let Some(glow) = self.glow(share) {
            light = keep_hue([0, 1, 2].map(|i| light[i] + glow[i]));
        }
        let lit = light.map(|c| DISPLAY[(c.clamp(0.0, 1.0) * 1024.0) as usize]);
        Color32::from_rgb(lit[0], lit[1], lit[2])
    }
}

const BAND_ROWS: usize = 32;

/// Finds the nearest triangle over each pixel, then colours it once, with the ground laid under or over it by depth; a texel under half alpha leaves the pixel to what lies behind.
fn rasterize(width: usize, height: usize, triangles: &[ScreenTriangle], lights: Option<&Lights>, ground: Option<&Ground>) -> egui::ColorImage {
    let mut bands: Vec<Vec<u32>> = vec![Vec::new(); height.div_ceil(BAND_ROWS)];
    for (index, triangle) in triangles.iter().enumerate() {
        let ys = triangle.points.map(|p| p[1]);
        let (top, bottom) = (ys.iter().copied().fold(f32::INFINITY, f32::min), ys.iter().copied().fold(f32::NEG_INFINITY, f32::max));
        if bottom >= 0.0 && top < height as f32 {
            let (first, last) = (top.max(0.0) as usize / BAND_ROWS, (bottom as usize).min(height - 1) / BAND_ROWS);
            bands[first..=last].iter_mut().for_each(|band| band.push(index as u32));
        }
    }
    let mut pixels = vec![Color32::TRANSPARENT; width * height];
    pixels.par_chunks_mut(width * BAND_ROWS).zip(&bands).enumerate().for_each(|(band, (rows, members))| {
        let (first_row, last_row) = (band * BAND_ROWS, band * BAND_ROWS + rows.len() / width - 1);
        let mut nearest = vec![0.0_f32; rows.len()];
        let mut seen: Vec<(u32, f32, f32)> = vec![(u32::MAX, 0.0, 0.0); rows.len()];
        for &index in members {
            let triangle = &triangles[index as usize];
            let [a, b, c] = triangle.points;
            let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            let (min_x, max_x) = (a[0].min(b[0]).min(c[0]).floor(), a[0].max(b[0]).max(c[0]).ceil());
            let (min_y, max_y) = (a[1].min(b[1]).min(c[1]).floor().max(first_row as f32), a[1].max(b[1]).max(c[1]).ceil().min(last_row as f32));
            if area == 0.0 || !area.is_finite() || max_x < 0.0 || min_x >= width as f32 || min_y > max_y {
                continue;
            }
            for y in min_y as usize..=max_y as usize {
                let py = y as f32 + 0.5;
                for x in min_x.max(0.0) as usize..=(max_x as usize).min(width - 1) {
                    let px = x as f32 + 0.5;
                    let wa = ((b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px)) / area;
                    let wb = ((c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px)) / area;
                    let wc = 1.0 - wa - wb;
                    let at = (y - first_row) * width + x;
                    let inv_depth = wa * triangle.inv_depth[0] + wb * triangle.inv_depth[1] + wc * triangle.inv_depth[2];
                    if wa < 0.0 || wb < 0.0 || wc < 0.0 || inv_depth <= nearest[at] {
                        continue;
                    }
                    if triangle.cut_out.is_some_and(|cut| dropped(triangle.texel(triangle.shares([wa, wb, wc]))[3], cut)) {
                        continue;
                    }
                    nearest[at] = inv_depth;
                    seen[at] = (index, wa, wb);
                }
            }
        }
        for (at, (pixel, &(index, wa, wb))) in rows.iter_mut().zip(&seen).enumerate() {
            if let Some(triangle) = triangles.get(index as usize) {
                *pixel = triangle.colour(triangle.shares([wa, wb, 1.0 - wa - wb]), lights);
            }
            let over = ground.and_then(|ground| ground.colour((at % width) as f32 + 0.5, (first_row + at / width) as f32 + 0.5, lights)).filter(|(_, inv_depth)| *inv_depth > nearest[at]);
            if let Some((ink, _)) = over {
                let under = 1.0 - ink[3] / 255.0;
                *pixel = Color32::from_rgba_premultiplied((ink[0] + pixel.r() as f32 * under) as u8, (ink[1] + pixel.g() as f32 * under) as u8, (ink[2] + pixel.b() as f32 * under) as u8, (ink[3] + pixel.a() as f32 * under) as u8);
            }
        }
    });
    egui::ColorImage { size: [width, height], pixels }
}

pub struct MeshData {
    pub positions: Vec<[f32; 3]>,
    /// One per position; zero where the file gives the vertex none.
    pub uvs: Vec<[f32; 2]>,
    /// One per position, unit length; zero where the file gives the vertex none.
    pub normals: Vec<[f32; 3]>,
    /// One per position: the way the texture runs across, then the sign that turns normal x tangent to run down it; zero where the file gives none.
    pub tangents: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    /// One per position where the mesh came from a DOLm block: the vertex as the game's own shaders take it; empty otherwise.
    pub game: Vec<GameVertex>,
    /// Bone segments for skeletons.
    pub lines: Vec<(usize, usize)>,
    /// `(name, first triangle, triangle count)`.
    pub shapes: Vec<(String, usize, usize)>,
    /// The `.mat` each shape is drawn with, as a key into `Materials`, where the file names one.
    pub materials: Vec<Option<String>>,
    /// One per shape: how the game draws it.
    pub drawn: Vec<Drawn>,
    /// One per position for a mesh bound to bones: up to four bone indices and their weights out of 255; empty otherwise.
    pub skin: Vec<([u16; 4], [u8; 4])>,
    pub min: [f32; 3],
    pub max: [f32; 3],
    /// How the vertices at its end move, where the graphics card bends them each frame.
    pub rig: Option<Arc<Rig>>,
    /// Unique to this geometry, so a copy kept on the graphics card can be found again.
    serial: u64,
}

/// A vertex as the game's input layout hands it to its shaders: normal and tangent as signed bytes over 127, not made unit length, and the colour over 255.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GameVertex {
    pub normal: [f32; 4],
    pub tangent: [f32; 4],
    pub uv2: [f32; 2],
    pub colour: [f32; 4],
    pub group: u32,
}

impl Default for GameVertex {
    fn default() -> Self {
        GameVertex { normal: [0.0; 4], tangent: [0.0; 4], uv2: [0.0; 2], colour: [1.0; 4], group: 0 }
    }
}

fn snorm(byte: i8) -> f32 {
    (byte as f32 / 127.0).max(-1.0)
}

/// What the game draws a shape as, which decides the graphs its material's shaders are built from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MeshKind {
    #[default]
    Model,
    Tile,
    /// A tile's ground, which the game blends from the grounds under it.
    Ground,
}

/// How the game draws a shape: as what, and the DOLm vertex format of its mesh where the file has one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Drawn {
    pub kind: MeshKind,
    pub format: Option<u32>,
}

/// The vertices from `from` on as the graphics card bends them: each drawn from its model's bind pose through its bones, the palette of bone matrices sent each frame in `Motion`.
pub struct Rig {
    pub from: usize,
    /// Per moving vertex, twelve floats: its position, normal and tangent in its model's bind pose, the first two padded.
    pub bind: Vec<f32>,
    /// Per moving vertex: the palette matrix its copy's bones start at, the top bit set where the copy is mirrored; its four bones two to a word; its four weights out of 255.
    pub skin: Vec<[u32; 4]>,
}

/// A skinned mesh's vertices once its bones have moved.
pub struct Posed {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub tangents: Vec<[f32; 4]>,
}

/// What moves a mesh in the preview: its vertices in a pose, the bones as joints and links, and a number that changes with the pose.
pub struct Motion<'a> {
    pub posed: Option<&'a Posed>,
    pub joints: &'a [[f32; 3]],
    pub links: &'a [(usize, usize)],
    pub version: u64,
    pub effects: Option<crate::ui::effects::Shown<'a>>,
    pub bounds: Option<([f32; 3], [f32; 3])>,
    /// The bone matrices the mesh's `Rig` bends its vertices through, twelve floats each: three rows acting on a point.
    pub palette: Option<&'a [f32]>,
}

impl MeshData {
    fn finish(mut self) -> Self {
        let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for p in &self.positions {
            for k in 0..3 {
                min[k] = min[k].min(p[k]);
                max[k] = max[k].max(p[k]);
            }
        }
        if self.positions.is_empty() {
            min = [0.0; 3];
            max = [0.0; 3];
        }
        self.min = min;
        self.max = max;
        self.uvs.resize(self.positions.len(), [0.0, 0.0]);
        self.normals.resize(self.positions.len(), [0.0; 3]);
        self.tangents.resize(self.positions.len(), [0.0; 4]);
        if !self.skin.is_empty() {
            self.skin.resize(self.positions.len(), ([0; 4], [255, 0, 0, 0]));
        }
        if !self.game.is_empty() {
            self.game.resize(self.positions.len(), GameVertex::default());
        }
        self.materials.resize(self.shapes.len(), None);
        self.drawn.resize(self.shapes.len(), Drawn::default());
        self.serial = next_serial();
        self
    }

    pub fn is_skinned(&self) -> bool {
        !self.skin.is_empty()
    }

    /// The highest bone a vertex names, for a check against the skeleton it is drawn with.
    pub fn highest_bone(&self) -> Option<u16> {
        self.skin.iter().flat_map(|(bones, weights)| bones.iter().zip(weights).filter(|(_, w)| **w > 0).map(|(b, _)| *b)).max()
    }

    /// Moves the mesh onto bones from `first` on, where it is bound to bones, and wholly onto `socket` where it is not.
    pub fn ride(&mut self, first: usize, socket: usize) {
        if self.is_skinned() {
            self.skin.iter_mut().for_each(|(bones, _)| *bones = bones.map(|b| b + first as u16));
        } else {
            self.skin = vec![([socket as u16, 0, 0, 0], [255, 0, 0, 0]); self.positions.len()];
        }
    }

    /// Adds another mesh's vertices, triangles and shapes after these; a mesh with no bones of its own rides on bone 0.
    pub fn append(&mut self, other: MeshData) {
        let (base, first) = (self.positions.len() as u32, self.triangle_count());
        if self.is_skinned() || other.is_skinned() {
            self.skin.resize(self.positions.len(), ([0; 4], [255, 0, 0, 0]));
            match other.is_skinned() {
                true => self.skin.extend(other.skin),
                false => self.skin.extend(std::iter::repeat_n(([0; 4], [255, 0, 0, 0]), other.positions.len())),
            }
        }
        if !self.game.is_empty() || !other.game.is_empty() {
            self.game.resize(self.positions.len(), GameVertex::default());
            match other.game.is_empty() {
                false => self.game.extend(other.game),
                true => self.game.extend(std::iter::repeat_n(GameVertex::default(), other.positions.len())),
            }
        }
        self.positions.extend(other.positions);
        self.uvs.extend(other.uvs);
        self.normals.extend(other.normals);
        self.tangents.extend(other.tangents);
        self.indices.extend(other.indices.into_iter().map(|i| i + base));
        self.materials.resize(self.shapes.len(), None);
        self.drawn.resize(self.shapes.len(), Drawn::default());
        let (mut materials, mut drawn) = (other.materials, other.drawn);
        materials.resize(other.shapes.len(), None);
        drawn.resize(other.shapes.len(), Drawn::default());
        self.shapes.extend(other.shapes.into_iter().map(|(name, start, count)| (name, start + first, count)));
        self.materials.extend(materials);
        self.drawn.extend(drawn);
        let whole = std::mem::replace(self, empty());
        *self = whole.finish();
    }

    /// Drops the triangles of every shape named in `names`, ignoring case; returns how many shapes went.
    pub fn hide_shapes(&mut self, names: &[String]) -> usize {
        let hidden: Vec<usize> = self.shapes.iter().enumerate().filter(|(_, (name, _, _))| names.iter().any(|n| n.eq_ignore_ascii_case(name))).map(|(i, _)| i).collect();
        self.drop_shapes(&hidden)
    }

    /// Drops the triangles of the shapes numbered in `hidden`; returns how many shapes went.
    pub fn drop_shapes(&mut self, hidden: &[usize]) -> usize {
        if hidden.is_empty() {
            return 0;
        }
        let mut indices = Vec::with_capacity(self.indices.len());
        let mut shapes = Vec::with_capacity(self.shapes.len().saturating_sub(hidden.len()));
        let mut materials = Vec::with_capacity(shapes.capacity());
        let mut drawn = Vec::with_capacity(shapes.capacity());
        for (i, (name, start, count)) in self.shapes.iter().enumerate() {
            if hidden.contains(&i) {
                continue;
            }
            shapes.push((name.clone(), indices.len() / 3, *count));
            indices.extend_from_slice(&self.indices[start * 3..(start + count) * 3]);
            materials.push(self.materials.get(i).cloned().flatten());
            drawn.push(self.drawn.get(i).copied().unwrap_or_default());
        }
        (self.indices, self.shapes, self.materials, self.drawn) = (indices, shapes, materials, drawn);
        self.serial = next_serial();
        hidden.len()
    }

    /// A copy without bones that keeps the vertices where `posed` put them.
    pub fn still(&self, posed: Posed) -> MeshData {
        let Posed { positions, normals, tangents } = posed;
        MeshData { positions, normals, tangents, uvs: self.uvs.clone(), game: self.game.clone(), indices: self.indices.clone(), shapes: self.shapes.clone(), materials: self.materials.clone(), drawn: self.drawn.clone(), ..empty() }.finish()
    }

    /// The vertices carried by `skinning`, one matrix per bone; an unskinned mesh comes back as it is.
    pub fn posed(&self, skinning: &[crate::parsers::model::pose::Mat4]) -> Posed {
        use crate::parsers::model::pose::{apply, turn};
        if !self.is_skinned() || skinning.is_empty() {
            return Posed { positions: self.positions.clone(), normals: self.normals.clone(), tangents: self.tangents.clone() };
        }
        let blend = |i: usize| -> [[f32; 4]; 4] {
            let (bones, weights) = self.skin[i];
            let total = weights.iter().map(|w| *w as f32).sum::<f32>();
            if total <= 0.0 {
                return skinning[0];
            }
            let mut m = [[0.0; 4]; 4];
            for (bone, weight) in bones.iter().zip(weights).filter(|(_, w)| *w > 0) {
                let share = weight as f32 / total;
                let bone = skinning.get(*bone as usize).unwrap_or(&skinning[0]);
                for (row, from) in m.iter_mut().zip(bone) {
                    for (cell, value) in row.iter_mut().zip(from) {
                        *cell += value * share;
                    }
                }
            }
            m
        };
        let move_one = |i: usize| {
            let m = blend(i);
            let normal = if self.normals[i] == [0.0; 3] { [0.0; 3] } else { norm(turn(&m, self.normals[i])) };
            let t = self.tangents[i];
            let tangent = if t[3] == 0.0 {
                [0.0; 4]
            } else {
                let [x, y, z] = norm(turn(&m, [t[0], t[1], t[2]]));
                [x, y, z, t[3]]
            };
            (apply(&m, self.positions[i]), normal, tangent)
        };
        // This runs every frame an animation plays; waking the whole thread pool for a small mesh costs more than it saves.
        let moved: Vec<([f32; 3], [f32; 3], [f32; 4])> = if self.positions.len() > 60_000 {
            (0..self.positions.len()).into_par_iter().map(move_one).collect()
        } else {
            (0..self.positions.len()).map(move_one).collect()
        };
        let mut posed = Posed { positions: Vec::with_capacity(moved.len()), normals: Vec::with_capacity(moved.len()), tangents: Vec::with_capacity(moved.len()) };
        for (p, n, t) in moved {
            posed.positions.push(p);
            posed.normals.push(n);
            posed.tangents.push(t);
        }
        posed
    }

    /// Gives each run of shapes its material, in the order a `.sm` lists them.
    pub fn set_materials<'a>(&mut self, runs: impl Iterator<Item = (Option<&'a str>, usize)>) {
        self.materials = runs.flat_map(|(material, shapes)| std::iter::repeat_n(material.and_then(material_key), shapes)).collect();
        self.materials.resize(self.shapes.len(), None);
    }

    /// Bones alone: a joint per bone and a line from each to its parent.
    pub fn bones(joints: Vec<[f32; 3]>, lines: Vec<(usize, usize)>) -> Self {
        MeshData { positions: joints, lines, ..empty() }.finish()
    }

    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }
}

fn indices_of(buf: &IndexBuffer) -> Vec<u32> {
    match buf {
        IndexBuffer::U16(v) => v.iter().map(|i| *i as u32).collect(),
        IndexBuffer::U32(v) => v.clone(),
    }
}

fn next_serial() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn empty() -> MeshData {
    MeshData { positions: Vec::new(), uvs: Vec::new(), normals: Vec::new(), tangents: Vec::new(), game: Vec::new(), indices: Vec::new(), lines: Vec::new(), shapes: Vec::new(), materials: Vec::new(), drawn: Vec::new(), skin: Vec::new(), min: [0.0; 3], max: [0.0; 3], rig: None, serial: 0 }
}

/// A turn in the ground plane, rows first, which may mirror.
pub type Turn = [[f32; 2]; 2];

/// A turn in the ground plane that leaves a mesh as it is.
pub const UNTURNED: Turn = [[1.0, 0.0], [0.0, 1.0]];

/// A shape's name, the material it is drawn with and how the game draws it.
type ShapeKey = (String, Option<String>, Drawn);

/// A mesh without bones as it is placed among others: through `linear`, rows first (a turn and a size, which may mirror), then moved by `at`.
pub struct Part<'a> {
    pub mesh: &'a MeshData,
    pub linear: [[f32; 3]; 3],
    pub at: [f32; 3],
}

impl<'a> Part<'a> {
    /// A part turned in the ground plane alone.
    pub fn flat(mesh: &'a MeshData, turn: Turn, at: [f32; 3]) -> Self {
        Part { mesh, linear: [[turn[0][0], turn[0][1], 0.0], [turn[1][0], turn[1][1], 0.0], [0.0, 0.0, 1.0]], at }
    }

    /// Where a point of the mesh lands.
    pub fn place(&self, p: [f32; 3]) -> [f32; 3] {
        let [x, y, z] = times(&self.linear, p);
        [x + self.at[0], y + self.at[1], z + self.at[2]]
    }
}

fn times(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    m.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
}

/// Copies of meshes without bones, each placed as its part says, joined into one with a shape for each name and material their shapes share.
pub fn assemble(parts: &[Part]) -> MeshData {
    let mut out = empty();
    let mut groups: Vec<(ShapeKey, Vec<u32>)> = Vec::new();
    let mut group_of: HashMap<ShapeKey, usize> = HashMap::new();
    for part in parts {
        let (mesh, m) = (part.mesh, &part.linear);
        let base = out.positions.len() as u32;
        let mirrored = dot(m[0], cross(m[1], m[2])) < 0.0;
        let direction = |v: [f32; 3]| if v == [0.0; 3] { v } else { norm(times(m, v)) };
        if !out.game.is_empty() || !mesh.game.is_empty() {
            out.game.resize(out.positions.len(), GameVertex::default());
            let turned = |v: [f32; 4], w: f32| {
                let [x, y, z] = times(m, [v[0], v[1], v[2]]);
                [x, y, z, w]
            };
            match mesh.game.is_empty() {
                // The game turns a placed mesh's normal and tangent by its whole transform, and a mirror flips the tangent's sign through `flip_tangent`.
                false => out.game.extend(mesh.game.iter().map(|g| GameVertex { normal: turned(g.normal, g.normal[3]), tangent: turned(g.tangent, if mirrored { -g.tangent[3] } else { g.tangent[3] }), ..*g })),
                true => out.game.extend(std::iter::repeat_n(GameVertex::default(), mesh.positions.len())),
            }
        }
        out.positions.extend(mesh.positions.iter().map(|p| part.place(*p)));
        out.uvs.extend_from_slice(&mesh.uvs);
        out.normals.extend(mesh.normals.iter().map(|n| direction(*n)));
        // A mirror flips which way normal x tangent runs.
        out.tangents.extend(mesh.tangents.iter().map(|t| {
            let [x, y, z] = direction([t[0], t[1], t[2]]);
            [x, y, z, if mirrored { -t[3] } else { t[3] }]
        }));
        let whole = [(String::new(), 0, mesh.triangle_count())];
        let shapes = if mesh.shapes.is_empty() { &whole[..] } else { &mesh.shapes[..] };
        for (i, (name, start, count)) in shapes.iter().enumerate() {
            let key = (name.clone(), mesh.materials.get(i).cloned().flatten(), mesh.drawn.get(i).copied().unwrap_or_default());
            let group = *group_of.entry(key.clone()).or_insert_with(|| {
                groups.push((key, Vec::new()));
                groups.len() - 1
            });
            for [a, b, c] in mesh.indices[start * 3..(start + count) * 3].as_chunks::<3>().0 {
                let [a, b, c] = [a + base, b + base, c + base];
                groups[group].1.extend(if mirrored { [a, c, b] } else { [a, b, c] });
            }
        }
    }
    for ((name, material, drawn), indices) in groups.into_iter().filter(|(_, indices)| !indices.is_empty()) {
        out.shapes.push((name, out.indices.len() / 3, indices.len() / 3));
        out.materials.push(material);
        out.drawn.push(drawn);
        out.indices.extend(indices);
    }
    out.finish()
}

/// The key a material's texture is cached under, for a path that names a `.mat`.
pub fn material_key(path: &str) -> Option<String> {
    let key = crate::ui::links::normalize(path).to_ascii_lowercase();
    key.ends_with(".mat").then_some(key)
}

/// How a mesh keeps each axis of its normals and tangents in a byte.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AxisBytes {
    /// FMT v8, TGM v8 and SMD v2: a byte around 127.5.
    Unsigned,
    /// Every DOLm mesh: a signed byte.
    Signed,
}

impl AxisBytes {
    fn axis(self, byte: u8) -> f32 {
        match self {
            AxisBytes::Unsigned => (byte as f32 - 127.5) / 127.5,
            AxisBytes::Signed => byte as i8 as f32 / 127.0,
        }
    }
}

/// A direction as the files store one; zero when the bytes are not a direction.
fn direction(bytes: [u8; 3], packing: AxisBytes) -> [f32; 3] {
    let v = bytes.map(|byte| packing.axis(byte));
    if dot(v, v) > 0.25 { norm(v) } else { [0.0; 3] }
}

/// A tangent with its fourth axis, which is positive when normal x tangent runs up the texture, not down it.
fn tangent(bytes: [u8; 4], packing: AxisBytes) -> [f32; 4] {
    let [x, y, z] = direction([bytes[0], bytes[1], bytes[2]], packing);
    if [x, y, z] == [0.0; 3] { [0.0; 4] } else { [x, y, z, if packing.axis(bytes[3]) > 0.0 { -1.0 } else { 1.0 }] }
}

fn push_vertices(out: &mut MeshData, vertices: &[crate::parsers::model::dolm::Vertex], packing: AxisBytes) {
    if packing == AxisBytes::Signed {
        out.game.resize(out.positions.len(), GameVertex::default());
        out.game.extend(vertices.iter().map(|v| GameVertex {
            normal: v.normal.map(snorm),
            tangent: v.tangent.map(snorm),
            uv2: v.tex_coord1.unwrap_or([0.0; 2]),
            colour: v.skin_extra.map_or([1.0; 4], |c| c.map(|b| b as f32 / 255.0)),
            group: v.extra_vformat_6.map_or(0, u32::from_le_bytes),
        }));
    }
    out.uvs.resize(out.positions.len(), [0.0, 0.0]);
    out.normals.resize(out.positions.len(), [0.0; 3]);
    out.tangents.resize(out.positions.len(), [0.0; 4]);
    out.positions.extend(vertices.iter().map(|v| v.pos));
    out.uvs.extend(vertices.iter().map(|v| v.tex_coord0.unwrap_or([0.0, 0.0])));
    out.normals.extend(vertices.iter().map(|v| direction([v.normal[0] as u8, v.normal[1] as u8, v.normal[2] as u8], packing)));
    out.tangents.extend(vertices.iter().map(|v| tangent(v.tangent.map(|byte| byte as u8), packing)));
    if vertices.iter().any(|v| v.skin_bones.is_some()) {
        out.skin.resize(out.positions.len() - vertices.len(), ([0; 4], [255, 0, 0, 0]));
        out.skin.extend(vertices.iter().map(|v| (v.skin_bones.unwrap_or([0; 4]).map(u16::from), v.skin_weights.unwrap_or([255, 0, 0, 0]))));
    }
}

/// Adds the most detailed LOD and returns its shapes as `(first triangle, triangle count)`.
fn append_dolm(out: &mut MeshData, dolm: &Dolm) -> Vec<(usize, usize)> {
    let Some(lod) = dolm.lods.iter().max_by_key(|l| l.indices.len()) else { return Vec::new() };
    let base = out.positions.len() as u32;
    let first = out.indices.len() / 3;
    push_vertices(out, &lod.vertices, AxisBytes::Signed);
    out.indices.extend(indices_of(&lod.indices).into_iter().map(|i| i + base));
    let total = out.indices.len() / 3 - first;
    lod.shape_extents
        .iter()
        .map(|ext| {
            let start = (ext.start_index as usize / 3).min(total);
            (first + start, (ext.count_index as usize / 3).min(total - start))
        })
        .collect()
}

/// Adds a version 15 cell's share of a mesh, moved from the cell's frame into the tile's.
fn append_cell_part(out: &mut MeshData, lod: &crate::parsers::model::dolm::Mesh, all: &[u32], part: &tgm::CellPart, [x, y]: [f32; 2]) {
    let start = part.first_index as usize;
    let Some(range) = all.get(start..start + part.indices as usize) else { return };
    let (Some(&lo), Some(&hi)) = (range.iter().min(), range.iter().max()) else { return };
    let Some(vertices) = lod.vertices.get(lo as usize..=hi as usize) else { return };
    let base = out.positions.len();
    push_vertices(out, vertices, AxisBytes::Signed);
    for p in &mut out.positions[base..] {
        p[0] += x;
        p[1] += y;
    }
    out.indices.extend(range.iter().map(|i| i - lo + base as u32));
}

/// A cell part's shapes, each `(first index, index count, name, material)`, with the part's vertices moved by `[x, y]`; a shape that follows one drawn the same way joins it.
fn append_cell_shapes(out: &mut MeshData, lod: &crate::parsers::model::dolm::Mesh, all: &[u32], shapes: &[(u32, u32, String, Option<String>)], [x, y]: [f32; 2], drawn: Drawn) {
    let range = |first: u32, count: u32| all.get(first as usize..first as usize + count as usize);
    let used = shapes.iter().filter_map(|&(first, count, ..)| range(first, count)).flatten();
    let (Some(lo), Some(hi)) = (used.clone().min().copied(), used.max().copied()) else { return };
    let Some(vertices) = lod.vertices.get(lo as usize..=hi as usize) else { return };
    let base = out.positions.len() as u32;
    push_vertices(out, vertices, AxisBytes::Signed);
    for p in &mut out.positions[base as usize..] {
        p[0] += x;
        p[1] += y;
    }
    for (first, count, name, material) in shapes {
        let Some(indices) = range(*first, *count) else { continue };
        let start = out.indices.len() / 3;
        out.indices.extend(indices.iter().map(|i| i - lo + base));
        let triangles = out.indices.len() / 3 - start;
        match (out.shapes.last_mut(), out.materials.last(), out.drawn.last()) {
            (Some((last, from, n)), Some(m), Some(d)) if last == name && m == material && *d == drawn && *from + *n == start => *n += triangles,
            _ => {
                out.shapes.push((name.clone(), start, triangles));
                out.materials.push(material.clone());
                out.drawn.push(drawn);
            }
        }
    }
}

/// What a shape drawn with `material` is listed as: the material's file name, after `part` for a tile's ground.
fn shape_name(part: &str, material: Option<&str>) -> String {
    let stem = material.map(|m| m.rsplit('/').next().unwrap_or(m).trim_end_matches(".mat").to_string());
    match (part, stem) {
        ("main", Some(stem)) => stem,
        (part, Some(stem)) => format!("{part}{GROUND_SEPARATOR}{stem}"),
        (part, None) => part.to_string(),
    }
}

const GROUND_SEPARATOR: &str = " · ";

/// Whether a shape `extract_tile` made is a tile's ground.
pub fn is_ground_shape(name: &str) -> bool {
    name.strip_prefix("ground").is_some_and(|rest| rest.is_empty() || rest.starts_with(GROUND_SEPARATOR))
}

/// A tile's geometry with a material for each shape. `main` gives the material of a cell's shape by the cell's number, counted row by row from the south-west, and the shape's place in the cell; `ground` gives a cell's ground material. A tile kept in one file per cell is cell 0.
pub fn extract_tile(model: &ModelFile, main: &dyn Fn(usize, usize) -> Option<String>, ground: &dyn Fn(usize) -> Option<String>) -> Option<MeshData> {
    extract_tile_cells(model, None, main, ground)
}

/// Cell `n` of a tile's `.tgm`, row by row from the south-west, in its own frame; a file before version 15 holds one cell.
pub fn extract_tile_cell(model: &ModelFile, n: usize, main: &dyn Fn(usize, usize) -> Option<String>, ground: &dyn Fn(usize) -> Option<String>) -> Option<MeshData> {
    match model {
        ModelFile::Tgm(t) if matches!(t.section, tgm::Section::V15(_)) => extract_tile_cells(model, Some(n), main, ground),
        _ if n == 0 => extract_tile(model, main, ground),
        _ => None,
    }
}

fn extract_tile_cells(model: &ModelFile, only: Option<usize>, main: &dyn Fn(usize, usize) -> Option<String>, ground: &dyn Fn(usize) -> Option<String>) -> Option<MeshData> {
    let ModelFile::Tgm(t) = model else { return extract(model) };
    let mut out = empty();
    match &t.section {
        tgm::Section::V15(s) => {
            let mut indices: Vec<Option<Vec<u32>>> = vec![None; s.meshes.len()];
            let width = s.size[0].max(1) as usize;
            for (n, cell) in s.cells.iter().enumerate() {
                let Some(cell) = cell.as_ref().filter(|_| only.is_none_or(|o| o == n)) else { continue };
                let at = if only.is_some() { [0.0, 0.0] } else { [(n % width) as f32 * crate::parsers::arm::WORLD_UNITS_PER_TILE, (n / width) as f32 * crate::parsers::arm::WORLD_UNITS_PER_TILE] };
                for (part, name) in [(&cell.main, "main"), (&cell.ground, "ground")] {
                    let Some(part) = part else { continue };
                    let Some((lod, format)) = s.meshes.get(part.mesh as usize).and_then(|(_, m)| Some((m.lods.first()?, m.vertex_format))) else { continue };
                    let drawn = Drawn { kind: if name == "main" { MeshKind::Tile } else { MeshKind::Ground }, format: Some(format) };
                    let material = |k: usize| if name == "main" { main(n, k) } else { ground(n) };
                    let shapes: Vec<_> = if part.shapes.is_empty() {
                        vec![(part.first_index, part.indices, shape_name(name, material(0).as_deref()), material(0))]
                    } else {
                        part.shapes.iter().enumerate().map(|(k, shape)| (shape.first_index, shape.indices, shape_name(name, material(k).as_deref()), material(k))).collect()
                    };
                    let indices = indices[part.mesh as usize].get_or_insert_with(|| indices_of(&lod.indices));
                    append_cell_shapes(&mut out, lod, indices, &shapes, at, drawn);
                }
            }
        }
        tgm::Section::V9(s) => {
            for (gi, g) in s.geometries.iter().enumerate() {
                for (k, (start, count)) in append_dolm(&mut out, &g.dolm).into_iter().enumerate() {
                    let material = if gi == 0 { main(0, k) } else { ground(0) };
                    out.shapes.push((shape_name(if gi == 0 { "main" } else { "ground" }, material.as_deref()), start, count));
                    out.materials.push(material);
                    out.drawn.push(Drawn { kind: if gi == 0 { MeshKind::Tile } else { MeshKind::Ground }, format: Some(g.dolm.vertex_format) });
                }
            }
        }
        tgm::Section::V8(_) => {
            let mut mesh = extract(model)?;
            mesh.materials = mesh.shapes.iter().enumerate().map(|(i, _)| if i == 0 { main(0, 0) } else { ground(0) }).collect();
            mesh.drawn = mesh.shapes.iter().enumerate().map(|(i, _)| Drawn { kind: if i == 0 { MeshKind::Tile } else { MeshKind::Ground }, format: None }).collect();
            for (i, (name, ..)) in mesh.shapes.iter_mut().enumerate() {
                *name = shape_name(name, mesh.materials[i].as_deref());
            }
            return Some(mesh);
        }
    }
    if out.positions.is_empty() {
        return None;
    }
    Some(out.finish())
}

/// Triangle ranges for shapes that record only where each one starts.
fn ranges_from_starts(starts: impl Iterator<Item = usize>, total: usize) -> Vec<(usize, usize)> {
    let starts: Vec<usize> = starts.map(|s| s.min(total)).collect();
    starts
        .iter()
        .enumerate()
        .map(|(i, &start)| (start, starts.get(i + 1).copied().unwrap_or(total).clamp(start, total) - start))
        .collect()
}

/// Geometry the preview can draw, or `None` when the file has no vertices.
pub fn extract(model: &ModelFile) -> Option<MeshData> {
    let mut out = empty();
    match model {
        ModelFile::Fmt(f) => {
            // v9 shapes carry no triangle start; their ranges are the DOLm LOD's shape extents.
            let format = match &f.section {
                fmt::Section::V8(_) => None,
                fmt::Section::V9(d) => Some(d.vertex_format),
            };
            let ranges = match &f.section {
                fmt::Section::V8(s) => {
                    out.positions.extend(s.vertex_buffer.iter().map(|v| v.pos));
                    out.uvs.extend(s.vertex_buffer.iter().map(|v| v.uv));
                    out.normals.extend(s.vertex_buffer.iter().map(|v| direction([v.unk[0], v.unk[1], v.unk[2]], AxisBytes::Unsigned)));
                    out.tangents.extend(s.vertex_buffer.iter().map(|v| tangent([v.unk[4], v.unk[5], v.unk[6], v.unk[7]], AxisBytes::Unsigned)));
                    out.indices = indices_of(&s.index_buffer);
                    ranges_from_starts(f.shapes.iter().map(|s| s.triangle_start as usize), out.indices.len() / 3)
                }
                fmt::Section::V9(d) => append_dolm(&mut out, d),
            };
            for (s, (start, count)) in f.shapes.iter().zip(ranges) {
                out.shapes.push((if s.name.is_empty() { s.material.clone() } else { s.name.clone() }, start, count));
                out.materials.push(material_key(&s.material));
                out.drawn.push(Drawn { kind: MeshKind::Model, format });
            }
        }
        ModelFile::Tgm(t) => match &t.section {
            tgm::Section::V8(s) => {
                for (mi, m) in s.meshes.iter().enumerate() {
                    let base = out.positions.len() as u32;
                    let first = out.indices.len() / 3;
                    push_vertices(&mut out, &m.vertices, AxisBytes::Unsigned);
                    out.indices.extend(indices_of(&m.indices).into_iter().map(|i| i + base));
                    out.shapes.push((if mi == 0 { "main".into() } else { "ground".into() }, first, out.indices.len() / 3 - first));
                }
            }
            tgm::Section::V9(s) => {
                for (gi, g) in s.geometries.iter().enumerate() {
                    let first = out.indices.len() / 3;
                    append_dolm(&mut out, &g.dolm);
                    out.shapes.push((if gi == 0 { "main".into() } else { "ground".into() }, first, out.indices.len() / 3 - first));
                }
            }
            tgm::Section::V15(s) => {
                let indices: Vec<Vec<u32>> = s.meshes.iter().map(|(_, m)| m.lods.first().map(|l| indices_of(&l.indices)).unwrap_or_default()).collect();
                for (name, ground) in [("main", false), ("ground", true)] {
                    let first = out.indices.len() / 3;
                    for (cell, at) in s.placed_cells() {
                        let Some(part) = (if ground { &cell.ground } else { &cell.main }) else { continue };
                        if let Some(lod) = s.meshes[part.mesh as usize].1.lods.first() {
                            append_cell_part(&mut out, lod, &indices[part.mesh as usize], part, at);
                        }
                    }
                    out.shapes.push((name.into(), first, out.indices.len() / 3 - first));
                }
            }
        },
        ModelFile::Smd(s) => match &s.section {
            smd::Section::V2(v2) => {
                push_vertices(&mut out, &v2.vertex_buffer, AxisBytes::Unsigned);
                out.indices = indices_of(&v2.index_buffer);
                let ranges = ranges_from_starts(v2.shape_extents.iter().map(|s| s.triangle_index as usize), out.indices.len() / 3);
                for (s, (start, count)) in v2.shape_extents.iter().zip(ranges) {
                    out.shapes.push((s.name.clone(), start, count));
                }
            }
            smd::Section::V3(v3) => {
                for (i, (start, count)) in append_dolm(&mut out, &v3.dolm).into_iter().enumerate() {
                    let name = v3.shape_names.get(i).cloned().unwrap_or_else(|| format!("shape {}", i));
                    out.shapes.push((name, start, count));
                    out.materials.push(None);
                    out.drawn.push(Drawn { kind: MeshKind::Model, format: Some(v3.dolm.vertex_format) });
                }
            }
        },
        ModelFile::Ast(a) => {
            let bones: &[ast::Bone] = &a.bones;
            let n = bones.len();
            let mut parent = vec![None; n];
            for (i, b) in bones.iter().enumerate() {
                let mut c = b.child.map(|c| c as usize);
                while let Some(ci) = c {
                    if ci < n && parent[ci].is_none() && ci != i {
                        parent[ci] = Some(i);
                        c = bones[ci].sibling.map(|s| s as usize);
                    } else {
                        break;
                    }
                }
            }
            // Row-major transforms with the translation in the last row; local to parent.
            let mut world: Vec<Option<[[f32; 4]; 4]>> = vec![None; n];
            fn resolve(i: usize, bones: &[ast::Bone], parent: &[Option<usize>], world: &mut Vec<Option<[[f32; 4]; 4]>>, depth: usize) -> [[f32; 4]; 4] {
                if let Some(w) = world[i] {
                    return w;
                }
                let local = bones[i].transform;
                let w = match parent[i] {
                    Some(p) if depth < 64 => mul(&local, &resolve(p, bones, parent, world, depth + 1)),
                    _ => local,
                };
                world[i] = Some(w);
                w
            }
            for i in 0..n {
                let w = resolve(i, bones, &parent, &mut world, 0);
                out.positions.push([w[3][0], w[3][1], w[3][2]]);
            }
            for (i, p) in parent.iter().enumerate() {
                if let Some(p) = p {
                    out.lines.push((*p, i));
                }
            }
        }
    }
    if out.positions.is_empty() {
        return None;
    }
    Some(out.finish())
}

fn mul(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut r = [[0.0; 4]; 4];
    for (i, row) in r.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..4).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

pub struct MeshPreviewState {
    pose: navigate::Pose,
    /// Where Reset view returns to.
    home: navigate::Pose,
    /// The view a key or a click asked for, which the camera glides to.
    goal: Option<navigate::Pose>,
    /// The game view was asked for, around what is in the middle of the view.
    game_view: bool,
    pub wireframe: bool,
    pub cull: bool,
    pub z_up: bool,
    pub textured: bool,
    pub lit: bool,
    /// The key light's yaw and pitch, around the model like the camera's.
    light: [f32; 2],
    pub shape: Option<usize>,
    pub bones: bool,
    /// Draw with the graphics card when it can, rather than in software.
    pub gpu: bool,
    /// Light an area by its own sun and sky rather than the studio light.
    pub area_light: bool,
    /// Draw the shapes the game's own shaders were found for with them.
    pub game_shaders: bool,
    /// The last picture drawn and the hash of everything it was drawn from.
    picture: Option<(u64, egui::TextureHandle)>,
    shadow: Option<(u64, Arc<ShadowMap>)>,
    pub export_enabled: bool,
    pub export_requested: bool,
    pub export_blender_nodes: bool,
    pub exporting: bool,
    pub export_status: Option<(bool, String)>,
}

impl Default for MeshPreviewState {
    fn default() -> Self {
        Self { pose: navigate::Pose::default(), home: navigate::Pose::default(), goal: None, game_view: false, wireframe: false, cull: true, z_up: true, textured: true, lit: true, light: [-0.35, 0.95], shape: None, bones: false, gpu: true, area_light: true, game_shaders: false, picture: None, shadow: None, export_enabled: false, export_requested: false, export_blender_nodes: false, exporting: false, export_status: None }
    }
}

impl MeshPreviewState {
    /// A view from high above, as the game's camera looks at a level.
    pub fn looking_down() -> Self {
        let home = navigate::Pose { pitch: 0.95, ..navigate::Pose::default() };
        Self { pose: home, home, game_shaders: true, ..Self::default() }
    }
}

fn shape_color(i: usize, dark: bool) -> Color32 {
    let mut h: u32 = 2166136261 ^ (i as u32).wrapping_mul(2654435761);
    h ^= h >> 13;
    h = h.wrapping_mul(16777619);
    egui::ecolor::Hsva::new((h % 360) as f32 / 360.0, if dark { 0.35 } else { 0.45 }, if dark { 0.85 } else { 0.75 }, 1.0).into()
}

/// What a shape's texel is multiplied by, and how dark the plain light leaves its far side.
fn surface_tint(textured: bool, lit: bool, plain: Color32) -> ([f32; 3], f32) {
    // A texture carries its own shading, so the plain light darkens it less than it does a plain colour.
    let channels = [plain.r(), plain.g(), plain.b()];
    match (textured, lit) {
        (true, _) => ([1.0; 3], 0.45),
        (false, false) => (channels.map(|channel| channel as f32 / 255.0), 0.25),
        (false, true) => (channels.map(|channel| LINEAR[channel as usize] / LINEAR[255]), 0.25),
    }
}

struct Camera {
    right: [f32; 3],
    up: [f32; 3],
    fwd: [f32; 3],
    eye: [f32; 3],
    focal: f32,
    center: Pos2,
}

/// The way a yaw and a pitch look, down onto the model from above for a pitch over zero.
fn look(yaw: f32, pitch: f32, z_up: bool) -> [f32; 3] {
    let (cy, sy, cp, sp) = (yaw.cos(), yaw.sin(), pitch.cos(), pitch.sin());
    // The game's up is -Z: a model stands on z = 0 and rises into negative z.
    if z_up { norm([-cp * sy, cp * cy, sp]) } else { norm([-cp * sy, -sp, -cp * cy]) }
}

/// Twice a triangle's area on screen, negative where it winds counter-clockwise, which in the game's left-handed view is its back.
fn screen_area(a: Pos2, b: Pos2, c: Pos2) -> f32 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

impl Camera {
    fn orbit(pose: &navigate::Pose, z_up: bool, target: [f32; 3], dist: f32, rect: Rect) -> Self {
        let fwd = look(pose.yaw, pose.pitch, z_up);
        // Taken from the yaw alone, the right stays level even looking straight down.
        let (cy, sy) = (pose.yaw.cos(), pose.yaw.sin());
        // The game's view is left-handed, right times up running forward; the other way every model is drawn mirrored.
        let right = if z_up { [cy, sy, 0.0] } else { [-cy, 0.0, sy] };
        let up = norm(cross(fwd, right));
        let eye = [target[0] - fwd[0] * dist, target[1] - fwd[1] * dist, target[2] - fwd[2] * dist];
        let focal = rect.height() / (2.0 * (pose.fov * 0.5).tan());
        Self { right, up, fwd, eye, focal, center: rect.center() }
    }

    fn project(&self, p: [f32; 3]) -> Option<(Pos2, f32)> {
        let d = [p[0] - self.eye[0], p[1] - self.eye[1], p[2] - self.eye[2]];
        let z = dot(d, self.fwd);
        if z <= 1e-3 {
            return None;
        }
        let x = dot(d, self.right) / z * self.focal;
        let y = dot(d, self.up) / z * self.focal;
        Some((Pos2::new(self.center.x + x, self.center.y - y), z))
    }

    fn ray(&self, p: Pos2) -> [f32; 3] {
        let (dx, dy) = ((p.x - self.center.x) / self.focal, (self.center.y - p.y) / self.focal);
        norm([0, 1, 2].map(|k| self.fwd[k] + self.right[k] * dx + self.up[k] * dy))
    }

    fn intersect_z(&self, p: Pos2, z: f32) -> Option<[f32; 3]> {
        let r = self.ray(p);
        if r[2].abs() < 1e-5 {
            return None;
        }
        let t = (z - self.eye[2]) / r[2];
        (t > 0.0).then(|| [self.eye[0] + r[0] * t, self.eye[1] + r[1] * t, z])
    }
}

/// One placed hideout doodad projected as a selectable 3D viewport marker.
#[derive(Clone, Debug)]
pub struct DoodadMarker {
    pub index: usize,
    pub pos: [f32; 3],
    pub angle: f32,
    pub flipped: bool,
    pub selected: bool,
    pub label: String,
    pub bounds: Option<([f32; 3], [f32; 3])>,
}

/// Metadata for the currently selected doodad shown in the 3D floating HUD bar.
#[derive(Clone, Debug)]
pub struct SelectedHudInfo {
    pub name: String,
    pub angle_deg: f32,
    pub variation: usize,
    pub variation_count: usize,
    pub flipped: bool,
    pub is_mtx: bool,
}

/// Interactive overlay drawn on top of the 3D viewport during hideout editing.
pub struct EditorOverlay<'a> {
    pub markers: &'a [DoodadMarker],
    pub show_unselected_markers: bool,
    pub placing: Option<SelectedHudInfo>,
    pub selected: Option<SelectedHudInfo>,
    pub moving_selected: bool,
    pub default_z: f32,
}

/// Pointer and gizmo interactions reported back from the 3D editor overlay.
#[derive(Default, Clone, Debug)]
pub struct OverlayEvent {
    pub clicked_marker: Option<usize>,
    pub deselect: bool,
    pub cancel_mode: bool,
    pub toggle_move_mode: bool,
    pub clicked_ground: Option<[f32; 3]>,
    pub shift_clicked_ground: Option<[f32; 3]>,
    pub moved_selected: Option<[f32; 3]>,
    pub rotated_selected: Option<f32>,
    pub live_preview: Option<(usize, [f32; 3], f32)>,
    pub rotate_delta_deg: Option<f32>,
    pub variation_delta: i32,
    pub toggle_flip: bool,
    pub duplicate: bool,
    pub delete: bool,
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn norm(a: [f32; 3]) -> [f32; 3] {
    let l = dot(a, a).sqrt().max(1e-9);
    [a[0] / l, a[1] / l, a[2] / l]
}

pub struct MeshPreview;

impl MeshPreview {
    /// Whether the picture is drawn by the graphics card, the only way effects are drawn.
    pub fn draws_on_card(ctx: &egui::Context, state: &MeshPreviewState) -> bool {
        state.gpu && gpu::problem(ctx).is_none()
    }

    /// The effects as triangles facing the camera, each run with its look and the textures its layers sample; every texture they sample is pushed to `wanted`.
    fn effect_scene(shown: &crate::ui::effects::Shown, cam: &Camera, materials: &Materials, wanted: &mut Vec<String>) -> gpu::EffectScene {
        let pieces = crate::ui::effects::sim::triangles(shown.frame, shown.meshes, cam.right, cam.up, cam.fwd, cam.eye);
        let draws = pieces
            .runs
            .iter()
            .map(|run| {
                let batch = &shown.frame.batches[run.batch];
                let look = &shown.looks[batch.look];
                let textures = look
                    .layers
                    .iter()
                    .map(|layer| {
                        let path = layer.texture.as_ref()?;
                        if !wanted.contains(path) {
                            wanted.push(path.clone());
                        }
                        materials.get(path).cloned().flatten()
                    })
                    .collect();
                gpu::EffectDraw { first: run.first, count: run.count, model: run.model, blend: batch.blend, light: batch.light, look: look.clone(), cells: batch.cells, textures }
            })
            .collect();
        gpu::EffectScene { vertices: pieces.vertices, instances: pieces.instances, models: shown.meshes.clone(), draws, time: shown.frame.time }
    }

    pub fn show(ui: &mut egui::Ui, id: u64, mesh: &MeshData, state: &mut MeshPreviewState, materials: &Materials, wanted: &mut Vec<String>) {
        Self::show_posed(ui, id, mesh, None, None, state, materials, wanted);
    }

    /// The mesh as `motion` moves it, with its bones drawn over it when asked; the camera still frames the bind pose.
    /// Every material it draws is pushed to `wanted`, which keeps the decoded ones from being dropped while they are on screen.
    #[allow(clippy::too_many_arguments)]
    pub fn show_posed(ui: &mut egui::Ui, id: u64, mesh: &MeshData, motion: Option<&Motion>, lighting: Option<&Arc<Lighting>>, state: &mut MeshPreviewState, materials: &Materials, wanted: &mut Vec<String>) {
        Self::show_posed_with_overlay(ui, id, mesh, motion, lighting, state, materials, wanted, None);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_posed_with_overlay(
        ui: &mut egui::Ui,
        id: u64,
        mesh: &MeshData,
        motion: Option<&Motion>,
        lighting: Option<&Arc<Lighting>>,
        state: &mut MeshPreviewState,
        materials: &Materials,
        wanted: &mut Vec<String>,
        overlay: Option<&EditorOverlay<'_>>,
    ) -> OverlayEvent {
        let mut event = OverlayEvent::default();
        let dark = ui.visuals().dark_mode;
        let is_skeleton = mesh.indices.is_empty();
        let (positions, normals, tangents) = match motion.and_then(|m| m.posed) {
            Some(posed) => (&posed.positions[..], &posed.normals[..], &posed.tangents[..]),
            None => (&mesh.positions[..], &mesh.normals[..], &mesh.tangents[..]),
        };
        let joints = motion.map_or(&mesh.positions[..], |m| m.joints);
        let links = motion.map_or(&mesh.lines[..], |m| m.links);
        let pose_version = motion.map_or(0, |m| m.version);
        ui.horizontal_wrapped(|ui| {
            if is_skeleton {
                crate::ui::components::badge(ui, &format!("{} bones", mesh.positions.len()));
            } else {
                crate::ui::components::badge(ui, &format!("{} triangles", mesh.triangle_count()));
                crate::ui::components::badge(ui, &format!("{} vertices", mesh.positions.len()));
            }
            let size = [mesh.max[0] - mesh.min[0], mesh.max[1] - mesh.min[1], mesh.max[2] - mesh.min[2]];
            crate::ui::components::badge(ui, &format!("{:.0}×{:.0}×{:.0}", size[0], size[1], size[2]));
            if !is_skeleton {
                ui.toggle_value(&mut state.wireframe, "Wireframe");
                ui.toggle_value(&mut state.cull, "Cull").on_hover_text("Hide triangles facing away from the camera");
            }
            if mesh.materials.iter().any(|m| m.is_some()) {
                ui.toggle_value(&mut state.textured, "Textures").on_hover_text("Draw each shape with its material's colour texture");
            }
            if !is_skeleton {
                ui.toggle_value(&mut state.lit, "Lit").on_hover_text("Light the model with its normal and gloss maps and cast a shadow; shift-drag moves the light");
            }
            if !is_skeleton && lighting.is_some() && state.lit && state.gpu && gpu::problem(ui.ctx()).is_none() {
                ui.toggle_value(&mut state.area_light, "Area light").on_hover_text("Light the area by its own sun and sky, as its environment file sets them");
                if state.area_light && state.textured && lighting.and_then(|l| l.game.get()).is_some_and(|g| !g.pipelines.is_empty()) {
                    ui.toggle_value(&mut state.game_shaders, "Game shaders").on_hover_text("Draw the tiles with the game's own compiled shaders, where they are found");
                }
            }
            if !is_skeleton && !links.is_empty() {
                ui.toggle_value(&mut state.bones, "Bones").on_hover_text("Draw the skeleton over the model");
            }
            if !is_skeleton {
                match gpu::problem(ui.ctx()) {
                    None => {
                        ui.toggle_value(&mut state.gpu, "GPU").on_hover_text("Draw with the graphics card: smooth edges, a finer shadow, effects and moving objects. Turn off to draw in software");
                    }
                    Some(problem) => {
                        ui.label(egui::RichText::new("Software").weak()).on_hover_text(format!("The graphics card cannot draw this view: {}.", problem));
                    }
                }
            }
            ui.toggle_value(&mut state.z_up, "-Z up").on_hover_text("The game's own up axis; turn off for a model made Y-up");
            if ui.button("Reset view").clicked() {
                state.goal = Some(state.home);
                state.light = MeshPreviewState::default().light;
            }
            if state.z_up && !is_skeleton && ui.button("Game view").on_hover_text("See what is in the middle of the view from the game's camera: its angle, distance and field of view. G does the same at the pointer").clicked() {
                state.game_view = true;
            }
            if mesh.shapes.len() > 1 {
                // A row too narrow for the picker would widen the viewport past the window instead of wrapping.
                if ui.available_size_before_wrap().x < 210.0 {
                    ui.end_row();
                }
                egui::ComboBox::from_id_salt(("mesh_shape", id))
                    .selected_text(state.shape.and_then(|s| mesh.shapes.get(s)).map(|s| s.0.clone()).unwrap_or_else(|| "All shapes".into()))
                    .width(200.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut state.shape, None, "All shapes");
                        for (i, (name, _, count)) in mesh.shapes.iter().enumerate() {
                            ui.selectable_value(&mut state.shape, Some(i), format!("{} · {} tris", name, count));
                        }
                    });
            }
            if state.export_enabled {
                if state.exporting {
                    ui.spinner();
                    ui.label(egui::RichText::new("Exporting…").weak());
                } else {
                    if ui
                        .button("Export for Blender…")
                        .on_hover_text("Export model, PBR textures, rig and animations as .glb or .gltf")
                        .clicked()
                    {
                        state.export_requested = true;
                    }
                    if mesh.materials.iter().any(|m| m.is_some()) {
                        ui.checkbox(&mut state.export_blender_nodes, "Shader nodes")
                            .on_hover_text("Also export a <name>_blender.py script that rebuilds PoE's .fxgraph shaders as native Blender Shader Nodes");
                    }
                }
                if let Some((is_err, msg)) = &state.export_status {
                    let color = if *is_err { Color32::from_rgb(245, 158, 11) } else { Color32::from_rgb(134, 239, 172) };
                    ui.add(egui::Label::new(egui::RichText::new(msg).small().color(color)).truncate())
                        .on_hover_text(msg);
                }
            }
        });

        let avail = ui.available_size();
        let size = Vec2::new(avail.x.max(200.0), avail.y.max(280.0));
        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
        // Frame the bounding box; the camera turns about its centre until it is moved.
        let (low, high) = motion.and_then(|m| m.bounds).unwrap_or((mesh.min, mesh.max));
        let centre = [(low[0] + high[0]) * 0.5, (low[1] + high[1]) * 0.5, (low[2] + high[2]) * 0.5];
        let radius = (0..3).map(|k| high[k] - low[k]).fold(0.0_f32, f32::max).max(1.0) * 0.5;
        // A moving model reaches out of the box its bind pose fills, so the camera stands further back from it.
        let frame = navigate::Frame { centre, radius, distance: radius * if motion.is_some() { 3.3 } else { 2.6 }, z_up: state.z_up };
        let (tri_start, tri_end) = match state.shape.and_then(|s| mesh.shapes.get(s)) {
            Some((_, start, count)) => (*start, start + count),
            None => (0, mesh.triangle_count()),
        };
        let undrawn = |shape: usize| state.textured && mesh.materials.get(shape).and_then(|m| materials.get(m.as_ref()?)).and_then(|m| m.as_deref()).is_some_and(|m| m.hidden);
        let drawn: Vec<(usize, usize)> = match mesh.shapes.is_empty() {
            true => vec![(tri_start, tri_end)],
            false => mesh.shapes.iter().enumerate().filter(|(i, _)| !undrawn(*i)).map(|(_, (_, start, count))| (*start.max(&tri_start), (start + count).min(tri_end))).filter(|(first, end)| first < end).collect(),
        };
        let game_turn = (state.z_up && !is_skeleton).then(|| lighting.map_or(0.0, |l| l.env.camera_turn));
        let pre_cam = frame.camera(&state.pose, rect);
        let gizmo_state = overlay.map(|ov| editor_gizmo_interact(ui, id, rect, &pre_cam, ov, &mut event));
        let allow_primary_drag = gizmo_state.as_ref().is_none_or(|g| !g.busy);
        let gizmo = navigate::steer(ui, &resp, rect, &frame, state, game_turn, allow_primary_drag, |eye, ray| navigate::pick(positions, &mesh.indices, drawn.into_iter().flat_map(|(first, end)| first..end), eye, ray));

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, if dark { Color32::from_rgb(22, 22, 28) } else { Color32::from_rgb(240, 240, 246) });
        let cam = frame.camera(&state.pose, rect);
        let (fwd, right, up) = (cam.fwd, cam.right, cam.up);

        let grid_c = if dark { Color32::from_rgb(45, 45, 54) } else { Color32::from_rgb(210, 210, 220) };
        let floor = if state.z_up { high[2] } else { low[1] };
        let step = (radius * 2.0 / 8.0).max(1.0);
        let bone_c = if dark { Color32::from_rgb(229, 192, 123) } else { Color32::from_rgb(170, 110, 0) };
        let draw_bones = |painter: &egui::Painter, width: f32| {
            let placed: Vec<Option<Pos2>> = joints.iter().map(|p| cam.project(*p).map(|(p, _)| p)).collect();
            for (a, b) in links {
                if let (Some(Some(p)), Some(Some(q))) = (placed.get(*a), placed.get(*b)) {
                    painter.line_segment([*p, *q], Stroke::new(width, bone_c));
                }
            }
            for p in placed.iter().flatten() {
                painter.circle_filled(*p, width + 1.0, bone_c);
            }
        };

        if is_skeleton {
            // Bones are drawn as lines, not into a picture, so their ground is a patch of lines too.
            for i in -8..=8 {
                let o = i as f32 * step;
                let (a, b, c, d) = if state.z_up {
                    ([centre[0] + o, centre[1] - 8.0 * step, floor], [centre[0] + o, centre[1] + 8.0 * step, floor], [centre[0] - 8.0 * step, centre[1] + o, floor], [centre[0] + 8.0 * step, centre[1] + o, floor])
                } else {
                    ([centre[0] + o, floor, centre[2] - 8.0 * step], [centre[0] + o, floor, centre[2] + 8.0 * step], [centre[0] - 8.0 * step, floor, centre[2] + o], [centre[0] + 8.0 * step, floor, centre[2] + o])
                };
                for (p, q) in [(a, b), (c, d)] {
                    if let (Some((p, _)), Some((q, _))) = (cam.project(p), cam.project(q)) {
                        painter.line_segment([p, q], Stroke::new(1.0_f32, grid_c));
                    }
                }
            }
            draw_bones(&painter, 2.0);
            gizmo.draw(&painter, dark);
            return event;
        }

        let total = tri_end - tri_start;
        let stride = (total / MAX_TRIS).max(1);
        let lit = state.lit;
        let light = norm([fwd[0] * -0.4 + right[0] * 0.5 + up[0] * 0.75, fwd[1] * -0.4 + right[1] * 0.5 + up[1] * 0.75, fwd[2] * -0.4 + right[2] * 0.5 + up[2] * 0.75]);
        let shape_of = |tri: usize| mesh.shapes.iter().position(|(_, s, c)| tri >= *s && tri < s + c).unwrap_or(0);
        let mut asked = std::collections::HashSet::new();
        let shape_materials: Vec<Option<&Material>> = mesh
            .materials
            .iter()
            .map(|material| {
                let material = material.as_ref().filter(|_| state.textured)?;
                if asked.insert(material.as_str()) {
                    wanted.push(material.clone());
                }
                materials.get(material).and_then(|known| known.as_deref())
            })
            .collect();
        let hidden = |tri: usize| shape_materials.get(shape_of(tri)).copied().flatten().is_some_and(|m| m.hidden);
        if state.gpu {
            let lighting = lighting.filter(|_| lit && state.area_light).cloned();
            let key = match &lighting {
                Some(lighting) => norm(lighting.env.sun_toward),
                None => look(state.light[0], state.light[1], state.z_up).map(|axis| -axis),
            };
            let fill = norm([0, 1, 2].map(|i| -fwd[i] + right[i] * 0.6 + up[i] * 0.15));
            let reach = (0..3).map(|k| (high[k] - low[k]).powi(2)).sum::<f32>().sqrt().max(1.0) * 0.55;
            let shown = match state.shape.filter(|s| *s < mesh.shapes.len()) {
                Some(s) => s..s + 1,
                None => 0..mesh.shapes.len(),
            };
            let mut draws: Vec<gpu::Draw> = shown
                .map(|i| {
                    let (_, start, count) = &mesh.shapes[i];
                    let material = mesh.materials.get(i).cloned().flatten().filter(|_| state.textured).and_then(|m| materials.get(&m).cloned().flatten());
                    let (tint, darkest) = surface_tint(material.as_ref().is_some_and(|m| m.colour.is_some()), lit, shape_color(i, dark));
                    let game = lighting.as_ref().filter(|_| state.game_shaders && state.textured).and_then(|l| l.game.get()).and_then(|g| g.by_shape.get(i).copied().flatten());
                    let shadowless = lighting.as_ref().and_then(|l| l.game.get()).is_some_and(|g| g.shadowless.contains(&i));
                    gpu::Draw { first: start * 3, count: count * 3, hidden: material.as_ref().is_some_and(|m| m.hidden), material, tint, darkest, game, shadowless }
                })
                .collect();
            if mesh.shapes.is_empty() {
                let (tint, darkest) = surface_tint(false, lit, shape_color(0, dark));
                draws.push(gpu::Draw { first: 0, count: mesh.indices.len(), material: None, tint, darkest, hidden: false, game: None, shadowless: false });
            }
            let world_up = if state.z_up { [0.0, 0.0, -1.0] } else { [0.0, 1.0, 0.0] };
            let view = gpu::View {
                mesh,
                positions,
                normals,
                tangents,
                pose: pose_version,
                draws,
                cam: &cam,
                rect,
                lit,
                cull: state.cull,
                wireframe: state.wireframe,
                dark,
                key,
                fill,
                up: world_up,
                flat_light: light,
                centre,
                target: frame.target(&state.pose),
                radius,
                reach,
                z_up: state.z_up,
                floor,
                step,
                line: grid_c,
                effects: motion.and_then(|m| m.effects.as_ref()).map(|shown| Self::effect_scene(shown, &cam, materials, wanted)),
                lighting,
                time: ui.input(|i| i.time) as f32,
                palette: motion.and_then(|m| m.palette),
            };
            let water = view.draws.iter().any(|d| !d.hidden && d.material.as_ref().is_some_and(|m| m.water));
            let drifting_clouds = view.lighting.as_ref().is_some_and(|l| l.env.shadows && l.env.clouds.intensity > 0.0 && l.env.clouds.velocity != [0.0; 2] && l.noise.is_some());
            let fog = view.lighting.as_ref().is_some_and(|l| l.fog.is_some());
            if water || drifting_clouds || fog {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
            }
            if gpu::draw(&painter, view) {
                if state.bones {
                    draw_bones(&painter, 1.5);
                }
                if let (Some(ov), Some(gs)) = (overlay, &gizmo_state) {
                    draw_editor_overlay(ui, &painter, &resp, rect, &cam, positions, mesh, ov, gs, &mut event);
                }
                gizmo.draw(&painter, dark);
                return event;
            }
        }
        let projected: Vec<Option<(Pos2, f32)>> = positions.iter().map(|p| cam.project(*p)).collect();
        // Below 1.5 pixels a point, edges are drawn at twice the size and averaged down by the sampler.
        let scale = ui.ctx().pixels_per_point() * if ui.ctx().pixels_per_point() < 1.5 { 2.0 } else { 1.0 };
        let (width, height) = ((rect.width() * scale).round().clamp(1.0, 4096.0) as usize, (rect.height() * scale).round().clamp(1.0, 4096.0) as usize);
        let to_raster = |p: Pos2| [(p.x - rect.left()) * scale, (p.y - rect.top()) * scale];
        let mut tris: Vec<ScreenTriangle> = Vec::with_capacity(total / stride + 1);
        let mut tri = tri_start;
        while tri < tri_end {
            let corners = [mesh.indices[tri * 3] as usize, mesh.indices[tri * 3 + 1] as usize, mesh.indices[tri * 3 + 2] as usize];
            if let ([Some(Some(a)), Some(Some(b)), Some(Some(c))], false) = (corners.map(|i| projected.get(i)), hidden(tri)) {
                let area = screen_area(a.0, b.0, c.0);
                if !(state.cull && area < 0.0) {
                    let world = corners.map(|i| positions[i]);
                    let [pa, pb, pc] = world;
                    let (ab, ac) = ([pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]], [pc[0] - pa[0], pc[1] - pa[1], pc[2] - pa[2]]);
                    let n = norm(cross(ab, ac));
                    // Winding does not say which side is out, so the face is taken to look at the camera, as every drawn one does.
                    let face = if dot(n, [cam.eye[0] - pa[0], cam.eye[1] - pa[1], cam.eye[2] - pa[2]]) < 0.0 { n.map(|axis| -axis) } else { n };
                    let normal = corners.map(|i| {
                        let own = normals[i];
                        match dot(own, face) {
                            agreement if agreement > 0.2 => own,
                            agreement if agreement < -0.2 => own.map(|axis| -axis),
                            _ => face,
                        }
                    });
                    let shape = shape_of(tri);
                    let uv = corners.map(|i| mesh.uvs[i]);
                    let (du, dv) = ([uv[1][0] - uv[0][0], uv[2][0] - uv[0][0]], [uv[1][1] - uv[0][1], uv[2][1] - uv[0][1]]);
                    let spread = du[0] * dv[1] - du[1] * dv[0];
                    let share = spread.abs() / (area.abs() * scale * scale).max(1e-6);
                    let material = shape_materials.get(shape).copied().flatten();
                    let colour = material.and_then(|m| m.colour.as_ref());
                    // A corner with no tangent of its own takes the triangle's, worked out from how its texture is laid over it.
                    let across = [0, 1, 2].map(|i| (ab[i] * dv[1] - ac[i] * dv[0]) / spread);
                    let down = [0, 1, 2].map(|i| (ac[i] * du[0] - ab[i] * du[1]) / spread);
                    let laid = if spread.abs() > 1e-12 { [across[0], across[1], across[2], dot(cross(face, across), down).signum()] } else { [0.0; 4] };
                    let tangent = corners.map(|i| if tangents[i][3] != 0.0 { tangents[i] } else { laid });
                    let (tint, darkest) = surface_tint(colour.is_some(), lit, shape_color(shape, dark));
                    tris.push(ScreenTriangle {
                        points: [to_raster(a.0), to_raster(b.0), to_raster(c.0)],
                        inv_depth: [1.0 / a.1, 1.0 / b.1, 1.0 / c.1],
                        uv,
                        shade: normal.map(|normal| darkest + (1.0 - darkest) * (dot(normal, light) * 0.5 + 0.5)),
                        tint,
                        texture: colour.map(|texture| texture.level(share)),
                        cut_out: colour.and_then(|texture| texture.cut_out),
                        world,
                        normal,
                        tangent,
                        surface: material.and_then(|m| m.surface.as_ref()).filter(|_| lit).map(|(map, packing)| (map.level(share), *packing)),
                        glow: material.and_then(|m| m.glow.as_ref()).map(|g| (g.texture.level(share), g.mask.as_ref().map(|mask| mask.level(share)), g.colour)),
                    });
                }
            }
            tri += stride;
        }

        let lights = lit.then(|| {
            let key = look(state.light[0], state.light[1], state.z_up).map(|axis| -axis);
            let reach = (0..3).map(|k| (high[k] - low[k]).powi(2)).sum::<f32>().sqrt().max(1.0) * 0.55;
            // The shadow depends on the light and the shapes drawn, not on the camera, so orbiting reuses it.
            let mut hasher = std::hash::DefaultHasher::new();
            std::hash::Hash::hash(&(pose_version, state.light.map(f32::to_bits), state.z_up, state.shape, stride, shape_materials.iter().map(|m| m.is_some_and(|m| m.hidden)).collect::<Vec<_>>()), &mut hasher);
            let cast = std::hash::Hasher::finish(&hasher);
            if state.shadow.as_ref().is_none_or(|(drawn, _)| *drawn != cast) {
                let casting = (tri_start..tri_end).step_by(stride).filter(|tri| !hidden(*tri)).map(|tri| [0, 1, 2].map(|corner| positions[mesh.indices[tri * 3 + corner] as usize]));
                state.shadow = Some((cast, Arc::new(ShadowMap::new(casting, key, centre, reach))));
            }
            let fill = norm([0, 1, 2].map(|i| -fwd[i] + right[i] * 0.6 + up[i] * 0.15));
            let world_up = if state.z_up { [0.0, 0.0, -1.0] } else { [0.0, 1.0, 0.0] };
            Lights { key, fill, eye: cam.eye, up: world_up, shadow: state.shadow.as_ref().map(|(_, map)| map.clone()).expect("the shadow was just made") }
        });
        // A ray through each pixel: the one through the picture's corner, and how it turns a pixel across and a pixel down.
        let (reach, middle) = (cam.focal * scale, to_raster(cam.center));
        let ground = Ground {
            eye: cam.eye,
            corner: [0, 1, 2].map(|i| fwd[i] * reach - right[i] * middle[0] + up[i] * middle[1]),
            across: right,
            down: up.map(|axis| -axis),
            reach,
            axis: if state.z_up { 2 } else { 1 },
            level: floor,
            step,
            line: grid_c,
            shaded: if state.z_up { cam.eye[2] < floor } else { cam.eye[1] > floor },
        };

        // The picture changes only when the view, the size, the light or the textures on hand do, so it is drawn once and kept.
        let mut hasher = std::hash::DefaultHasher::new();
        let p = &state.pose;
        let view = [p.yaw, p.pitch, p.zoom, p.focus[0], p.focus[1], p.focus[2], rect.width(), rect.height(), scale, state.light[0], state.light[1]];
        std::hash::Hash::hash(&(view.map(f32::to_bits), pose_version, state.cull, state.z_up, state.shape, lit, dark, tris.len()), &mut hasher);
        std::hash::Hash::hash(&shape_materials.iter().map(|m| m.map_or(0, |m| m as *const Material as usize)).collect::<Vec<_>>(), &mut hasher);
        let key = std::hash::Hasher::finish(&hasher);
        if state.picture.as_ref().is_none_or(|(drawn, _)| *drawn != key) {
            let image = rasterize(width, height, &tris, lights.as_ref(), Some(&ground));
            match &mut state.picture {
                Some((drawn, texture)) => {
                    *drawn = key;
                    texture.set(image, egui::TextureOptions::LINEAR);
                }
                None => state.picture = Some((key, ui.ctx().load_texture(format!("mesh_preview:{}", id), image, egui::TextureOptions::LINEAR))),
            }
        }
        if let Some((_, texture)) = &state.picture {
            painter.image(texture.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }

        if state.wireframe {
            if tris.len() <= MAX_WIRE_TRIS {
                let wire = if dark { Color32::from_rgba_unmultiplied(255, 255, 255, 70) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 70) };
                let mut segs = Vec::with_capacity(tris.len() * 3);
                for triangle in &tris {
                    let pts = triangle.points.map(|p| rect.left_top() + Vec2::new(p[0], p[1]) / scale);
                    segs.push(egui::Shape::line_segment([pts[0], pts[1]], Stroke::new(1.0_f32, wire)));
                    segs.push(egui::Shape::line_segment([pts[1], pts[2]], Stroke::new(1.0_f32, wire)));
                    segs.push(egui::Shape::line_segment([pts[2], pts[0]], Stroke::new(1.0_f32, wire)));
                }
                painter.extend(segs);
            } else {
                painter.text(rect.left_top() + Vec2::new(8.0, 28.0), egui::Align2::LEFT_TOP, format!("wireframe off: more than {} triangles", MAX_WIRE_TRIS), egui::FontId::proportional(11.0), Color32::from_rgb(245, 158, 11));
            }
        }
        if state.bones {
            draw_bones(&painter, 1.5);
        }
        if stride > 1 {
            painter.text(rect.left_top() + Vec2::new(8.0, 8.0), egui::Align2::LEFT_TOP, format!("showing every {}th triangle", stride), egui::FontId::proportional(11.0), Color32::from_rgb(245, 158, 11));
        }
        if let (Some(ov), Some(gs)) = (overlay, &gizmo_state) {
            draw_editor_overlay(ui, &painter, &resp, rect, &cam, positions, mesh, ov, gs, &mut event);
        }
        gizmo.draw(&painter, dark);
        event
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GizmoDragKind {
    MoveFree,
    MoveX,
    MoveY,
    Rotate,
}

#[derive(Clone, Copy)]
struct GizmoDragPersist {
    index: usize,
    kind: GizmoDragKind,
    start_pos: [f32; 3],
    grab_offset: [f32; 2],
    preview_pos: [f32; 3],
    preview_angle: f32,
}

#[derive(Default)]
struct GizmoInteractState {
    busy: bool,
    hovered_handle: Option<GizmoDragKind>,
    active: Option<GizmoDragPersist>,
}

fn hud_bar_rect(rect: Rect) -> Rect {
    let w = (rect.width() - 24.0).clamp(240.0, 680.0);
    let h = 38.0;
    Rect::from_center_size(Pos2::new(rect.center().x, rect.bottom() - 28.0), Vec2::new(w, h))
}

fn gizmo_world_scale(cam: &Camera, pos: [f32; 3]) -> f32 {
    let d = [pos[0] - cam.eye[0], pos[1] - cam.eye[1], pos[2] - cam.eye[2]];
    let dist = dot(d, d).sqrt();
    (dist * 0.085).clamp(42.0, 240.0)
}

fn editor_gizmo_interact(
    ui: &mut egui::Ui,
    id: u64,
    rect: Rect,
    cam: &Camera,
    ov: &EditorOverlay<'_>,
    event: &mut OverlayEvent,
) -> GizmoInteractState {
    let mut out = GizmoInteractState::default();
    let store_id = egui::Id::new(("hideout_gizmo_drag", id));
    let mut active: Option<GizmoDragPersist> = ui.data(|d| d.get_temp(store_id));

    let has_hud = ov.selected.is_some() || ov.placing.is_some();
    let over_hud = has_hud
        && ui.input(|i| i.pointer.hover_pos().or(i.pointer.press_origin())).is_some_and(|p| hud_bar_rect(rect).contains(p));
    if ov.moving_selected || ov.placing.is_some() {
        if active.is_some() {
            ui.data_mut(|d| d.remove::<GizmoDragPersist>(store_id));
        }
        out.busy = over_hud;
        return out;
    }

    let Some(sel) = ov.markers.iter().find(|m| m.selected) else {
        if active.is_some() {
            ui.data_mut(|d| d.remove::<GizmoDragPersist>(store_id));
        }
        out.busy = over_hud;
        return out;
    };
    if active.is_some_and(|a| a.index != sel.index) {
        active = None;
    }

    let pos = active.map_or(sel.pos, |a| a.preview_pos);
    let angle = active.map_or(sel.angle, |a| a.preview_angle);
    let scale = gizmo_world_scale(cam, pos);
    let ring_r = scale * 0.72;
    let axis_len = scale * 1.05;

    let origin_s = cam.project(pos).map(|(p, _)| p);
    let x_tip_s = cam.project([pos[0] + axis_len, pos[1], pos[2]]).map(|(p, _)| p);
    let y_tip_s = cam.project([pos[0], pos[1] + axis_len, pos[2]]).map(|(p, _)| p);
    let rot_knob_s = cam.project([pos[0] + angle.cos() * ring_r, pos[1] + angle.sin() * ring_r, pos[2]]).map(|(p, _)| p);

    let interact_handle = |ui: &mut egui::Ui, pt: Option<Pos2>, tag: &str, radius: f32| -> Option<egui::Response> {
        let pt = pt.filter(|p| rect.contains(*p))?;
        let r = Rect::from_center_size(pt, Vec2::splat(radius * 2.0));
        Some(ui.interact(r, egui::Id::new(("hideout_gizmo", id, tag)), egui::Sense::drag()))
    };

    let handles = [
        (GizmoDragKind::Rotate, interact_handle(ui, rot_knob_s, "rot", 15.0)),
        (GizmoDragKind::MoveX, interact_handle(ui, x_tip_s, "x", 15.0)),
        (GizmoDragKind::MoveY, interact_handle(ui, y_tip_s, "y", 15.0)),
        (GizmoDragKind::MoveFree, interact_handle(ui, origin_s, "move", 16.0)),
    ];

    let pointer = ui.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos()));
    let shift = ui.input(|i| i.modifiers.shift);

    for (kind, resp) in &handles {
        let Some(resp) = resp else { continue };
        if resp.hovered() {
            out.hovered_handle = Some(*kind);
        }
        if resp.drag_started_by(egui::PointerButton::Primary) {
            let hit = pointer.and_then(|p| cam.intersect_z(p, sel.pos[2])).unwrap_or(sel.pos);
            active = Some(GizmoDragPersist {
                index: sel.index,
                kind: *kind,
                start_pos: sel.pos,
                grab_offset: [sel.pos[0] - hit[0], sel.pos[1] - hit[1]],
                preview_pos: sel.pos,
                preview_angle: sel.angle,
            });
        }
        if resp.dragged_by(egui::PointerButton::Primary) {
            if let (Some(drag), Some(pt)) = (active.as_mut(), pointer) {
                if drag.kind == *kind {
                    if let Some(hit) = cam.intersect_z(pt, drag.start_pos[2]) {
                        match drag.kind {
                            GizmoDragKind::MoveFree => {
                                drag.preview_pos = [hit[0] + drag.grab_offset[0], hit[1] + drag.grab_offset[1], drag.start_pos[2]];
                            }
                            GizmoDragKind::MoveX => {
                                drag.preview_pos = [hit[0] + drag.grab_offset[0], drag.start_pos[1], drag.start_pos[2]];
                            }
                            GizmoDragKind::MoveY => {
                                drag.preview_pos = [drag.start_pos[0], hit[1] + drag.grab_offset[1], drag.start_pos[2]];
                            }
                            GizmoDragKind::Rotate => {
                                let mut a = (hit[1] - drag.start_pos[1]).atan2(hit[0] - drag.start_pos[0]);
                                if shift {
                                    let step = 15.0_f32.to_radians();
                                    a = (a / step).round() * step;
                                }
                                drag.preview_angle = a.rem_euclid(std::f32::consts::TAU);
                            }
                        }
                    }
                }
            }
        }
        if resp.drag_stopped() {
            if let Some(drag) = active.take() {
                match drag.kind {
                    GizmoDragKind::MoveFree | GizmoDragKind::MoveX | GizmoDragKind::MoveY => {
                        event.moved_selected = Some(drag.preview_pos);
                    }
                    GizmoDragKind::Rotate => {
                        event.rotated_selected = Some(drag.preview_angle);
                    }
                }
            }
        }
    }

    // If the mouse button was released outside handle hit boxes, commit and clear the drag.
    if active.is_some() && !ui.input(|i| i.pointer.primary_down()) {
        if let Some(drag) = active.take() {
            match drag.kind {
                GizmoDragKind::MoveFree | GizmoDragKind::MoveX | GizmoDragKind::MoveY => {
                    event.moved_selected = Some(drag.preview_pos);
                }
                GizmoDragKind::Rotate => {
                    event.rotated_selected = Some(drag.preview_angle);
                }
            }
        }
    }

    if let Some(drag) = active {
        ui.data_mut(|d| d.insert_temp(store_id, drag));
        event.live_preview = Some((drag.index, drag.preview_pos, drag.preview_angle));
        ui.ctx().set_cursor_icon(match drag.kind {
            GizmoDragKind::Rotate => egui::CursorIcon::Grabbing,
            _ => egui::CursorIcon::Move,
        });
    } else {
        ui.data_mut(|d| d.remove::<GizmoDragPersist>(store_id));
        if let Some(kind) = out.hovered_handle {
            ui.ctx().set_cursor_icon(match kind {
                GizmoDragKind::Rotate => egui::CursorIcon::Grab,
                _ => egui::CursorIcon::Move,
            });
        }
    }

    out.busy = active.is_some() || out.hovered_handle.is_some() || over_hud;
    out.active = active;
    out
}

/// Tests a camera ray `(eye, dir)` against a doodad's oriented local bounding box; returns `(t_hit, volume)`.
fn ray_obb_hit(
    eye: [f32; 3],
    dir: [f32; 3],
    pos: [f32; 3],
    angle: f32,
    flipped: bool,
    (mut lo, mut hi): ([f32; 3], [f32; 3]),
) -> Option<(f32, f32)> {
    // Pad flat props slightly so floor decals, ferns, and rubble are easy to pick.
    for k in 0..3 {
        if hi[k] - lo[k] < 16.0 {
            let mid = (lo[k] + hi[k]) * 0.5;
            lo[k] = mid - 8.0;
            hi[k] = mid + 8.0;
        }
    }
    let (s, c) = angle.sin_cos();
    let to_local = |v: [f32; 3]| -> [f32; 3] {
        let mut x = v[0] * c + v[1] * s;
        let y = -v[0] * s + v[1] * c;
        if flipped {
            x = -x;
        }
        [x, y, v[2]]
    };
    let o = to_local([eye[0] - pos[0], eye[1] - pos[1], eye[2] - pos[2]]);
    let d = to_local(dir);
    let (mut tmin, mut tmax) = (0.0_f32, f32::INFINITY);
    for k in 0..3 {
        if d[k].abs() < 1e-7 {
            if o[k] < lo[k] || o[k] > hi[k] {
                return None;
            }
        } else {
            let inv = 1.0 / d[k];
            let mut t1 = (lo[k] - o[k]) * inv;
            let mut t2 = (hi[k] - o[k]) * inv;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            tmin = tmin.max(t1);
            tmax = tmax.min(t2);
            if tmin > tmax {
                return None;
            }
        }
    }
    let vol = (hi[0] - lo[0]) * (hi[1] - lo[1]) * (hi[2] - lo[2]);
    Some((tmin, vol))
}

/// Projects and paints a 3D wireframe bounding box (with translucent floor base) around a doodad.
fn draw_obb_highlight(
    painter: &egui::Painter,
    cam: &Camera,
    pos: [f32; 3],
    angle: f32,
    flipped: bool,
    (lo, hi): ([f32; 3], [f32; 3]),
    color: Color32,
    fill_alpha: u8,
) -> Option<Pos2> {
    let (s, c) = angle.sin_cos();
    let to_world = |x: f32, y: f32, z: f32| -> [f32; 3] {
        let fx = if flipped { -x } else { x };
        [pos[0] + fx * c - y * s, pos[1] + fx * s + y * c, pos[2] + z]
    };
    let corners: [Option<Pos2>; 8] = [
        cam.project(to_world(lo[0], lo[1], lo[2])).map(|(p, _)| p),
        cam.project(to_world(hi[0], lo[1], lo[2])).map(|(p, _)| p),
        cam.project(to_world(hi[0], hi[1], lo[2])).map(|(p, _)| p),
        cam.project(to_world(lo[0], hi[1], lo[2])).map(|(p, _)| p),
        cam.project(to_world(lo[0], lo[1], hi[2])).map(|(p, _)| p),
        cam.project(to_world(hi[0], lo[1], hi[2])).map(|(p, _)| p),
        cam.project(to_world(hi[0], hi[1], hi[2])).map(|(p, _)| p),
        cam.project(to_world(lo[0], hi[1], hi[2])).map(|(p, _)| p),
    ];
    // Translucent fill on the lower face (-Z is up, so hi[2] is the floor base).
    if fill_alpha > 0 {
        if let [Some(a), Some(b), Some(c), Some(d)] = [corners[4], corners[5], corners[6], corners[7]] {
            painter.add(egui::Shape::convex_polygon(
                vec![a, b, c, d],
                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), fill_alpha),
                Stroke::NONE,
            ));
        }
    }
    const EDGES: [(usize, usize); 12] = [
        (0, 1), (1, 2), (2, 3), (3, 0),
        (4, 5), (5, 6), (6, 7), (7, 4),
        (0, 4), (1, 5), (2, 6), (3, 7),
    ];
    let stroke = Stroke::new(1.8_f32, color);
    let side_stroke = Stroke::new(1.2_f32, color.gamma_multiply(0.75));
    for (ei, &(a, b)) in EDGES.iter().enumerate() {
        if let (Some(pa), Some(pb)) = (corners[a], corners[b]) {
            painter.line_segment([pa, pb], if ei >= 8 { side_stroke } else { stroke });
        }
    }
    // Anchor label pill above the highest projected corner.
    let mut top: Option<Pos2> = None;
    let mut sum_x = 0.0_f32;
    let mut count = 0;
    for pt in corners.into_iter().flatten() {
        sum_x += pt.x;
        count += 1;
        top = Some(match top {
            Some(cur) if cur.y < pt.y => cur,
            _ => pt,
        });
    }
    top.map(|t| Pos2::new(sum_x / count.max(1) as f32, t.y))
}

fn draw_ground_ring(painter: &egui::Painter, cam: &Camera, center: [f32; 3], ring_r: f32, angle: f32, color: Color32) {
    const SEGS: usize = 32;
    let ring_pts: Vec<Option<Pos2>> = (0..=SEGS)
        .map(|i| {
            let th = (i as f32 / SEGS as f32) * std::f32::consts::TAU;
            cam.project([center[0] + th.cos() * ring_r, center[1] + th.sin() * ring_r, center[2]]).map(|(p, _)| p)
        })
        .collect();
    for pair in ring_pts.windows(2) {
        if let [Some(a), Some(b)] = pair {
            painter.line_segment([*a, *b], Stroke::new(2.0_f32, color));
        }
    }
    if let (Some((c, _)), Some((tip, _))) = (
        cam.project(center),
        cam.project([center[0] + angle.cos() * ring_r, center[1] + angle.sin() * ring_r, center[2]]),
    ) {
        painter.line_segment([c, tip], Stroke::new(2.2_f32, color));
        painter.circle_filled(tip, 4.5, color);
        painter.circle_filled(c, 4.0, color);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_editor_overlay(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    resp: &egui::Response,
    rect: Rect,
    cam: &Camera,
    positions: &[[f32; 3]],
    mesh: &MeshData,
    ov: &EditorOverlay<'_>,
    gs: &GizmoInteractState,
    event: &mut OverlayEvent,
) {
    let hud_rect = hud_bar_rect(rect);
    let has_hud = ov.selected.is_some() || ov.placing.is_some();
    let hover = resp.hover_pos().filter(|p| rect.contains(*p) && !(has_hud && hud_rect.contains(*p)));
    let mut hovered_obb: Option<(usize, f32, f32)> = None;
    let mut hovered_dot: Option<(usize, Pos2, f32)> = None;
    let mut selected_draw: Option<&DoodadMarker> = None;

    let can_pick = !gs.busy && !ov.moving_selected && ov.placing.is_none();
    let ray = can_pick.then(|| hover.map(|h| cam.ray(h))).flatten();
    let dense = ov.markers.len() > 80;
    let pick_radius = if ov.show_unselected_markers { 14.0 } else { 18.0 };
    for m in ov.markers {
        if let (Some(ray), Some(bounds)) = (ray, m.bounds) {
            if let Some((t, vol)) = ray_obb_hit(cam.eye, ray, m.pos, m.angle, m.flipped, bounds) {
                let better = match hovered_obb {
                    None => true,
                    Some((_, bt, bvol)) => {
                        // Prefer a much smaller prop standing inside a large pavilion's bounding box.
                        if (t - bt).abs() < 240.0 && vol < bvol * 0.25 {
                            true
                        } else if (t - bt).abs() < 240.0 && bvol < vol * 0.25 {
                            false
                        } else {
                            t < bt
                        }
                    }
                };
                if better {
                    hovered_obb = Some((m.index, t, vol));
                }
            }
        }
        let Some((screen, depth)) = cam.project(m.pos) else { continue };
        if !rect.contains(screen) {
            continue;
        }
        if can_pick {
            if let Some(h) = hover {
                if screen.distance(h) <= pick_radius && hovered_dot.is_none_or(|(_, _, d)| depth < d) {
                    hovered_dot = Some((m.index, screen, depth));
                }
            }
        }
        if m.selected {
            selected_draw = Some(m);
        } else if ov.show_unselected_markers {
            let (r, alpha) = if dense { (2.5, 95) } else { (4.0, 175) };
            painter.circle_filled(screen, r, Color32::from_rgba_unmultiplied(56, 189, 248, alpha));
            if !dense {
                painter.circle_stroke(screen, r, Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(15, 23, 42, 220)));
            }
        }
    }

    let hovered_idx = hovered_obb.map(|(i, _, _)| i).or_else(|| hovered_dot.map(|(i, _, _)| i));
    if let Some(idx) = hovered_idx {
        if let Some(m) = ov.markers.iter().find(|m| m.index == idx) {
            if !m.selected {
                let cyan = Color32::from_rgb(56, 189, 248);
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                let label_pos = m
                    .bounds
                    .and_then(|b| draw_obb_highlight(painter, cam, m.pos, m.angle, m.flipped, b, cyan, 32))
                    .or_else(|| {
                        let (screen, _) = cam.project(m.pos)?;
                        painter.circle_stroke(screen, 9.0, Stroke::new(1.8_f32, cyan));
                        Some(screen)
                    });
                if let Some(top) = label_pos {
                    draw_label_pill(painter, top + Vec2::new(0.0, -14.0), &m.label, Color32::from_rgb(226, 232, 240));
                }
            }
        }
    }

    if let Some(m) = selected_draw.filter(|_| !ov.moving_selected && ov.placing.is_none()) {
        let pos = gs.active.map_or(m.pos, |a| a.preview_pos);
        let angle = gs.active.map_or(m.angle, |a| a.preview_angle);
        let scale = gizmo_world_scale(cam, pos);
        let ring_r = scale * 0.72;
        let axis_len = scale * 1.05;
        let gold = Color32::from_rgb(250, 204, 21);
        let red = Color32::from_rgb(248, 113, 113);
        let green = Color32::from_rgb(74, 222, 128);

        if let Some(bounds) = m.bounds {
            draw_obb_highlight(painter, cam, pos, angle, m.flipped, bounds, gold.gamma_multiply(0.85), 22);
        }

        // 3D ground rotation ring around the selected doodad.
        const SEGS: usize = 32;
        let ring_hot = gs.hovered_handle == Some(GizmoDragKind::Rotate) || gs.active.is_some_and(|a| a.kind == GizmoDragKind::Rotate);
        let ring_stroke = Stroke::new(if ring_hot { 2.4_f32 } else { 1.5_f32 }, if ring_hot { gold } else { gold.gamma_multiply(0.65) });
        let ring_pts: Vec<Option<Pos2>> = (0..=SEGS)
            .map(|i| {
                let th = (i as f32 / SEGS as f32) * std::f32::consts::TAU;
                cam.project([pos[0] + th.cos() * ring_r, pos[1] + th.sin() * ring_r, pos[2]]).map(|(p, _)| p)
            })
            .collect();
        for pair in ring_pts.windows(2) {
            if let [Some(a), Some(b)] = pair {
                painter.line_segment([*a, *b], ring_stroke);
            }
        }

        if let Some((screen, _)) = cam.project(pos) {
            // +X (red) and +Y (green) move arrows.
            for (kind, tip_world, color, axis_tag) in [
                (GizmoDragKind::MoveX, [pos[0] + axis_len, pos[1], pos[2]], red, "X"),
                (GizmoDragKind::MoveY, [pos[0], pos[1] + axis_len, pos[2]], green, "Y"),
            ] {
                if let Some((tip, _)) = cam.project(tip_world) {
                    let hot = gs.hovered_handle == Some(kind) || gs.active.is_some_and(|a| a.kind == kind);
                    painter.line_segment([screen, tip], Stroke::new(if hot { 3.2_f32 } else { 2.2_f32 }, color));
                    painter.circle_filled(tip, if hot { 8.5 } else { 7.0 }, color);
                    painter.text(tip, egui::Align2::CENTER_CENTER, axis_tag, egui::FontId::proportional(9.5), Color32::from_rgb(15, 17, 24));
                }
            }

            // Facing arrow + draggable rotation knob on the ring.
            if let Some((knob, _)) = cam.project([pos[0] + angle.cos() * ring_r, pos[1] + angle.sin() * ring_r, pos[2]]) {
                painter.line_segment([screen, knob], Stroke::new(2.0_f32, gold));
                painter.circle_filled(knob, if ring_hot { 9.0 } else { 7.5 }, gold);
                painter.circle_stroke(knob, if ring_hot { 9.0 } else { 7.5 }, Stroke::new(1.5_f32, Color32::from_rgb(15, 17, 24)));
                painter.text(knob, egui::Align2::CENTER_CENTER, "↻", egui::FontId::proportional(10.0), Color32::from_rgb(15, 17, 24));
            }

            // Center free-move handle.
            let move_hot = gs.hovered_handle == Some(GizmoDragKind::MoveFree) || gs.active.is_some_and(|a| a.kind == GizmoDragKind::MoveFree);
            painter.circle_filled(screen, if move_hot { 11.0 } else { 9.0 }, Color32::from_rgba_unmultiplied(15, 23, 42, 220));
            painter.circle_stroke(screen, if move_hot { 11.0 } else { 9.0 }, Stroke::new(2.0_f32, if move_hot { Color32::WHITE } else { gold }));
            painter.text(screen, egui::Align2::CENTER_CENTER, "✥", egui::FontId::proportional(11.0), if move_hot { Color32::WHITE } else { gold });

            let status_label = match gs.active {
                Some(drag) if drag.kind == GizmoDragKind::Rotate => {
                    format!("{} · {:.0}° (Shift = 15° snap)", m.label, drag.preview_angle.to_degrees().rem_euclid(360.0))
                }
                Some(_) => format!("Moving {}", m.label),
                None => m.label.clone(),
            };
            draw_label_pill(painter, screen + Vec2::new(0.0, -24.0), &status_label, gold);
        }
    }

    let shift = ui.input(|i| i.modifiers.shift);
    let target_z = selected_draw.map_or(ov.default_z, |m| m.pos[2]);
    if !gs.busy {
        if let Some(h) = hover {
            if let Some(placing) = &ov.placing {
                if let Some(world) = cam.intersect_z(h, ov.default_z) {
                    let accent = Color32::from_rgb(74, 222, 128);
                    let ring_r = gizmo_world_scale(cam, world) * 0.55;
                    draw_ground_ring(painter, cam, world, ring_r, placing.angle_deg.to_radians(), accent);
                    if let Some((pt, _)) = cam.project(world) {
                        draw_label_pill(painter, pt + Vec2::new(0.0, -22.0), &format!("Place {} · Click floor", placing.name), accent);
                    }
                }
            } else if ov.moving_selected || (shift && ov.selected.is_some()) {
                if let Some(world) = cam.intersect_z(h, target_z) {
                    let accent = Color32::from_rgb(250, 204, 21);
                    let ring_r = gizmo_world_scale(cam, world) * 0.55;
                    let ang = selected_draw.map_or(0.0, |m| m.angle);
                    if let Some(m) = selected_draw {
                        if ov.moving_selected {
                            event.live_preview = Some((m.index, world, ang));
                        }
                        if let Some(bounds) = m.bounds {
                            draw_obb_highlight(painter, cam, world, ang, m.flipped, bounds, accent, 26);
                        }
                    }
                    draw_ground_ring(painter, cam, world, ring_r, ang, accent);
                    if let Some((pt, _)) = cam.project(world) {
                        let name = ov.selected.as_ref().map_or("decoration", |s| s.name.as_str());
                        draw_label_pill(painter, pt + Vec2::new(0.0, -22.0), &format!("Drop {name} here"), accent);
                    }
                }
            }
        }
    }

    if !gs.busy && resp.secondary_clicked() && (ov.placing.is_some() || ov.moving_selected) {
        event.cancel_mode = true;
    }

    if !gs.busy && resp.clicked() {
        if let Some(click) = resp.interact_pointer_pos().filter(|p| rect.contains(*p) && !(has_hud && hud_rect.contains(*p))) {
            let pick_ground = || {
                let ray = cam.ray(click);
                let ground_tris = mesh
                    .shapes
                    .iter()
                    .filter(|(name, _, _)| is_ground_shape(name))
                    .flat_map(|(_, start, count)| *start..(*start + *count));
                navigate::pick(positions, &mesh.indices, ground_tris, cam.eye, ray)
                    .or_else(|| cam.intersect_z(click, target_z))
            };
            if ov.placing.is_some() {
                event.clicked_ground = pick_ground();
            } else if ov.moving_selected || (shift && ov.selected.is_some()) {
                event.moved_selected = pick_ground();
            } else if let Some(idx) = hovered_idx {
                event.clicked_marker = Some(idx);
            } else if ov.selected.is_some() {
                event.deselect = true;
            }
        }
    }

    // Floating quick-action HUD bar at the bottom-center of the 3D viewport.
    let dark = ui.visuals().dark_mode;
    let fill = if dark { Color32::from_rgba_unmultiplied(18, 20, 28, 238) } else { Color32::from_rgba_unmultiplied(248, 250, 252, 242) };
    let mtx_ink = if dark { Color32::from_rgb(250, 204, 21) } else { Color32::from_rgb(180, 83, 9) };
    if let Some(placing) = &ov.placing {
        let green = if dark { Color32::from_rgb(74, 222, 128) } else { Color32::from_rgb(21, 128, 61) };
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(hud_rect), |ui| {
            ui.centered_and_justified(|ui| {
                egui::Frame::none()
                    .fill(fill)
                    .stroke(Stroke::new(1.2_f32, green.gamma_multiply(0.7)))
                    .rounding(egui::Rounding::same(8.0))
                    .inner_margin(egui::Margin::symmetric(10.0, 5.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(egui::RichText::new(format!("Placing: {}", placing.name)).small().strong().color(green));
                            ui.separator();
                            if ui.small_button("↺").on_hover_text("Rotate -45° (Q)").clicked() {
                                event.rotate_delta_deg = Some(-45.0);
                            }
                            ui.label(egui::RichText::new(format!("{:.0}°", placing.angle_deg)).small().weak());
                            if ui.small_button("↻").on_hover_text("Rotate +45° (E / R)").clicked() {
                                event.rotate_delta_deg = Some(45.0);
                            }
                            if placing.variation_count > 1 {
                                ui.separator();
                                if ui.small_button("◀").on_hover_text("Previous variation").clicked() {
                                    event.variation_delta = -1;
                                }
                                ui.label(egui::RichText::new(format!("{}/{}", placing.variation + 1, placing.variation_count)).small().weak());
                                if ui.small_button("▶").on_hover_text("Next variation").clicked() {
                                    event.variation_delta = 1;
                                }
                            }
                            ui.separator();
                            let mut flipped = placing.flipped;
                            if ui.toggle_value(&mut flipped, "Flip").on_hover_text("Mirror before placing (F)").changed() {
                                event.toggle_flip = true;
                            }
                            if ui.small_button("Done").on_hover_text("Stop placing (Esc or Right-click)").clicked() {
                                event.cancel_mode = true;
                            }
                        });
                    });
            });
        });
    } else if let Some(sel) = &ov.selected {
        let gold = Color32::from_rgb(250, 204, 21);
        let stroke = Stroke::new(
            if ov.moving_selected { 1.4_f32 } else { 1.0_f32 },
            if ov.moving_selected { gold } else if dark { Color32::from_rgb(64, 68, 84) } else { Color32::from_rgb(203, 213, 225) },
        );
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(hud_rect), |ui| {
            ui.centered_and_justified(|ui| {
                egui::Frame::none()
                    .fill(fill)
                    .stroke(stroke)
                    .rounding(egui::Rounding::same(8.0))
                    .inner_margin(egui::Margin::symmetric(10.0, 5.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(egui::RichText::new(&sel.name).small().strong());
                            if sel.is_mtx {
                                ui.label(egui::RichText::new("MTX").size(9.5).color(mtx_ink));
                            }
                            ui.separator();
                            let mut mv = ov.moving_selected;
                            let mv_label = if ov.moving_selected { "Click floor..." } else { "Move" };
                            if ui.toggle_value(&mut mv, mv_label).on_hover_text("Move decoration with cursor (M)").changed() {
                                event.toggle_move_mode = true;
                            }
                            if ui.small_button("↺").on_hover_text("Rotate -45° (Q)").clicked() {
                                event.rotate_delta_deg = Some(-45.0);
                            }
                            ui.label(egui::RichText::new(format!("{:.0}°", sel.angle_deg)).small().weak());
                            if ui.small_button("↻").on_hover_text("Rotate +45° (E / R)").clicked() {
                                event.rotate_delta_deg = Some(45.0);
                            }
                            if sel.variation_count > 1 {
                                ui.separator();
                                if ui.small_button("◀").on_hover_text("Previous variation").clicked() {
                                    event.variation_delta = -1;
                                }
                                ui.label(egui::RichText::new(format!("{}/{}", sel.variation + 1, sel.variation_count)).small().weak());
                                if ui.small_button("▶").on_hover_text("Next variation").clicked() {
                                    event.variation_delta = 1;
                                }
                            }
                            ui.separator();
                            let mut flipped = sel.flipped;
                            if ui.toggle_value(&mut flipped, "Flip").on_hover_text("Mirror decoration (F)").changed() {
                                event.toggle_flip = true;
                            }
                            if ui.small_button("Copy").on_hover_text("Duplicate decoration (D)").clicked() {
                                event.duplicate = true;
                            }
                            if ui.small_button("Delete").on_hover_text("Remove decoration (Del)").clicked() {
                                event.delete = true;
                            }
                            if ui.small_button("✕").on_hover_text("Deselect (Esc)").clicked() {
                                event.deselect = true;
                            }
                        });
                    });
            });
        });
    } else {
        let hint = "Click any decoration to edit · Pick from Add tab to place";
        draw_label_pill(painter, Pos2::new(rect.center().x, rect.bottom() - 18.0), hint, Color32::from_rgb(180, 186, 200));
    }
}

fn draw_label_pill(painter: &egui::Painter, center: Pos2, text: &str, color: Color32) {
    let galley = painter.layout_no_wrap(text.to_string(), egui::FontId::proportional(11.0), color);
    let size = galley.size() + Vec2::new(10.0, 4.0);
    let box_rect = Rect::from_center_size(center, size);
    painter.rect_filled(box_rect, 4.0, Color32::from_rgba_unmultiplied(15, 17, 24, 215));
    painter.galley(box_rect.min + Vec2::new(5.0, 2.0), galley, Color32::PLACEHOLDER);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn the_cloud_noise_keeps_its_own_levels_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let files = crate::bundles::extract::FileByFile::new(&index, Some(&reader), None);
        let noise = MeshTexture::from_dds(&files.read(crate::parsers::env::NOISE_TEXTURE).expect("the noise texture is in the index")).unwrap();
        let sizes: Vec<(usize, usize)> = noise.levels.iter().map(|l| (l.width, l.height)).collect();
        assert_eq!(sizes, (0..10).map(|m| (512 >> m, 512 >> m)).collect::<Vec<_>>());
        let alpha: Vec<u8> = noise.levels[0].pixels.iter().map(|p| p[3]).collect();
        let (low, high) = (alpha.iter().min().unwrap(), alpha.iter().max().unwrap());
        assert!(high - low > 128, "the clouds' alpha spans {low} to {high}");
    }

    #[test]
    fn a_tiles_ground_shapes_are_told_from_a_material_named_ground() {
        assert!(is_ground_shape(&shape_name("ground", None)));
        assert!(is_ground_shape(&shape_name("ground", Some("Art/Textures/g_mud01.mat"))));
        assert!(!is_ground_shape(&shape_name("main", Some("Art/Textures/groundcover01c.mat"))));
    }

    #[test]
    fn projects_points_in_front_of_the_camera() {
        let cam = Camera { right: [1.0, 0.0, 0.0], up: [0.0, 1.0, 0.0], fwd: [0.0, 0.0, 1.0], eye: [0.0, 0.0, -10.0], focal: 100.0, center: Pos2::new(50.0, 50.0) };
        let (p, z) = cam.project([1.0, 2.0, 0.0]).unwrap();
        assert!((z - 10.0).abs() < 1e-6);
        assert!((p.x - 60.0).abs() < 1e-4 && (p.y - 30.0).abs() < 1e-4);
        assert!(cam.project([0.0, 0.0, -20.0]).is_none());
    }

    fn table_dds(side: u32, masks: [u32; 3], texels: &[u8]) -> Vec<u8> {
        let mut dds = vec![0u8; 128];
        dds[..4].copy_from_slice(b"DDS ");
        for (offset, value) in [(4, 124), (12, side), (16, side), (24, side), (76, 32), (88, 32), (92, masks[0]), (96, masks[1]), (100, masks[2]), (104, 0xff00_0000), (112, 0x20_0000)] {
            dds[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        dds.extend_from_slice(texels);
        dds
    }

    #[test]
    fn a_colour_table_is_read_as_a_cube_of_srgb_bytes_red_first_whichever_way_it_is_stored() {
        let texels: Vec<u8> = (0..2 * 2 * 2 * 4).map(|i| i as u8).collect();
        let table = ColourTable::from_dds(&[b"banner\n".as_slice(), &table_dds(2, [0xff, 0xff00, 0xff_0000], &texels)].concat()).unwrap();
        assert_eq!((table.side, table.texels), (2, texels.clone()));
        let swapped = ColourTable::from_dds(&table_dds(2, [0xff_0000, 0xff00, 0xff], &texels)).unwrap();
        assert_eq!(&swapped.texels[..8], &[2, 1, 0, 3, 6, 5, 4, 7], "blue in the low byte is turned red first");
        assert!(ColourTable::from_dds(&table_dds(2, [0xff, 0xff, 0xff], &texels)).is_err());
        assert!(ColourTable::from_dds(&table_dds(2, [0xff, 0xff00, 0xff_0000], &texels[..16])).is_err(), "too few texels");
    }

    #[test]
    #[ignore]
    fn area_colour_tables_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let files = crate::bundles::extract::FileByFile::new(&index, Some(&reader), None);
        let mut tables: Vec<String> = index
            .files
            .values()
            .filter(|f| f.path.to_ascii_lowercase().ends_with(".env"))
            .filter_map(|f| crate::parsers::env::parse(&crate::parsers::utils::decode_text_lossy(&files.read(&f.path)?)).ok()?.colour_table)
            .collect();
        tables.sort();
        tables.dedup();
        let failed: Vec<String> = tables.iter().filter_map(|path| files.read(path).ok_or("not in the index".to_string()).and_then(|b| ColourTable::from_dds(&b)).err().map(|e| format!("{path}: {e}"))).collect();
        println!("{} of {} colour tables read", tables.len() - failed.len(), tables.len());
        assert!(failed.is_empty(), "{failed:#?}");
    }

    #[test]
    fn a_face_wound_round_its_outward_normal_is_kept_from_the_front_and_culled_from_behind() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(400.0));
        // Wound counter-clockwise round +Y, as model files wind faces round their outward normal.
        let face = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 0.0, -10.0]];
        let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        assert!(dot(cross(sub(face[1], face[0]), sub(face[2], face[0])), [0.0, 1.0, 0.0]) > 0.0);
        let on_screen = |yaw: f32| {
            let cam = Camera::orbit(&navigate::Pose { yaw, pitch: 0.0, ..navigate::Pose::default() }, true, [0.0; 3], 100.0, rect);
            let [a, b, c] = face.map(|p| cam.project(p).unwrap().0);
            screen_area(a, b, c) < 0.0
        };
        assert!(!on_screen(std::f32::consts::PI), "seen from +Y it faces the camera");
        assert!(on_screen(0.0), "seen from -Y it faces away");
    }

    #[test]
    fn a_model_that_rises_into_negative_z_is_drawn_upright() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(400.0));
        let cam = Camera::orbit(&navigate::Pose::default(), true, [0.0, 0.0, -50.0], 300.0, rect);
        let (feet, _) = cam.project([0.0, 0.0, 0.0]).unwrap();
        let (head, _) = cam.project([0.0, 0.0, -100.0]).unwrap();
        assert!(head.y < feet.y, "the head ({}) should be above the feet ({}) on screen", head.y, feet.y);
    }

    #[test]
    fn materials_follow_the_runs_of_shapes_a_skinned_mesh_lists() {
        let mut mesh = empty();
        mesh.shapes = (0..4).map(|i| (format!("shape {}", i), i, 1)).collect();
        mesh.set_materials([(Some("Art/Textures/A.mat"), 2), (None, 1)].into_iter());
        assert_eq!(mesh.materials, vec![Some("art/textures/a.mat".to_string()), Some("art/textures/a.mat".to_string()), None, None]);
        assert_eq!(material_key("Art/Models/Thing.fmt"), None);
    }

    fn flat(points: [[f32; 2]; 3], depth: f32, tint: [f32; 3]) -> ScreenTriangle<'static> {
        ScreenTriangle { points, inv_depth: [1.0 / depth; 3], uv: [[0.0; 2]; 3], shade: [1.0; 3], tint, texture: None, cut_out: None, world: [[0.0; 3]; 3], normal: [[0.0, 0.0, -1.0]; 3], tangent: [[0.0; 4]; 3], surface: None, glow: None }
    }

    #[test]
    fn the_nearer_triangle_covers_the_farther_whatever_the_order() {
        let cover = [[0.0, 0.0], [40.0, 0.0], [0.0, 40.0]];
        let (near, far) = (flat(cover, 5.0, [1.0, 0.0, 0.0]), flat(cover, 9.0, [0.0, 0.0, 1.0]));
        for order in [[&near, &far], [&far, &near]] {
            let scene: Vec<ScreenTriangle> = order.iter().map(|t| flat(t.points, 1.0 / t.inv_depth[0], t.tint)).collect();
            let image = rasterize(40, 40, &scene, None, None);
            assert_eq!(image.pixels[5 * 40 + 5], Color32::from_rgb(255, 0, 0));
            assert_eq!(image.pixels[39 * 40 + 39], Color32::TRANSPARENT, "nothing covers the far corner");
        }
    }

    #[test]
    fn a_texel_under_half_alpha_shows_what_is_behind() {
        let mut image = image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255]));
        image.put_pixel(0, 0, image::Rgba([0, 255, 0, 0]));
        let texture = MeshTexture::new(&image);
        assert_eq!(texture.levels.iter().map(|l| (l.width, l.height)).collect::<Vec<_>>(), vec![(2, 2), (1, 1)]);
        assert_eq!(texture.cut_out, Some(128.0 / 255.0));
        let faint = image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 255, 0, 60]));
        assert_eq!((MeshTexture::cut_at(&faint, 0.2).cut_out, MeshTexture::cut_at(&faint, 0.3).cut_out), (None, Some(0.3)));

        let cover = [[0.0, 0.0], [160.0, 0.0], [0.0, 160.0]];
        let uv = [[0.0, 0.0], [2.0, 0.0], [0.0, 2.0]];
        let leaf = ScreenTriangle { uv, texture: Some(&texture.levels[0]), cut_out: texture.cut_out, ..flat(cover, 1.0, [1.0; 3]) };
        let picture = rasterize(80, 80, &[flat(cover, 4.0, [0.0, 0.0, 1.0]), leaf], None, None);
        assert_eq!(picture.pixels[20 * 80 + 20], Color32::from_rgb(0, 0, 255), "the clear texel lets the triangle behind through");
        assert_eq!(picture.pixels[20 * 80 + 60], Color32::from_rgb(0, 255, 0));
    }

    #[test]
    fn older_meshes_keep_directions_around_the_middle_byte_and_dolm_meshes_signed() {
        use AxisBytes::{Signed, Unsigned};
        let percent = |v: [f32; 3]| v.map(|axis| (axis * 100.0).round());
        assert_eq!(percent(direction([255, 128, 128], Unsigned)), [100.0, 0.0, 0.0]);
        assert_eq!(percent(direction([128, 128, 0], Unsigned)), [0.0, 0.0, -100.0]);
        assert_eq!(direction([128, 128, 128], Unsigned), [0.0; 3], "three middle bytes are no direction");
        assert_eq!((tangent([255, 128, 128, 255], Unsigned)[3], tangent([255, 128, 128, 1], Unsigned)[3]), (-1.0, 1.0));
        assert_eq!(percent(direction([127, 0, 0], Signed)), [100.0, 0.0, 0.0]);
        assert_eq!(percent(direction([0, 0, 129], Signed)), [0.0, 0.0, -100.0]);
        assert_eq!(direction([0, 0, 0], Signed), [0.0; 3]);
        assert_eq!((tangent([127, 0, 0, 127], Signed)[3], tangent([127, 0, 0, 129], Signed)[3]), (-1.0, 1.0));
    }

    #[test]
    fn a_dolm_mesh_reads_its_normals_as_signed_bytes() {
        use crate::parsers::model::dolm::{Mesh, ShapeExtents, Vertex};
        let vertex = |pos: [f32; 3]| Vertex { pos, normal: [0, 0, -127, -128], tangent: [127, 0, 0, 127], tex_coord0: Some([pos[0], pos[1]]), tail_float: None, skin_bones: None, skin_weights: None, skin_extra: None, tex_coord1: None, extra_vformat_6: None };
        let lod = Mesh { shape_extents: vec![ShapeExtents { start_index: 0, count_index: 3 }], indices: IndexBuffer::U16(vec![0, 1, 2]), vertices: vec![vertex([0.0; 3]), vertex([1.0, 0.0, 0.0]), vertex([0.0, 1.0, 0.0])] };
        let dolm = Dolm { c0h: 0, vertex_format: 0, lod_extents: Vec::new(), lods: vec![lod], extra_vformat_6: None, extra_vformat_6_c0h_2: None, extra_c0h_4: None, surface_area: None };
        let mut out = empty();
        append_dolm(&mut out, &dolm);
        assert_eq!(out.normals, vec![[0.0, 0.0, -1.0]; 3]);
        assert_eq!(out.tangents, vec![[1.0, 0.0, 0.0, -1.0]; 3]);
    }

    #[test]
    fn the_ground_is_ruled_to_the_horizon_and_hidden_by_what_stands_on_it() {
        // A camera 100 above the ground at z = 0, looking straight down it; -Z is up.
        let ground = Ground { eye: [0.0, 0.0, -100.0], corner: [-50.0, -50.0, 100.0], across: [1.0, 0.0, 0.0], down: [0.0, 1.0, 0.0], reach: 100.0, axis: 2, level: 0.0, step: 10.0, line: Color32::WHITE, shaded: true };
        let (on_a_line, depth) = ground.colour(50.0, 50.0, None).unwrap();
        assert!(on_a_line[3] > 200.0 && (depth - 0.01).abs() < 1e-6, "{:?} at {}", on_a_line, depth);
        assert_eq!(ground.colour(55.0, 55.0, None).unwrap().0[3], 0.0, "the middle of a square is clear");
        assert!(Ground { corner: [-50.0, -50.0, -100.0], ..ground }.colour(50.0, 50.0, None).is_none(), "a ray that looks up never meets the ground");

        // A pixel is sampled at its middle, so the corner ray starts half a pixel out to put one on a line.
        let ground = Ground { corner: [-50.5, -50.5, 100.0], ..ground };
        let cover = [[0.0, 0.0], [200.0, 0.0], [0.0, 200.0]];
        let picture = rasterize(100, 100, &[flat(cover, 50.0, [1.0, 0.0, 0.0])], None, Some(&ground));
        assert_eq!(picture.pixels[50 * 100 + 50], Color32::from_rgb(255, 0, 0), "the triangle is nearer than the ground");
        let picture = rasterize(100, 100, &[], None, Some(&ground));
        assert!(picture.pixels[50 * 100 + 50].a() > 200 && picture.pixels[55 * 100 + 55].a() == 0);
    }

    #[test]
    fn the_far_ground_is_an_even_tone_that_fades_into_a_level_horizon() {
        let ground = Ground { eye: [0.0, 0.0, -100.0], corner: [-100.0, 100.0, -100.0], across: [1.0, 0.0, 0.0], down: [0.0, 0.0, 1.0], reach: 100.0, axis: 2, level: 0.0, step: 10.0, line: Color32::WHITE, shaded: true };
        let alpha = |x: f32, y: f32| ground.colour(x, y, None).map_or(0.0, |(ink, _)| ink[3]);
        let row: Vec<f32> = (0..200).map(|x| alpha(x as f32 + 0.5, 110.5)).collect();
        let (low, high) = row.iter().fold((f32::MAX, 0.0_f32), |(l, h), &a| (l.min(a), h.max(a)));
        assert!(high - low < 1.0 && low > 10.0, "a far row runs from {} to {}", low, high);
        assert!(alpha(30.5, 101.2) < low * 0.5 && alpha(170.5, 101.2) < low * 0.5, "the horizon fades");
    }

    #[test]
    fn a_shadow_falls_behind_what_stands_in_the_light() {
        let roof = [[-10.0, -10.0, -20.0], [10.0, -10.0, -20.0], [0.0, 10.0, -20.0]];
        let map = ShadowMap::new([roof].into_iter(), [0.0, 0.0, -1.0], [0.0, 0.0, -10.0], 30.0);
        assert_eq!(map.light([0.0, -2.0, 0.0]), 0.0, "the floor under the roof");
        assert_eq!(map.light([0.0, -2.0, -25.0]), 1.0, "above the roof");
        assert_eq!(map.light([25.0, 0.0, 0.0]), 1.0, "the floor beside it");
    }

    #[test]
    fn the_lit_picture_is_brighter_facing_the_key_light() {
        let map = Arc::new(ShadowMap::new(std::iter::empty(), [0.0, 0.0, -1.0], [0.0; 3], 10.0));
        let lights = Lights { key: [0.0, 0.0, -1.0], fill: [1.0, 0.0, 0.0], eye: [0.0, -50.0, -50.0], up: [0.0, 0.0, -1.0], shadow: map };
        let cover = [[0.0, 0.0], [40.0, 0.0], [0.0, 40.0]];
        let facing = |normal: [f32; 3]| rasterize(40, 40, &[ScreenTriangle { normal: [normal; 3], ..flat(cover, 5.0, [0.5; 3]) }], Some(&lights), None).pixels[5 * 40 + 5];
        let (toward, away) = (facing([0.0, 0.0, -1.0]), facing([0.0, 0.0, 1.0]));
        assert!(toward.r() > away.r() + 60, "{:?} against {:?}", toward, away);
    }

    #[test]
    #[ignore]
    fn lit_picture_speed() {
        let texture = MeshTexture::new(&image::RgbaImage::from_fn(1024, 1024, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])));
        let (cells, side) = (84, 1000.0 / 84.0);
        let mut scene = Vec::new();
        for (row, col) in (0..cells).flat_map(|row| (0..cells).map(move |col| (row, col))) {
            let (x, y) = (300.0 + col as f32 * side, 100.0 + row as f32 * side);
            for points in [[[x, y], [x + side, y], [x, y + side]], [[x + side, y], [x + side, y + side], [x, y + side]]] {
                let (uv, world) = (points.map(|p| [p[0] / 1000.0, p[1] / 1000.0]), points.map(|p| [p[0] / 10.0, p[1] / 10.0, 0.0]));
                scene.push(ScreenTriangle { uv, world, texture: Some(&texture.levels[0]), surface: Some((&texture.levels[0], SurfaceMap::NormalGlossAo)), tangent: [[1.0, 0.0, 0.0, 1.0]; 3], ..flat(points, 5.0, [1.0; 3]) });
            }
        }
        let map = Arc::new(ShadowMap::new(scene.iter().map(|t| t.world), [0.0, 0.0, -1.0], [80.0, 60.0, 0.0], 120.0));
        let lights = Lights { key: [0.0, 0.0, -1.0], fill: [1.0, 0.0, 0.0], eye: [80.0, 60.0, -300.0], up: [0.0, 0.0, -1.0], shadow: map };
        let ground = Ground { eye: [0.0, 0.0, -100.0], corner: [-800.0, -600.0, 1000.0], across: [1.0, 0.0, 0.0], down: [0.0, 1.0, 0.0], reach: 1000.0, axis: 2, level: 0.0, step: 10.0, line: Color32::WHITE, shaded: true };
        for (name, lights) in [("plain", None), ("lit", Some(&lights))] {
            let start = std::time::Instant::now();
            (0..10).for_each(|_| drop(std::hint::black_box(rasterize(1600, 1200, &scene, lights, Some(&ground)))));
            println!("{}: {:.1} ms a picture, {} triangles over a million pixels", name, start.elapsed().as_secs_f64() * 100.0, scene.len());
        }
    }

    #[test]
    #[ignore]
    fn normals_and_tangents_fit_real_models() {
        let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        for ext in ["fmt", "tgm", "smd"] {
            let (mut vertices, mut facing, mut along, mut handed) = (0usize, 0usize, 0usize, 0usize);
            for (path, bytes) in crate::parsers::real_files(ext, 80) {
                let Some(mesh) = crate::parsers::model::parse_model(&path, &bytes).ok().and_then(|model| extract(&model)) else { continue };
                let n = mesh.positions.len();
                let (mut face, mut across, mut down) = (vec![[0.0f32; 3]; n], vec![[0.0f32; 3]; n], vec![[0.0f32; 3]; n]);
                for t in mesh.indices.chunks(3).filter(|t| t.len() == 3) {
                    let [a, b, c] = [t[0], t[1], t[2]].map(|i| i as usize);
                    let (e1, e2) = (sub(mesh.positions[b], mesh.positions[a]), sub(mesh.positions[c], mesh.positions[a]));
                    let (s1, s2) = ([mesh.uvs[b][0] - mesh.uvs[a][0], mesh.uvs[b][1] - mesh.uvs[a][1]], [mesh.uvs[c][0] - mesh.uvs[a][0], mesh.uvs[c][1] - mesh.uvs[a][1]]);
                    let det = s1[0] * s2[1] - s2[0] * s1[1];
                    let normal = cross(e1, e2);
                    if dot(normal, normal) < 1e-12 || det.abs() < 1e-12 {
                        continue;
                    }
                    let (u, v) = (norm(std::array::from_fn(|k| (e1[k] * s2[1] - e2[k] * s1[1]) / det)), norm(std::array::from_fn(|k| (e2[k] * s1[0] - e1[k] * s2[0]) / det)));
                    for i in [a, b, c] {
                        (0..3).for_each(|k| (face[i][k], across[i][k], down[i][k]) = (face[i][k] + norm(normal)[k], across[i][k] + u[k], down[i][k] + v[k]));
                    }
                }
                for i in 0..n {
                    let (normal, tangent) = (mesh.normals[i], mesh.tangents[i]);
                    if [&face[i], &across[i], &down[i]].iter().any(|v| dot(**v, **v) < 0.25) || normal == [0.0; 3] || tangent == [0.0; 4] {
                        continue;
                    }
                    let t = [tangent[0], tangent[1], tangent[2]];
                    vertices += 1;
                    facing += (dot(normal, norm(face[i])) > 0.9) as usize;
                    along += (dot(t, norm(across[i])) > 0.8) as usize;
                    handed += (dot(cross(normal, t), down[i]) * tangent[3] > 0.0) as usize;
                }
            }
            let share = |count: usize| count as f32 / vertices.max(1) as f32;
            println!("{ext}: {vertices} vertices, {:.3} face out, {:.3} tangents along U, {:.3} handed right", share(facing), share(along), share(handed));
            assert!(share(facing) > 0.75 && share(along) > 0.85 && share(handed) > 0.85, "{ext}");
        }
    }

    #[test]
    fn dolm_shapes_come_from_the_drawn_lod() {
        use crate::parsers::model::dolm::{Mesh, ShapeExtents};
        let lod = |tris: u16, extents: &[(u32, u32)]| Mesh {
            shape_extents: extents.iter().map(|&(start_index, count_index)| ShapeExtents { start_index, count_index }).collect(),
            indices: IndexBuffer::U16(vec![0; tris as usize * 3]),
            vertices: Vec::new(),
        };
        let dolm = Dolm {
            c0h: 0,
            vertex_format: 0,
            lod_extents: Vec::new(),
            lods: vec![lod(2, &[(0, 6)]), lod(5, &[(0, 6), (6, 9)])],
            extra_vformat_6: None,
            extra_vformat_6_c0h_2: None,
            extra_c0h_4: None,
            surface_area: None,
        };
        let mut out = empty();
        out.indices = vec![0; 3];
        assert_eq!(append_dolm(&mut out, &dolm), vec![(1, 2), (3, 3)]);
        assert_eq!(out.triangle_count(), 6);
    }

    #[test]
    fn a_version_15_cell_lies_in_the_tile_by_its_place_in_the_grid() {
        use crate::parsers::model::{tgm, ModelFile};
        let mesh = extract(&ModelFile::Tgm(tgm::parse_tgm(&tgm::two_cell_tile()).unwrap())).unwrap();
        assert_eq!((mesh.min, mesh.max), ([0.0, 0.0, 0.0], [500.0, 250.0, 0.0]));
        assert_eq!(mesh.indices, vec![0, 1, 2, 1, 3, 2, 4, 5, 6, 5, 7, 6]);
        assert_eq!(mesh.positions[4..], [[250.0, 0.0, 0.0], [250.0, 250.0, 0.0], [500.0, 0.0, 0.0], [500.0, 250.0, 0.0]]);
        assert_eq!(mesh.shapes, vec![("main".to_string(), 0, 0), ("ground".to_string(), 0, 4)]);
        assert_eq!(mesh.normals[0], [0.0, 0.0, -1.0]);
    }

    #[test]
    fn shape_starts_become_ranges() {
        assert_eq!(ranges_from_starts([0, 4, 4].into_iter(), 10), vec![(0, 4), (4, 0), (4, 6)]);
        assert_eq!(ranges_from_starts([0, 20].into_iter(), 10), vec![(0, 10), (10, 0)]);
    }

    #[test]
    fn matrix_multiply_is_row_major() {
        let t = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [1.0, 2.0, 3.0, 1.0]];
        let r = mul(&t, &t);
        assert_eq!(r[3], [2.0, 4.0, 6.0, 1.0]);
    }

    #[test]
    fn ray_obb_hit_intersects_rotated_and_flipped_doodad_box() {
        let bounds = ([-20.0, -50.0, -100.0], [20.0, 50.0, 0.0]);
        // Rotate 90 degrees so the long 100-unit axis lies along X instead of Y.
        let hit = ray_obb_hit([40.0, 0.0, -200.0], [0.0, 0.0, 1.0], [0.0, 0.0, 0.0], std::f32::consts::FRAC_PI_2, false, bounds);
        assert!(hit.is_some());
        let miss = ray_obb_hit([0.0, 40.0, -200.0], [0.0, 0.0, 1.0], [0.0, 0.0, 0.0], std::f32::consts::FRAC_PI_2, false, bounds);
        assert!(miss.is_none());
        // Asymmetric box flipped along local X.
        let asym = ([10.0, -10.0, -40.0], [50.0, 10.0, 0.0]);
        assert!(ray_obb_hit([-30.0, 0.0, -100.0], [0.0, 0.0, 1.0], [0.0, 0.0, 0.0], 0.0, true, asym).is_some());
        assert!(ray_obb_hit([30.0, 0.0, -100.0], [0.0, 0.0, 1.0], [0.0, 0.0, 0.0], 0.0, true, asym).is_none());
    }
}

