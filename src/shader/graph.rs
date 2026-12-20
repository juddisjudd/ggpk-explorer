//! `.fxgraph` files: the node graphs a material and the engine's own passes are built from, as JSON.

use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Deserialize)]
pub struct Graph {
    pub version: u32,
    #[serde(default)]
    pub shader_group: Vec<String>,
    #[serde(default)]
    pub overriden_lighting_model: Option<String>,
    #[serde(default)]
    pub overriden_blend_mode: Option<String>,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(flatten)]
    pub other: serde_json::Map<String, Value>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Node {
    #[serde(rename = "type")]
    pub kind: String,
    pub index: u32,
    #[serde(default)]
    pub stage: Option<String>,
    #[serde(default)]
    pub parameters: Vec<Value>,
    #[serde(default)]
    pub custom_parameter: Option<String>,
    #[serde(default)]
    pub custom_dynamic: Vec<Value>,
    #[serde(flatten)]
    pub other: serde_json::Map<String, Value>,
}

/// One end of a link: a node by its type and index, the stage it is placed in when it is an extension point, and the variable.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct End {
    #[serde(rename = "type")]
    pub kind: String,
    pub index: u32,
    #[serde(default)]
    pub stage: Option<String>,
    pub variable: String,
    #[serde(default)]
    pub swizzle: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Link {
    pub src: End,
    pub dst: End,
}

impl Graph {
    pub fn parse(data: &[u8]) -> Result<Graph, String> {
        let text = crate::parsers::utils::decode_text_lossy(data);
        let start = text.find('{').ok_or("no JSON object in the file")?;
        serde_json::from_str(&text[start..]).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_links_and_their_stages_are_read() {
        let json = br#"{"version": 6, "shader_group": ["Material"], "overriden_lighting_model": "SpecGlossPbrMaterial",
            "nodes": [{"type": "ConstantFloat", "index": 0, "parameters": [{"value": 500.0}], "custom_parameter": "- Bias", "ui_position": [1, 2]},
                      {"type": "AlbedoColor", "index": 0, "stage": "Texturing", "ui_position": [3, 4]}],
            "links": [{"src": {"type": "ConstantFloat", "index": 0, "variable": "output", "swizzle": "xxxx"}, "dst": {"type": "AlbedoColor", "index": 0, "stage": "Texturing", "variable": "input"}}]}"#;
        let graph = Graph::parse(json).unwrap();
        assert_eq!((graph.version, graph.shader_group.as_slice(), graph.overriden_lighting_model.as_deref()), (6, &["Material".to_string()][..], Some("SpecGlossPbrMaterial")));
        assert_eq!(graph.nodes[0].custom_parameter.as_deref(), Some("- Bias"));
        assert_eq!(graph.nodes[1].stage.as_deref(), Some("Texturing"));
        assert_eq!(graph.links[0].src.swizzle.as_deref(), Some("xxxx"));
        assert_eq!(graph.links[0].dst.stage.as_deref(), Some("Texturing"));
        assert!(graph.nodes[0].other.contains_key("ui_position"));
    }
}
