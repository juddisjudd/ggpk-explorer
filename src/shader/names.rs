//! The names the client gives a shape's shaders, found by running its own pipeline code on the started client.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use crate::dat::client_image::Image;
use crate::level_gen::client::{Machine, Source};

/// Where the client's shader code sits in one build.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Addresses {
    /// A graph's handle from its path.
    pub graph: u32,
    /// The pass a pipeline is drawn in, from its graphs' blend modes and its entity's own.
    pub pass: u32,
    pub hasher: u32,
    pub hash_bytes: u32,
    pub hash_done: u32,
    pub library: u32,
    pub library_start: u32,
    pub node_id: u32,
    pub pipelines: u32,
    pub request: u32,
    pub build: u32,
    pub compiler: u32,
    pub node_library: u32,
    /// Which graphics interface the client builds for.
    pub api: u32,
    /// In the function that numbers a graph node's constants, just past where it writes them.
    pub numbered: u32,
}

pub const CLIENT_1_0_0_5: Addresses = Addresses {
    graph: 0x11f_8510,
    pass: 0x140_fc20,
    hasher: 0x122_8940,
    hash_bytes: 0x122_81f0,
    hash_done: 0x122_84d0,
    library: 0x14a_2600,
    library_start: 0x14a_1e90,
    node_id: 0x14a_27b0,
    pipelines: 0x139_1720,
    request: 0x139_05f0,
    build: 0x139_0c10,
    compiler: 0x138_aac0,
    node_library: 0x135_d9e0,
    api: 0x4a5_bf50,
    numbered: 0x14d_3735,
};

/// How the shader namer's addresses are found in a build they were not mapped for.
pub const MAPPING: crate::level_gen::signatures::Mapping<Addresses> = crate::level_gen::signatures::Mapping { name: "shader", shipped: include_str!("client_signatures.json"), like: CLIENT_1_0_0_5 };

pub fn addresses_for(exe: &[u8]) -> Option<Addresses> {
    (crate::level_gen::client::build_of(exe)? == crate::level_gen::client::STAMP_1_0_0_5).then_some(CLIENT_1_0_0_5)
}

const VULKAN: u32 = 5;

/// The pass of a pipeline whose graphs set no blend mode of their own, as a terrain entity starts.
pub const OPAQUE_PASS: u64 = 7;

/// The blend modes whose shapes the game's shaders draw here: `Opaque`, `AlphaTestWithShadow`, `OpaqueNoShadow`, `AlphaTest`, `NoZWriteAlphaBlend`, `AlphaBlend` and `AlphaTestNoGI`.
pub const DRAWN: [u32; 7] = [7, 9, 10, 11, 13, 17, 29];

/// Whether a blend mode blends its shapes over the picture by their alpha.
pub fn is_blended(mode: u32) -> bool {
    matches!(mode, 13 | 17)
}

/// Whether shapes of a blend mode cast shadows, as the modes' names say: `OpaqueShadowOnly`, `ShadowOnlyAlphaTest`, `Opaque` and `AlphaTestWithShadow`.
pub fn casts_shadow(mode: u32) -> bool {
    matches!(mode, 5 | 6 | 7 | 9)
}

/// The alpha a blend mode cuts its shapes out below when no graph sets one (the modes' table at 0x4bd8f50).
pub fn default_cut(mode: u32) -> f32 {
    if is_blended(mode) { 1.0 / 255.0 } else { crate::ui::material_viewer::ALPHA_CUT }
}

/// A pipeline's shaders, each by its slot in the client's pipeline record: 0 and 1 the main vertex and pixel shaders, 3 and 4 the depth pass's.
pub type Stages = Vec<(u8, String)>;

/// What the client made of one pipeline.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Named {
    pub stages: Stages,
    /// The blend mode the client draws it in, from its graphs' own (0x140fc20), by its place in the client's list (0x3b789b0).
    pub blend: u32,
    /// The number each constant takes among those of its name, by its record; the client numbers them in the order it visits the nodes, and a node it never reaches leaves its own without one.
    pub numbers: Vec<Option<u32>>,
}

