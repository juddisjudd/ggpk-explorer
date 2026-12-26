//! `.mat` material viewer: the textures it samples as thumbnails, its fxgraph
//! instances with their parameters, and the full document underneath.

use crate::ui::json_viewer::{self, JsonTreeViewer};
use crate::ui::{links, plot};
use eframe::egui::{self, Color32, RichText};
use serde_json::Value;
use std::collections::HashMap;

pub const THUMB_PX: f32 = 128.0;

/// Every `.dds` path mentioned anywhere in the document, deduplicated case-insensitively.
pub fn texture_paths(doc: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => {
                if s.to_ascii_lowercase().ends_with(".dds") && links::looks_like_path(s) {
                    let p = links::normalize(s);
                    if !out.iter().any(|o| o.eq_ignore_ascii_case(&p)) {
                        out.push(p);
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(o) => o.values().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    walk(doc, &mut out);
    out
}

/// How a surface map packs its channels, which the name of the graph parameter that samples it tells.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SurfaceMap {
    /// `NormalGlossAO_TEX` / `NormalOcclusionGloss`: RG normal, B occlusion, A gloss (1 = smooth).
    NormalGlossAo,
    /// RG normal, B occlusion, A roughness (1 = rough), as in PBRDielectric/MetalRoughBN roughness mode.
    NormalRoughAo,
    /// `base_normalspec_texture`: the normal in alpha and green, specular in red.
    NormalSpec,
}

/// Each graph parameter's name with the texture it samples and whether it samples it as sRGB.
fn sampled(doc: &Value) -> impl Iterator<Item = (&str, String, bool)> + '_ {
    let parameters = doc.get("graphinstances").and_then(|g| g.as_array()).into_iter().flatten().filter_map(|inst| inst.get("custom_parameters")?.as_array()).flatten();
    parameters.filter_map(|p| {
        let texture = p.get("parameters")?.as_array()?.iter().find(|value| value.get("path").is_some())?;
        Some((p.get("name")?.as_str()?, links::normalize(texture.get("path")?.as_str()?), texture.get("srgb").and_then(|s| s.as_bool()) == Some(true)))
    })
}

fn is_colour_param(name: &str) -> bool {
    matches!(
        name,
        "base_color_texture"
            | "AlbedoTransparency_TEX"
            | "AlbedoTransparency"
            | "AlbedoSpecMask_TEX"
            | "AlbedoMetalness_TEX"
            | "AlbedoMetallic_TEX"
            | "Base_Albedo"
            | "Albedo_TEX"
            | "Colour_TEX"
            | "Diffuse_TEX"
    )
}

fn is_non_colour_texture_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains("_normal")
        || lower.contains("_mask")
        || lower.contains("_lut")
        || lower.contains("_roughness")
        || lower.contains("_ao_")
        || lower.contains("_depth")
        || lower.contains("flowmap")
        || lower.contains("noise_")
}

/// The texture a material is coloured by: the one its colour parameter samples, else the first sampled as sRGB, else its first non-normal texture.
pub fn colour_texture(doc: &Value) -> Option<String> {
    let named = sampled(doc).find(|(name, _, _)| is_colour_param(name));
    let colour = named
        .or_else(|| sampled(doc).find(|(_, path, srgb)| *srgb && !is_non_colour_texture_path(path)))
        .map(|(_, path, _)| path);
    colour.or_else(|| texture_paths(doc).into_iter().find(|p| !is_non_colour_texture_path(p)))
}

/// Default albedo texture defined inside a parent `.fxgraph` (used when a `.mat` overrides only its normal map).
pub fn graph_colour_texture(graph: &Value) -> Option<String> {
    let nodes = graph.get("nodes").and_then(Value::as_array)?;
    let tex_nodes = || {
        nodes.iter().filter_map(|n| {
            let kind = n.get("type").and_then(Value::as_str)?;
            if !matches!(kind, "InputTexture" | "SampleTexture") {
                return None;
            }
            let name = n.get("custom_parameter").and_then(Value::as_str).unwrap_or("");
            let param = n.get("parameters")?.as_array()?.iter().find(|v| v.get("path").is_some())?;
            let path = links::normalize(param.get("path")?.as_str()?);
            let srgb = param.get("srgb").and_then(Value::as_bool) == Some(true);
            Some((name, path, srgb))
        })
    };
    tex_nodes()
        .find(|(name, _, _)| is_colour_param(name))
        .or_else(|| tex_nodes().find(|(_, path, srgb)| *srgb && !is_non_colour_texture_path(path)))
        .map(|(_, path, _)| path)
}

fn instance_bool(params: &[Value], name: &str) -> Option<bool> {
    let entry = params.iter().find(|p| p.get("name").and_then(Value::as_str) == Some(name))?;
    let first = entry.get("parameters")?.as_array()?.first()?;
    // PoE `.mat` files encode a false/zero parameter as an empty object `{}`.
    Some(first.get("value").and_then(Value::as_bool).unwrap_or(false))
}

