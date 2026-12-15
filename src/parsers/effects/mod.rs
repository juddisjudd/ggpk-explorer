//! Effect files: `.pet` particle emitters, `.trl` trails, and the `.epk` packs that attach them to bone groups.

pub mod curve;

use curve::Curve;
use serde_json::Value;

/// One `{ … }` block of a `.pet` or `.trl`: a CPU emitter or a trail.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Block {
    /// The bare word that opens a particle block, such as `PointEmitter`.
    pub kind: Option<String>,
    pub material: Option<String>,
    pub props: Vec<(String, Vec<String>)>,
}

fn unquote(word: &str) -> &str {
    word.strip_prefix('"').and_then(|w| w.strip_suffix('"')).unwrap_or(word)
}

impl Block {
    pub fn words(&self, key: &str) -> Option<Vec<&str>> {
        self.props.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, w)| w.iter().map(String::as_str).collect())
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.props.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).and_then(|(_, w)| w.first()).map(|w| unquote(w))
    }

    pub fn number(&self, key: &str) -> Option<f32> {
        self.text(key)?.parse().ok()
    }

    pub fn flag(&self, key: &str) -> bool {
        self.number(key).is_some_and(|n| n != 0.0)
    }

    /// A curve, or one channel of a multi-valued one.
    pub fn curve(&self, key: &str, channel: usize) -> Option<Curve> {
        Curve::from_words(&self.words(key)?, channel)
    }
}

/// A `.pet` or `.trl`: its CPU blocks and, in newer files, the JSON that follows them.
#[derive(Debug, Clone, Default)]
pub struct EffectText {
    pub version: Option<u32>,
    pub blocks: Vec<Block>,
    pub json: Option<Value>,
}

/// Splits a line into words, keeping a quoted run (spaces and all) as one word with its quotes.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line.trim();
    while !rest.is_empty() {
        let end = if let Some(inner) = rest.strip_prefix('"') {
            inner.find('"').map_or(rest.len(), |e| e + 2)
        } else {
            rest.find(char::is_whitespace).unwrap_or(rest.len())
        };
        out.push(rest[..end].to_string());
        rest = rest[end..].trim_start();
    }
    out
}

pub fn parse(text: &str) -> EffectText {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let mut out = EffectText::default();
    let mut block: Option<Block> = None;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if let Some(b) = block.as_mut() {
            if line == "}" {
                out.blocks.push(block.take().expect("inside a block"));
            } else if !line.is_empty() {
                let w = words(line);
                if w.len() == 1 && w[0].starts_with('"') {
                    b.material = Some(unquote(&w[0]).to_string());
                } else if b.kind.is_none() && b.props.is_empty() && b.material.is_none() && w.len() == 1 {
                    b.kind = Some(w[0].clone());
                } else if w[0] == "material" && w.len() > 1 {
                    b.material = Some(unquote(&w[1]).to_string());
                } else {
                    b.props.push((w[0].clone(), w[1..].to_vec()));
                }
            }
        } else if let Some(v) = line.strip_prefix("version ") {
            out.version = v.trim().parse().ok();
        } else if line.starts_with('{') {
            let next = lines[i + 1..].iter().find(|l| !l.is_empty()).copied().unwrap_or("");
            if next.starts_with('"') || line.len() > 1 {
                out.json = serde_json::from_str(&lines[i..].join("\n")).ok();
                break;
            }
            block = Some(Block::default());
        }
        i += 1;
    }
    out
}