/// Readies the shader system of a started client: the graphics interface, the shader library and the node library, which reads every node file.
pub fn ready(machine: &mut Machine, at: Addresses) -> Result<(), String> {
    machine.ready_file_system()?;
    machine.cpu.max_steps = 2_000_000_000;
    machine.cpu.store(machine.base + at.api as u64, &VULKAN.to_le_bytes())?;
    let library = machine.call(at.library, &[])?;
    let object = machine.u64_at(library + 8)?;
    machine.call(at.library_start, &[object, 0, 0, 1, 0, 0])?;
    let compiler = machine.call(at.compiler, &[])?;
    machine.call(at.node_library, &[compiler + 0x8540, 0])?;
    Ok(())
}

fn put(machine: &mut Machine, at: u64, value: u64) -> Result<(), String> {
    machine.cpu.store(at, &value.to_le_bytes())
}

fn handle(machine: &mut Machine, at: Addresses, path: &str) -> Result<u64, String> {
    let units: Vec<u8> = path.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let text = machine.alloc(units.len() as u64)?;
    machine.cpu.store(text, &units)?;
    let view = machine.alloc(16)?;
    put(machine, view, text)?;
    put(machine, view + 8, path.encode_utf16().count() as u64)?;
    let out = machine.alloc(8)?;
    machine.call(at.graph, &[out, view])?;
    machine.u64_at(out)
}

/// A record in one of the client's handle pools: the pool's slot table at `+0x120` and its records at `+0x1c0`.
fn record(machine: &Machine, pool: u64, handle: u64) -> Result<u64, String> {
    let slot = machine.u64_at(pool + 0x120)? + 4 * (handle & 0x1fff_ffff);
    let mut index = [0u8; 4];
    machine.cpu.load(slot, &mut index)?;
    machine.u64_at(machine.u64_at(pool + 0x1c0)? + 16 * u32::from_le_bytes(index) as u64)
}

/// The shaders the client builds for a pipeline of `graphs` drawn in `pass`, on a machine [`ready`] has readied; the numbers are empty when the client already holds a pipeline of the same graphs.
pub fn name(machine: &mut Machine, at: Addresses, graphs: &[&str], pass: u64) -> Result<Named, String> {
    machine.take_numbers();
    let items = machine.alloc(16 * graphs.len().max(1) as u64)?;
    for (i, path) in graphs.iter().enumerate() {
        let h = handle(machine, at, path)?;
        put(machine, items + 16 * i as u64, 0)?;
        put(machine, items + 16 * i as u64 + 8, h)?;
    }
    let end = items + 16 * graphs.len() as u64;
    let list = machine.alloc(24)?;
    for (i, v) in [items, end, end].into_iter().enumerate() {
        put(machine, list + 8 * i as u64, v)?;
    }
    let pass = machine.call(at.pass, &[pass, list])? as u32 as u64;
    let hasher = machine.alloc(0x400)?;
    machine.call(at.hasher, &[hasher])?;
    let value = machine.alloc(8)?;
    let feed = |machine: &mut Machine, v: u64| -> Result<(), String> {
        put(machine, value, v)?;
        machine.call(at.hash_bytes, &[hasher, value, 8]).map(|_| ())
    };
    feed(machine, pass)?;
    feed(machine, graphs.len() as u64)?;
    for i in 0..graphs.len() as u64 {
        feed(machine, 0)?;
        feed(machine, 0)?;
        let library = machine.call(at.library, &[])?;
        let id = machine.call(at.node_id, &[library, items + 16 * i + 8])?;
        feed(machine, id)?;
    }
    let signature = machine.call(at.hash_done, &[hasher])?;
    let request = machine.alloc(0x60)?;
    for (i, v) in [items, end, end].into_iter().enumerate() {
        put(machine, request + 8 * i as u64, v)?;
    }
    put(machine, request + 0x30, pass)?;
    put(machine, request + 0x38, signature)?;
    let system = machine.call(at.pipelines, &[])?;
    let pipelines = machine.u64_at(system + 8)?;
    let out = machine.alloc(8)?;
    machine.call(at.request, &[pipelines, out, request])?;
    let pipeline = machine.u64_at(out)?;
    if pipeline >> 0x3a == 0 {
        return Err("the client made no pipeline".into());
    }
    let built = record(machine, pipelines + 0x10 + ((pipeline >> 0x3a) - 1) * 0x220, pipeline)?;
    let scratch = machine.alloc(0x400)?;
    machine.call(at.build, &[pipelines, scratch, pipeline, 1])?;
    let numbers = machine.take_numbers();
    let compiler = machine.call(at.compiler, &[])?;
    let mut stages = Vec::new();
    for slot in 0..9u64 {
        let shader = machine.u64_at(built + 0x2b0 + 8 * slot)?;
        if shader >> 0x3a == 0 {
            continue;
        }
        let request = record(machine, compiler + ((shader >> 0x3a) - 1) * 0x10a8, shader)?;
        let (len, capacity) = (machine.u64_at(request + 0x60)?, machine.u64_at(request + 0x68)?);
        let text = if capacity > 7 { machine.u64_at(request + 0x50)? } else { request + 0x50 };
        stages.push((slot as u8, machine.wide(text, len.min(64) as usize)?));
    }
    Ok(Named { stages, blend: pass as u32, numbers })
}

