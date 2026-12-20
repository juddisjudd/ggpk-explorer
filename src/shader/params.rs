//! A pipeline's node constants as the client names them: one record per constant, node by node in graph order (0x14cf410), each numbered among those of its name in the order the client visits the nodes (0x14d3520), as `{constant}__{n}` (0x14c1310).

use std::collections::HashMap;

use serde_json::Value;

use super::ffx::{self, Block, Kind, Uniform};
use super::graph::Graph;

/// What one constant holds.
#[derive(Clone, Debug, PartialEq)]
pub enum Held {
    Numbers(Vec<f32>),
    Bool(bool),
    Texture { path: Option<String>, srgb: bool },
    /// A sampler state, by the name the shader gives it.
    Sampler(String),
    /// A type this reader does not fill, kept by its type name.
    Other(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    /// As the shader names it, such as `constant1__0`.
    pub name: String,
    pub ty: String,
    pub held: Held,
    /// The material parameter that sets it, when the node exposes one.
    pub custom: Option<String>,
}

/// The library's fragments by name, as the client reads them.
pub struct Library {
    fragments: HashMap<String, Block>,
}

impl Library {
    pub fn read(read: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Library, String> {
        let mut fragments = HashMap::new();
        for path in ffx::LIBRARY {
            let data = read(path).ok_or(format!("{path} is not in the index"))?;
            for block in ffx::parse(&crate::parsers::utils::decode_text_lossy(&data)).map_err(|e| format!("{path}: {e}"))? {
                if block.kind == Kind::Fragment {
                    fragments.entry(block.name.clone()).or_insert(block);
                }
            }
        }
        Ok(Library { fragments })
    }
}

/// One graph of a pipeline, with the values a material instance sets on it.
struct Instance {
    graph: Graph,
    custom: HashMap<String, Vec<Value>>,
}

/// The material at `path`, or nothing when `path` is a graph.
fn material(path: &str, read: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Option<Value>, String> {
    if !path.to_ascii_lowercase().ends_with(".mat") {
        return Ok(None);
    }
    let text = crate::parsers::utils::decode_text_lossy(&read(path).ok_or(format!("{path} is not in the index"))?);
    serde_json::from_str(&text[text.find('{').ok_or(format!("{path}: no JSON object"))?..]).map(Some).map_err(|e| format!("{path}: {e}"))
}

fn instances(path: &str, read: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Vec<Instance>, String> {
    let Some(doc) = material(path, read)? else {
        let data = read(path).ok_or(format!("{path} is not in the index"))?;
        return Ok(vec![Instance { graph: Graph::parse(&data).map_err(|e| format!("{path}: {e}"))?, custom: HashMap::new() }]);
    };
    let mut out = Vec::new();
    for instance in doc.get("graphinstances").and_then(Value::as_array).into_iter().flatten() {
        let Some(parent) = instance.get("parent").and_then(Value::as_str) else { continue };
        let data = read(parent).ok_or(format!("{parent} is not in the index"))?;
        let graph = Graph::parse(&data).map_err(|e| format!("{parent}: {e}"))?;
        let custom = instance
            .get("custom_parameters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| Some((p.get("name")?.as_str()?.to_string(), p.get("parameters").and_then(Value::as_array).cloned().unwrap_or_default())))
            .collect();
        out.push(Instance { graph, custom });
    }
    Ok(out)
}

fn sanitized(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
}

fn default_of(uniform: &Uniform) -> Option<&str> {
    uniform.annotations.get(3).map(String::as_str)
}

fn numbers(value: Option<&Value>, fallback: Option<&str>, width: usize) -> Vec<f32> {
    let from_value: Option<Vec<f32>> = match value {
        Some(Value::Number(n)) => Some(vec![n.as_f64().unwrap_or(0.0) as f32]),
        Some(Value::Array(items)) => Some(items.iter().map(|v| v.as_f64().unwrap_or(0.0) as f32).collect()),
        Some(Value::Bool(b)) => Some(vec![if *b { 1.0 } else { 0.0 }]),
        _ => None,
    };
    let mut out = from_value.unwrap_or_else(|| fallback.map(|d| d.split_whitespace().filter_map(|w| w.parse().ok()).collect()).unwrap_or_default());
    out.resize(width, 0.0);
    out
}

fn held(uniform: &Uniform, source: &Value) -> Held {
    let value = source.get("value");
    let ty = uniform.ty.as_str();
    match ty {
        "float" | "float2" | "float3" | "float4" | "int" | "uint" => {
            let width = ty.strip_prefix("float").and_then(|n| n.parse().ok()).unwrap_or(1);
            Held::Numbers(numbers(value, default_of(uniform), width))
        }
        "bool" => Held::Bool(match value {
            Some(Value::Bool(b)) => *b,
            Some(Value::Number(n)) => n.as_f64() != Some(0.0),
            _ => default_of(uniform).is_some_and(|d| d.trim() != "0"),
        }),
        "texture" | "texture3d" | "textureCube" => Held::Texture { path: source.get("path").and_then(Value::as_str).map(str::to_string), srgb: source.get("srgb").and_then(Value::as_bool).unwrap_or(false) },
        "sampler" => Held::Sampler(value.and_then(Value::as_str).unwrap_or_default().to_string()),
        _ => Held::Other(ty.to_string()),
    }
}

/// The graphs of a pipeline with each material taken apart into the graphs it is built from, which settle how its constants are numbered.
pub fn parents(graphs: &[String], read: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for path in graphs {
        match material(path, read)? {
            Some(doc) => out.extend(doc.get("graphinstances").and_then(Value::as_array).into_iter().flatten().filter_map(|i| i.get("parent")?.as_str()).map(str::to_ascii_lowercase)),
            None => out.push(path.to_ascii_lowercase()),
        }
    }
    Ok(out)
}

/// The alpha a pipeline of `graphs` cuts its shapes out below when one of them sets it; the last to do so gives it.
pub fn alpha_cut(graphs: &[String], read: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Option<f32>, String> {
    use crate::ui::material_viewer::{alpha_cut, own_alpha_cut};
    let graph_cut = |graph: &str| own_alpha_cut(&serde_json::from_str(crate::parsers::utils::decode_text_lossy(&read(graph)?).trim_start_matches('\u{feff}')).ok()?);
    let mut cut = None;
    for path in graphs {
        let own = match material(path, read)? {
            Some(doc) => alpha_cut(&doc, graph_cut),
            None => graph_cut(path),
        };
        cut = own.or(cut);
    }
    Ok(cut)
}

/// Every node constant of the pipeline built from `graphs` (as the client lists them, a material by its path as written), in the client's record order, with the `numbers` the client gave them; one without a number is in no shader and is left out.
pub fn of_pipeline(graphs: &[String], numbers: &[Option<u32>], library: &Library, read: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Vec<Param>, String> {
    let mut out: Vec<Param> = Vec::new();
    let mut records = 0;
    let empty = Value::Object(Default::default());
    for path in graphs {
        for instance in instances(path, read)? {
            for node in &instance.graph.nodes {
                let Some(block) = library.fragments.get(&node.kind) else { continue };
                let custom = node.custom_parameter.as_ref().and_then(|name| instance.custom.get(name));
                for (i, uniform) in block.uniforms.iter().enumerate() {
                    let source = custom.and_then(|c| c.get(i)).or_else(|| node.parameters.get(i)).unwrap_or(&empty);
                    let number = numbers.get(records).copied().flatten();
                    records += 1;
                    let Some(number) = number else { continue };
                    out.push(Param { name: format!("{}__{number}", sanitized(&uniform.name)), ty: uniform.ty.clone(), held: held(uniform, source), custom: node.custom_parameter.clone() });
                }
            }
        }
    }
    if records != numbers.len() {
        return Err(format!("the client lists {} constants and the graphs have {records}", numbers.len()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_take_the_clients_numbers_and_the_materials_values() {
        let library = Library {
            fragments: ffx::parse(
                "FRAGMENT ConstantFloat\n\tuniform float constant1 \"x\" \"-1\" \"1\" \"0\" : custom_range\n\tout float output\n{{\n\toutput = constant1;\n}}\n\nFRAGMENT InputTexture\n\tuniform texture texture_object\n\tout texture out_texture\n{{\n\tout_texture = texture_object;\n}}\n\nFRAGMENT Scale\n\tuniform float scale \"Scale\" \"0\" \"5\" \"1\"\n\tin float x\n\tout float y\n{{\n\ty = x * scale;\n}}\n",
            )
            .unwrap()
            .into_iter()
            .map(|b| (b.name.clone(), b))
            .collect(),
        };
        let graph = br#"{"version": 6, "nodes": [
            {"type": "InputTexture", "index": 1, "parameters": [{"srgb": false}], "custom_parameter": "Normal_TEX"},
            {"type": "ConstantFloat", "index": 1, "parameters": [{"value": 2.0}], "custom_parameter": "Power"},
            {"type": "Scale", "index": 0, "parameters": [{}]},
            {"type": "ConstantFloat", "index": 0, "parameters": [{"value": 0.5}], "custom_parameter": "Lod"},
            {"type": "InputTexture", "index": 0, "parameters": [{"srgb": true}], "custom_parameter": "Colour_TEX"}]}"#;
        let mat = br#"{"version": 4, "graphinstances": [{"parent": "g.fxgraph", "custom_parameters": [{"name": "Colour_TEX", "parameters": [{"path": "c.dds", "srgb": true}]}, {"name": "Lod", "parameters": [{"value": 0.25}]}]}]}"#;
        let read = |p: &str| match p {
            "g.fxgraph" => Some(graph.to_vec()),
            "m.mat" => Some(mat.to_vec()),
            _ => None,
        };
        let params = of_pipeline(&["m.mat".to_string()], &[Some(1), Some(0), None, Some(1), Some(0)], &library, &read).unwrap();
        let named: Vec<(&str, &Held)> = params.iter().map(|p| (p.name.as_str(), &p.held)).collect();
        assert_eq!(
            named,
            [
                ("texture_object__1", &Held::Texture { path: None, srgb: false }),
                ("constant1__0", &Held::Numbers(vec![2.0])),
                ("constant1__1", &Held::Numbers(vec![0.25])),
                ("texture_object__0", &Held::Texture { path: Some("c.dds".into()), srgb: true }),
            ]
        );
        assert!(of_pipeline(&["m.mat".to_string()], &[Some(0); 4], &library, &read).is_err() && of_pipeline(&["m.mat".to_string()], &[Some(0); 6], &library, &read).is_err());
        assert_eq!(parents(&["Base.fxgraph".to_string(), "m.mat".to_string()], &read).unwrap(), ["base.fxgraph", "g.fxgraph"]);
    }
}
