//! The game's shader node library, `Shaders/Renderer/**/*.ffx`: the fragments, extension points, declarations and groups the client builds every material's shader from.

/// What a block declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Fragment,
    ExtensionPoint,
    Declarations,
    Group,
}

impl Kind {
    fn of(word: &str) -> Option<Kind> {
        Some(match word {
            "FRAGMENT" => Kind::Fragment,
            "EXTENSIONPOINT" => Kind::ExtensionPoint,
            "DECLARATIONS" => Kind::Declarations,
            "GROUP" => Kind::Group,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    In,
    Out,
    InOut,
}

/// A connection of a node, or a value a group passes to and from the nodes inside it.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub direction: Direction,
    /// Filled from outside the graph: `custom` by the material, `dynamic` by the object's state, `timeline` by its animation.
    pub custom: bool,
    pub dynamic: bool,
    pub timeline: bool,
    pub ty: String,
    pub name: String,
    pub semantic: Option<String>,
    pub annotations: Vec<String>,
    /// The preprocessor lines, from the opening `#if` to the branch in force, that guard this item.
    pub guard: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Set per node, from the graph's parameters.
    Node,
    Pass,
    Pipeline,
    Object,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Uniform {
    pub scope: Scope,
    /// The shader stages it is bound in when the line names them (`vs|ps`, `cs`).
    pub stages: Option<String>,
    pub ty: String,
    pub name: String,
    /// The quoted names, minimum, maximum and default an editor shows for it.
    pub annotations: Vec<String>,
    /// What follows the colon, such as `custom_range`.
    pub tag: Option<String>,
    pub guard: Vec<String>,
}

/// One preprocessor-guarded header line kept as written: `temp`, `macro` and `#define` lines.
#[derive(Clone, Debug, PartialEq)]
pub struct Guarded {
    pub text: String,
    pub guard: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Code {
    pub body: Option<String>,
    pub generate: Option<String>,
    pub read: Option<String>,
    pub write: Option<String>,
    pub prologue: Option<String>,
    pub epilogue: Option<String>,
    pub inner_prologue: Option<String>,
    pub inner_epilogue: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub kind: Kind,
    pub name: String,
    pub cost: Option<String>,
    pub includes: Vec<String>,
    pub vertex: bool,
    pub pixel: bool,
    pub compute: bool,
    pub vertex_pixel: bool,
    pub engine_only: bool,
    pub side_effects: bool,
    pub no_code: bool,
    pub commutative: bool,
    pub default_visible: bool,
    pub empty: bool,
    /// `unroll`, with its count when one is given.
    pub unroll: Option<Option<String>>,
    pub macros: Vec<Guarded>,
    pub group: Option<String>,
    pub default_stage: Option<String>,
    pub ty: Option<String>,
    pub lighting_model: Option<String>,
    pub group_index_name: Option<String>,
    pub auto_increment: Option<String>,
    pub params: Vec<Param>,
    pub uniforms: Vec<Uniform>,
    pub prologue: Vec<Param>,
    pub epilogue: Vec<Param>,
    pub loops: Vec<Param>,
    pub temps: Vec<Guarded>,
    pub defines: Vec<Guarded>,
    pub code: Code,
}

impl Block {
    fn new(kind: Kind, name: String) -> Block {
        Block {
            kind,
            name,
            cost: None,
            includes: Vec::new(),
            vertex: false,
            pixel: false,
            compute: false,
            vertex_pixel: false,
            engine_only: false,
            side_effects: false,
            no_code: false,
            commutative: false,
            default_visible: false,
            empty: false,
            unroll: None,
            macros: Vec::new(),
            group: None,
            default_stage: None,
            ty: None,
            lighting_model: None,
            group_index_name: None,
            auto_increment: None,
            params: Vec::new(),
            uniforms: Vec::new(),
            prologue: Vec::new(),
            epilogue: Vec::new(),
            loops: Vec::new(),
            temps: Vec::new(),
            defines: Vec::new(),
            code: Code::default(),
        }
    }
}

/// Splits a header line into words, a quoted string being one word without its quotes.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '"' {
            chars.next();
            out.push(chars.by_ref().take_while(|&c| c != '"').collect());
        } else {
            let mut word = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() || c == '"' {
                    break;
                }
                word.push(c);
                chars.next();
            }
            out.push(word);
        }
    }
    out
}