/// The map a material's surface detail is packed in, distinguishing gloss vs roughness alpha channels.
pub fn surface_texture(doc: &Value) -> Option<(String, SurfaceMap)> {
    let instances = doc.get("graphinstances").and_then(Value::as_array)?;
    for inst in instances {
        let Some(params) = inst.get("custom_parameters").and_then(Value::as_array) else { continue };
        let parent = inst
            .get("parent")
            .and_then(Value::as_str)
            .map(|p| p.rsplit('/').next().unwrap_or(p).to_ascii_lowercase())
            .unwrap_or_default();
        for p in params {
            let Some(name) = p.get("name").and_then(Value::as_str) else { continue };
            let Some(path) = p
                .get("parameters")
                .and_then(Value::as_array)
                .and_then(|arr| arr.iter().find_map(|v| v.get("path").and_then(Value::as_str)))
                .map(links::normalize)
            else {
                continue;
            };
            match name {
                "NormalGlossAO_TEX"
                | "03.NormalGlossAO_TEX"
                | "NormalOcclusionGloss"
                | "NormalAOGloss_TEX"
                | "01.NormalAoGloss"
                | "NormalRoughnessAO_TEX"
                | "NormalAOCurvature_TEX"
                | "NormalHeightGloss" => {
                    let is_roughness = if name == "NormalRoughnessAO_TEX" {
                        true
                    } else if let Some(rough_toggle) = instance_bool(params, "UseRoughness")
                        .or_else(|| instance_bool(params, "UsesRoughness"))
                        .or_else(|| instance_bool(params, "Gloss | Roughness Toggle"))
                        .or_else(|| instance_bool(params, "Gloss|Roughness_Toggle"))
                        .or_else(|| instance_bool(params, "Use_Roughness"))
                        .or_else(|| instance_bool(params, "04.Use_Roughness"))
                    {
                        rough_toggle
                    } else if let Some(uses_gloss) = instance_bool(params, "UsesGloss").or_else(|| instance_bool(params, "use gloss")) {
                        !uses_gloss
                    } else {
                        parent.contains("metalrough") || parent.contains("anisotropicspecgloss") || parent == "hair.fxgraph"
                    };
                    let packing = if is_roughness { SurfaceMap::NormalRoughAo } else { SurfaceMap::NormalGlossAo };
                    return Some((path, packing));
                }
                "base_normalspec_texture" => return Some((path, SurfaceMap::NormalSpec)),
                _ => {}
            }
        }
    }
    None
}

/// What a material adds to its colour after lighting: a texture, the texture whose red masks it, and its colour times its intensity.
#[derive(Debug, Clone, PartialEq)]
pub struct Glow {
    pub texture: String,
    pub mask: Option<String>,
    pub colour: [f32; 3],
}

/// The glow a material's graphs add, from the glow modules this preview reads.
pub fn glow(doc: &Value) -> Option<Glow> {
    let mut glow: Option<Glow> = None;
    for instance in doc.get("graphinstances").and_then(|g| g.as_array()).into_iter().flatten() {
        let graph = instance.get("parent").and_then(|p| p.as_str()).map(|p| p.rsplit('/').next().unwrap_or(p).to_ascii_lowercase()).unwrap_or_default();
        let parameter = |name: &str| -> Option<&Value> {
            let parameters = instance.get("custom_parameters")?.as_array()?.iter().find(|p| p.get("name").and_then(|n| n.as_str()) == Some(name))?;
            parameters.get("parameters")?.as_array()?.first()
        };
        let path = |name: &str| parameter(name).and_then(|p| p.get("path")?.as_str()).map(links::normalize);
        let number = |name: &str, default: f32| parameter(name).and_then(|p| p.get("value")?.as_f64()).map_or(default, |v| v as f32);
        // A colour picked in sRGB is stored that way, and the graph works in light.
        let colour = |name: &str| -> Option<[f32; 4]> {
            let p = parameter(name)?;
            let values: Vec<f32> = p.get("value")?.as_array()?.iter().filter_map(|v| v.as_f64()).map(|v| v as f32).collect();
            let srgb = p.get("srgb").and_then(|s| s.as_bool()) == Some(true);
            let light = |i: usize| values.get(i).map_or(1.0, |&v| if srgb { v.max(0.0).powf(2.2) } else { v });
            Some([light(0), light(1), light(2), values.get(3).copied().unwrap_or(1.0)])
        };
        match graph.as_str() {
            "glowadd.fxgraph" => {
                if let Some(texture) = path("Glow_TEX") {
                    let tint = colour("Glow_MULT3").unwrap_or([1.0; 4]);
                    let strength = number("Glow_MULT1", 1.0);
                    glow = Some(Glow { texture, mask: None, colour: [0, 1, 2].map(|i| tint[i] * strength) });
                }
            }
            "glowadd_mask_prelight.fxgraph" => {
                if let Some(texture) = path("00. Glow Texture") {
                    let tint = colour("03. RGB Multiplier & Intensity").unwrap_or([1.0; 4]);
                    let unmasked = parameter("04. Mask Glow Texture").and_then(|p| p.get("value")?.as_bool()) == Some(true);
                    let mask = path("05. Masking Texture").filter(|_| !unmasked);
                    let opacity = if mask.is_some() { number("06. Mask Opacity", 1.0) } else { 1.0 };
                    glow = Some(Glow { texture, mask, colour: [0, 1, 2].map(|i| tint[i] * tint[3] * opacity) });
                }
            }
            "rgbmult_emissive_hdr.fxgraph" => {
                if let Some(glow) = glow.as_mut() {
                    let tint = colour("00. Emissive Multiplier ( R G B )").unwrap_or([1.0; 4]);
                    let strength = number("01. Final Intensity", 1.0);
                    glow.colour = [0, 1, 2].map(|i| glow.colour[i] * tint[i] * strength);
                }
            }
            _ => {}
        }
    }
    glow.filter(|g| g.colour.iter().any(|&c| c > 0.0))
}

