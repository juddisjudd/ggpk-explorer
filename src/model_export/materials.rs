use crate::ui::material_viewer::{
    blend_kind, colour_texture, glow, graph_colour_texture, graph_paths, is_depth_override,
    is_double_sided, is_minimap_only, is_opaque, is_shadow_only, is_transparent_mask, is_water,
    is_water_path, metallic_source, own_alpha_cut, own_double_sided, surface_texture, BlendKind,
    MetallicSource, SurfaceMap,
};
use image::{ImageFormat, RgbImage, RgbaImage};
use rayon::prelude::*;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Mutex;

#[derive(Clone)]
pub struct EncodedTexture {
    pub name: String,
    pub png: Vec<u8>,
}

#[derive(Clone)]
pub struct ExportedMaterial {
    pub name: String,
    pub hidden: bool,
    pub blend: BlendKind,
    pub double_sided: bool,
    pub base_color_factor: [f32; 4],
    pub metallic_factor: f32,
    pub roughness_factor: f32,
    pub emissive_factor: [f32; 3],
    pub emissive_strength: f32,
    pub base_color: Option<EncodedTexture>,
    pub normal: Option<EncodedTexture>,
    pub orm: Option<EncodedTexture>,
    pub has_occlusion: bool,
    pub emissive: Option<EncodedTexture>,
}

#[derive(Clone, Default)]
struct GraphMeta {
    blend_mode: Option<String>,
    alpha_cut: Option<f32>,
    colour_texture: Option<String>,
    double_sided: bool,
}

pub fn dds_payload(data: &[u8]) -> &[u8] {
    let scan = data.len().min(64);
    data[..scan]
        .windows(4)
        .position(|w| w == b"DDS ")
        .map(|off| &data[off..])
        .unwrap_or(data)
}

pub fn decode_texture_full(bytes: &[u8]) -> Option<RgbaImage> {
    let slice = dds_payload(bytes);
    let mut cursor = Cursor::new(slice);
    if let Ok(dds) = ddsfile::Dds::read(&mut cursor) {
        if let Ok(img) = image_dds::image_from_dds(&dds, 0) {
            return Some(img);
        }
    }
    image::load_from_memory(bytes).ok().map(|img| img.to_rgba8())
}

fn encode_rgba_png(img: &RgbaImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png).ok()?;
    Some(out)
}

fn encode_rgb_png(img: &RgbImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png).ok()?;
    Some(out)
}

pub fn sanitize_stem(path: &str) -> String {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let mut clean: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    if clean.is_empty() {
        clean.push_str("material");
    }
    clean
}