fn strip_comment(line: &str) -> &str {
    line.find("//").map_or(line, |at| &line[..at])
}

fn param(direction: Direction, rest: &[String], guard: &[String]) -> Result<Param, String> {
    let (mut custom, mut dynamic, mut timeline) = (false, false, false);
    let mut i = 0;
    while let Some(word) = rest.get(i) {
        match word.as_str() {
            "custom" => custom = true,
            "dynamic" => dynamic = true,
            "timeline" => timeline = true,
            _ => break,
        }
        i += 1;
    }
    let ty = rest.get(i).ok_or("a connection without a type")?.clone();
    let name = rest.get(i + 1).ok_or("a connection without a name")?.trim_end_matches(';').to_string();
    let mut semantic = None;
    let mut annotations = Vec::new();
    let mut j = i + 2;
    while let Some(word) = rest.get(j) {
        if word == ":" {
            semantic = rest.get(j + 1).cloned();
            j += 2;
        } else if let Some(tail) = word.strip_prefix(':') {
            semantic = Some(tail.to_string());
            j += 1;
        } else {
            annotations.push(word.clone());
            j += 1;
        }
    }
    Ok(Param { direction, custom, dynamic, timeline, ty, name, semantic, annotations, guard: guard.to_vec() })
}

fn uniform(rest: &[String], guard: &[String]) -> Result<Uniform, String> {
    let mut i = 0;
    let scope = match rest.first().map(String::as_str) {
        Some("pass") => Scope::Pass,
        Some("pipeline") => Scope::Pipeline,
        Some("object") => Scope::Object,
        _ => Scope::Node,
    };
    if scope != Scope::Node {
        i += 1;
    }
    let stages = rest.get(i).filter(|word| word.split('|').all(|stage| matches!(stage, "vs" | "ps" | "cs"))).cloned();
    if stages.is_some() {
        i += 1;
    }
    let ty = rest.get(i).ok_or("a uniform without a type")?.clone();
    let name = rest.get(i + 1).ok_or("a uniform without a name")?.trim_end_matches(';').to_string();
    let mut annotations = Vec::new();
    let mut tag = None;
    let mut j = i + 2;
    while let Some(word) = rest.get(j) {
        if word == ":" {
            tag = rest.get(j + 1).cloned();
            j += 2;
        } else {
            annotations.push(word.clone());
            j += 1;
        }
    }
    Ok(Uniform { scope, stages, ty, name, annotations, tag, guard: guard.to_vec() })
}