/// The file name of each graph the material is built from, in lower case.
fn graph_names(doc: &Value) -> impl Iterator<Item = String> + '_ {
    let parents = doc.get("graphinstances").and_then(|g| g.as_array()).into_iter().flatten().filter_map(|inst| inst.get("parent")?.as_str());
    parents.map(|parent| parent.rsplit('/').next().unwrap_or(parent).to_ascii_lowercase())
}

/// The graphs the material is built from, by path.
pub fn graph_paths(doc: &Value) -> Vec<String> {
    doc.get("graphinstances").and_then(|g| g.as_array()).into_iter().flatten().filter_map(|inst| Some(inst.get("parent")?.as_str()?.to_string())).collect()
}

/// The alpha a graph or a material's instance of one cuts its shapes out below, which its file keeps from 0 to 255.
pub fn own_alpha_cut(doc: &Value) -> Option<f32> {
    doc.get("alphatest_threshold").and_then(Value::as_u64).map(|t| t as f32 / 255.0)
}

/// The alpha a material's shapes are cut out below when one of its graphs or its instances of them sets it; `graph_cut` gives a graph's own.
pub fn alpha_cut(doc: &Value, graph_cut: impl Fn(&str) -> Option<f32>) -> Option<f32> {
    let instances = doc.get("graphinstances").and_then(|g| g.as_array()).into_iter().flatten();
    doc.get("defaultgraph").into_iter().chain(instances).filter_map(|i| own_alpha_cut(i).or_else(|| graph_cut(i.get("parent")?.as_str()?))).last()
}

/// The alpha every cut-out blend mode of the client cuts below unless a graph sets its own (its blend modes' table at 0x4bd8f50, sent by 0x156dd60).
pub const ALPHA_CUT: f32 = 128.0 / 255.0;

/// Whether an untextured stub material path names a water surface (e.g. `lowerprisonwaterc.mat`).
pub fn is_water_path(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    let stem = file.strip_suffix(".mat").unwrap_or(&file);
    stem.ends_with("water") || stem.ends_with("waterc")
}

/// Whether the material is a water surface: one the engine draws as water by its `shadertype`, or one a graph draws over the scene behind it; `graph_blend` gives a graph's `overriden_blend_mode`.
pub fn is_water(doc: &Value, graph_blend: impl Fn(&str) -> Option<String>) -> bool {
    let typed = doc.get("shadertype").and_then(|t| t.as_str()).is_some_and(|t| {
        let t = t.to_ascii_lowercase();
        t.contains("water") || t == "ocean"
    });
    typed
        || graph_names(doc).any(|g| matches!(g.as_str(), "watersphere.fxgraph" | "subsurfacerefractivewater.fxgraph"))
        || graph_paths(doc).iter().any(|graph| graph_blend(graph).is_some_and(|blend| blend.eq_ignore_ascii_case("BackgroundGBufferSurfaces")))
}

/// Whether the material is an intentionally invisible alpha-discard mask (e.g. `transparentobjectsc.fxgraph`).
pub fn is_transparent_mask(doc: &Value) -> bool {
    graph_names(doc).any(|g| g == "transparentobjectsc.fxgraph")
}

/// Whether the material names no texture to colour its shapes with or make them glow, so only its graphs say how it looks.
pub fn is_untextured(doc: &Value) -> bool {
    colour_texture(doc).is_none() && glow(doc).is_none()
}

/// Whether the game draws the material in its opaque pass: neither the material nor any graph it is built from sets another blend.
pub fn is_opaque_pass(doc: &Value, graph_blend: impl Fn(&str) -> Option<String>) -> bool {
    is_opaque(doc) && graph_paths(doc).iter().all(|graph| graph_blend(graph).is_none_or(|blend| blend.eq_ignore_ascii_case("Opaque")))
}

/// Whether the material is drawn only into depth, as the far plane (a graph's `DepthOverride` blend).
pub fn is_depth_override(doc: &Value, graph_blend: impl Fn(&str) -> Option<String>) -> bool {
    let named = doc.pointer("/defaultgraph/overriden_blend_mode").and_then(Value::as_str).is_some_and(|mode| mode.eq_ignore_ascii_case("DepthOverride"));
    named || graph_paths(doc).iter().any(|graph| graph_blend(graph).is_some_and(|blend| blend.eq_ignore_ascii_case("DepthOverride")))
}

/// Whether the material is drawn only on the minimap, never in the world.
pub fn is_minimap_only(doc: &Value) -> bool {
    doc.get("minimaponly").and_then(Value::as_bool) == Some(true)
}

/// Whether the material only casts a shadow, so the shapes it covers are never seen.
pub fn is_shadow_only(doc: &Value) -> bool {
    graph_names(doc).any(|graph| graph.contains("shadowonly"))
}

/// Whether the material draws without alpha, so its texture's alpha channel holds something other than coverage.
pub fn is_opaque(doc: &Value) -> bool {
    let blend = doc.pointer("/defaultgraph/overriden_blend_mode").and_then(|m| m.as_str());
    blend.is_none_or(|mode| mode.eq_ignore_ascii_case("Opaque")) && !graph_names(doc).any(|graph| graph.contains("alpha"))
}

#[derive(Debug, Clone, PartialEq)]
pub enum MetallicSource {
    Texture(String),
    AlbedoAlpha,
    Factor(f32),
}

