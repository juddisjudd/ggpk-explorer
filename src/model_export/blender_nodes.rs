//! Compiles PoE `.mat` / `.fxgraph` material graphs into a self-contained Blender 4.x/5.x Python
//! script that imports the sibling `.glb`/`.gltf` and rebuilds each material as native Blender
//! Shader Node trees ("DCC noodle soups").

use crate::model_export::materials::{decode_texture_full, sanitize_stem};
use crate::shader::{ffx, graph};
use crate::ui::material_viewer::{
    blend_kind, is_double_sided, own_alpha_cut, own_double_sided, BlendKind,
};
use image::ImageFormat;
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct BlenderShaderReport {
    pub script_path: PathBuf,
    pub materials: usize,
    pub graph_layers: usize,
    pub textures: usize,
    pub translated_nodes: usize,
    pub fallback_nodes: usize,
}

#[derive(Serialize)]
struct ScriptPayload {
    model_file: String,
    texture_dir: String,
    export_dir: String,
    materials: Vec<ShaderMaterialSpec>,
}

#[derive(Serialize)]
struct ShaderMaterialSpec {
    gltf_name: String,
    mat_path: String,
    alpha_mode: &'static str,
    alpha_cutoff: f32,
    double_sided: bool,
    layers: Vec<GraphLayerSpec>,
}

#[derive(Serialize)]
struct GraphLayerSpec {
    name: String,
    graph_path: String,
    nodes: Vec<GraphNodeSpec>,
    links: Vec<GraphLinkSpec>,
    frames: Vec<FrameSpec>,
}

#[derive(Serialize)]
struct FrameSpec {
    label: String,
    position: [f32; 2],
}

#[derive(Serialize)]
struct GraphNodeSpec {
    key: String,
    kind: String,
    category: &'static str,
    stage: Option<String>,
    position: [f32; 2],
    custom_name: Option<String>,
    uniforms: Vec<UniformSpec>,
    inputs: Vec<PortSpec>,
    outputs: Vec<PortSpec>,
}

#[derive(Serialize)]
struct PortSpec {
    name: String,
    ty: String,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum UniformSpec {
    Numbers { name: String, values: Vec<f32>, srgb: bool },
    Bool { name: String, value: bool },
    Texture { name: String, file: Option<String>, srgb: bool },
    Spline { name: String, stops: Vec<[f32; 2]> },
    ColourSpline { name: String, stops: Vec<[f32; 4]> },
    Other { name: String, ty: String },
}

#[derive(Serialize)]
struct GraphLinkSpec {
    src_key: String,
    src_var: String,
    src_swizzle: Option<String>,
    dst_key: String,
    dst_var: String,
    dst_swizzle: Option<String>,
}

pub struct FfxLibrary {
    pub blocks: HashMap<String, ffx::Block>,
}

impl FfxLibrary {
    pub fn load(read_file: &(dyn Fn(&str) -> Option<Vec<u8>> + Sync)) -> Self {
        let mut blocks = HashMap::new();
        for path in ffx::LIBRARY {
            let Some(data) = read_file(path) else { continue };
            let text = crate::parsers::utils::decode_text_lossy(&data);
            let Ok(parsed) = ffx::parse(&text) else { continue };
            for block in parsed {
                blocks.entry(block.name.clone()).or_insert(block);
            }
        }
        Self { blocks }
    }
}

fn node_key(kind: &str, index: u32, stage: Option<&str>) -> String {
    match stage {
        Some(s) if !s.is_empty() => format!("{kind}#{index}@{s}"),
        _ => format!("{kind}#{index}"),
    }
}

fn default_of(uniform: &ffx::Uniform) -> Option<&str> {
    uniform.annotations.get(3).map(String::as_str)
}

fn parse_numbers(value: Option<&Value>, fallback: Option<&str>, width: usize) -> Vec<f32> {
    let from_value: Option<Vec<f32>> = match value {
        Some(Value::Number(n)) => Some(vec![n.as_f64().unwrap_or(0.0) as f32]),
        Some(Value::Array(items)) => Some(items.iter().map(|v| v.as_f64().unwrap_or(0.0) as f32).collect()),
        Some(Value::Bool(b)) => Some(vec![if *b { 1.0 } else { 0.0 }]),
        _ => None,
    };
    let mut out = from_value.unwrap_or_else(|| {
        fallback
            .map(|d| d.split_whitespace().filter_map(|w| w.parse().ok()).collect())
            .unwrap_or_default()
    });
    out.resize(width, 0.0);
    out
}

fn parse_channel_points(node: &Value) -> Vec<[f32; 2]> {
    let points = node
        .get("points")
        .or_else(|| node.get("A").and_then(|v| v.get("points")))
        .or_else(|| node.get("value").and_then(|v| v.get("points")))
        .and_then(Value::as_array);
    let Some(arr) = points else {
        return Vec::new();
    };
    let mut stops = Vec::new();
    for item in arr {
        if let Some(pair) = item.as_array() {
            if let (Some(x), Some(y)) = (pair.first().and_then(Value::as_f64), pair.get(1).and_then(Value::as_f64)) {
                stops.push([x as f32, y as f32]);
            }
        } else if let Some(obj) = item.as_object() {
            let x = obj.get("time").or_else(|| obj.get("x")).or_else(|| obj.get("t")).or_else(|| obj.get("pos")).and_then(Value::as_f64);
            let y = obj.get("value").or_else(|| obj.get("y")).or_else(|| obj.get("v")).or_else(|| obj.get("val")).and_then(Value::as_f64);
            if let (Some(x), Some(y)) = (x, y) {
                stops.push([x as f32, y as f32]);
            }
        }
    }
    stops.sort_by(|a, b| a[0].total_cmp(&b[0]));
    stops
}

fn eval_curve(stops: &[[f32; 2]], t: f32) -> f32 {
    if stops.is_empty() {
        return t;
    }
    if t <= stops[0][0] {
        return stops[0][1];
    }
    for w in stops.windows(2) {
        if t <= w[1][0] {
            let span = (w[1][0] - w[0][0]).max(1e-6);
            let f = ((t - w[0][0]) / span).clamp(0.0, 1.0);
            return w[0][1] + (w[1][1] - w[0][1]) * f;
        }
    }
    stops[stops.len() - 1][1]
}

fn parse_spline_stops(source: &Value) -> Vec<[f32; 2]> {
    let stops = parse_channel_points(source);
    if stops.is_empty() {
        vec![[0.0, 0.0], [1.0, 1.0]]
    } else {
        stops
    }
}

fn parse_colour_spline_stops(source: &Value) -> Vec<[f32; 4]> {
    let r = source.get("R").map(parse_channel_points).unwrap_or_default();
    let g = source.get("G").map(parse_channel_points).unwrap_or_default();
    let b = source.get("B").map(parse_channel_points).unwrap_or_default();
    if r.is_empty() && g.is_empty() && b.is_empty() {
        return vec![[0.0, 0.0, 0.0, 0.0], [1.0, 1.0, 1.0, 1.0]];
    }
    let mut times: Vec<f32> = r.iter().chain(&g).chain(&b).map(|p| p[0]).collect();
    times.sort_by(f32::total_cmp);
    let mut unique: Vec<f32> = Vec::new();
    for t in times {
        if unique.last().is_none_or(|&prev| (t - prev).abs() > 1e-4) {
            unique.push(t);
        }
    }
    if unique.len() < 2 {
        unique = vec![0.0, 1.0];
    }
    unique
        .into_iter()
        .map(|t| [t, eval_curve(&r, t), eval_curve(&g, t), eval_curve(&b, t)])
        .collect()
}

fn is_supported_fragment(kind: &str) -> bool {
    matches!(
        kind,
        "ConstantFloat"
            | "ConstantPixel"
            | "ConstantUInt"
            | "ConstantInt"
            | "ConstantBool"
            | "ConstantPixelBool"
            | "ConstantFloat2"
            | "ConstantPixel2"
            | "ConstantFloat3"
            | "ConstantPixel3"
            | "ConstantFloat4"
            | "ConstantPixel4"
            | "Zero"
            | "ZeroUInt"
            | "One"
            | "OneUInt"
            | "Half"
            | "Two"
            | "TwoUInt"
            | "Dummy"
            | "Dummy2"
            | "Dummy3"
            | "Dummy4"
            | "DummyTex"
            | "InputTexture"
            | "SampleInputTexture"
            | "SampleInputTextureLod"
            | "SampleTexture"
            | "SampleInputTriplanar"
            | "Add"
            | "Add2"
            | "Add3"
            | "Add4"
            | "AddConst"
            | "AddConst2"
            | "AddConst3"
            | "Subtract"
            | "SubtractUInt"
            | "Subtract2"
            | "Subtract3"
            | "Subtract4"
            | "SubtractConst"
            | "Multiply"
            | "Multiply2"
            | "Multiply3"
            | "Multiply4"
            | "MultiplyConst"
            | "MultiplyConst2"
            | "MultiplyConst3"
            | "Divide"
            | "Divide2"
            | "Divide3"
            | "DivideConst"
            | "OneMinus"
            | "OneMinus3"
            | "Saturate"
            | "Saturate2"
            | "Saturate3"
            | "Saturate4"
            | "Clamp"
            | "Power"
            | "Power3"
            | "Sqrt"
            | "Abs"
            | "Abs3"
            | "Sin"
            | "Cos"
            | "Floor"
            | "Ceil"
            | "Frac"
            | "Frac2"
            | "Frac3"
            | "Min"
            | "Min2"
            | "Min3"
            | "Max"
            | "Max2"
            | "Max3"
            | "Negate"
            | "Negate3"
            | "Lerp"
            | "Lerp2"
            | "Lerp3"
            | "Lerp4"
            | "SelectFloat"
            | "SelectFloat2"
            | "SelectFloat3"
            | "SelectFloat4"
            | "EqualsUInt"
            | "EqualsFloat"
            | "GreaterThan"
            | "GreaterThanUInt"
            | "LessThan"
            | "Or"
            | "SmoothStep"
            | "FitRange"
            | "FitRangeFromInput"
            | "Normalize2"
            | "Normalize3"
            | "Dot2"
            | "Dot3"
            | "Cross"
            | "Length2"
            | "Length3"
            | "Float2ToCoords"
            | "Float3ToCoords"
            | "Float4ToCoords"
            | "CoordsToFloat2"
            | "CoordsToFloat3"
            | "CoordsToFloat4"
            | "Luminance"
            | "RemapHue"
            | "RemapHueInput"
            | "NormalTexToTbn"
            | "RGBToTbn"
            | "CombineTbnNormals"
            | "Transform"
            | "Time"
            | "SplineGrayscale"
            | "SampleSplineGrayscale"
            | "SplineColour"
            | "SampleSplineColour"
            | "SelectChannel"
            | "SelectChannel3"
            | "MultiplyIndirectLight"
            | "Hash33Stable"
            | "RandomSeed"
            | "OutputBentNormal"
            | "OutputBentNormalShadowSharpness"
            | "UseBentNormalContactShadows"
            | "UseBentNormalSpecularOcclusion"
    )
}

struct RawTextureStore {
    files: Vec<(String, Vec<u8>)>,
    by_path: HashMap<String, String>,
    used_names: HashMap<String, usize>,
}

impl RawTextureStore {
    fn new() -> Self {
        Self { files: Vec::new(), by_path: HashMap::new(), used_names: HashMap::new() }
    }

    fn resolve(
        &mut self,
        game_path: &str,
        read_texture: &(dyn Fn(&str) -> Option<Vec<u8>> + Sync),
    ) -> Option<String> {
        let norm = crate::ui::links::normalize(game_path);
        let key = norm.to_ascii_lowercase();
        if let Some(existing) = self.by_path.get(&key) {
            return Some(existing.clone());
        }
        let bytes = read_texture(&norm)?;
        let img = decode_texture_full(&bytes)?;
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), ImageFormat::Png).ok()?;