/// Reads one `.ffx` file into its blocks, in file order.
pub fn parse(text: &str) -> Result<Vec<Block>, String> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut guard: Vec<String> = Vec::new();
    let mut rest = text;
    let mut line_no = 0usize;
    while !rest.is_empty() {
        let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
        let line_start = rest;
        rest = after;
        line_no += 1;
        let here = line_no;
        let at = |message: &str| format!("line {here}: {message}");
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        if trimmed.starts_with("/*") {
            let skip = line_start.find("*/").ok_or_else(|| at("a comment that never closes"))?;
            line_no += line_start[..skip].matches('\n').count();
            rest = line_start[skip + 2..].split_once('\n').map_or("", |(_, after)| after);
            continue;
        }
        if let Some(open) = trimmed.find("{{") {
            let key = trimmed[..open].trim().trim_end_matches(':').trim();
            let from = line_start.find("{{").expect("the line holds the opening") + 2;
            let close = line_start[from..].find("}}").ok_or_else(|| at("a code block that never closes"))? + from;
            let body = line_start[from..close].to_string();
            line_no += line_start[..close].matches('\n').count();
            rest = line_start[close + 2..].split_once('\n').map_or("", |(_, after)| after);
            let block = blocks.last_mut().ok_or_else(|| at("code before any block"))?;
            let slot = match key {
                "" => &mut block.code.body,
                "generate" => &mut block.code.generate,
                "read" => &mut block.code.read,
                "write" => &mut block.code.write,
                "prologue" | "prolog" => &mut block.code.prologue,
                "epilogue" | "epilog" => &mut block.code.epilogue,
                "inner prologue" | "inner prolog" => &mut block.code.inner_prologue,
                "inner epilogue" | "inner epilog" => &mut block.code.inner_epilogue,
                other => return Err(at(&format!("unknown code block '{other}'"))),
            };
            if slot.is_some() {
                return Err(at(&format!("'{key}' code given twice")));
            }
            *slot = Some(body);
            continue;
        }
        let line = strip_comment(trimmed).trim();
        let all = words(line);
        let Some(first) = all.first() else { continue };
        if let Some(kind) = Kind::of(first) {
            let name = all.get(1).ok_or_else(|| at("a block without a name"))?.clone();
            if !guard.is_empty() {
                return Err(at("a block opens inside #if"));
            }
            blocks.push(Block::new(kind, name));
            continue;
        }
        match first.as_str() {
            "#ifdef" | "#ifndef" | "#if" => {
                if !guard.is_empty() {
                    return Err(at("nested #if"));
                }
                guard.push(line.to_string());
                continue;
            }
            "#else" | "#elif" => {
                if guard.is_empty() {
                    return Err(at("#else or #elif without #if"));
                }
                guard.push(line.to_string());
                continue;
            }
            "#endif" => {
                if guard.is_empty() {
                    return Err(at("#endif without #if"));
                }
                guard.clear();
                continue;
            }
            _ => {}
        }
        let block = blocks.last_mut().ok_or_else(|| at("a header line before any block"))?;
        let value = || all.get(1).cloned().ok_or_else(|| at(&format!("'{first}' without a value")));
        let tail = &all[1..];
        match first.as_str() {
            "cost:" => block.cost = Some(value()?),
            "include" => block.includes.push(value()?),
            "vertex" => block.vertex = true,
            "pixel" => block.pixel = true,
            "compute" => block.compute = true,
            "vertexpixel" => block.vertex_pixel = true,
            "engineonly" => block.engine_only = true,
            "sideeffects" => block.side_effects = true,
            "nocode" => block.no_code = true,
            "commutative" => block.commutative = true,
            "defaultvisible" => block.default_visible = true,
            "empty" => block.empty = true,
            "unroll" => block.unroll = Some(None),
            "unroll:" => block.unroll = Some(Some(value()?)),
            "macro" => block.macros.push(Guarded { text: value()?, guard: guard.clone() }),
            "group" => block.group = Some(value()?),
            "defaultstage" => block.default_stage = Some(value()?),
            "type" => block.ty = Some(value()?),
            "lightingmodel" => block.lighting_model = Some(value()?),
            "group_index_name" => block.group_index_name = Some(value()?),
            "autoincrement" => block.auto_increment = Some(value()?),
            "in" => block.params.push(param(Direction::In, tail, &guard).map_err(|e| at(&e))?),
            "out" => block.params.push(param(Direction::Out, tail, &guard).map_err(|e| at(&e))?),
            "inout" => block.params.push(param(Direction::InOut, tail, &guard).map_err(|e| at(&e))?),
            "custom" | "dynamic" | "timeline" => block.params.push(param(Direction::In, &all, &guard).map_err(|e| at(&e))?),
            "loop" => block.loops.push(param(Direction::InOut, tail, &guard).map_err(|e| at(&e))?),
            "uniform" => block.uniforms.push(uniform(tail, &guard).map_err(|e| at(&e))?),
            "temp" => block.temps.push(Guarded { text: line["temp".len()..].trim().to_string(), guard: guard.clone() }),
            "#define" => block.defines.push(Guarded { text: line.to_string(), guard: guard.clone() }),
            "prologue" | "epilogue" => {
                let direction = match all.get(1).map(String::as_str) {
                    Some("in") => Direction::In,
                    Some("out") => Direction::Out,
                    _ => return Err(at("a group connection without in or out")),
                };
                let item = param(direction, &all[2..], &guard).map_err(|e| at(&e))?;
                if first == "prologue" { block.prologue.push(item) } else { block.epilogue.push(item) }
            }
            other => return Err(at(&format!("unknown header word '{other}'"))),
        }
    }
    Ok(blocks)
}