/// Converts a PoE DirectX-style packed surface map into an OpenGL (+Y up) RGB8 normal map.
pub fn unpack_normal_map(surface: &RgbaImage, packing: SurfaceMap) -> RgbImage {
    let (w, h) = surface.dimensions();
    let mut out = RgbImage::new(w, h);
    for (x, y, p) in surface.enumerate_pixels() {
        let (rx, gy) = match packing {
            SurfaceMap::NormalGlossAo | SurfaceMap::NormalRoughAo => (p.0[0], p.0[1]),
            SurfaceMap::NormalSpec => (p.0[3], p.0[1]),
        };
        let nx = (rx as f32 / 255.0) * 2.0 - 1.0;
        let ny_dx = (gy as f32 / 255.0) * 2.0 - 1.0;
        // PoE normal maps use +Y down (DirectX); glTF/Blender require +Y up (OpenGL).
        let ny_gl = -ny_dx;
        let nz = (1.0 - nx * nx - ny_gl * ny_gl).max(0.0).sqrt();
        let to_u8 = |v: f32| ((v * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8;
        out.put_pixel(x, y, image::Rgb([to_u8(nx), to_u8(ny_gl), to_u8(nz)]));
    }
    out
}

/// Builds a glTF ORM map (R = AO, G = Roughness, B = Metallic).
pub fn build_orm_map(
    surface: Option<(&RgbaImage, SurfaceMap)>,
    metallic_map: Option<&RgbaImage>,
    albedo_alpha_metallic: Option<&RgbaImage>,
    metallic_scalar: f32,
) -> Option<(RgbImage, bool, bool)> {
    let (w, h) = surface
        .map(|(img, _)| img.dimensions())
        .or_else(|| metallic_map.map(RgbaImage::dimensions))
        .or_else(|| albedo_alpha_metallic.map(RgbaImage::dimensions))?;

    let resized_metal;
    let metal_src = match metallic_map {
        Some(m) if m.dimensions() == (w, h) => Some(m),
        Some(m) => {
            resized_metal = image::imageops::resize(m, w, h, image::imageops::FilterType::Triangle);
            Some(&resized_metal)
        }
        None => None,
    };
    let resized_albedo;
    let alpha_src = match albedo_alpha_metallic {
        Some(a) if a.dimensions() == (w, h) => Some(a),
        Some(a) => {
            resized_albedo = image::imageops::resize(a, w, h, image::imageops::FilterType::Triangle);
            Some(&resized_albedo)
        }
        None => None,
    };

    let has_occlusion = matches!(surface, Some((_, SurfaceMap::NormalGlossAo | SurfaceMap::NormalRoughAo)));
    let has_metallic_map = metal_src.is_some() || alpha_src.is_some();
    let default_metal = (metallic_scalar.clamp(0.0, 1.0) * 255.0).round() as u8;
    let default_rough = ((1.0_f32 - 0.25) * 255.0).round() as u8;

    let mut out = RgbImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let (ao, rough) = match surface {
                Some((s, SurfaceMap::NormalGlossAo)) => {
                    let p = s.get_pixel(x, y).0;
                    (p[2], 255u8.saturating_sub(p[3]))
                }
                Some((s, SurfaceMap::NormalRoughAo)) => {
                    let p = s.get_pixel(x, y).0;
                    (p[2], p[3])
                }
                Some((s, SurfaceMap::NormalSpec)) => {
                    let p = s.get_pixel(x, y).0;
                    let gloss = (p[0] as f32 / 255.0) * 0.65;
                    (255, ((1.0 - gloss).clamp(0.0, 1.0) * 255.0).round() as u8)
                }
                None => (255, default_rough),
            };
            let metal = if let Some(m) = metal_src {
                m.get_pixel(x, y).0[0]
            } else if let Some(a) = alpha_src {
                a.get_pixel(x, y).0[3]
            } else {
                default_metal
            };
            out.put_pixel(x, y, image::Rgb([ao, rough, metal]));
        }
    }
    Some((out, has_occlusion, has_metallic_map))
}

fn build_emissive_map(glow_img: &RgbaImage, mask_img: Option<&RgbaImage>) -> RgbImage {
    let (w, h) = glow_img.dimensions();
    let resized_mask;
    let mask = match mask_img {
        Some(m) if m.dimensions() == (w, h) => Some(m),
        Some(m) => {
            resized_mask = image::imageops::resize(m, w, h, image::imageops::FilterType::Triangle);
            Some(&resized_mask)
        }
        None => None,
    };
    let mut out = RgbImage::new(w, h);
    for (x, y, p) in glow_img.enumerate_pixels() {
        let [r, g, b, _] = p.0;
        let rgb = if let Some(m) = mask {
            let f = m.get_pixel(x, y).0[0] as f32 / 255.0;
            [
                (r as f32 * f).round().clamp(0.0, 255.0) as u8,
                (g as f32 * f).round().clamp(0.0, 255.0) as u8,
                (b as f32 * f).round().clamp(0.0, 255.0) as u8,
            ]
        } else {
            [r, g, b]
        };
        out.put_pixel(x, y, image::Rgb(rgb));
    }
    out
}

fn parse_json_doc(bytes: &[u8]) -> Option<Value> {
    let text = crate::parsers::utils::decode_text_lossy(bytes);
    let (_, body) = crate::parsers::utils::split_json_body(&text)?;
    serde_json::from_str::<Value>(body).ok()
}