const BASE: &str = "Metadata/EngineGraphs/base.fxgraph";
const TERRAIN: &str = "Metadata/EngineGraphs/terrain.fxgraph";
const OCEAN: &str = "Metadata/Effects/Graphs/Environment/BreakingOceanWaves.fxgraph";
const OCEAN_WET: &str = "Metadata/Effects/Graphs/Environment/BreakingOceanWavesWetness.fxgraph";
const WATER: &str = "Metadata/EngineGraphs/water_default.fxgraph";
const WATER_WET: &str = "Metadata/EngineGraphs/water_default_wetness.fxgraph";
const FLOWING: &str = "Metadata/EngineGraphs/water_flowing.fxgraph";
const FLOWING_WET: &str = "Metadata/EngineGraphs/water_flowing_wetness.fxgraph";
const ROOF_FADE: &str = "Metadata/EngineGraphs/roof_fade.fxgraph";

/// The graphs a mesh's vertex format adds, by the format's bit (0x15bf460).
const ATTRIBUTES: [(u32, &str); 3] = [(0, "Metadata/EngineGraphs/attrib_uv2.fxgraph"), (1, "Metadata/EngineGraphs/attrib_color.fxgraph"), (6, "Metadata/EngineGraphs/attrib_group_id.fxgraph")];

/// A tile shape's pipelines as the client lists their graphs (0x15c8b20): its own, and for water the wetness it leaves where it meets the ground.
pub fn tile_graphs(material: &str, doc: &Value, format: u32) -> Vec<Vec<String>> {
    let kind = doc.get("shadertype").and_then(Value::as_str).unwrap_or("");
    let roof = doc.get("roofsection").and_then(Value::as_bool).unwrap_or(false);
    let (own, wet): (Vec<&str>, Option<Vec<&str>>) = match kind {
        "Ocean" | "NonsplashyOcean" | "Deep_Ocean" => (vec![BASE, TERRAIN, OCEAN], Some(vec![BASE, TERRAIN, material, OCEAN_WET])),
        "Legacy_Water" => (vec![BASE, WATER], Some(vec![BASE, material, WATER_WET])),
        "FlowingWater" | "NonsplashyFlowingWater" => (vec![BASE, FLOWING], Some(vec![BASE, material, FLOWING_WET])),
        _ => (vec![BASE, TERRAIN, material], None),
    };
    let finish = |mut graphs: Vec<&str>| -> Vec<String> {
        graphs.extend(ATTRIBUTES.iter().filter(|(bit, _)| format & (1 << bit) != 0).map(|(_, g)| *g));
        if roof {
            graphs.push(ROOF_FADE);
        }
        graphs.into_iter().map(str::to_string).collect()
    };
    std::iter::once(own).chain(wet).map(finish).collect()
}

/// The names worked out so far for one patch's client, by pipeline.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct Kept {
    pub pipelines: BTreeMap<String, Named>,
}