        let stem = sanitize_stem(&norm);
        let count = self.used_names.entry(stem.clone()).or_insert(0);
        *count += 1;
        let filename = if *count == 1 { format!("{stem}.png") } else { format!("{stem}_{}.png", *count) };
        self.files.push((filename.clone(), png));
        self.by_path.insert(key, filename.clone());
        Some(filename)
    }
}

fn parse_mat_json(bytes: &[u8]) -> Option<Value> {
    let text = crate::parsers::utils::decode_text_lossy(bytes);
    let (_, body) = crate::parsers::utils::split_json_body(&text)?;
    serde_json::from_str::<Value>(body).ok()
}

fn ui_position(node: &graph::Node) -> [f32; 2] {
    node.other
        .get("ui_position")
        .and_then(Value::as_array)
        .and_then(|a| {
            let x = a.first()?.as_f64()? as f32;
            let y = a.get(1)?.as_f64()? as f32;
            Some([x, y])
        })
        .unwrap_or([0.0, 0.0])
}

/// Writes `<stem>_blender.py` and `<stem>_shader_textures/*.png` beside `model_target`.
pub fn write_blender_shader_script(
    model_target: &Path,
    material_bindings: &[(String, String)],
    read_file: &(dyn Fn(&str) -> Option<Vec<u8>> + Sync),
    read_texture: &(dyn Fn(&str) -> Option<Vec<u8>> + Sync),
) -> Result<BlenderShaderReport, String> {
    let parent_dir = model_target.parent().unwrap_or_else(|| Path::new("."));
    let stem = model_target
        .file_stem()
        .and_then(|s| s.to_str())
        .map(sanitize_stem)
        .unwrap_or_else(|| "model".to_string());
    let model_file = model_target
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Invalid model output filename")?
        .to_string();
    let texture_dir_name = format!("{stem}_shader_textures");
    let script_path = parent_dir.join(format!("{stem}_blender.py"));

    let ffx_lib = FfxLibrary::load(read_file);
    let mut textures = RawTextureStore::new();
    let mut mat_specs = Vec::new();
    let mut total_layers = 0usize;
    let mut translated_nodes = 0usize;
    let mut fallback_nodes = 0usize;
    let empty_obj = Value::Object(Default::default());

    let mut graph_cache: HashMap<String, Option<Value>> = HashMap::new();
    let mut read_graph_json = |path: &str| -> Option<Value> {
        let key = crate::ui::links::normalize(path).to_ascii_lowercase();
        if let Some(cached) = graph_cache.get(&key) {
            return cached.clone();
        }
        let parsed = read_file(&key).and_then(|b| {
            let text = crate::parsers::utils::decode_text_lossy(&b);
            let start = text.find('{')?;
            serde_json::from_str::<Value>(&text[start..]).ok()
        });
        graph_cache.insert(key, parsed.clone());
        parsed
    };

    for (gltf_name, mat_path) in material_bindings {
        if !mat_path.to_ascii_lowercase().ends_with(".mat") {
            continue;
        }
        let Some(mat_bytes) = read_file(mat_path) else { continue };
        let Some(doc) = parse_mat_json(&mat_bytes) else { continue };

        let mut graph_blends: HashMap<String, Option<String>> = HashMap::new();
        let mut graph_cuts: HashMap<String, Option<f32>> = HashMap::new();
        let mut graph_ds: HashMap<String, bool> = HashMap::new();
        for inst in doc.get("graphinstances").and_then(Value::as_array).into_iter().flatten() {
            if let Some(p) = inst.get("parent").and_then(Value::as_str) {
                let g = read_graph_json(p);
                let blend = g.as_ref().and_then(|v| v.get("overriden_blend_mode")).and_then(Value::as_str).map(str::to_string);
                let cut = g.as_ref().and_then(own_alpha_cut);
                let ds = g.as_ref().is_some_and(own_double_sided);
                graph_blends.insert(p.to_string(), blend);
                graph_cuts.insert(p.to_string(), cut);
                graph_ds.insert(p.to_string(), ds);
            }
        }
        let blend = blend_kind(
            &doc,
            |g| graph_blends.get(g).cloned().flatten(),
            |g| graph_cuts.get(g).copied().flatten(),
        );
        let (alpha_mode, alpha_cutoff) = match blend {
            BlendKind::Opaque => ("OPAQUE", 0.5),
            BlendKind::Mask(c) => ("MASK", c.clamp(0.0, 1.0)),
            BlendKind::Blend => ("BLEND", 0.5),
        };
        let double_sided = is_double_sided(&doc, |g| graph_ds.get(g).copied().unwrap_or(false))
            || !matches!(blend, BlendKind::Opaque);

        let mut layers = Vec::new();
        for inst in doc.get("graphinstances").and_then(Value::as_array).into_iter().flatten() {
            let Some(parent_raw) = inst.get("parent").and_then(Value::as_str) else { continue };
            let parent = crate::ui::links::normalize(parent_raw);
            let Some(g_bytes) = read_file(&parent) else { continue };
            let Ok(g) = graph::Graph::parse(&g_bytes) else { continue };
            if g.nodes.is_empty() {
                continue;
            }

            let custom_map: HashMap<String, Vec<Value>> = inst
                .get("custom_parameters")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|p| {
                    let name = p.get("name")?.as_str()?.to_string();
                    let params = p.get("parameters").and_then(Value::as_array).cloned().unwrap_or_default();
                    Some((name, params))
                })
                .collect();

            let mut node_specs = Vec::new();
            let mut frames = Vec::new();
            let mut key_set = HashSet::new();

            for n in &g.nodes {
                if n.kind == "<Group>" {
                    let label = n
                        .parameters
                        .first()
                        .and_then(|v| v.get("value").or(Some(v)))
                        .and_then(Value::as_str)
                        .unwrap_or("Group")
                        .to_string();
                    frames.push(FrameSpec { label, position: ui_position(n) });
                    continue;
                }

                let key = node_key(&n.kind, n.index, n.stage.as_deref());
                key_set.insert(key.clone());

                let block = ffx_lib.blocks.get(&n.kind);
                let category = if let Some(ext) = n.kind.strip_prefix("Input") {
                    if ffx_lib.blocks.get(ext).is_some_and(|b| b.kind == ffx::Kind::ExtensionPoint) {
                        "ext_in"
                    } else if block.is_some_and(|b| b.kind == ffx::Kind::Fragment) {
                        if is_supported_fragment(&n.kind) { "fragment" } else { "fallback" }
                    } else {
                        "fallback"
                    }
                } else if block.is_some_and(|b| b.kind == ffx::Kind::ExtensionPoint) {
                    "ext_out"
                } else if is_supported_fragment(&n.kind) {
                    "fragment"
                } else {
                    "fallback"
                };

                if category == "fragment" || category == "ext_in" || category == "ext_out" {
                    translated_nodes += 1;
                } else {
                    fallback_nodes += 1;
                }

                let custom_vals = n.custom_parameter.as_ref().and_then(|c| custom_map.get(c));
                let mut uniforms = Vec::new();
                if let Some(b) = block {
                    for (i, u) in b.uniforms.iter().enumerate() {
                        let src = custom_vals
                            .and_then(|c| c.get(i))
                            .or_else(|| n.parameters.get(i))
                            .unwrap_or(&empty_obj);
                        let spec = match u.ty.as_str() {
                            "float" | "float2" | "float3" | "float4" | "int" | "uint" => {
                                let width = u.ty.strip_prefix("float").and_then(|w| w.parse().ok()).unwrap_or(1);
                                let srgb = src.get("srgb").and_then(Value::as_bool).unwrap_or(false);
                                UniformSpec::Numbers {
                                    name: u.name.clone(),
                                    values: parse_numbers(src.get("value"), default_of(u), width),
                                    srgb,
                                }
                            }
                            "bool" => {
                                let val = match src.get("value") {
                                    Some(Value::Bool(v)) => *v,
                                    Some(Value::Number(v)) => v.as_f64() != Some(0.0),
                                    _ => default_of(u).is_some_and(|d| d.trim() != "0"),
                                };
                                UniformSpec::Bool { name: u.name.clone(), value: val }
                            }
                            "texture" | "texture3d" | "textureCube" => {
                                let path = src
                                    .get("path")
                                    .and_then(Value::as_str)
                                    .or_else(|| n.parameters.get(i).and_then(|p| p.get("path")).and_then(Value::as_str));
                                let srgb = src
                                    .get("srgb")
                                    .and_then(Value::as_bool)
                                    .or_else(|| n.parameters.get(i).and_then(|p| p.get("srgb")).and_then(Value::as_bool))
                                    .unwrap_or(false);
                                let file = path.and_then(|p| textures.resolve(p, read_texture));
                                UniformSpec::Texture { name: u.name.clone(), file, srgb }
                            }
                            "splineGrayscale" => UniformSpec::Spline {
                                name: u.name.clone(),
                                stops: parse_spline_stops(src),
                            },
                            "splineColour" => UniformSpec::ColourSpline {
                                name: u.name.clone(),
                                stops: parse_colour_spline_stops(src),
                            },
                            other => UniformSpec::Other { name: u.name.clone(), ty: other.to_string() },
                        };
                        uniforms.push(spec);
                    }
                } else if !n.parameters.is_empty() {
                    // Fallback when a block wasn't found in the FFX library.
                    for (i, p) in n.parameters.iter().enumerate() {
                        let src = custom_vals.and_then(|c| c.get(i)).unwrap_or(p);
                        if let Some(path) = src.get("path").and_then(Value::as_str) {
                            let srgb = src.get("srgb").and_then(Value::as_bool).unwrap_or(false);
                            let file = textures.resolve(path, read_texture);
                            uniforms.push(UniformSpec::Texture { name: format!("param_{i}"), file, srgb });
                        } else if let Some(val) = src.get("value") {
                            if let Some(b) = val.as_bool() {
                                uniforms.push(UniformSpec::Bool { name: format!("param_{i}"), value: b });
                            } else if let Some(num) = val.as_f64() {
                                uniforms.push(UniformSpec::Numbers {
                                    name: format!("param_{i}"),
                                    values: vec![num as f32],
                                    srgb: false,
                                });
                            } else if let Some(arr) = val.as_array() {
                                let vals: Vec<f32> = arr.iter().filter_map(Value::as_f64).map(|v| v as f32).collect();
                                let srgb = src.get("srgb").and_then(Value::as_bool).unwrap_or(false);
                                if !vals.is_empty() {
                                    uniforms.push(UniformSpec::Numbers { name: format!("param_{i}"), values: vals, srgb });
                                }
                            }
                        }
                    }
                }

                let (inputs, outputs) = match block {
                    Some(b) => {
                        let ins = b
                            .params
                            .iter()
                            .filter(|p| p.direction != ffx::Direction::Out)
                            .map(|p| PortSpec { name: p.name.clone(), ty: p.ty.clone() })
                            .collect();
                        let outs = b
                            .params
                            .iter()
                            .filter(|p| p.direction != ffx::Direction::In)
                            .map(|p| PortSpec { name: p.name.clone(), ty: p.ty.clone() })
                            .collect();
                        (ins, outs)
                    }
                    None => (Vec::new(), Vec::new()),
                };

                node_specs.push(GraphNodeSpec {
                    key,
                    kind: n.kind.clone(),
                    category,
                    stage: n.stage.clone(),
                    position: ui_position(n),
                    custom_name: n.custom_parameter.clone(),
                    uniforms,
                    inputs,
                    outputs,
                });
            }

            let mut links = Vec::new();
            for l in &g.links {
                let mut src_key = node_key(&l.src.kind, l.src.index, l.src.stage.as_deref());
                if !key_set.contains(&src_key) {
                    let bare = node_key(&l.src.kind, l.src.index, None);
                    if key_set.contains(&bare) {
                        src_key = bare;
                    }
                }
                let mut dst_key = node_key(&l.dst.kind, l.dst.index, l.dst.stage.as_deref());
                if !key_set.contains(&dst_key) {
                    let bare = node_key(&l.dst.kind, l.dst.index, None);
                    if key_set.contains(&bare) {
                        dst_key = bare;
                    }
                }
                if key_set.contains(&src_key) && key_set.contains(&dst_key) {
                    links.push(GraphLinkSpec {
                        src_key,
                        src_var: l.src.variable.clone(),
                        src_swizzle: l.src.swizzle.clone(),
                        dst_key,
                        dst_var: l.dst.variable.clone(),
                        dst_swizzle: l.dst.swizzle.clone(),
                    });
                }
            }

            let layer_name = sanitize_stem(&parent);
            total_layers += 1;
            layers.push(GraphLayerSpec { name: layer_name, graph_path: parent, nodes: node_specs, links, frames });
        }

        if !layers.is_empty() {
            mat_specs.push(ShaderMaterialSpec {
                gltf_name: gltf_name.clone(),
                mat_path: mat_path.clone(),
                alpha_mode,
                alpha_cutoff,
                double_sided,
                layers,
            });
        }
    }

    if !textures.files.is_empty() {
        let tex_dir = parent_dir.join(&texture_dir_name);
        std::fs::create_dir_all(&tex_dir).map_err(|e| format!("Failed to create shader texture folder: {e}"))?;
        for (filename, png) in &textures.files {
            std::fs::write(tex_dir.join(filename), png)
                .map_err(|e| format!("Failed to write shader texture {filename}: {e}"))?;
        }
    }

    let export_dir = std::fs::canonicalize(parent_dir)
        .unwrap_or_else(|_| parent_dir.to_path_buf())
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();
    let payload = ScriptPayload {
        model_file,
        texture_dir: texture_dir_name,
        export_dir,
        materials: mat_specs,
    };
    let payload_json = serde_json::to_string(&payload)
        .map_err(|e| format!("Failed to serialize Blender shader spec: {e}"))?;

    let script = render_blender_script(&payload_json);
    std::fs::write(&script_path, script)
        .map_err(|e| format!("Failed to write {}: {e}", script_path.display()))?;

    Ok(BlenderShaderReport {
        script_path,
        materials: payload.materials.len(),
        graph_layers: total_layers,
        textures: textures.files.len(),
        translated_nodes,
        fallback_nodes,
    })
}