/// The library files the client loads, in its order (0x135dbd0).
pub const LIBRARY: [&str; 28] = [
    "Shaders/Renderer/Common.ffx",
    "Shaders/Renderer/DynamicInput.ffx",
    "Shaders/Renderer/Grass.ffx",
    "Shaders/Renderer/Ground.ffx",
    "Shaders/Renderer/Lighting.ffx",
    "Shaders/Renderer/NormalMapping.ffx",
    "Shaders/Renderer/Projection.ffx",
    "Shaders/Renderer/Skinning.ffx",
    "Shaders/Renderer/Texturing.ffx",
    "Shaders/Renderer/Particles.ffx",
    "Shaders/Renderer/Outline.ffx",
    "Shaders/Renderer/Muddle.ffx",
    "Shaders/Renderer/Shadows.ffx",
    "Shaders/Renderer/Decals.ffx",
    "Shaders/Renderer/Trails.ffx",
    "Shaders/Renderer/Water.ffx",
    "Shaders/Renderer/Flipbook.ffx",
    "Shaders/Renderer/Nodes/InputOutput.ffx",
    "Shaders/Renderer/Nodes/UtilityNodes.ffx",
    "Shaders/Renderer/Nodes/GpuParticles.ffx",
    "Shaders/Renderer/Nodes/VolumetricFX.ffx",
    "Shaders/Renderer/Nodes/InternalOnly.ffx",
    "Shaders/Renderer/Nodes/Legacy.ffx",
    "Shaders/Renderer/Nodes/Effects.ffx",
    "Shaders/Renderer/Nodes/Debug.ffx",
    "Shaders/Renderer/Nodes/DynamicNodes.ffx",
    "Shaders/Renderer/Nodes/WindEffects.ffx",
    "Shaders/Renderer/Nodes/GpuTrails.ffx",
];

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "DECLARATIONS global\n\t#define PASS_TYPE_MAIN 3\n\tuniform pass float4 player_position\n\tuniform pass bool water_debug; // a note\n{{\n\tfloat Twice(float x) { return x * 2.0f; }\n}}\n\nEXTENSIONPOINT AlbedoColor\n\tgroup Material\n\tpixel\n\tdefaultstage Texturing\n\ttype float4\n\tinout SurfaceData surfaceData : surface_data\n\twrite: {{ surfaceData.material.albedo_color = value; }}\n\tread: {{ value = surfaceData.material.albedo_color; }}\n\nFRAGMENT ConstantFloat\n\tcost: free\n\tuniform float constant1 \"x\" \"-1\" \"1\" \"0\" : custom_range\n#ifdef GROUND\n\tin float4 extra\n#endif\n\tcustom timeline float input\n\tout float output\n{{\n\toutput = constant1;\n}}\n";

    #[test]
    fn every_kind_of_header_line_and_code_block_is_read() {
        let blocks = parse(SAMPLE).unwrap();
        assert_eq!(blocks.iter().map(|b| (b.kind, b.name.as_str())).collect::<Vec<_>>(), [(Kind::Declarations, "global"), (Kind::ExtensionPoint, "AlbedoColor"), (Kind::Fragment, "ConstantFloat")]);
        let global = &blocks[0];
        assert_eq!(global.defines[0].text, "#define PASS_TYPE_MAIN 3");
        assert_eq!((global.uniforms[1].scope, global.uniforms[1].name.as_str()), (Scope::Pass, "water_debug"));
        assert_eq!(global.code.body.as_deref(), Some("\n\tfloat Twice(float x) { return x * 2.0f; }\n"));
        let albedo = &blocks[1];
        assert_eq!((albedo.default_stage.as_deref(), albedo.ty.as_deref(), albedo.pixel), (Some("Texturing"), Some("float4"), true));
        assert_eq!(albedo.params[0].semantic.as_deref(), Some("surface_data"));
        assert_eq!(albedo.code.write.as_deref(), Some(" surfaceData.material.albedo_color = value; "));
        let constant = &blocks[2];
        assert_eq!(constant.uniforms[0].annotations, ["x", "-1", "1", "0"]);
        assert_eq!(constant.uniforms[0].tag.as_deref(), Some("custom_range"));
        assert_eq!(constant.params[0].guard, ["#ifdef GROUND"]);
        assert!(constant.params[1].custom && constant.params[1].timeline && constant.params[1].guard.is_empty());
        assert_eq!(constant.params[2].direction, Direction::Out);
    }

    #[test]
    fn a_broken_file_says_where() {
        assert!(parse("FRAGMENT A\n\tbogus word\n").unwrap_err().starts_with("line 2"));
        assert!(parse("FRAGMENT A\n{{\n\tx = 1;\n").unwrap_err().contains("never closes"));
        assert!(parse("#ifdef X\n#ifdef Y\n").unwrap_err().contains("nested"));
    }
}