pub fn load_materials(
    paths: &[String],
    read_file: &(dyn Fn(&str) -> Option<Vec<u8>> + Sync),
    read_texture: &(dyn Fn(&str) -> Option<Vec<u8>> + Sync),
) -> HashMap<String, ExportedMaterial> {
    let graph_cache: Mutex<HashMap<String, GraphMeta>> = Mutex::new(HashMap::new());
    let graph_meta = |graph: &str| -> GraphMeta {
        let key = graph.to_ascii_lowercase();
        if let Ok(cache) = graph_cache.lock() {
            if let Some(meta) = cache.get(&key) {
                return meta.clone();
            }
        }
        let meta = read_file(graph)
            .and_then(|bytes| {
                let text = crate::parsers::utils::decode_text_lossy(&bytes);
                serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).ok()
            })
            .map(|g| GraphMeta {
                blend_mode: g.get("overriden_blend_mode").and_then(Value::as_str).map(str::to_string),
                alpha_cut: own_alpha_cut(&g),
                colour_texture: graph_colour_texture(&g),
                double_sided: own_double_sided(&g),
            })
            .unwrap_or_default();
        if let Ok(mut cache) = graph_cache.lock() {
            cache.insert(key, meta.clone());
        }
        meta
    };

    let decode_tex = |path: &str| -> Option<RgbaImage> {
        let bytes = read_texture(path)?;
        decode_texture_full(&bytes)
    };

    let unique: Vec<String> = {
        let mut seen = std::collections::HashSet::new();
        paths.iter().filter(|p| seen.insert(p.to_ascii_lowercase())).cloned().collect()
    };

    unique
        .into_par_iter()
        .filter_map(|mat_path| {
            let stem = sanitize_stem(&mat_path);
            if mat_path.to_ascii_lowercase().ends_with(".dds") {
                let img = decode_tex(&mat_path)?;
                let png = encode_rgba_png(&img)?;
                return Some((
                    mat_path,
                    ExportedMaterial {
                        name: stem.clone(),
                        hidden: false,
                        blend: BlendKind::Opaque,
                        double_sided: false,
                        base_color_factor: [1.0; 4],
                        metallic_factor: 0.0,
                        roughness_factor: 0.75,
                        emissive_factor: [0.0; 3],
                        emissive_strength: 1.0,
                        base_color: Some(EncodedTexture { name: format!("{stem}_basecolor"), png }),
                        normal: None,
                        orm: None,
                        has_occlusion: false,
                        emissive: None,
                    },
                ));
            }

            let bytes = read_file(&mat_path)?;
            let doc = parse_json_doc(&bytes)?;
            let graph_blend = |g: &str| graph_meta(g).blend_mode;
            let graph_cut = |g: &str| graph_meta(g).alpha_cut;
            let graph_ds = |g: &str| graph_meta(g).double_sided;

            let colour_path = colour_texture(&doc).or_else(|| graph_paths(&doc).iter().find_map(|g| graph_meta(g).colour_texture));
            let glow_def = glow(&doc);
            let has_visual = colour_path.is_some() || glow_def.is_some();

            let minimap_only = is_minimap_only(&doc);
            let depth_override = is_depth_override(&doc, graph_blend);
            let water = is_water(&doc, graph_blend) || (!has_visual && is_water_path(&mat_path));
            let hidden = minimap_only || depth_override || is_shadow_only(&doc) || is_transparent_mask(&doc) || (!has_visual && !water);

            let mut blend = if water {
                BlendKind::Blend
            } else {
                blend_kind(&doc, graph_blend, graph_cut)
            };

            let raw_albedo = colour_path.as_deref().and_then(decode_tex);
            let opaque_mat = is_opaque(&doc) && matches!(blend, BlendKind::Opaque);
            let metal_src = metallic_source(&doc);

            // Only treat an opaque material's alpha as metallic when explicitly declared by the graph.
            let albedo_alpha_metal = match (&metal_src, &raw_albedo) {
                (Some(MetallicSource::AlbedoAlpha), Some(img)) => Some(img),
                _ => None,
            };

            let base_color = raw_albedo.as_ref().and_then(|img| {
                if opaque_mat {
                    let rgb = image::DynamicImage::ImageRgba8(img.clone()).into_rgb8();
                    encode_rgb_png(&rgb).map(|png| EncodedTexture { name: format!("{stem}_basecolor"), png })
                } else {
                    if let BlendKind::Mask(cut) = blend {
                        let has_transparent = img.pixels().any(|p| (p.0[3] as f32 / 255.0) + 0.001 < cut);
                        if !has_transparent {
                            blend = BlendKind::Opaque;
                        }
                    }
                    encode_rgba_png(img).map(|png| EncodedTexture { name: format!("{stem}_basecolor"), png })
                }
            });

            let surface_raw = surface_texture(&doc).and_then(|(path, packing)| Some((decode_tex(&path)?, packing)));
            let normal = surface_raw.as_ref().and_then(|(img, packing)| {
                let norm_img = unpack_normal_map(img, *packing);
                encode_rgb_png(&norm_img).map(|png| EncodedTexture { name: format!("{stem}_normal"), png })
            });

            let metal_tex = match &metal_src {
                Some(MetallicSource::Texture(path)) => decode_tex(path),
                _ => None,
            };
            let metal_scalar = match &metal_src {
                Some(MetallicSource::Factor(v)) => *v,
                _ => 0.0,
            };

            let (orm, has_occlusion, has_metallic_map) = match build_orm_map(
                surface_raw.as_ref().map(|(img, p)| (img, *p)),
                metal_tex.as_ref(),
                albedo_alpha_metal,
                metal_scalar,
            ) {
                Some((img, has_occ, has_metal_map)) => (
                    encode_rgb_png(&img).map(|png| EncodedTexture { name: format!("{stem}_orm"), png }),
                    has_occ,
                    has_metal_map,
                ),
                None => (None, false, false),
            };

            let (emissive, emissive_factor, emissive_strength) = match glow_def {
                Some(g) => {
                    let max_c = g.colour[0].max(g.colour[1]).max(g.colour[2]);
                    let (factor, strength) = if max_c > 1.0 {
                        ([g.colour[0] / max_c, g.colour[1] / max_c, g.colour[2] / max_c], max_c)
                    } else {
                        (g.colour, 1.0)
                    };
                    let tex = decode_tex(&g.texture).and_then(|glow_img| {
                        let mask_img = g.mask.as_deref().and_then(decode_tex);
                        let baked = build_emissive_map(&glow_img, mask_img.as_ref());
                        encode_rgb_png(&baked).map(|png| EncodedTexture { name: format!("{stem}_emissive"), png })
                    });
                    if tex.is_some() {
                        (tex, factor, strength)
                    } else {
                        (None, [0.0; 3], 1.0)
                    }
                }
                None => (None, [0.0; 3], 1.0),
            };

            let base_color_factor = if water && base_color.is_none() {
                [0.15, 0.25, 0.28, 0.65]
            } else {
                [1.0, 1.0, 1.0, 1.0]
            };
            let roughness_factor = if orm.is_some() {
                1.0
            } else if water {
                0.08
            } else {
                0.75
            };
            let metallic_factor = if has_metallic_map { 1.0 } else { metal_scalar };
            let double_sided = is_double_sided(&doc, graph_ds) || !matches!(blend, BlendKind::Opaque);

            Some((
                mat_path,
                ExportedMaterial {
                    name: stem,
                    hidden,
                    blend,
                    double_sided,
                    base_color_factor,
                    metallic_factor,
                    roughness_factor,
                    emissive_factor,
                    emissive_strength,
                    base_color,
                    normal,
                    orm,
                    has_occlusion,
                    emissive,
                },
            ))
        })
        .collect()
}