fn render_blender_script(payload_json: &str) -> String {
    // Raw-escape any triple quotes in JSON just in case a game string ever contained them.
    let safe_json = payload_json.replace("\"\"\"", "\\\"\\\"\\\"");
    format!(
        "{}\nPOE_SHADER_DATA = json.loads(r\"\"\"\n{}\n\"\"\")\n\n{}\n",
        BLENDER_SCRIPT_HEAD, safe_json, BLENDER_SCRIPT_BODY
    )
}

const BLENDER_SCRIPT_HEAD: &str = r#"# Generated by GGPK Explorer — Path of Exile .fxgraph -> Native Blender Shader Nodes
# Run inside Blender (Scripting -> Open -> Run Script) or:
#   blender --python <this_file>.py

import json
import os
import bpy
"#;

const BLENDER_SCRIPT_BODY: &str = r#"
STATE_SOCKETS = [
    ("Albedo", "NodeSocketColor", (0.8, 0.8, 0.8, 1.0)),
    ("Alpha", "NodeSocketFloat", 1.0),
    ("TbnNormal", "NodeSocketVector", (0.0, 0.0, 1.0)),
    ("Glossiness", "NodeSocketFloat", 0.25),
    ("SpecularColor", "NodeSocketColor", (0.04, 0.04, 0.04, 1.0)),
    ("IndirectColor", "NodeSocketColor", (1.0, 1.0, 1.0, 1.0)),
    ("IndirectAlpha", "NodeSocketFloat", 1.0),
    ("EmissiveColor", "NodeSocketColor", (0.0, 0.0, 0.0, 1.0)),
    ("SubsurfaceColor", "NodeSocketColor", (0.0, 0.0, 0.0, 1.0)),
    ("SubsurfaceTranslucency", "NodeSocketFloat", 0.0),
    ("UV", "NodeSocketVector", (0.0, 0.0, 0.0)),
    ("PixelTmp1", "NodeSocketColor", (0.0, 0.0, 0.0, 1.0)),
    ("PixelTmp5", "NodeSocketColor", (0.0, 0.0, 0.0, 1.0)),
    ("PixelTmp6", "NodeSocketColor", (0.0, 0.0, 0.0, 1.0)),
]

EXT_MAP = {
    "AlbedoColor": ("Albedo", "Alpha"),
    "TbnNormal": ("TbnNormal", None),
    "Glossiness": ("Glossiness", None),
    "SpecularColor": ("SpecularColor", None),
    "IndirectColor": ("IndirectColor", "IndirectAlpha"),
    "EmissiveColor": ("EmissiveColor", None),
    "SubsurfaceColor": ("SubsurfaceColor", None),
    "SubsurfaceTranslucency": ("SubsurfaceTranslucency", None),
    "SubsurfaceTranslucency3": ("SubsurfaceColor", None),
    "UV": ("UV", None),
    "VertexUV": ("UV", None),
    "PixelTmp1": ("PixelTmp1", None),
    "PixelTmp5": ("PixelTmp5", None),
    "PixelTmp6": ("PixelTmp6", None),
}


def srgb_to_linear(v):
    return pow(max(v, 0.0), 2.2)


def mix_sockets(mx):
    # ShaderNodeMix reuses socket names ("A", "B", "Result") across FLOAT/VECTOR/RGBA slots.
    if mx.data_type == "FLOAT":
        return mx.inputs[0], mx.inputs[2], mx.inputs[3], mx.outputs[0]
    if mx.data_type == "VECTOR":
        return mx.inputs[0], mx.inputs[4], mx.inputs[5], mx.outputs[1]
    return mx.inputs[0], mx.inputs[6], mx.inputs[7], mx.outputs[2]


def add_socket(ng, name, in_out, socket_type, default=None):
    sock = ng.interface.new_socket(name=name, in_out=in_out, socket_type=socket_type)
    if default is not None and hasattr(sock, "default_value"):
        try:
            sock.default_value = default
        except Exception:
            pass
    return sock


def ensure_helper_normal_tex_to_tbn():
    name = "PoE_NormalTexToTbn"
    if name in bpy.data.node_groups:
        return bpy.data.node_groups[name]
    ng = bpy.data.node_groups.new(name, "ShaderNodeTree")
    add_socket(ng, "X", "INPUT", "NodeSocketFloat", 0.5)
    add_socket(ng, "Y", "INPUT", "NodeSocketFloat", 0.5)
    add_socket(ng, "Scale", "INPUT", "NodeSocketFloat", 1.0)
    add_socket(ng, "TbnNormal", "OUTPUT", "NodeSocketVector", (0.0, 0.0, 1.0))

    gi = ng.nodes.new("NodeGroupInput")
    go = ng.nodes.new("NodeGroupOutput")
    gi.location = (-600, 0)
    go.location = (600, 0)

    def remap_axis(in_sock, y_off):
        mul2 = ng.nodes.new("ShaderNodeMath")
        mul2.operation = "MULTIPLY_ADD"
        mul2.inputs[1].default_value = 2.0
        mul2.inputs[2].default_value = -1.0
        mul2.location = (-360, y_off)
        ng.links.new(in_sock, mul2.inputs[0])

        sc = ng.nodes.new("ShaderNodeMath")
        sc.operation = "MULTIPLY"
        sc.location = (-160, y_off)
        ng.links.new(mul2.outputs[0], sc.inputs[0])
        ng.links.new(gi.outputs["Scale"], sc.inputs[1])
        return sc.outputs[0]

    nx = remap_axis(gi.outputs["X"], 140)
    ny = remap_axis(gi.outputs["Y"], -60)

    x2 = ng.nodes.new("ShaderNodeMath")
    x2.operation = "MULTIPLY"
    x2.location = (40, 140)
    ng.links.new(nx, x2.inputs[0])
    ng.links.new(nx, x2.inputs[1])

    y2 = ng.nodes.new("ShaderNodeMath")
    y2.operation = "MULTIPLY"
    y2.location = (40, -20)
    ng.links.new(ny, y2.inputs[0])
    ng.links.new(ny, y2.inputs[1])

    add = ng.nodes.new("ShaderNodeMath")
    add.operation = "ADD"
    add.location = (200, 60)
    ng.links.new(x2.outputs[0], add.inputs[0])
    ng.links.new(y2.outputs[0], add.inputs[1])

    one_minus = ng.nodes.new("ShaderNodeMath")
    one_minus.operation = "SUBTRACT"
    one_minus.use_clamp = True
    one_minus.inputs[0].default_value = 1.0
    one_minus.location = (340, 60)
    ng.links.new(add.outputs[0], one_minus.inputs[1])

    nz = ng.nodes.new("ShaderNodeMath")
    nz.operation = "SQRT"
    nz.location = (460, 60)
    ng.links.new(one_minus.outputs[0], nz.inputs[0])

    comb = ng.nodes.new("ShaderNodeCombineXYZ")
    comb.location = (460, -120)
    ng.links.new(nx, comb.inputs["X"])
    ng.links.new(ny, comb.inputs["Y"])
    ng.links.new(nz.outputs[0], comb.inputs["Z"])
    ng.links.new(comb.outputs["Vector"], go.inputs["TbnNormal"])
    return ng


def ensure_helper_combine_tbn():
    name = "PoE_CombineTbnNormals"
    if name in bpy.data.node_groups:
        return bpy.data.node_groups[name]
    ng = bpy.data.node_groups.new(name, "ShaderNodeTree")
    add_socket(ng, "N1", "INPUT", "NodeSocketVector", (0.0, 0.0, 1.0))
    add_socket(ng, "N2", "INPUT", "NodeSocketVector", (0.0, 0.0, 1.0))
    add_socket(ng, "Scale1", "INPUT", "NodeSocketFloat", 1.0)
    add_socket(ng, "Scale2", "INPUT", "NodeSocketFloat", 1.0)
    add_socket(ng, "TbnNormal", "OUTPUT", "NodeSocketVector", (0.0, 0.0, 1.0))

    gi = ng.nodes.new("NodeGroupInput")
    go = ng.nodes.new("NodeGroupOutput")
    gi.location = (-500, 0)
    go.location = (500, 0)

    s1 = ng.nodes.new("ShaderNodeSeparateXYZ")
    s1.location = (-300, 120)
    ng.links.new(gi.outputs["N1"], s1.inputs["Vector"])

    s2 = ng.nodes.new("ShaderNodeSeparateXYZ")
    s2.location = (-300, -120)
    ng.links.new(gi.outputs["N2"], s2.inputs["Vector"])

    def blend_xy(a, b, y_off):
        m1 = ng.nodes.new("ShaderNodeMath")
        m1.operation = "MULTIPLY"
        m1.location = (-100, y_off + 40)
        ng.links.new(a, m1.inputs[0])
        ng.links.new(gi.outputs["Scale1"], m1.inputs[1])
        m2 = ng.nodes.new("ShaderNodeMath")
        m2.operation = "MULTIPLY"
        m2.location = (-100, y_off - 40)
        ng.links.new(b, m2.inputs[0])
        ng.links.new(gi.outputs["Scale2"], m2.inputs[1])
        add = ng.nodes.new("ShaderNodeMath")
        add.operation = "ADD"
        add.location = (80, y_off)
        ng.links.new(m1.outputs[0], add.inputs[0])
        ng.links.new(m2.outputs[0], add.inputs[1])
        return add.outputs[0]

    bx = blend_xy(s1.outputs["X"], s2.outputs["X"], 140)
    by = blend_xy(s1.outputs["Y"], s2.outputs["Y"], -40)
    bz = ng.nodes.new("ShaderNodeMath")
    bz.operation = "MULTIPLY"
    bz.location = (80, -200)
    ng.links.new(s1.outputs["Z"], bz.inputs[0])
    ng.links.new(s2.outputs["Z"], bz.inputs[1])

    comb = ng.nodes.new("ShaderNodeCombineXYZ")
    comb.location = (240, 0)
    ng.links.new(bx, comb.inputs["X"])
    ng.links.new(by, comb.inputs["Y"])
    ng.links.new(bz.outputs[0], comb.inputs["Z"])

    norm = ng.nodes.new("ShaderNodeVectorMath")
    norm.operation = "NORMALIZE"
    norm.location = (370, 0)
    ng.links.new(comb.outputs["Vector"], norm.inputs[0])
    ng.links.new(norm.outputs["Vector"], go.inputs["TbnNormal"])
    return ng