fn key(graphs: &[String], pass: u64) -> String {
    format!("{pass}|{}", graphs.join("|"))
}

impl Kept {
    pub fn read(path: &Path) -> Self {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn get(&self, graphs: &[String], pass: u64) -> Option<&Named> {
        self.pipelines.get(&key(graphs, pass))
    }
}

/// Names every pipeline of `wanted` that `kept` lacks, on the client started at `started`, and keeps the answers at `kept`; the shader system once readied is kept beside the client as `ready`. `read` reads a game file.
#[allow(clippy::too_many_arguments)]
pub fn name_all(exe: &[u8], files: Source, started: &Path, ready_at: &Path, kept: &Path, wanted: &[(Vec<String>, u64)], read: &dyn Fn(&str) -> Option<Vec<u8>>, progress: &dyn Fn(&'static str)) -> Result<Kept, String> {
    let mut names = Kept::read(kept);
    let missing: Vec<&(Vec<String>, u64)> = wanted.iter().filter(|(graphs, pass)| names.get(graphs, *pass).is_none()).collect();
    if missing.is_empty() {
        return Ok(names);
    }
    let patch = started.parent().unwrap_or(Path::new("."));
    let level_gen = crate::level_gen::client::addresses_in(exe, patch)?;
    let at = addresses_for(exe).map(Ok).unwrap_or_else(|| MAPPING.addresses(exe, patch))?;
    let image = Image::parse(exe)?;
    let mut machine = match Machine::load(&image, level_gen, files, ready_at) {
        Ok(machine) => machine,
        Err(_) => {
            progress("Starting the game's shader system");
            let mut machine = Machine::load(&image, level_gen, files, started)?;
            ready(&mut machine, at)?;
            let partial = ready_at.with_extension("part");
            if machine.save(&partial).is_ok() {
                let _ = std::fs::rename(&partial, ready_at);
            }
            machine
        }
    };
    machine.ready_file_system()?;
    machine.cpu.max_steps = 2_000_000_000;
    machine.keep_numbers(at.numbered);
    progress("Naming the game's shaders");
    let mut numbers_of: BTreeMap<Vec<String>, Vec<Option<u32>>> = BTreeMap::new();
    for (graphs, pass) in missing {
        let list: Vec<&str> = graphs.iter().map(String::as_str).collect();
        let mut named = name(&mut machine, at, &list, *pass)?;
        let parents = super::params::parents(graphs, read)?;
        if named.numbers.is_empty() {
            named.numbers = numbers_of.get(&parents).cloned().unwrap_or_default();
        } else if numbers_of.get(&parents).is_some_and(|n| *n != named.numbers) {
            return Err("the client numbers the constants of one set of graphs two ways".into());
        } else {
            numbers_of.insert(parents, named.numbers.clone());
        }
        names.pipelines.insert(key(graphs, *pass), named);
    }
    let partial = kept.with_extension("part");
    if std::fs::write(&partial, serde_json::to_vec(&names).map_err(|e| e.to_string())?).is_ok() {
        let _ = std::fs::rename(&partial, kept);
    }
    if addresses_for(exe).is_none() {
        MAPPING.learn(exe, &at, patch);
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tile_lists_its_graphs_as_the_client_does() {
        let plain: Value = serde_json::json!({"graphinstances": []});
        assert_eq!(tile_graphs("a.mat", &plain, 0b11), vec![vec![BASE, TERRAIN, "a.mat", ATTRIBUTES[0].1, ATTRIBUTES[1].1]]);
        let roof: Value = serde_json::json!({"roofsection": true});
        assert_eq!(tile_graphs("a.mat", &roof, 0x40), vec![vec![BASE, TERRAIN, "a.mat", ATTRIBUTES[2].1, ROOF_FADE]]);
        let water: Value = serde_json::json!({"shadertype": "NonsplashyFlowingWater"});
        assert_eq!(tile_graphs("w.mat", &water, 0), vec![vec![BASE, FLOWING], vec![BASE, "w.mat", FLOWING_WET]]);
    }
}
