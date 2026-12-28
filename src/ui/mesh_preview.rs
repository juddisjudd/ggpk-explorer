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

mod gpu;
mod navigate;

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
    /// One per position where the mesh came from a DOLm block: its second texture coordinates; empty otherwise.
    pub uv2: Vec<[f32; 2]>,
    /// Bone segments for skeletons.
    pub lines: Vec<(usize, usize)>,
    /// `(name, first triangle, triangle count)`.
    pub shapes: Vec<(String, usize, usize)>,
    /// The `.mat` each shape is drawn with, as a key into `Materials`, where the file names one.
    pub materials: Vec<Option<String>>,
    /// One per position for a mesh bound to bones: up to four bone indices and their weights out of 255; empty otherwise.
    pub skin: Vec<([u16; 4], [u8; 4])>,
    pub min: [f32; 3],
    pub max: [f32; 3],
    /// Unique to this geometry, so a copy kept on the graphics card can be found again.
    serial: u64,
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
        if !self.uv2.is_empty() {
            self.uv2.resize(self.positions.len(), [0.0; 2]);
        }
        self.materials.resize(self.shapes.len(), None);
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
        if !self.uv2.is_empty() || !other.uv2.is_empty() {
            self.uv2.resize(self.positions.len(), [0.0; 2]);
            match other.uv2.is_empty() {
                false => self.uv2.extend(other.uv2),
                true => self.uv2.extend(std::iter::repeat_n([0.0; 2], other.positions.len())),
            }
        }
        self.positions.extend(other.positions);
        self.uvs.extend(other.uvs);
        self.normals.extend(other.normals);
        self.tangents.extend(other.tangents);
        self.indices.extend(other.indices.into_iter().map(|i| i + base));
        self.materials.resize(self.shapes.len(), None);
        let mut materials = other.materials;
        materials.resize(other.shapes.len(), None);
        self.shapes.extend(other.shapes.into_iter().map(|(name, start, count)| (name, start + first, count)));
        self.materials.extend(materials);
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
        for (i, (name, start, count)) in self.shapes.iter().enumerate() {
            if hidden.contains(&i) {
                continue;
            }
            shapes.push((name.clone(), indices.len() / 3, *count));
            indices.extend_from_slice(&self.indices[start * 3..(start + count) * 3]);
            materials.push(self.materials.get(i).cloned().flatten());
        }
        (self.indices, self.shapes, self.materials) = (indices, shapes, materials);
        self.serial = next_serial();
        hidden.len()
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
    MeshData { positions: Vec::new(), uvs: Vec::new(), normals: Vec::new(), tangents: Vec::new(), uv2: Vec::new(), indices: Vec::new(), lines: Vec::new(), shapes: Vec::new(), materials: Vec::new(), skin: Vec::new(), min: [0.0; 3], max: [0.0; 3], serial: 0 }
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
        out.uv2.resize(out.positions.len(), [0.0; 2]);
        out.uv2.extend(vertices.iter().map(|v| v.tex_coord1.unwrap_or([0.0; 2])));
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
        Self { pose: navigate::Pose::default(), home: navigate::Pose::default(), goal: None, wireframe: false, cull: true, z_up: true, textured: true, lit: true, light: [-0.35, 0.95], shape: None, bones: false, gpu: true, picture: None, shadow: None, export_enabled: false, export_requested: false, export_blender_nodes: false, exporting: false, export_status: None }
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
        let focal = rect.height() / (2.0 * (navigate::FIELD_OF_VIEW * 0.5).tan());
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
                gpu::EffectDraw { first: run.first, count: run.count, model: run.model, blend: batch.blend, look: look.clone(), cells: batch.cells, textures }
            })
            .collect();
        gpu::EffectScene { vertices: pieces.vertices, instances: pieces.instances, models: shown.meshes.clone(), draws, time: shown.frame.time }
    }

    pub fn show(ui: &mut egui::Ui, id: u64, mesh: &MeshData, state: &mut MeshPreviewState, materials: &Materials, wanted: &mut Vec<String>) {
        Self::show_posed(ui, id, mesh, None, state, materials, wanted);
    }

    /// The mesh as `motion` moves it, with its bones drawn over it when asked; the camera still frames the bind pose.
    /// Every material it draws is pushed to `wanted`, which keeps the decoded ones from being dropped while they are on screen.
    #[allow(clippy::too_many_arguments)]
    pub fn show_posed(ui: &mut egui::Ui, id: u64, mesh: &MeshData, motion: Option<&Motion>, state: &mut MeshPreviewState, materials: &Materials, wanted: &mut Vec<String>) {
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
            if !is_skeleton && !links.is_empty() {
                ui.toggle_value(&mut state.bones, "Bones").on_hover_text("Draw the skeleton over the model");
            }
            if !is_skeleton {
                match gpu::problem(ui.ctx()) {
                    None => {
                        ui.toggle_value(&mut state.gpu, "GPU").on_hover_text("Draw with the graphics card: smooth edges, a finer shadow and effects. Turn off to draw in software");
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
        let gizmo = navigate::steer(ui, &resp, rect, &frame, state, |eye, ray| navigate::pick(positions, &mesh.indices, drawn.into_iter().flat_map(|(first, end)| first..end), eye, ray));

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
            return;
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
            let key = look(state.light[0], state.light[1], state.z_up).map(|axis| -axis);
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
                    gpu::Draw { first: start * 3, count: count * 3, hidden: material.as_ref().is_some_and(|m| m.hidden), material, tint, darkest }
                })
                .collect();
            if mesh.shapes.is_empty() {
                let (tint, darkest) = surface_tint(false, lit, shape_color(0, dark));
                draws.push(gpu::Draw { first: 0, count: mesh.indices.len(), material: None, tint, darkest, hidden: false });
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
            };
            if gpu::draw(&painter, view) {
                if state.bones {
                    draw_bones(&painter, 1.5);
                }
                gizmo.draw(&painter, dark);
                return;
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
        gizmo.draw(&painter, dark);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_points_in_front_of_the_camera() {
        let cam = Camera { right: [1.0, 0.0, 0.0], up: [0.0, 1.0, 0.0], fwd: [0.0, 0.0, 1.0], eye: [0.0, 0.0, -10.0], focal: 100.0, center: Pos2::new(50.0, 50.0) };
        let (p, z) = cam.project([1.0, 2.0, 0.0]).unwrap();
        assert!((z - 10.0).abs() < 1e-6);
        assert!((p.x - 60.0).abs() < 1e-4 && (p.y - 30.0).abs() < 1e-4);
        assert!(cam.project([0.0, 0.0, -20.0]).is_none());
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

}