def ensure_helper_smoothstep():
    name = "PoE_SmoothStep"
    if name in bpy.data.node_groups:
        return bpy.data.node_groups[name]
    ng = bpy.data.node_groups.new(name, "ShaderNodeTree")
    add_socket(ng, "Center", "INPUT", "NodeSocketFloat", 0.5)
    add_socket(ng, "Steepness", "INPUT", "NodeSocketFloat", 0.5)
    add_socket(ng, "Value", "INPUT", "NodeSocketFloat", 0.5)
    add_socket(ng, "Result", "OUTPUT", "NodeSocketFloat", 0.5)

    gi = ng.nodes.new("NodeGroupInput")
    go = ng.nodes.new("NodeGroupOutput")
    gi.location = (-400, 0)
    go.location = (400, 0)

    # Half-width = max(0.001, (1 - steepness) * 0.5); map [center - hw, center + hw] -> [0, 1] smoothstep.
    one_m = ng.nodes.new("ShaderNodeMath")
    one_m.operation = "SUBTRACT"
    one_m.inputs[0].default_value = 1.0
    one_m.location = (-220, 60)
    ng.links.new(gi.outputs["Steepness"], one_m.inputs[1])

    hw = ng.nodes.new("ShaderNodeMath")
    hw.operation = "MULTIPLY"
    hw.inputs[1].default_value = 0.5
    hw.location = (-80, 60)
    ng.links.new(one_m.outputs[0], hw.inputs[0])

    lo = ng.nodes.new("ShaderNodeMath")
    lo.operation = "SUBTRACT"
    lo.location = (60, 120)
    ng.links.new(gi.outputs["Center"], lo.inputs[0])
    ng.links.new(hw.outputs[0], lo.inputs[1])

    hi = ng.nodes.new("ShaderNodeMath")
    hi.operation = "ADD"
    hi.location = (60, -40)
    ng.links.new(gi.outputs["Center"], hi.inputs[0])
    ng.links.new(hw.outputs[0], hi.inputs[1])

    mr = ng.nodes.new("ShaderNodeMapRange")
    mr.interpolation_type = "SMOOTHSTEP"
    mr.clamp = True
    mr.location = (220, 40)
    ng.links.new(gi.outputs["Value"], mr.inputs["Value"])
    ng.links.new(lo.outputs[0], mr.inputs["From Min"])
    ng.links.new(hi.outputs[0], mr.inputs["From Max"])
    ng.links.new(mr.outputs["Result"], go.inputs["Result"])
    return ng


def ensure_helper_specgloss_bridge():
    """Converts PoE SpecGloss + DirectX TBN normal outputs into Blender Principled BSDF inputs."""
    name = "PoE_SpecGlossToPrincipled"
    if name in bpy.data.node_groups:
        return bpy.data.node_groups[name]
    ng = bpy.data.node_groups.new(name, "ShaderNodeTree")
    add_socket(ng, "Albedo", "INPUT", "NodeSocketColor", (0.8, 0.8, 0.8, 1.0))
    add_socket(ng, "Alpha", "INPUT", "NodeSocketFloat", 1.0)
    add_socket(ng, "TbnNormal", "INPUT", "NodeSocketVector", (0.0, 0.0, 1.0))
    add_socket(ng, "Glossiness", "INPUT", "NodeSocketFloat", 0.25)
    add_socket(ng, "SpecularColor", "INPUT", "NodeSocketColor", (0.04, 0.04, 0.04, 1.0))
    add_socket(ng, "EmissiveColor", "INPUT", "NodeSocketColor", (0.0, 0.0, 0.0, 1.0))

    add_socket(ng, "Base Color", "OUTPUT", "NodeSocketColor", (0.8, 0.8, 0.8, 1.0))
    add_socket(ng, "Metallic", "OUTPUT", "NodeSocketFloat", 0.0)
    add_socket(ng, "Roughness", "OUTPUT", "NodeSocketFloat", 0.75)
    add_socket(ng, "Alpha", "OUTPUT", "NodeSocketFloat", 1.0)
    add_socket(ng, "Normal", "OUTPUT", "NodeSocketVector", (0.0, 0.0, 1.0))
    add_socket(ng, "Emission Color", "OUTPUT", "NodeSocketColor", (0.0, 0.0, 0.0, 1.0))

    gi = ng.nodes.new("NodeGroupInput")
    go = ng.nodes.new("NodeGroupOutput")
    gi.location = (-600, 0)
    go.location = (600, 0)

    # Metallic heuristic from SpecularColor max channel: dielectric ~0.04 -> 0.0, metal > 0.20 -> 1.0.
    sep_spec = ng.nodes.new("ShaderNodeSeparateColor")
    sep_spec.location = (-360, 260)
    ng.links.new(gi.outputs["SpecularColor"], sep_spec.inputs["Color"])

    mx1 = ng.nodes.new("ShaderNodeMath")
    mx1.operation = "MAXIMUM"
    mx1.location = (-180, 300)
    ng.links.new(sep_spec.outputs["Red"], mx1.inputs[0])
    ng.links.new(sep_spec.outputs["Green"], mx1.inputs[1])

    mx2 = ng.nodes.new("ShaderNodeMath")
    mx2.operation = "MAXIMUM"
    mx2.location = (-20, 260)
    ng.links.new(mx1.outputs[0], mx2.inputs[0])
    ng.links.new(sep_spec.outputs["Blue"], mx2.inputs[1])

    metal_mr = ng.nodes.new("ShaderNodeMapRange")
    metal_mr.clamp = True
    metal_mr.inputs["From Min"].default_value = 0.045
    metal_mr.inputs["From Max"].default_value = 0.22
    metal_mr.location = (140, 260)
    ng.links.new(mx2.outputs[0], metal_mr.inputs["Value"])
    ng.links.new(metal_mr.outputs["Result"], go.inputs["Metallic"])

    base_mix = ng.nodes.new("ShaderNodeMix")
    base_mix.data_type = "RGBA"
    base_mix.location = (340, 360)
    bm_fac, bm_a, bm_b, bm_out = mix_sockets(base_mix)
    ng.links.new(metal_mr.outputs["Result"], bm_fac)
    ng.links.new(gi.outputs["Albedo"], bm_a)
    ng.links.new(gi.outputs["SpecularColor"], bm_b)
    ng.links.new(bm_out, go.inputs["Base Color"])

    # Roughness = 1 - Glossiness
    rough = ng.nodes.new("ShaderNodeMath")
    rough.operation = "SUBTRACT"
    rough.use_clamp = True
    rough.inputs[0].default_value = 1.0
    rough.location = (140, 20)
    ng.links.new(gi.outputs["Glossiness"], rough.inputs[1])
    ng.links.new(rough.outputs[0], go.inputs["Roughness"])

    # Convert PoE tangent-space normal [-1,1] (DirectX +Y down) -> OpenGL [0,1] (+Y up) -> NormalMap.
    sep_n = ng.nodes.new("ShaderNodeSeparateXYZ")
    sep_n.location = (-360, -200)
    ng.links.new(gi.outputs["TbnNormal"], sep_n.inputs["Vector"])

    def to_01(sock, mul_val, y_off):
        m = ng.nodes.new("ShaderNodeMath")
        m.operation = "MULTIPLY_ADD"
        m.inputs[1].default_value = mul_val
        m.inputs[2].default_value = 0.5
        m.location = (-140, y_off)
        ng.links.new(sock, m.inputs[0])
        return m.outputs[0]

    rx = to_01(sep_n.outputs["X"], 0.5, -120)
    gy = to_01(sep_n.outputs["Y"], -0.5, -240)
    bz = to_01(sep_n.outputs["Z"], 0.5, -360)

    comb_n = ng.nodes.new("ShaderNodeCombineColor")
    comb_n.location = (80, -240)
    ng.links.new(rx, comb_n.inputs["Red"])
    ng.links.new(gy, comb_n.inputs["Green"])
    ng.links.new(bz, comb_n.inputs["Blue"])

    nmap = ng.nodes.new("ShaderNodeNormalMap")
    nmap.space = "TANGENT"
    nmap.location = (320, -240)
    ng.links.new(comb_n.outputs["Color"], nmap.inputs["Color"])
    ng.links.new(nmap.outputs["Normal"], go.inputs["Normal"])

    ng.links.new(gi.outputs["Alpha"], go.inputs["Alpha"])
    ng.links.new(gi.outputs["EmissiveColor"], go.inputs["Emission Color"])
    return ng


def load_image_cached(cache, tex_dir, filename, srgb):
    key = (filename, bool(srgb))
    if key in cache:
        return cache[key]
    full = os.path.join(tex_dir, filename)
    if not os.path.isfile(full):
        return None
    img = bpy.data.images.load(full, check_existing=True)
    img.colorspace_settings.name = "sRGB" if srgb else "Non-Color"
    # Keep raw R, G, B, A channels un-premultiplied for PoE packed maps.
    img.alpha_mode = "CHANNEL_PACKED"
    cache[key] = img
    return img


def uniform_numbers(spec, idx, default):
    if idx < len(spec["uniforms"]):
        u = spec["uniforms"][idx]
        if u["kind"] == "numbers":
            vals = list(u["values"])
            if u.get("srgb"):
                vals = [srgb_to_linear(v) if i < 3 else v for i, v in enumerate(vals)]
            return vals
    return list(default)


def uniform_bool(spec, idx, default=False):
    if idx < len(spec["uniforms"]):
        u = spec["uniforms"][idx]
        if u["kind"] == "bool":
            return bool(u["value"])
        if u["kind"] == "numbers" and u["values"]:
            return u["values"][0] != 0.0
    return default


def uniform_texture(spec):
    for u in spec["uniforms"]:
        if u["kind"] == "texture":
            return u.get("file"), u.get("srgb", False)
    return None, False


def uniform_spline(spec):
    for u in spec["uniforms"]:
        if u["kind"] == "spline":
            return u.get("stops", [[0.0, 0.0], [1.0, 1.0]])
    return [[0.0, 0.0], [1.0, 1.0]]


def uniform_colour_spline(spec):
    for u in spec["uniforms"]:
        if u["kind"] == "colour_spline":
            return u.get("stops", [[0.0, 0.0, 0.0, 0.0], [1.0, 1.0, 1.0, 1.0]])
    return [[0.0, 0.0, 0.0, 0.0], [1.0, 1.0, 1.0, 1.0]]