pub fn metallic_source(doc: &Value) -> Option<MetallicSource> {
    let instances = doc.get("graphinstances").and_then(Value::as_array)?;
    let mut albedo_alpha = false;
    let mut factor: Option<f32> = None;
    for inst in instances {
        let Some(params) = inst.get("custom_parameters").and_then(Value::as_array) else { continue };
        let parent = inst
            .get("parent")
            .and_then(Value::as_str)
            .map(|p| p.rsplit('/').next().unwrap_or(p).to_ascii_lowercase())
            .unwrap_or_default();
        for p in params {
            let Some(name) = p.get("name").and_then(Value::as_str) else { continue };
            let lower = name.to_ascii_lowercase();
            let path = p
                .get("parameters")
                .and_then(Value::as_array)
                .and_then(|arr| arr.iter().find_map(|v| v.get("path").and_then(Value::as_str)))
                .map(links::normalize);
            if matches!(name, "AlbedoSpecMask_TEX" | "AlbedoMetalness_TEX" | "AlbedoMetallic_TEX") && path.is_some() {
                albedo_alpha = true;
                continue;
            }
            if let Some(tex) = path {
                if lower.contains("metal") && !lower.contains("albedo") && !lower.contains("normal") {
                    return Some(MetallicSource::Texture(tex));
                }
            } else if matches!(lower.as_str(), "metallic" | "metalness" | "metal") || (parent.contains("metalrough") && lower.contains("metal")) {
                if let Some(v) = p
                    .get("parameters")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(|v| v.get("value"))
                    .and_then(Value::as_f64)
                {
                    factor = Some((v as f32).clamp(0.0, 1.0));
                }
            }
        }
    }
    if albedo_alpha && is_opaque(doc) {
        return Some(MetallicSource::AlbedoAlpha);
    }
    factor.filter(|&v| v > 0.0).map(MetallicSource::Factor)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BlendKind {
    Opaque,
    Mask(f32),
    Blend,
}

fn is_alpha_blend_mode(mode: &str) -> bool {
    matches!(
        mode,
        "AlphaBlend"
            | "NoZWriteAlphaBlend"
            | "DownScaledAlphaBlend"
            | "ForegroundAlphaBlend"
            | "AlphaBlendNoGI"
            | "PremultipliedAlphaBlend"
            | "Addablend"
            | "DownScaledAddablend"
    )
}

pub fn blend_kind(doc: &Value, graph_blend: impl Fn(&str) -> Option<String>, graph_cut: impl Fn(&str) -> Option<f32>) -> BlendKind {
    let default_blend = doc.pointer("/defaultgraph/overriden_blend_mode").and_then(Value::as_str);
    let mut mode: Option<String> = default_blend.map(str::to_string);
    for path in graph_paths(doc) {
        if let Some(b) = graph_blend(&path) {
            mode = Some(b);
        }
    }
    if let Some(m) = mode.as_deref() {
        if is_alpha_blend_mode(m) {
            return BlendKind::Blend;
        }
        if m.to_ascii_lowercase().contains("alphatest") {
            return BlendKind::Mask(alpha_cut(doc, graph_cut).unwrap_or(ALPHA_CUT));
        }
    }
    if graph_names(doc).any(|g| matches!(g.as_str(), "forcealpha.fxgraph" | "forcedownscaledalphablend.fxgraph" | "forcenozwritealphablend.fxgraph")) {
        return BlendKind::Blend;
    }
    if !is_opaque(doc) {
        return BlendKind::Mask(alpha_cut(doc, graph_cut).unwrap_or(ALPHA_CUT));
    }
    BlendKind::Opaque
}

pub fn own_double_sided(doc: &Value) -> bool {
    doc.pointer("/render_state_overwrite/cull_mode")
        .or_else(|| doc.pointer("/defaultgraph/render_state_overwrite/cull_mode"))
        .and_then(Value::as_str)
        .is_some_and(|m| m.eq_ignore_ascii_case("none"))
}

pub fn is_double_sided(doc: &Value, graph_double_sided: impl Fn(&str) -> bool) -> bool {
    own_double_sided(doc) || graph_paths(doc).iter().any(|g| graph_double_sided(g))
}

fn value_summary(v: &Value) -> String {
    match v {
        Value::Array(a) => a.iter().map(value_summary).collect::<Vec<_>>().join(", "),
        Value::Object(o) if o.is_empty() => "—".into(),
        Value::Object(o) => o.keys().cloned().collect::<Vec<_>>().join(" "),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub struct MaterialViewer;

impl MaterialViewer {
    /// `thumbs` holds decoded thumbnails by path (`None` = failed); paths still needed are
    /// pushed to `wanted`. Returns a path when a link or thumbnail is clicked.
    pub fn show(ui: &mut egui::Ui, id: u64, doc: &Value, thumbs: &HashMap<String, Option<egui::TextureHandle>>, wanted: &mut Vec<String>) -> Option<String> {
        let mut opened = None;
        let dark = ui.visuals().dark_mode;
        let dim = if dark { Color32::from_rgb(120, 120, 130) } else { Color32::from_rgb(140, 140, 150) };
        let textures = texture_paths(doc);
        let instances: Vec<&Value> = doc.get("graphinstances").and_then(|g| g.as_array()).map(|a| a.iter().collect()).unwrap_or_default();

        ui.horizontal_wrapped(|ui| {
            if let Some(v) = doc.get("version").and_then(|v| v.as_u64()) {
                crate::ui::components::badge(ui, &format!("v{}", v));
            }
            crate::ui::components::badge(ui, &format!("{} textures", textures.len()));
            crate::ui::components::badge(ui, &format!("{} graph instances", instances.len()));
            for key in ["blend", "blend_mode", "shader", "type"] {
                if let Some(s) = doc.get(key).and_then(|v| v.as_str()) {
                    crate::ui::components::badge(ui, &format!("{} {}", key, s));
                }
            }
        });
        ui.separator();

        egui::ScrollArea::vertical().id_salt(("material_view", id)).auto_shrink([false, false]).show(ui, |ui| {
            if !textures.is_empty() {
                ui.label(RichText::new("Textures").strong());
                let per_row = ((ui.available_width() / (THUMB_PX + 16.0)).floor() as usize).max(1);
                for chunk in textures.chunks(per_row) {
                    ui.horizontal(|ui| {
                        for path in chunk {
                            ui.vertical(|ui| {
                                ui.set_width(THUMB_PX + 8.0);
                                let (rect, resp) = ui.allocate_exact_size(egui::vec2(THUMB_PX, THUMB_PX), egui::Sense::click());
                                match thumbs.get(path) {
                                    Some(Some(tex)) => {
                                        let size = tex.size_vec2();
                                        let scale = (THUMB_PX / size.x).min(THUMB_PX / size.y);
                                        let draw = egui::Rect::from_center_size(rect.center(), size * scale);
                                        ui.painter().rect_filled(rect, 3.0, if dark { Color32::from_rgb(20, 20, 24) } else { Color32::from_rgb(230, 230, 236) });
                                        ui.painter().image(tex.id(), draw, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                                    }
                                    Some(None) => {
                                        ui.painter().rect_filled(rect, 3.0, if dark { Color32::from_rgb(40, 24, 24) } else { Color32::from_rgb(250, 230, 230) });
                                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "no preview", egui::FontId::proportional(11.0), dim);
                                    }
                                    None => {
                                        wanted.push(path.clone());
                                        ui.painter().rect_filled(rect, 3.0, if dark { Color32::from_rgb(30, 30, 36) } else { Color32::from_rgb(236, 236, 240) });
                                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "loading…", egui::FontId::proportional(11.0), dim);
                                    }
                                }
                                if resp.clicked() {
                                    opened = Some(path.clone());
                                }
                                let name = path.rsplit('/').next().unwrap_or(path);
                                let r = ui.add(egui::Label::new(RichText::new(name).size(11.0)).truncate());
                                r.on_hover_text(path);
                                links::maybe_link(ui, path, false, &mut opened).on_hover_text("Open texture");
                            });
                        }
                    });
                }
                ui.add_space(6.0);
            }

            if !instances.is_empty() {
                ui.label(RichText::new("Graph instances").strong());
                for (i, inst) in instances.iter().enumerate() {
                    let parent = inst.get("parent").and_then(|p| p.as_str()).unwrap_or("(no parent)");
                    let title = parent.rsplit('/').next().unwrap_or(parent).to_string();
                    egui::CollapsingHeader::new(RichText::new(format!("{} · {}", i + 1, title)).strong()).id_salt(("mat_inst", id, i)).default_open(true).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("parent").weak());
                            links::maybe_link(ui, parent, true, &mut opened);
                        });
                        if let Some(params) = inst.get("custom_parameters").and_then(|p| p.as_array()) {
                            egui::Grid::new(("mat_params", id, i)).num_columns(2).spacing([16.0, 4.0]).striped(true).show(ui, |ui| {
                                for (pi, p) in params.iter().enumerate() {
                                    ui.label(RichText::new(p.get("name").and_then(|n| n.as_str()).unwrap_or("?")).strong());
                                    ui.horizontal_wrapped(|ui| {
                                        for (vi, val) in p.get("parameters").and_then(|v| v.as_array()).map(|a| a.iter().collect::<Vec<_>>()).unwrap_or_default().into_iter().enumerate() {
                                            let mut drawn = false;
                                            if let Some(obj) = val.as_object() {
                                                for (k, v) in obj {
                                                    if let Some(pts) = json_viewer::curve_points(v) {
                                                        ui.vertical(|ui| {
                                                            ui.label(RichText::new(k).weak().size(10.0));
                                                            plot::draw(ui, &[plot::Series { points: &pts, color: plot::series_color(vi, dark) }], egui::vec2(140.0, 44.0));
                                                        });
                                                        drawn = true;
                                                    } else if let Some(s) = v.as_str() {
                                                        links::maybe_link(ui, s, true, &mut opened);
                                                        drawn = true;
                                                    } else if let Some(c) = v.as_array().and_then(|a| json_viewer::as_color(Some(k), a)) {
                                                        let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                                                        ui.painter().rect_filled(rect, 2.0, c);
                                                        drawn = true;
                                                    }
                                                }
                                            }
                                            if !drawn {
                                                ui.label(RichText::new(value_summary(val)).monospace());
                                            }
                                            let _ = pi;
                                        }
                                    });
                                    ui.end_row();
                                }
                            });
                        }
                    });
                }
                ui.add_space(6.0);
            }

            egui::CollapsingHeader::new(RichText::new("Full document").strong()).id_salt(("mat_json", id)).default_open(instances.is_empty() && textures.is_empty()).show(ui, |ui| {
                JsonTreeViewer::show_linked(ui, doc, &mut opened);
            });
        });
        opened
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_glow_module_adds_its_texture_times_colour_and_intensity() {
        let doc = json!({ "graphinstances": [
            { "parent": "Metadata/Materials/SpecGlossSpecMaskOpaqueBN.fxgraph", "custom_parameters": [{ "name": "AlbedoSpecMask_TEX", "parameters": [{ "path": "Art/Helm_colour.dds", "srgb": true }] }] },
            { "parent": "Metadata/Materials/GlowAdd.fxgraph", "custom_parameters": [
                { "name": "Glow_MULT1", "parameters": [{ "value": 8.0 }] },
                { "name": "Glow_MULT3", "parameters": [{ "value": [0.5, 0.25, 1.0] }] },
                { "name": "Glow_TEX", "parameters": [{ "path": "Art/Helm_glow.dds", "srgb": true }, { "value": "SamplerDynamicWrap" }] }
            ] },
            { "parent": "Metadata/Effects/Graphs/General/ColorCorrection/RGBMult_Emissive_HDR.fxgraph", "custom_parameters": [{ "name": "01. Final Intensity", "parameters": [{ "value": 0.5 }] }] }
        ] });
        assert_eq!(glow(&doc), Some(Glow { texture: "Art/Helm_glow.dds".into(), mask: None, colour: [2.0, 1.0, 4.0] }));
    }

    #[test]
    fn a_masked_glow_keeps_its_mask_unless_told_not_to() {
        let masked = json!({ "graphinstances": [{ "parent": "Metadata/Materials/GlowAdd_Mask_PreLight.fxgraph", "custom_parameters": [
            { "name": "00. Glow Texture", "parameters": [{ "path": "Art/noise.dds", "srgb": true }] },
            { "name": "03. RGB Multiplier & Intensity", "parameters": [{ "srgb": true, "value": [1.0, 0.0, 0.0, 15.0] }] },
            { "name": "05. Masking Texture", "parameters": [{ "path": "Art/Rune_Glow.dds", "srgb": false }] }
        ] }] });
        assert_eq!(glow(&masked), Some(Glow { texture: "Art/noise.dds".into(), mask: Some("Art/Rune_Glow.dds".into()), colour: [15.0, 0.0, 0.0] }));
        assert_eq!(glow(&json!({ "graphinstances": [{ "parent": "Metadata/Materials/DielectricSpecGlossBN.fxgraph" }] })), None);
    }

    #[test]
    fn collects_unique_texture_paths() {
        let doc = json!({ "textures": [ { "filename": "Art/A.dds" }, { "filename": "art/a.dds" } ], "graphinstances": [ { "custom_parameters": [ { "parameters": [ { "value": "Art/B.dds" } ] } ] } ] });
        let mut paths = texture_paths(&doc);
        paths.sort();
        assert_eq!(paths, vec!["Art/A.dds", "Art/B.dds"]);
    }

    #[test]
    fn the_colour_texture_is_the_one_sampled_as_srgb() {
        let normal_first = json!({
            "textures": [{ "filename": "Art/Wolfns.dds" }, { "filename": "Art/Wolf_colour.dds" }],
            "defaultgraph": { "overriden_blend_mode": "Opaque" },
            "graphinstances": [{ "custom_parameters": [
                { "name": "base_normalspec_texture", "parameters": [{ "path": "Art/Wolfns.dds", "srgb": false }, {}] },
                { "name": "base_color_texture", "parameters": [{ "path": "Art/Wolf_colour.dds", "srgb": true }, {}] }
            ] }]
        });
        assert_eq!(colour_texture(&normal_first).as_deref(), Some("Art/Wolf_colour.dds"));
        assert_eq!(surface_texture(&normal_first), Some(("Art/Wolfns.dds".to_string(), SurfaceMap::NormalSpec)));
        assert!(is_opaque(&normal_first));

        let glow_first = json!({ "graphinstances": [{ "custom_parameters": [
            { "name": "SSS_TEX", "parameters": [{ "path": "Art/Twig_sss.dds", "srgb": true }, {}] },
            { "name": "AlbedoTransparency_TEX", "parameters": [{ "path": "Art/Twig_colour.dds", "srgb": true }, {}] },
            { "name": "NormalGlossAO_TEX", "parameters": [{ "path": "Art/Twig_normal.dds", "srgb": false }, {}] }
        ] }] });
        assert_eq!(colour_texture(&glow_first).as_deref(), Some("Art/Twig_colour.dds"));
        assert_eq!(surface_texture(&glow_first), Some(("Art/Twig_normal.dds".to_string(), SurfaceMap::NormalGlossAo)));

        let no_graph = json!({ "textures": [{ "filename": "Art/Leaf.dds" }], "defaultgraph": { "overriden_blend_mode": "AlphaTest" } });
        assert_eq!(colour_texture(&no_graph).as_deref(), Some("Art/Leaf.dds"));
        assert!(!is_opaque(&no_graph));
        assert_eq!(colour_texture(&json!({})), None);
    }

    #[test]
    fn distinguishes_roughness_and_gloss_surface_maps() {
        let dielectric_rough = json!({ "graphinstances": [{
            "parent": "Metadata/Materials/BaseGraphs/PBRDielectric.fxgraph",
            "custom_parameters": [
                { "name": "AlbedoTransparency", "parameters": [{ "path": "Art/Npc_colour.dds", "srgb": true }] },
                { "name": "NormalOcclusionGloss", "parameters": [{ "path": "Art/Npc_normal.dds" }] },
                { "name": "Gloss | Roughness Toggle", "parameters": [{ "value": true }] }
            ]
        }] });
        assert_eq!(colour_texture(&dielectric_rough).as_deref(), Some("Art/Npc_colour.dds"));
        assert_eq!(surface_texture(&dielectric_rough), Some(("Art/Npc_normal.dds".to_string(), SurfaceMap::NormalRoughAo)));

        let metal_rough_default = json!({ "graphinstances": [{
            "parent": "Metadata/Materials/MetalRoughBN.fxgraph",
            "custom_parameters": [
                { "name": "NormalGlossAO_TEX", "parameters": [{ "path": "Art/Bag_normal.dds" }] },
                { "name": "UsesGloss", "parameters": [{}] }
            ]
        }] });
        assert_eq!(surface_texture(&metal_rough_default), Some(("Art/Bag_normal.dds".to_string(), SurfaceMap::NormalRoughAo)));

        let metal_gloss = json!({ "graphinstances": [{
            "parent": "Metadata/Materials/MetalRoughBN.fxgraph",
            "custom_parameters": [
                { "name": "NormalGlossAO_TEX", "parameters": [{ "path": "Art/Blade_normal.dds" }] },
                { "name": "UsesGloss", "parameters": [{ "value": true }] }
            ]
        }] });
        assert_eq!(surface_texture(&metal_gloss), Some(("Art/Blade_normal.dds".to_string(), SurfaceMap::NormalGlossAo)));
    }

    #[test]
    fn recognizes_well_water_and_transparent_mask_materials() {
        let well = json!({ "graphinstances": [{ "parent": "Metadata/Effects/Environment/Wells/graph/WaterSphere.fxgraph" }] });
        assert!(is_water(&well, |_| None));
        let mask = json!({ "graphinstances": [{ "parent": "Metadata/Art/Textures/masks/transparentobjectsc.fxgraph" }, { "parent": "Metadata/Effects/Graphs/General/ForceAlphaTest.fxgraph" }] });
        assert!(is_transparent_mask(&mask));
    }

    #[test]
    fn a_graph_that_overrides_depth_marks_its_material() {
        let cutout = json!({ "graphinstances": [{ "parent": "Metadata/Art/Textures/Misc/cutoutc.fxgraph" }, { "parent": "Metadata/Effects/Graphs/General/BasicColour.fxgraph" }] });
        let blend = |graph: &str| graph.ends_with("cutoutc.fxgraph").then(|| "DepthOverride".to_string());
        assert!(is_depth_override(&cutout, blend));
        assert!(!is_depth_override(&json!({ "graphinstances": [{ "parent": "Metadata/Effects/Graphs/General/BasicColour.fxgraph" }] }), blend));
        assert!(is_depth_override(&json!({ "defaultgraph": { "overriden_blend_mode": "DepthOverride" } }), |_: &str| None));
    }

    #[test]
    fn the_last_graph_to_set_an_alpha_cut_gives_it() {
        let cut = |doc: &Value| alpha_cut(doc, |graph| graph.ends_with("Thresh.fxgraph").then_some(0.25));
        assert_eq!(cut(&json!({ "graphinstances": [{ "parent": "Spec.fxgraph" }] })), None);
        assert_eq!(cut(&json!({ "graphinstances": [{ "parent": "Thresh.fxgraph" }, { "parent": "Spec.fxgraph" }] })), Some(0.25));
        assert_eq!(cut(&json!({ "graphinstances": [{ "parent": "Thresh.fxgraph", "alphatest_threshold": 51 }] })), Some(0.2));
    }

    #[test]
    fn graphs_say_when_a_material_is_cut_out_or_only_casts_a_shadow() {
        let shadow = json!({ "graphinstances": [{ "parent": "Metadata/Art/Textures/Misc/black_shadowonlyc.fxgraph" }, { "parent": "Metadata/Effects/Graphs/General/ForceOpaqueShadowOnly.fxgraph" }] });
        assert!(is_shadow_only(&shadow) && is_opaque(&shadow));
        let cut_out = json!({ "graphinstances": [{ "parent": "Metadata/Materials/SpecGlossSpecMask.fxgraph" }, { "parent": "Metadata/Effects/Graphs/General/ForceAlphaTestWithShadow.fxgraph" }] });
        assert!(!is_shadow_only(&cut_out) && !is_opaque(&cut_out));
        let plain = json!({ "graphinstances": [{ "parent": "Metadata/Effects/Graphs/General/ForceOpaqueNoShadow.fxgraph" }] });
        assert!(!is_shadow_only(&plain) && is_opaque(&plain));
    }

    #[test]
    fn water_is_named_by_its_shader_type_or_drawn_over_the_scene_by_a_graph() {
        let none = |_: &str| None;
        assert!(is_water(&json!({ "version": 4, "shadertype": "NonsplashyFlowingWater" }), none));
        assert!(is_water(&json!({ "shadertype": "Ocean" }), none));
        let still = json!({ "graphinstances": [{ "parent": "Metadata/Effects/Graphs/Environment/StillWater.fxgraph" }] });
        assert!(is_water(&still, |g: &str| g.ends_with("StillWater.fxgraph").then(|| "BackgroundGBufferSurfaces".to_string())));
        let wet_rock = json!({ "graphinstances": [{ "parent": "Metadata/Effects/Graphs/General/BasicWaterMinus.fxgraph" }] });
        assert!(!is_water(&wet_rock, |_: &str| Some("Opaque".to_string())));
    }

    #[test]
    fn normal_only_material_does_not_use_normal_map_as_colour_and_reads_parent_graph_albedo() {
        let mat = json!({
            "textures": [{ "filename": "Art/Textures/Keth/Pillar01_normal_DXT5.dds" }],
            "graphinstances": [{
                "parent": "Metadata/Materials/KethArchitectureBN.fxgraph",
                "custom_parameters": [{
                    "name": "NormalAOCurvature_TEX",
                    "parameters": [{ "path": "Art/Textures/Keth/Pillar01_normal_DXT5.dds", "srgb": false }]
                }]
            }]
        });
        assert_eq!(colour_texture(&mat), None);
        assert_eq!(surface_texture(&mat), Some(("Art/Textures/Keth/Pillar01_normal_DXT5.dds".to_string(), SurfaceMap::NormalGlossAo)));
        let graph = json!({
            "nodes": [
                { "type": "InputTexture", "custom_parameter": "NoiseTex", "parameters": [{ "path": "Art/Mask.dds", "srgb": false }] },
                { "type": "SampleTexture", "custom_parameter": "Base_Albedo", "parameters": [{ "path": "Art/KethBaseStone_colour_DXT1.dds", "srgb": true }] },
                { "type": "LookUpTexture", "parameters": [{ "path": "Art/Dust_LUT_DXT5.dds", "srgb": true }] }
            ]
        });
        assert_eq!(graph_colour_texture(&graph), Some("Art/KethBaseStone_colour_DXT1.dds".to_string()));
        assert!(is_water_path("art/models/terrain/islands/tiles/prison/textures/lowerprisonwaterc.mat"));
        assert!(!is_water_path("art/textures/wetrockc.mat"));
    }

    #[test]
    fn recognizes_poe2_use_roughness_and_hair_surface_maps() {
        let skin = json!({ "graphinstances": [{
            "parent": "Metadata/Materials/DielectricSpecGloss.fxgraph",
            "custom_parameters": [
                { "name": "NormalGlossAO_TEX", "parameters": [{ "path": "Art/Body_Normal_BC7.dds", "srgb": false }] },
                { "name": "UseRoughness", "parameters": [{ "value": true }] },
            ]
        }] });
        assert_eq!(surface_texture(&skin), Some(("Art/Body_Normal_BC7.dds".to_string(), SurfaceMap::NormalRoughAo)));

        let spec_mask = json!({ "graphinstances": [{
            "parent": "Metadata/Materials/SpecGlossSpecMaskOpaqueBN.fxgraph",
            "custom_parameters": [
                { "name": "NormalGlossAO_TEX", "parameters": [{ "path": "Art/Prop_Normal.dds", "srgb": false }] },
                { "name": "UsesRoughness", "parameters": [{ "value": true }] },
            ]
        }] });
        assert_eq!(surface_texture(&spec_mask), Some(("Art/Prop_Normal.dds".to_string(), SurfaceMap::NormalRoughAo)));

        let pbr_bn = json!({ "graphinstances": [{
            "parent": "Metadata/Materials/PBRDielectricBN.fxgraph",
            "custom_parameters": [
                { "name": "NormalOcclusionGloss", "parameters": [{ "path": "Art/Wall_Normal.dds", "srgb": false }] },
                { "name": "Gloss|Roughness_Toggle", "parameters": [{ "value": true }] },
            ]
        }] });
        assert_eq!(surface_texture(&pbr_bn), Some(("Art/Wall_Normal.dds".to_string(), SurfaceMap::NormalRoughAo)));

        let hair = json!({ "graphinstances": [{
            "parent": "Metadata/Materials/Character/Hair.fxgraph",
            "custom_parameters": [
                { "name": "NormalAOGloss_TEX", "parameters": [{ "path": "Art/Hair_Normal.dds", "srgb": false }] },
            ]
        }] });
        assert_eq!(surface_texture(&hair), Some(("Art/Hair_Normal.dds".to_string(), SurfaceMap::NormalRoughAo)));

        let fur_noise = json!({ "graphinstances": [{
            "parent": "Metadata/Effects/Graphs/General/FurV2.fxgraph",
            "custom_parameters": [
                { "name": "01. Noise_TEX", "parameters": [{ "path": "Art/particles/noise_grain_02_BC7.dds", "srgb": false }] },
                { "name": "DepthMap_TEX", "parameters": [{ "path": "Art/Hair_Depth_BC1.dds", "srgb": false }] },
            ]
        }] });
        assert_eq!(colour_texture(&fur_noise), None);
    }

    #[test]
    fn detects_metallic_sources_blend_modes_and_double_sided() {
        let spec_mask = json!({
            "defaultgraph": { "overriden_blend_mode": "Opaque" },
            "graphinstances": [{
                "parent": "Metadata/Materials/SpecGlossSpecMaskOpaqueBN.fxgraph",
                "custom_parameters": [{ "name": "AlbedoSpecMask_TEX", "parameters": [{ "path": "Art/Armour_colour.dds", "srgb": true }] }]
            }]
        });
        assert_eq!(metallic_source(&spec_mask), Some(MetallicSource::AlbedoAlpha));
        assert_eq!(blend_kind(&spec_mask, |_| None, |_| None), BlendKind::Opaque);

        let metal_tex = json!({
            "graphinstances": [{
                "parent": "Metadata/Materials/MetalRoughBN.fxgraph",
                "custom_parameters": [{ "name": "Metallic_TEX", "parameters": [{ "path": "Art/Sword_metal.dds" }] }]
            }]
        });
        assert_eq!(metallic_source(&metal_tex), Some(MetallicSource::Texture("Art/Sword_metal.dds".into())));

        let alpha_blend = json!({
            "render_state_overwrite": { "cull_mode": "none" },
            "graphinstances": [{ "parent": "Metadata/Effects/Graphs/General/ForceAlpha.fxgraph" }]
        });
        assert_eq!(blend_kind(&alpha_blend, |_| None, |_| None), BlendKind::Blend);
        assert!(is_double_sided(&alpha_blend, |_| false));
    }
}