/// What an `.epk` line attaches.
#[derive(Debug, Clone, PartialEq)]
pub enum PackEntry {
    /// A `.pet` on the bone groups the pattern names.
    Particles { groups: String, path: String },
    Trail { groups: String, path: String },
    /// An object at a socket or bone.
    Object { at: String, path: String },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EffectPack {
    pub entries: Vec<PackEntry>,
    /// Materials drawn over the object's own, from `RenderPasses`.
    pub passes: Vec<String>,
}

pub fn parse_pack(text: &str) -> EffectPack {
    let mut out = EffectPack::default();
    let mut json: Option<(String, i32, bool)> = None;
    for line in text.lines().map(str::trim) {
        if let Some((body, depth, opened)) = json.as_mut() {
            if !*opened && line.is_empty() {
                continue;
            }
            let opens = line.matches('{').count() as i32;
            if opens > 0 {
                *opened = true;
            }
            body.push_str(line);
            body.push('\n');
            *depth += opens - line.matches('}').count() as i32;
            if *opened && *depth <= 0 {
                if let Ok(v) = serde_json::from_str::<Value>(body) {
                    out.passes.extend(v.get("passes").and_then(Value::as_array).into_iter().flatten().filter_map(|p| p.get("filename")?.as_str().map(str::to_string)));
                }
                json = None;
            }
            continue;
        }
        let w = words(line);
        let quoted: Vec<&str> = w.iter().filter(|x| x.starts_with('"')).map(|x| unquote(x)).collect();
        match (w.first().map(String::as_str), quoted.as_slice()) {
            (Some("RenderPasses"), _) => json = Some((String::new(), 0, false)),
            (Some("ParticleEffect"), [groups, path, ..]) => out.entries.push(PackEntry::Particles { groups: groups.to_string(), path: path.to_string() }),
            (Some("TrailEffect"), [groups, path, ..]) => out.entries.push(PackEntry::Trail { groups: groups.to_string(), path: path.to_string() }),
            (Some("AttachedObject" | "AttachedObjectEx"), [at, path, ..]) => out.entries.push(PackEntry::Object { at: at.to_string(), path: path.to_string() }),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn particle_blocks_keep_their_kind_material_and_curves() {
        let pet = "version 2\n1\n{\n\tCylinderEmitter\n\t\"Art/particles/blast_rain/spark2.mat\"\n\tmesh_filename \"\"\n\tblend_type AlphaTest\n\tscale 1 3 0 0 \"Linear\" 0.155462 3.63636 \"Smooth\" 1 0 \"Linear\"\n\tparticle_duration 0.45\n}\n";
        let file = parse(pet);
        assert_eq!(file.version, Some(2));
        let block = &file.blocks[0];
        assert_eq!(block.kind.as_deref(), Some("CylinderEmitter"));
        assert_eq!(block.material.as_deref(), Some("Art/particles/blast_rain/spark2.mat"));
        assert_eq!(block.text("mesh_filename"), Some(""));
        assert_eq!(block.text("blend_type"), Some("AlphaTest"));
        assert_eq!(block.number("particle_duration"), Some(0.45));
        assert_eq!(block.curve("scale", 0).unwrap().keys.len(), 3);
        assert!(file.json.is_none());
    }

    #[test]
    fn newer_files_end_in_json_after_their_blocks() {
        let pet = "version 5\n0\n{\n    \"gpu_emitters\": [\n        { \"count_type\": \"PPS\" }\n    ]\n}\n";
        let file = parse(pet);
        assert!(file.blocks.is_empty());
        assert_eq!(file.json.unwrap()["gpu_emitters"][0]["count_type"], "PPS");
        let trail = "1\nversion 4\n{\n\tmaterial \"a.mat\"\n\tsegment_duration 0.2\n\tscale 2 0 1 Linear 1 1 Linear\n}\n{\n    \"gpu_emitters\": []\n}\n";
        let file = parse(trail);
        assert_eq!(file.version, Some(4));
        assert_eq!(file.blocks.len(), 1);
        assert_eq!(file.blocks[0].material.as_deref(), Some("a.mat"));
        assert_eq!(file.blocks[0].number("segment_duration"), Some(0.2));
        assert!(file.json.is_some());
    }

    #[test]
    fn a_blank_line_before_the_passes_block_still_reads_the_passes() {
        let epk = "RenderPasses\n\n{\n    \"passes\": [ { \"filename\": \"x_pass0.mat\" } ]\n}\nParticleEffect \"handle\" \"a.pet\"\n";
        let pack = parse_pack(epk);
        assert_eq!(pack.passes, vec!["x_pass0.mat".to_string()]);
        assert_eq!(pack.entries, vec![PackEntry::Particles { groups: "handle".into(), path: "a.pet".into() }]);
    }

    #[test]
    fn packs_list_effects_objects_and_passes() {
        let epk = "RenderPasses \n{\n    \"passes\": [\n        { \"is_main\": true, \"filename\": \"x_pass0.mat\" }\n    ]\n}\nParticleEffect \"handle\" \"a.pet\"\nTrailEffect \"blade\" \"b.trl\" \"ignore_errors\"\nAttachedObjectEx \"ChestEPKAttachment\" 1 \"c.ao\" 1 1 4 4 0 0\nParentOnlyEffects\n";
        let pack = parse_pack(epk);
        assert_eq!(pack.passes, vec!["x_pass0.mat".to_string()]);
        assert_eq!(
            pack.entries,
            vec![
                PackEntry::Particles { groups: "handle".into(), path: "a.pet".into() },
                PackEntry::Trail { groups: "blade".into(), path: "b.trl".into() },
                PackEntry::Object { at: "ChestEPKAttachment".into(), path: "c.ao".into() },
            ]
        );
    }
}