def apply_swizzle(nt, val_tuple, swizzle, loc):
    """val_tuple is (main_socket, optional_alpha_socket). Returns (socket, optional_alpha_socket)."""
    if not swizzle:
        return val_tuple
    main, alpha = val_tuple
    sw = swizzle.lower()
    if sw in ("rgba", "xyzw"):
        return (main, alpha)
    if sw in ("rgb", "xyz"):
        return (main, None)
    if sw in ("a", "w"):
        if alpha is not None:
            return (alpha, None)
        v = nt.nodes.new("ShaderNodeValue")
        v.outputs[0].default_value = 1.0
        v.location = loc
        return (v.outputs[0], None)

    is_scalar = main.type == "VALUE"
    sep = None
    def chan(ch):
        nonlocal sep
        if ch in ("a", "w"):
            if alpha is not None:
                return alpha
            v = nt.nodes.new("ShaderNodeValue")
            v.outputs[0].default_value = 1.0
            v.location = (loc[0] - 40, loc[1] - 40)
            return v.outputs[0]
        if is_scalar:
            return main
        if sep is None:
            sep = nt.nodes.new("ShaderNodeSeparateXYZ")
            sep.location = (loc[0] - 60, loc[1])
            nt.links.new(main, sep.inputs["Vector"])
        if ch in ("x", "r"):
            return sep.outputs["X"]
        if ch in ("y", "g"):
            return sep.outputs["Y"]
        return sep.outputs["Z"]

    if len(sw) == 1:
        return (chan(sw[0]), None)
    comb = nt.nodes.new("ShaderNodeCombineXYZ")
    comb.location = loc
    nt.links.new(chan(sw[0]), comb.inputs["X"])
    nt.links.new(chan(sw[1]), comb.inputs["Y"])
    if len(sw) >= 3:
        nt.links.new(chan(sw[2]), comb.inputs["Z"])
    out_alpha = chan(sw[3]) if len(sw) >= 4 else None
    return (comb.outputs["Vector"], out_alpha)


def make_fallback_group(kind, inputs, outputs):
    gname = f"PoE_Unsupported_{kind}"
    if gname in bpy.data.node_groups:
        return bpy.data.node_groups[gname]
    ng = bpy.data.node_groups.new(gname, "ShaderNodeTree")
    for p in inputs:
        stype = "NodeSocketVector" if p["ty"] in ("float2", "float3", "float4") else "NodeSocketFloat"
        add_socket(ng, p["name"], "INPUT", stype)
    for p in outputs:
        stype = "NodeSocketVector" if p["ty"] in ("float2", "float3", "float4") else "NodeSocketFloat"
        add_socket(ng, p["name"], "OUTPUT", stype)
    gi = ng.nodes.new("NodeGroupInput")
    go = ng.nodes.new("NodeGroupOutput")
    gi.location = (-200, 0)
    go.location = (200, 0)
    if gi.outputs and go.inputs:
        ng.links.new(gi.outputs[0], go.inputs[0])
    return ng


def build_layer_group(mat_name, layer_idx, layer, tex_dir, img_cache):
    gname = f"PoE_{mat_name}_{layer_idx}_{layer['name']}"
    if gname in bpy.data.node_groups:
        bpy.data.node_groups.remove(bpy.data.node_groups[gname])
    ng = bpy.data.node_groups.new(gname, "ShaderNodeTree")

    for sname, stype, default in STATE_SOCKETS:
        add_socket(ng, sname, "INPUT", stype, default)
        add_socket(ng, sname, "OUTPUT", stype, default)

    gi = ng.nodes.new("NodeGroupInput")
    go = ng.nodes.new("NodeGroupOutput")
    gi.location = (-1200, 0)
    go.location = (1200, 0)

    # Pass all state sockets straight through by default; extension-point writes override them.
    for sname, _, _ in STATE_SOCKETS:
        ng.links.new(gi.outputs[sname], go.inputs[sname])

    # Pre-resolve texture and spline resource nodes so sampler nodes can bind directly.
    tex_resources = {}
    spline_resources = {}
    colour_spline_resources = {}
    for n in layer["nodes"]:
        if n["kind"] == "InputTexture":
            tex_resources[n["key"]] = uniform_texture(n)
        elif n["kind"] == "SplineGrayscale":
            spline_resources[n["key"]] = uniform_spline(n)
        elif n["kind"] == "SplineColour":
            colour_spline_resources[n["key"]] = uniform_colour_spline(n)

    # Follow DummyTex chains for texture lookup.
    links_by_dst = {}
    for l in layer["links"]:
        links_by_dst.setdefault((l["dst_key"], l["dst_var"]), l)

    def resolve_tex_link(dst_key, dst_var):
        cur = (dst_key, dst_var)
        seen = set()
        while cur not in seen:
            seen.add(cur)
            lnk = links_by_dst.get(cur)
            if not lnk:
                return None, False
            sk = lnk["src_key"]
            if sk in tex_resources:
                return tex_resources[sk]
            cur = (sk, "in_value")
        return None, False

    def resolve_spline_link(dst_key, dst_var):
        lnk = links_by_dst.get((dst_key, dst_var))
        if lnk and lnk["src_key"] in spline_resources:
            return spline_resources[lnk["src_key"]]
        return [[0.0, 0.0], [1.0, 1.0]]

    def resolve_colour_spline_link(dst_key, dst_var):
        lnk = links_by_dst.get((dst_key, dst_var))
        if lnk and lnk["src_key"] in colour_spline_resources:
            return colour_spline_resources[lnk["src_key"]]
        return [[0.0, 0.0, 0.0, 0.0], [1.0, 1.0, 1.0, 1.0]]

    # Build visual frames from GGG's <Group> boxes.
    for fr in layer.get("frames", []):
        f = ng.nodes.new("NodeFrame")
        f.label = fr["label"]
        f.location = (fr["position"][0] * 1.4, -fr["position"][1] * 1.4)

    # Map node_key -> (outputs_dict, inputs_dict)
    # Each output entry is (main_socket, opt_alpha_socket); each input entry is (main_in_socket, opt_alpha_in_socket).
    node_outs = {}
    node_ins = {}

    def make_val(v, loc, label=None):
        n = ng.nodes.new("ShaderNodeValue")
        n.outputs[0].default_value = float(v)
        n.location = loc
        if label:
            n.label = label
        return n

    def make_vec(vals, loc, label=None):
        n = ng.nodes.new("ShaderNodeCombineXYZ")
        n.inputs["X"].default_value = float(vals[0]) if len(vals) > 0 else 0.0
        n.inputs["Y"].default_value = float(vals[1]) if len(vals) > 1 else 0.0
        n.inputs["Z"].default_value = float(vals[2]) if len(vals) > 2 else 0.0
        n.location = loc
        if label:
            n.label = label
        return n

    geom_node = None
    def get_geom():
        nonlocal geom_node
        if geom_node is None:
            geom_node = ng.nodes.new("ShaderNodeNewGeometry")
            geom_node.location = (-1200, -520)
        return geom_node

    for n in layer["nodes"]:
        key = n["key"]
        kind = n["kind"]
        cat = n["category"]
        loc = (n["position"][0] * 1.4, -n["position"][1] * 1.4)
        label = n.get("custom_name") or kind

        if cat == "ext_in":
            ext = kind[len("Input"):]
            if ext in EXT_MAP:
                s_main, s_alpha = EXT_MAP[ext]
                out_pair = (gi.outputs[s_main], gi.outputs[s_alpha] if s_alpha else None)
            elif ext in ("WorldPos", "VertexPosition"):
                out_pair = (get_geom().outputs["Position"], None)
            elif ext in ("WorldNormal", "VertexNormal"):
                out_pair = (get_geom().outputs["Normal"], None)
            elif ext == "VertexColor":
                vc = ng.nodes.new("ShaderNodeVertexColor")
                vc.location = loc
                out_pair = (vc.outputs["Color"], vc.outputs["Alpha"])
            elif ext == "VertexUV2":
                uv2 = ng.nodes.new("ShaderNodeUVMap")
                uv2.location = loc
                out_pair = (uv2.outputs["UV"], None)
            else:
                v = make_val(0.0, loc, kind)
                out_pair = (v.outputs[0], None)
            node_outs[key] = {"*": out_pair}
            node_ins[key] = {}
            continue

        if cat == "ext_out":
            if kind in EXT_MAP:
                s_main, s_alpha = EXT_MAP[kind]
                node_ins[key] = {"*": (go.inputs[s_main], go.inputs[s_alpha] if s_alpha else None)}
            else:
                rr = ng.nodes.new("NodeReroute")
                rr.location = loc
                rr.label = kind
                node_ins[key] = {"*": ((rr, 0), None)}
            node_outs[key] = {}
            continue

        if kind in ("ConstantFloat", "ConstantPixel", "ConstantUInt", "ConstantInt"):
            vals = uniform_numbers(n, 0, [0.0])
            vn = make_val(vals[0], loc, label)
            node_outs[key] = {"output": (vn.outputs[0], None), "*": (vn.outputs[0], None)}
            node_ins[key] = {}
        elif kind in ("ConstantBool", "ConstantPixelBool"):
            b = 1.0 if uniform_bool(n, 0, False) else 0.0
            vn = make_val(b, loc, label)
            node_outs[key] = {"output": (vn.outputs[0], None), "*": (vn.outputs[0], None)}
            node_ins[key] = {}
        elif kind in ("ConstantFloat2", "ConstantPixel2"):
            vals = uniform_numbers(n, 0, [0.0, 0.0])
            vn = make_vec([vals[0], vals[1], 0.0], loc, label)
            node_outs[key] = {"output": (vn.outputs["Vector"], None), "*": (vn.outputs["Vector"], None)}
            node_ins[key] = {}
        elif kind in ("ConstantFloat3", "ConstantPixel3"):
            vals = uniform_numbers(n, 0, [0.0, 0.0, 0.0])
            vn = make_vec(vals, loc, label)
            node_outs[key] = {"output": (vn.outputs["Vector"], None), "*": (vn.outputs["Vector"], None)}
            node_ins[key] = {}
        elif kind in ("ConstantFloat4", "ConstantPixel4"):
            vals = uniform_numbers(n, 0, [0.0, 0.0, 0.0, 1.0])
            vn = make_vec(vals[:3], loc, label)
            va = make_val(vals[3] if len(vals) > 3 else 1.0, (loc[0], loc[1] - 120), f"{label}.a")
            node_outs[key] = {"output": (vn.outputs["Vector"], va.outputs[0]), "*": (vn.outputs["Vector"], va.outputs[0])}
            node_ins[key] = {}
        elif kind in ("Zero", "ZeroUInt"):
            vn = make_val(0.0, loc, "0")
            node_outs[key] = {"*": (vn.outputs[0], None)}
            node_ins[key] = {}
        elif kind in ("One", "OneUInt"):
            vn = make_val(1.0, loc, "1")
            node_outs[key] = {"*": (vn.outputs[0], None)}
            node_ins[key] = {}
        elif kind == "Half":
            vn = make_val(0.5, loc, "0.5")
            node_outs[key] = {"*": (vn.outputs[0], None)}
            node_ins[key] = {}
        elif kind in ("Two", "TwoUInt"):
            vn = make_val(2.0, loc, "2")
            node_outs[key] = {"*": (vn.outputs[0], None)}
            node_ins[key] = {}
        elif kind in ("Dummy", "Dummy2", "Dummy3", "Dummy4"):
            r1 = ng.nodes.new("NodeReroute")
            r1.location = loc
            if kind == "Dummy4":
                r2 = ng.nodes.new("NodeReroute")
                r2.location = (loc[0], loc[1] - 30)
                node_ins[key] = {"in_value": ((r1, 0), (r2, 0)), "*": ((r1, 0), (r2, 0))}
                node_outs[key] = {"out_value": ((r1, 0), (r2, 0)), "*": ((r1, 0), (r2, 0))}
            else:
                node_ins[key] = {"in_value": ((r1, 0), None), "*": ((r1, 0), None)}
                node_outs[key] = {"out_value": ((r1, 0), None), "*": ((r1, 0), None)}
        elif kind in ("InputTexture", "DummyTex", "SplineGrayscale", "SplineColour",
                      "OutputBentNormal", "OutputBentNormalShadowSharpness",
                      "UseBentNormalContactShadows", "UseBentNormalSpecularOcclusion"):
            node_ins[key] = {}
            node_outs[key] = {}
        elif kind in ("SampleInputTexture", "SampleInputTextureLod", "SampleTexture", "SampleInputTriplanar"):
            tn = ng.nodes.new("ShaderNodeTexImage")
            tn.location = loc
            tn.label = label
            if kind == "SampleTexture":
                tfile, tsrgb = uniform_texture(n)
            else:
                tfile, tsrgb = resolve_tex_link(key, "in_texture")
            if tfile:
                img = load_image_cached(img_cache, tex_dir, tfile, tsrgb)
                if img:
                    tn.image = img
            if kind == "SampleInputTriplanar":
                tn.projection = "BOX"
                tn.projection_blend = 0.2
            sep = ng.nodes.new("ShaderNodeSeparateColor")
            sep.location = (loc[0] + 280, loc[1])
            ng.links.new(tn.outputs["Color"], sep.inputs["Color"])
            node_ins[key] = {"uv": (tn.inputs["Vector"], None)}
            node_outs[key] = {
                "color": (tn.outputs["Color"], tn.outputs["Alpha"]),
                "rgba": (tn.outputs["Color"], tn.outputs["Alpha"]),
                "r": (sep.outputs["Red"], None),
                "g": (sep.outputs["Green"], None),
                "b": (sep.outputs["Blue"], None),
                "a": (tn.outputs["Alpha"], None),
                "*": (tn.outputs["Color"], tn.outputs["Alpha"]),
            }
        elif kind in ("Add", "Subtract", "SubtractUInt", "Multiply", "Divide", "Power", "Min", "Max", "GreaterThan", "GreaterThanUInt", "LessThan", "EqualsUInt", "EqualsFloat", "Or"):
            op_map = {
                "Add": "ADD", "Subtract": "SUBTRACT", "SubtractUInt": "SUBTRACT", "Multiply": "MULTIPLY",
                "Divide": "DIVIDE", "Power": "POWER", "Min": "MINIMUM", "Max": "MAXIMUM",
                "GreaterThan": "GREATER_THAN", "GreaterThanUInt": "GREATER_THAN", "LessThan": "LESS_THAN",
                "EqualsUInt": "COMPARE", "EqualsFloat": "COMPARE", "Or": "MAXIMUM",
            }
            m = ng.nodes.new("ShaderNodeMath")
            m.operation = op_map[kind]
            if kind in ("EqualsUInt", "EqualsFloat"):
                m.inputs[2].default_value = 0.001
            m.location = loc
            m.label = label
            in0, in1 = ("base", "exp") if kind == "Power" else ("a", "b")
            node_ins[key] = {in0: (m.inputs[0], None), in1: (m.inputs[1], None)}
            node_outs[key] = {"output": (m.outputs[0], None), "*": (m.outputs[0], None)}
        elif kind in ("AddConst", "SubtractConst", "MultiplyConst", "DivideConst"):
            op_map = {"AddConst": "ADD", "SubtractConst": "SUBTRACT", "MultiplyConst": "MULTIPLY", "DivideConst": "DIVIDE"}
            m = ng.nodes.new("ShaderNodeMath")
            m.operation = op_map[kind]
            m.inputs[1].default_value = uniform_numbers(n, 0, [1.0 if "Multiply" in kind or "Divide" in kind else 0.0])[0]
            m.location = loc
            m.label = label
            node_ins[key] = {"a": (m.inputs[0], None), "*": (m.inputs[0], None)}
            node_outs[key] = {"output": (m.outputs[0], None), "*": (m.outputs[0], None)}
        elif kind == "OneMinus":
            m = ng.nodes.new("ShaderNodeMath")
            m.operation = "SUBTRACT"
            m.inputs[0].default_value = 1.0
            m.location = loc
            node_ins[key] = {"input": (m.inputs[1], None), "*": (m.inputs[1], None)}
            node_outs[key] = {"output": (m.outputs[0], None), "*": (m.outputs[0], None)}
        elif kind == "OneMinus3":
            m = ng.nodes.new("ShaderNodeVectorMath")
            m.operation = "SUBTRACT"
            m.inputs[0].default_value = (1.0, 1.0, 1.0)
            m.location = loc
            node_ins[key] = {"input": (m.inputs[1], None), "*": (m.inputs[1], None)}
            node_outs[key] = {"output": (m.outputs["Vector"], None), "*": (m.outputs["Vector"], None)}
        elif kind == "Saturate":
            c = ng.nodes.new("ShaderNodeClamp")
            c.location = loc
            node_ins[key] = {"input": (c.inputs["Value"], None), "*": (c.inputs["Value"], None)}
            node_outs[key] = {"output": (c.outputs["Result"], None), "*": (c.outputs["Result"], None)}
        elif kind == "Clamp":
            c = ng.nodes.new("ShaderNodeClamp")
            c.location = loc
            node_ins[key] = {
                "value": (c.inputs["Value"], None), "input": (c.inputs["Value"], None),
                "min": (c.inputs["Min"], None), "max": (c.inputs["Max"], None),
            }
            node_outs[key] = {"output": (c.outputs["Result"], None), "*": (c.outputs["Result"], None)}
        elif kind in ("Saturate2", "Saturate3", "Saturate4"):
            lo = ng.nodes.new("ShaderNodeVectorMath")
            lo.operation = "MAXIMUM"
            lo.inputs[1].default_value = (0.0, 0.0, 0.0)
            lo.location = loc
            hi = ng.nodes.new("ShaderNodeVectorMath")
            hi.operation = "MINIMUM"
            hi.inputs[1].default_value = (1.0, 1.0, 1.0)
            hi.location = (loc[0] + 150, loc[1])
            ng.links.new(lo.outputs["Vector"], hi.inputs[0])
            node_ins[key] = {"input": (lo.inputs[0], None), "*": (lo.inputs[0], None)}
            node_outs[key] = {"output": (hi.outputs["Vector"], None), "*": (hi.outputs["Vector"], None)}
        elif kind in ("Sqrt", "Abs", "Sin", "Cos", "Floor", "Ceil", "Frac"):
            op_map = {"Sqrt": "SQRT", "Abs": "ABSOLUTE", "Sin": "SINE", "Cos": "COSINE", "Floor": "FLOOR", "Ceil": "CEIL", "Frac": "FRACT"}
            m = ng.nodes.new("ShaderNodeMath")
            m.operation = op_map[kind]
            m.location = loc
            node_ins[key] = {"input": (m.inputs[0], None), "a": (m.inputs[0], None), "*": (m.inputs[0], None)}
            node_outs[key] = {"output": (m.outputs[0], None), "*": (m.outputs[0], None)}
        elif kind == "Negate":
            m = ng.nodes.new("ShaderNodeMath")
            m.operation = "MULTIPLY"
            m.inputs[1].default_value = -1.0
            m.location = loc
            node_ins[key] = {"input": (m.inputs[0], None), "*": (m.inputs[0], None)}
            node_outs[key] = {"output": (m.outputs[0], None), "*": (m.outputs[0], None)}
        elif kind == "Negate3":
            m = ng.nodes.new("ShaderNodeVectorMath")
            m.operation = "SCALE"
            m.inputs["Scale"].default_value = -1.0
            m.location = loc
            node_ins[key] = {"input": (m.inputs[0], None), "*": (m.inputs[0], None)}
            node_outs[key] = {"output": (m.outputs["Vector"], None), "*": (m.outputs["Vector"], None)}
        elif kind in ("Add2", "Add3", "Add4", "Subtract2", "Subtract3", "Subtract4",
                      "Multiply2", "Multiply3", "Multiply4", "Divide2", "Divide3",
                      "Min2", "Min3", "Max2", "Max3", "Cross"):
            op_map = {
                "Add2": "ADD", "Add3": "ADD", "Add4": "ADD",
                "Subtract2": "SUBTRACT", "Subtract3": "SUBTRACT", "Subtract4": "SUBTRACT",
                "Multiply2": "MULTIPLY", "Multiply3": "MULTIPLY", "Multiply4": "MULTIPLY",
                "Divide2": "DIVIDE", "Divide3": "DIVIDE",
                "Min2": "MINIMUM", "Min3": "MINIMUM", "Max2": "MAXIMUM", "Max3": "MAXIMUM",
                "Cross": "CROSS_PRODUCT",
            }
            vm = ng.nodes.new("ShaderNodeVectorMath")
            vm.operation = op_map[kind]
            vm.location = loc
            vm.label = label
            if kind in ("Add4", "Subtract4", "Multiply4"):
                am = ng.nodes.new("ShaderNodeMath")
                am.operation = op_map[kind]
                am.location = (loc[0], loc[1] - 140)
                node_ins[key] = {"a": (vm.inputs[0], am.inputs[0]), "b": (vm.inputs[1], am.inputs[1])}
                node_outs[key] = {"output": (vm.outputs["Vector"], am.outputs[0]), "*": (vm.outputs["Vector"], am.outputs[0])}
            else:
                node_ins[key] = {"a": (vm.inputs[0], None), "b": (vm.inputs[1], None)}
                node_outs[key] = {"output": (vm.outputs["Vector"], None), "*": (vm.outputs["Vector"], None)}
        elif kind in ("AddConst2", "AddConst3"):
            v = uniform_numbers(n, 0, [0.0])[0]
            vm = ng.nodes.new("ShaderNodeVectorMath")
            vm.operation = "ADD"
            vm.inputs[1].default_value = (v, v, v if kind == "AddConst3" else 0.0)
            vm.location = loc
            vm.label = label
            node_ins[key] = {"a": (vm.inputs[0], None), "*": (vm.inputs[0], None)}
            node_outs[key] = {"output": (vm.outputs["Vector"], None), "*": (vm.outputs["Vector"], None)}
        elif kind in ("MultiplyConst2", "MultiplyConst3"):
            v = uniform_numbers(n, 0, [1.0])[0]
            vm = ng.nodes.new("ShaderNodeVectorMath")
            vm.operation = "SCALE"
            vm.inputs["Scale"].default_value = v
            vm.location = loc
            vm.label = label
            node_ins[key] = {"a": (vm.inputs[0], None), "*": (vm.inputs[0], None)}
            node_outs[key] = {"output": (vm.outputs["Vector"], None), "*": (vm.outputs["Vector"], None)}
        elif kind in ("Normalize2", "Normalize3", "Abs3", "Frac2", "Frac3"):
            op_map = {"Normalize2": "NORMALIZE", "Normalize3": "NORMALIZE", "Abs3": "ABSOLUTE", "Frac2": "FRACTION", "Frac3": "FRACTION"}
            vm = ng.nodes.new("ShaderNodeVectorMath")
            vm.operation = op_map[kind]
            vm.location = loc
            node_ins[key] = {"input": (vm.inputs[0], None), "*": (vm.inputs[0], None)}
            node_outs[key] = {"output": (vm.outputs["Vector"], None), "*": (vm.outputs["Vector"], None)}
        elif kind in ("Dot2", "Dot3", "Length2", "Length3"):
            op_map = {"Dot2": "DOT_PRODUCT", "Dot3": "DOT_PRODUCT", "Length2": "LENGTH", "Length3": "LENGTH"}
            vm = ng.nodes.new("ShaderNodeVectorMath")
            vm.operation = op_map[kind]
            vm.location = loc
            node_ins[key] = {"a": (vm.inputs[0], None), "b": (vm.inputs[1], None), "input": (vm.inputs[0], None)}
            node_outs[key] = {"output": (vm.outputs["Value"], None), "*": (vm.outputs["Value"], None)}
        elif kind in ("Lerp", "SelectFloat"):
            mx = ng.nodes.new("ShaderNodeMix")
            mx.data_type = "FLOAT"
            mx.clamp_factor = True
            mx.location = loc
            mx.label = label
            fac_s, a_s, b_s, out_s = mix_sockets(mx)
            fac_key = "condition" if kind.startswith("Select") else "alpha"
            node_ins[key] = {"a": (a_s, None), "b": (b_s, None), fac_key: (fac_s, None)}
            node_outs[key] = {"output": (out_s, None), "*": (out_s, None)}
        elif kind in ("Lerp2", "Lerp3", "Lerp4", "SelectFloat2", "SelectFloat3", "SelectFloat4"):
            mx = ng.nodes.new("ShaderNodeMix")
            mx.data_type = "VECTOR"
            mx.clamp_factor = True
            mx.location = loc
            mx.label = label
            fac_s, a_s, b_s, out_s = mix_sockets(mx)
            fac_key = "condition" if kind.startswith("Select") else "alpha"
            if kind.endswith("4"):
                ma = ng.nodes.new("ShaderNodeMix")
                ma.data_type = "FLOAT"
                ma.clamp_factor = True
                ma.location = (loc[0], loc[1] - 180)
                afac_s, aa_s, ab_s, aout_s = mix_sockets(ma)
                node_ins[key] = {
                    "a": (a_s, aa_s),
                    "b": (b_s, ab_s),
                    fac_key: (fac_s, afac_s),
                }
                node_outs[key] = {"output": (out_s, aout_s), "*": (out_s, aout_s)}
            else:
                node_ins[key] = {"a": (a_s, None), "b": (b_s, None), fac_key: (fac_s, None)}
                node_outs[key] = {"output": (out_s, None), "*": (out_s, None)}
        elif kind in ("FitRange", "FitRangeFromInput"):
            mr = ng.nodes.new("ShaderNodeMapRange")
            mr.clamp = False
            mr.location = loc
            mr.label = label
            if kind == "FitRange":
                mr.inputs["From Min"].default_value = uniform_numbers(n, 0, [0.0])[0]
                mr.inputs["From Max"].default_value = uniform_numbers(n, 1, [1.0])[0]
                mr.inputs["To Min"].default_value = uniform_numbers(n, 2, [0.0])[0]
                mr.inputs["To Max"].default_value = uniform_numbers(n, 3, [1.0])[0]
            node_ins[key] = {
                "value": (mr.inputs["Value"], None),
                "in_min": (mr.inputs["From Min"], None),
                "in_max": (mr.inputs["From Max"], None),
                "out_min": (mr.inputs["To Min"], None),
                "out_max": (mr.inputs["To Max"], None),
            }
            node_outs[key] = {"output": (mr.outputs["Result"], None), "*": (mr.outputs["Result"], None)}
        elif kind == "SmoothStep":
            gn = ng.nodes.new("ShaderNodeGroup")
            gn.node_tree = ensure_helper_smoothstep()
            gn.location = loc
            node_ins[key] = {
                "center": (gn.inputs["Center"], None),
                "steepness": (gn.inputs["Steepness"], None),
                "in_value": (gn.inputs["Value"], None),
            }
            node_outs[key] = {"out_value": (gn.outputs["Result"], None), "*": (gn.outputs["Result"], None)}
        elif kind == "NormalTexToTbn":
            gn = ng.nodes.new("ShaderNodeGroup")
            gn.node_tree = ensure_helper_normal_tex_to_tbn()
            gn.inputs["Scale"].default_value = uniform_numbers(n, 0, [1.0])[0]
            gn.location = loc
            gn.label = label
            node_ins[key] = {"x": (gn.inputs["X"], None), "y": (gn.inputs["Y"], None)}
            node_outs[key] = {"tbn_normal": (gn.outputs["TbnNormal"], None), "*": (gn.outputs["TbnNormal"], None)}
        elif kind == "RGBToTbn":
            m2 = ng.nodes.new("ShaderNodeVectorMath")
            m2.operation = "MULTIPLY_ADD"
            m2.inputs[1].default_value = (2.0, 2.0, 2.0)
            m2.inputs[2].default_value = (-1.0, -1.0, -1.0)
            m2.location = loc
            m2.label = label
            node_ins[key] = {"rgb": (m2.inputs[0], None), "input": (m2.inputs[0], None), "*": (m2.inputs[0], None)}
            node_outs[key] = {"tbn_normal": (m2.outputs["Vector"], None), "output": (m2.outputs["Vector"], None), "*": (m2.outputs["Vector"], None)}
        elif kind == "CombineTbnNormals":
            gn = ng.nodes.new("ShaderNodeGroup")
            gn.node_tree = ensure_helper_combine_tbn()
            gn.inputs["Scale1"].default_value = uniform_numbers(n, 0, [1.0])[0]
            gn.inputs["Scale2"].default_value = uniform_numbers(n, 1, [1.0])[0]
            gn.location = loc
            gn.label = label
            node_ins[key] = {"tbn_normal1": (gn.inputs["N1"], None), "tbn_normal2": (gn.inputs["N2"], None)}
            node_outs[key] = {"tbn_normal": (gn.outputs["TbnNormal"], None), "*": (gn.outputs["TbnNormal"], None)}
        elif kind == "Transform":
            rr = ng.nodes.new("NodeReroute")
            rr.location = loc
            rr.label = "Transform"
            node_ins[key] = {"input": ((rr, 0), None)}
            node_outs[key] = {"output": ((rr, 0), None), "*": ((rr, 0), None)}
        elif kind in ("Float2ToCoords", "Float3ToCoords", "Float4ToCoords"):
            sep = ng.nodes.new("ShaderNodeSeparateXYZ")
            sep.location = loc
            if kind == "Float4ToCoords":
                ra = ng.nodes.new("NodeReroute")
                ra.location = (loc[0], loc[1] - 120)
                node_ins[key] = {"input": (sep.inputs["Vector"], (ra, 0))}
                node_outs[key] = {"x": (sep.outputs["X"], None), "y": (sep.outputs["Y"], None), "z": (sep.outputs["Z"], None), "w": ((ra, 0), None)}
            else:
                node_ins[key] = {"input": (sep.inputs["Vector"], None)}
                node_outs[key] = {"x": (sep.outputs["X"], None), "y": (sep.outputs["Y"], None), "z": (sep.outputs["Z"], None)}
        elif kind in ("CoordsToFloat2", "CoordsToFloat3", "CoordsToFloat4"):
            comb = ng.nodes.new("ShaderNodeCombineXYZ")
            comb.location = loc
            if kind == "CoordsToFloat4":
                ra = ng.nodes.new("NodeReroute")
                ra.location = (loc[0], loc[1] - 120)
                node_ins[key] = {"x": (comb.inputs["X"], None), "y": (comb.inputs["Y"], None), "z": (comb.inputs["Z"], None), "w": ((ra, 0), None)}
                node_outs[key] = {"output": (comb.outputs["Vector"], (ra, 0)), "*": (comb.outputs["Vector"], (ra, 0))}
            else:
                node_ins[key] = {"x": (comb.inputs["X"], None), "y": (comb.inputs["Y"], None), "z": (comb.inputs["Z"], None)}
                node_outs[key] = {"output": (comb.outputs["Vector"], None), "*": (comb.outputs["Vector"], None)}
        elif kind == "Luminance":
            bw = ng.nodes.new("ShaderNodeRGBToBW")
            bw.location = loc
            node_ins[key] = {"input": (bw.inputs["Color"], None), "*": (bw.inputs["Color"], None)}
            node_outs[key] = {"lum": (bw.outputs["Val"], None), "*": (bw.outputs["Val"], None)}
        elif kind in ("RemapHue", "RemapHueInput"):
            hsv = ng.nodes.new("ShaderNodeHueSaturation")
            hsv.location = loc
            hsv.label = label
            if kind == "RemapHue":
                hsv.inputs["Hue"].default_value = 0.5 + uniform_numbers(n, 0, [0.0])[0]
                hsv.inputs["Saturation"].default_value = uniform_numbers(n, 1, [1.0])[0]
                hsv.inputs["Value"].default_value = uniform_numbers(n, 2, [1.0])[0]
            node_ins[key] = {
                "color_map": (hsv.inputs["Color"], None),
                "hue": (hsv.inputs["Hue"], None),
                "saturation": (hsv.inputs["Saturation"], None),
                "brightness": (hsv.inputs["Value"], None),
            }
            node_outs[key] = {"output": (hsv.outputs["Color"], None), "*": (hsv.outputs["Color"], None)}
        elif kind == "Time":
            t = make_val(0.0, loc, "PoE Time")
            drv = t.outputs[0].driver_add("default_value").driver
            drv.expression = "frame / 30.0"
            node_outs[key] = {"output": (t.outputs[0], None), "*": (t.outputs[0], None)}
            node_ins[key] = {}
        elif kind == "SampleSplineGrayscale":
            ramp = ng.nodes.new("ShaderNodeValToRGB")
            ramp.location = loc
            ramp.label = label
            stops = resolve_spline_link(key, "track")
            cr = ramp.color_ramp
            while len(cr.elements) > 2:
                cr.elements.remove(cr.elements[-1])
            for idx, (pos, val) in enumerate(stops):
                el = cr.elements[idx] if idx < len(cr.elements) else cr.elements.new(pos)
                el.position = max(0.0, min(1.0, pos))
                v = max(0.0, min(1.0, val))
                el.color = (v, v, v, 1.0)
            node_ins[key] = {"time": (ramp.inputs["Fac"], None)}
            node_outs[key] = {"output": (ramp.outputs["Color"], None), "*": (ramp.outputs["Color"], None)}
        elif kind == "SampleSplineColour":
            ramp = ng.nodes.new("ShaderNodeValToRGB")
            ramp.location = loc
            ramp.label = label
            stops = resolve_colour_spline_link(key, "track")
            cr = ramp.color_ramp
            while len(cr.elements) > 2:
                cr.elements.remove(cr.elements[-1])
            for idx, st in enumerate(stops):
                pos, r_v, g_v, b_v = st[0], st[1], st[2], st[3]
                el = cr.elements[idx] if idx < len(cr.elements) else cr.elements.new(pos)
                el.position = max(0.0, min(1.0, pos))
                el.color = (max(0.0, r_v), max(0.0, g_v), max(0.0, b_v), 1.0)
            node_ins[key] = {"time": (ramp.inputs["Fac"], None)}
            node_outs[key] = {"output": (ramp.outputs["Color"], None), "*": (ramp.outputs["Color"], None)}
        elif kind in ("SelectChannel", "SelectChannel3"):
            sep = ng.nodes.new("ShaderNodeSeparateXYZ")
            sep.location = (loc[0] - 80, loc[1])
            ra = ng.nodes.new("NodeReroute")
            ra.location = (loc[0] - 80, loc[1] - 120)
            ch_idx = int(round(uniform_numbers(n, 0, [0.0])[0]))
            chosen = [sep.outputs["X"], sep.outputs["Y"], sep.outputs["Z"], (ra, 0)][max(0, min(3, ch_idx))]
            node_ins[key] = {"input": (sep.inputs["Vector"], (ra, 0)), "*": (sep.inputs["Vector"], (ra, 0))}
            node_outs[key] = {"output": (chosen, None), "*": (chosen, None)}
        elif kind == "MultiplyIndirectLight":
            rr = ng.nodes.new("NodeReroute")
            rr.location = loc
            rr.label = label
            node_ins[key] = {"in_albedo": ((rr, 0), None), "*": ((rr, 0), None)}
            node_outs[key] = {"out_albedo": ((rr, 0), None), "*": ((rr, 0), None)}
        elif kind == "Hash33Stable":
            wn = ng.nodes.new("ShaderNodeTexWhiteNoise")
            wn.noise_dimensions = "3D"
            wn.location = loc
            node_ins[key] = {"pos": (wn.inputs["Vector"], None)}
            node_outs[key] = {"noise": (wn.outputs["Color"], None), "*": (wn.outputs["Color"], None)}
        elif kind == "RandomSeed":
            oi = ng.nodes.new("ShaderNodeObjectInfo")
            oi.location = loc
            node_ins[key] = {}
            node_outs[key] = {"output": (oi.outputs["Random"], None), "*": (oi.outputs["Random"], None)}
        elif kind == "Power3":
            sep = ng.nodes.new("ShaderNodeSeparateXYZ")
            sep.location = (loc[0] - 80, loc[1])
            comb = ng.nodes.new("ShaderNodeCombineXYZ")
            comb.location = (loc[0] + 180, loc[1])
            exps = []
            for idx, ch in enumerate(("X", "Y", "Z")):
                pm = ng.nodes.new("ShaderNodeMath")
                pm.operation = "POWER"
                pm.location = (loc[0] + 50, loc[1] + (1 - idx) * 80)
                ng.links.new(sep.outputs[ch], pm.inputs[0])
                ng.links.new(pm.outputs[0], comb.inputs[ch])
                exps.append(pm.inputs[1])
            rr_e = ng.nodes.new("NodeReroute")
            rr_e.location = (loc[0] - 40, loc[1] - 140)
            for e_in in exps:
                ng.links.new(rr_e.outputs[0], e_in)
            node_ins[key] = {"base": (sep.inputs["Vector"], None), "exp": ((rr_e, 0), None)}
            node_outs[key] = {"output": (comb.outputs["Vector"], None), "*": (comb.outputs["Vector"], None)}
        else:
            fg = ng.nodes.new("ShaderNodeGroup")
            fg.node_tree = make_fallback_group(kind, n.get("inputs", []), n.get("outputs", []))
            fg.location = loc
            fg.label = f"[PoE] {label}"
            fg.use_custom_color = True
            fg.color = (0.55, 0.32, 0.12)
            ins_d = {inp.name: (inp, None) for inp in fg.inputs}
            outs_d = {out.name: (out, None) for out in fg.outputs}
            if fg.inputs:
                ins_d["*"] = (fg.inputs[0], None)
            if fg.outputs:
                outs_d["*"] = (fg.outputs[0], None)
            node_ins[key] = ins_d
            node_outs[key] = outs_d

    def resolve_out(ref):
        return ref[0].outputs[ref[1]] if isinstance(ref, tuple) else ref

    def resolve_in(ref):
        return ref[0].inputs[ref[1]] if isinstance(ref, tuple) else ref

    def replace_if_go(dst_sock):
        if dst_sock.node == go:
            for existing in list(dst_sock.links):
                ng.links.remove(existing)

    # Lazy CombineXYZ nodes for component-wise dst_swizzle writes (e.g. .x / .y / .z / .xy).
    dst_combiners = {}

    def get_dst_combiner(dst_key, dst_var, dst_sock, hint_loc):
        ck = (dst_key, dst_var)
        if ck not in dst_combiners:
            comb = ng.nodes.new("ShaderNodeCombineXYZ")
            comb.location = (hint_loc[0] + 100, hint_loc[1])
            replace_if_go(dst_sock)
            ng.links.new(comb.outputs["Vector"], dst_sock)
            dst_combiners[ck] = comb
        return dst_combiners[ck]

    # Wire every graph link (including src/dst channel swizzles); resolve NodeReroute sockets live.
    for idx, lnk in enumerate(layer["links"]):
        src_map = node_outs.get(lnk["src_key"])
        dst_map = node_ins.get(lnk["dst_key"])
        if not src_map or not dst_map:
            continue
        src_ref = src_map.get(lnk["src_var"]) or src_map.get("*")
        dst_ref = dst_map.get(lnk["dst_var"]) or dst_map.get("*")
        if not src_ref or not dst_ref:
            continue
        src_main = resolve_out(src_ref[0])
        src_alpha = resolve_out(src_ref[1])
        d_main = resolve_in(dst_ref[0])
        d_alpha = resolve_in(dst_ref[1])
        if src_main is None or d_main is None:
            continue
        src_node = src_main.node
        sw_loc = (src_node.location[0] + 120, src_node.location[1] - 20) if src_node is not None else (0.0, 0.0)
        s_main, s_alpha = apply_swizzle(ng, (src_main, src_alpha), lnk.get("src_swizzle"), sw_loc)
        dsw = (lnk.get("dst_swizzle") or "").lower()

        if dsw in ("w", "a"):
            if d_alpha is not None:
                replace_if_go(d_alpha)
                ng.links.new(s_main, d_alpha)
        elif dsw in ("xyz", "rgb"):
            replace_if_go(d_main)
            ng.links.new(s_main, d_main)
        elif dsw and dsw not in ("xyzw", "rgba"):
            # Component-wise write into a vector input (e.g. Dummy3.x + .y + .z or Dummy4.xy + .z + .w).
            comb = get_dst_combiner(lnk["dst_key"], lnk["dst_var"], d_main, sw_loc)
            axis_map = {"x": "X", "r": "X", "y": "Y", "g": "Y", "z": "Z", "b": "Z"}
            if len(dsw) == 1:
                if dsw in axis_map:
                    ng.links.new(s_main, comb.inputs[axis_map[dsw]])
            else:
                sep = None
                for ci, ch in enumerate(dsw):
                    if ch in ("w", "a"):
                        if d_alpha is not None:
                            replace_if_go(d_alpha)
                            ng.links.new(s_alpha if s_alpha is not None else s_main, d_alpha)
                        continue
                    if ch not in axis_map:
                        continue
                    if s_main.type == "VALUE":
                        ng.links.new(s_main, comb.inputs[axis_map[ch]])
                    else:
                        if sep is None:
                            sep = ng.nodes.new("ShaderNodeSeparateXYZ")
                            sep.location = (sw_loc[0] + 40, sw_loc[1] - 40)
                            ng.links.new(s_main, sep.inputs["Vector"])
                        ng.links.new(sep.outputs[("X", "Y", "Z")[min(ci, 2)]], comb.inputs[axis_map[ch]])
        else:
            replace_if_go(d_main)
            ng.links.new(s_main, d_main)
            if d_alpha is not None and s_alpha is not None:
                replace_if_go(d_alpha)
                ng.links.new(s_alpha, d_alpha)

    return ng


def rebuild_material(mat, spec, tex_dir, img_cache):
    if mat.node_tree is None and hasattr(mat, "use_nodes"):
        mat.use_nodes = True
    nt = mat.node_tree
    nt.nodes.clear()

    out_node = nt.nodes.new("ShaderNodeOutputMaterial")
    out_node.location = (1200, 0)

    bsdf = nt.nodes.new("ShaderNodeBsdfPrincipled")
    bsdf.location = (860, 0)
    nt.links.new(bsdf.outputs["BSDF"], out_node.inputs["Surface"])

    bridge = nt.nodes.new("ShaderNodeGroup")
    bridge.node_tree = ensure_helper_specgloss_bridge()
    bridge.location = (520, 0)

    tc = nt.nodes.new("ShaderNodeTexCoord")
    tc.location = (-800, -240)

    prev_group = None
    for idx, layer in enumerate(spec["layers"]):
        lg = nt.nodes.new("ShaderNodeGroup")
        lg.node_tree = build_layer_group(spec["gltf_name"], idx, layer, tex_dir, img_cache)
        lg.label = layer["name"]
        lg.location = (-460 + idx * 320, 0)
        if prev_group is None:
            nt.links.new(tc.outputs["UV"], lg.inputs["UV"])
        else:
            for sname, _, _ in STATE_SOCKETS:
                nt.links.new(prev_group.outputs[sname], lg.inputs[sname])
        prev_group = lg

    if prev_group is not None:
        bridge.location = (prev_group.location[0] + 340, 0)
        bsdf.location = (bridge.location[0] + 320, 0)
        out_node.location = (bsdf.location[0] + 340, 0)
        nt.links.new(prev_group.outputs["Albedo"], bridge.inputs["Albedo"])
        nt.links.new(prev_group.outputs["Alpha"], bridge.inputs["Alpha"])
        nt.links.new(prev_group.outputs["TbnNormal"], bridge.inputs["TbnNormal"])
        nt.links.new(prev_group.outputs["Glossiness"], bridge.inputs["Glossiness"])
        nt.links.new(prev_group.outputs["SpecularColor"], bridge.inputs["SpecularColor"])
        nt.links.new(prev_group.outputs["EmissiveColor"], bridge.inputs["EmissiveColor"])

        nt.links.new(bridge.outputs["Base Color"], bsdf.inputs["Base Color"])
        nt.links.new(bridge.outputs["Metallic"], bsdf.inputs["Metallic"])
        nt.links.new(bridge.outputs["Roughness"], bsdf.inputs["Roughness"])
        nt.links.new(bridge.outputs["Normal"], bsdf.inputs["Normal"])
        nt.links.new(bridge.outputs["Emission Color"], bsdf.inputs["Emission Color"])
        if "Emission Strength" in bsdf.inputs:
            bsdf.inputs["Emission Strength"].default_value = 1.0
        if "Subsurface Weight" in bsdf.inputs:
            nt.links.new(prev_group.outputs["SubsurfaceTranslucency"], bsdf.inputs["Subsurface Weight"])

        if spec["alpha_mode"] == "MASK":
            cut = nt.nodes.new("ShaderNodeMath")
            cut.operation = "GREATER_THAN"
            cut.inputs[1].default_value = spec["alpha_cutoff"]
            cut.location = (bridge.location[0] + 160, -260)
            nt.links.new(bridge.outputs["Alpha"], cut.inputs[0])
            nt.links.new(cut.outputs[0], bsdf.inputs["Alpha"])
        elif spec["alpha_mode"] == "BLEND":
            nt.links.new(bridge.outputs["Alpha"], bsdf.inputs["Alpha"])

    mat.use_backface_culling = not spec["double_sided"]
    if hasattr(mat, "surface_render_method"):
        mat.surface_render_method = "BLENDED" if spec["alpha_mode"] == "BLEND" else "DITHERED"


def find_export_dir():
    model_file = POE_SHADER_DATA["model_file"]
    candidates = []
    # 1. CLI --python sets __file__ to the real path; Blender's Text Editor sets it to "/<text_name>".
    if "__file__" in globals() and __file__:
        candidates.append(os.path.dirname(os.path.abspath(__file__)))
    # 2. Active text datablock and any loaded bpy.data.texts with a disk filepath.
    space = getattr(bpy.context, "space_data", None)
    active_txt = getattr(space, "text", None)
    if active_txt and active_txt.filepath:
        candidates.append(os.path.dirname(bpy.path.abspath(active_txt.filepath)))
    script_name = os.path.basename(__file__) if ("__file__" in globals() and __file__) else ""
    for txt in bpy.data.texts:
        if txt.filepath and (not script_name or os.path.basename(txt.filepath) == script_name or txt.name == script_name):
            candidates.append(os.path.dirname(bpy.path.abspath(txt.filepath)))
    # 3. Original folder where GGPK Explorer wrote the files (works even for pasted text buffers).
    if POE_SHADER_DATA.get("export_dir"):
        candidates.append(POE_SHADER_DATA["export_dir"])
    for folder in candidates:
        if folder and os.path.isfile(os.path.join(folder, model_file)):
            return folder
    return candidates[0] if candidates else os.getcwd()


def run():
    script_dir = find_export_dir()
    model_path = os.path.join(script_dir, POE_SHADER_DATA["model_file"])
    tex_dir = os.path.join(script_dir, POE_SHADER_DATA["texture_dir"])

    if not os.path.isfile(model_path):
        raise FileNotFoundError(f"Model file not found beside script: {model_path}")

    existing_mats = set(bpy.data.materials.keys())
    bpy.ops.import_scene.gltf(filepath=model_path)
    new_mats = {m.name: m for m in bpy.data.materials if m.name not in existing_mats}

    img_cache = {}
    rebuilt = 0
    for spec in POE_SHADER_DATA["materials"]:
        mat = new_mats.get(spec["gltf_name"]) or bpy.data.materials.get(spec["gltf_name"])
        if mat is None:
            # Handle Blender's .001 suffix if a material of the same name already existed in the scene.
            for mname, m in new_mats.items():
                if mname.startswith(spec["gltf_name"] + "."):
                    mat = m
                    break
        if mat is not None:
            rebuild_material(mat, spec, tex_dir, img_cache)
            rebuilt += 1

    print(
        f"[GGPK Explorer] Imported {POE_SHADER_DATA['model_file']} and rebuilt "
        f"{rebuilt}/{len(POE_SHADER_DATA['materials'])} PoE .fxgraph materials "
        f"({len(img_cache)} textures)."
    )


if __name__ == "__main__":
    run()
"#;
