//! The game's compiled shaders as it ships them under `shadercachevulkan/`: a header naming the entry point and the stage's inputs, the SPIR-V that DXC wrote, and nine bytes after it.

use spirv_cross2::compile::glsl::GlslVersion;
use spirv_cross2::compile::CompilableTarget;
use spirv_cross2::handle::{Handle, TypeId};
use spirv_cross2::reflect::{DecorationValue, ResourceType, ScalarKind, TypeInner};
use spirv_cross2::spirv::Decoration;
use spirv_cross2::targets::Glsl;
use spirv_cross2::{Compiler, Module, SpirvCrossError};

const MAGIC: [u8; 4] = [0x03, 0x02, 0x23, 0x07];
const TRAILER: usize = 9;

/// Where the shipped Vulkan shader of a cache name sits in the index.
pub fn path(name: &str) -> String {
    format!("shadercachevulkan/{}/{name}", &name[..2.min(name.len())])
}

/// The SPIR-V words of a shipped shader file.
pub fn spirv(file: &[u8]) -> Result<Vec<u32>, String> {
    let start = memchr::memmem::find_iter(file, &MAGIC)
        .find(|&at| at >= 4 && u32::from_le_bytes(file[at - 4..at].try_into().unwrap()) as usize + at + TRAILER == file.len())
        .ok_or("no SPIR-V module whose length fits the file")?;
    let end = file.len() - TRAILER;
    if !(end - start).is_multiple_of(4) {
        return Err(format!("the module is {} bytes, not whole words", end - start));
    }
    Ok(file[start..end].as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect())
}

/// A stage made into OpenGL source, with the names its resources are bound by.
#[derive(Debug, Clone)]
pub struct Converted {
    pub source: String,
    /// Each uniform block (`cpass_cb`), with the binding it was given.
    pub blocks: Vec<Block>,
    /// Each storage buffer, with the binding it was given and the layout of one element of its array.
    pub buffers: Vec<Block>,
    /// Each sampler uniform in the source, with the game's texture and sampler it combines; a texel buffer has no sampler.
    pub textures: Vec<Sampled>,
    /// A vertex stage's inputs by semantic, with the location each was given.
    pub inputs: Vec<(String, u32)>,
}

/// Where a vertex stage reads each semantic the meshes carry: the game's `COLOR0` is the vertex colour, `COLOR3` the second UV set and `COLOR4` the group id.
pub const ATTRIBUTES: [(&str, u32); 7] = [("POSITION", 0), ("NORMAL", 1), ("TANGENT", 2), ("TEXCOORD0", 3), ("COLOR0", 4), ("COLOR3", 5), ("COLOR4", 6)];

/// The binding a uniform block or storage buffer takes in every stage, so a vertex and a pixel stage link; anything else takes one past these.
const UNIFORM_BINDINGS: [&str; 3] = ["cpass_cb", "cpipeline_cb", "cobject_cb"];
const STORAGE_BINDINGS: [&str; 5] = ["scene_infos", "dynamic_light_infos", "point_light_infos", "spline_lut", "light_indices"];

fn binding_of(table: &[&str], name: &str, spare: &mut u32) -> u32 {
    match table.iter().position(|n| *n == name) {
        Some(at) => at as u32,
        None => {
            *spare += 1;
            *spare - 1
        }
    }
}

/// `texelFetch` on a texel buffer read as an array of the storage buffer it is rewritten to.
fn texel_buffer_as_storage(source: &str, uniform: &str, binding: u32) -> Result<String, String> {
    let (vector, scalar) = ["usamplerBuffer", "isamplerBuffer", "samplerBuffer"]
        .iter()
        .zip([("uvec4", "uint"), ("ivec4", "int"), ("vec4", "float")])
        .find(|(ty, _)| source.contains(&format!("uniform {ty} {uniform};")))
        .map(|(_, types)| types)
        .ok_or_else(|| format!("{uniform} is not declared as a texel buffer"))?;
    let declared = ["usamplerBuffer", "isamplerBuffer", "samplerBuffer"].iter().map(|ty| format!("uniform {ty} {uniform};")).find(|d| source.contains(d.as_str())).unwrap_or_default();
    let mut out = source.replacen(&declared, &format!("layout(binding = {binding}, std430) readonly buffer {uniform}_block\n{{\n    {scalar} {uniform}[];\n}};"), 1);
    for (call, wrap) in [("texelFetch", true), ("textureSize", false)] {
        let opening = format!("{call}({uniform}");
        while let Some(at) = out.find(&opening) {
            let mut depth = 0;
            let mut end = None;
            for (i, c) in out[at..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(at + i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let end = end.ok_or_else(|| format!("a {call} on {uniform} does not close"))?;
            let inner = &out[at + opening.len()..end];
            let replaced = match wrap {
                true => format!("{vector}({uniform}[{}])", inner.trim_start_matches(',').trim()),
                false => format!("int({uniform}.length())"),
            };
            out.replace_range(at..=end, &replaced);
        }
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct Block {
    pub name: String,
    pub binding: u32,
    pub size: usize,
    pub fields: Vec<Field>,
}

/// A member of a block as the game's source lays it out; an array of structures keeps its stride and the fields of one element.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub offset: u32,
    pub size: usize,
    pub stride: Option<u32>,
    pub fields: Vec<Field>,
    /// Whether it holds whole numbers, not floats.
    pub integer: bool,
    /// Whether the stage reads it; known for a block's own members only.
    pub used: bool,
}

impl Block {
    /// The field at a path of names, such as `["instances", "world_transform"]`, and its offset from the block's start for element 0 of any array on the way.
    pub fn find(&self, path: &[&str]) -> Option<(&Field, u32)> {
        let mut fields = &self.fields;
        let mut base = 0;
        let mut found = None;
        for name in path {
            let field = fields.iter().find(|f| f.name == *name)?;
            base += field.offset;
            fields = &field.fields;
            found = Some(field);
        }
        Some((found?, base))
    }
}

fn layout(compiler: &Compiler<Glsl>, ty: Handle<TypeId>) -> Result<(usize, Vec<Field>), SpirvCrossError> {
    let TypeInner::Struct(structure) = compiler.type_description(ty)?.inner else {
        return Ok((0, Vec::new()));
    };
    let mut fields = Vec::new();
    for member in &structure.members {
        let name = member.name.as_ref().map(|n| n.to_string()).unwrap_or_else(|| format!("_m{}", member.index));
        let inner = compiler.type_description(member.id)?.inner;
        let integer = matches!(&inner, TypeInner::Scalar(scalar) | TypeInner::Vector { scalar, .. } if matches!(scalar.kind, ScalarKind::Int | ScalarKind::Uint));
        let (stride, inner) = match inner {
            TypeInner::Array { base, stride, .. } => (stride, layout(compiler, base)?.1),
            TypeInner::Struct(_) => (None, layout(compiler, member.id)?.1),
            _ => (None, Vec::new()),
        };
        fields.push(Field { name, offset: member.offset, size: member.size, stride, fields: inner, integer, used: false });
    }
    Ok((structure.size, fields))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sampled {
    pub uniform: String,
    pub texture: String,
    pub sampler: Option<String>,
}

fn named(name: &str) -> String {
    name.strip_prefix("type.").unwrap_or(name).to_string()
}

/// `spirv` as GLSL 4.30, its clip space turned to OpenGL's so it draws into the same picture as the preview's own shaders. Blocks and buffers take the bindings the tables give by name, textures are named for their stage, a vertex stage's inputs take the locations [`ATTRIBUTES`] gives by semantic (any other is left at a free location, where the attribute's default is read), and a texel buffer is read as a storage buffer.
pub fn to_glsl(spirv: &[u32]) -> Result<Converted, String> {
    let attributes = &ATTRIBUTES;
    let fail = |e: spirv_cross2::SpirvCrossError| e.to_string();
    let mut compiler = Compiler::<Glsl>::new(Module::from_words(spirv)).map_err(fail)?;
    let vertex = compiler.execution_model().map_err(fail)? == spirv_cross2::spirv::ExecutionModel::Vertex;
    let stage = if vertex { "vs" } else { "ps" };
    let proof = compiler.create_dummy_sampler_for_combined_images().map_err(fail)?;
    compiler.build_combined_image_samplers(proof).map_err(fail)?;
    let mut textures = Vec::new();
    let pairs: Vec<_> = compiler.combined_image_samplers().map_err(fail)?.collect();
    for pair in pairs {
        let texture = compiler.name(pair.image_id).map_err(fail)?.map(|s| s.to_string()).unwrap_or_default();
        let sampler = compiler.name(pair.sampler_id).map_err(fail)?.map(|s| s.to_string()).unwrap_or_default();
        let uniform = format!("{stage}_texture_{}", textures.len());
        compiler.set_name(pair.combined_id, uniform.as_str()).map_err(fail)?;
        textures.push(Sampled { uniform, texture, sampler: Some(sampler) });
    }
    let resources = compiler.shader_resources().map_err(fail)?;
    let mut blocks = Vec::new();
    let mut buffers = Vec::new();
    let mut spare_storage = STORAGE_BINDINGS.len() as u32;
    for (ty, list, table) in [(ResourceType::UniformBuffer, &mut blocks, &UNIFORM_BINDINGS[..]), (ResourceType::StorageBuffer, &mut buffers, &STORAGE_BINDINGS[..])] {
        let found: Vec<_> = resources.resources_for_type(ty).map_err(fail)?.collect();
        let mut spare = table.len() as u32;
        for resource in found {
            let binding = binding_of(table, &named(&resource.name), &mut spare);
            compiler.set_decoration(resource.id, Decoration::DescriptorSet, DecorationValue::unset()).map_err(fail)?;
            compiler.set_decoration(resource.id, Decoration::Binding, Some(binding)).map_err(fail)?;
            let (mut size, mut fields) = layout(&compiler, resource.base_type_id).map_err(fail)?;
            for range in compiler.active_buffer_ranges(resource.id).map_err(fail)? {
                if let Some(field) = fields.get_mut(range.index as usize) {
                    field.used = true;
                }
            }
            if matches!(ty, ResourceType::StorageBuffer) {
                if let Some(array) = fields.first().filter(|f| f.stride.is_some()).cloned() {
                    size = array.stride.unwrap_or(0) as usize;
                    fields = array.fields;
                }
            }
            list.push(Block { name: named(&resource.name), binding, size, fields });
        }
        if matches!(ty, ResourceType::StorageBuffer) {
            spare_storage = spare;
        }
    }
    let mut semantics = Vec::new();
    if vertex {
        let inputs: Vec<_> = resources.resources_for_type(ResourceType::StageInput).map_err(fail)?.collect();
        let mut spare = attributes.iter().map(|(_, at)| at + 1).max().unwrap_or(0);
        for input in inputs {
            let semantic = input.name.strip_prefix("in.var.").unwrap_or(&input.name).to_string();
            let location = attributes.iter().find(|(name, _)| *name == semantic).map(|(_, at)| *at).unwrap_or_else(|| {
                spare += 1;
                spare - 1
            });
            compiler.set_decoration(input.id, Decoration::Location, Some(location)).map_err(fail)?;
            semantics.push((semantic, location));
        }
    }
    for ty in [ResourceType::SampledImage, ResourceType::SeparateImage] {
        let found: Vec<_> = resources.resources_for_type(ty).map_err(fail)?.collect();
        for resource in found {
            compiler.set_decoration(resource.id, Decoration::DescriptorSet, DecorationValue::unset()).map_err(fail)?;
            compiler.set_decoration(resource.id, Decoration::Binding, DecorationValue::unset()).map_err(fail)?;
            let name = resource.name.to_string();
            let is_buffer = matches!(ty, ResourceType::SeparateImage) && !textures.iter().any(|t: &Sampled| t.texture == name);
            if is_buffer {
                let uniform = format!("{stage}_texels_{}", textures.len());
                compiler.set_name(resource.id, uniform.as_str()).map_err(fail)?;
                textures.push(Sampled { uniform, texture: name, sampler: None });
            }
        }
    }
    let mut options = Glsl::options();
    options.version = GlslVersion::Glsl430;
    options.common.fixup_clipspace = true;
    // The game's vertex stages turn the picture upside down for Vulkan, and this turns it back.
    options.common.flip_vertex_y = vertex;
    // Every draw starts at instance 0, which spares the stage an extension the driver may lack.
    options.support_nonzero_base_instance = false;
    let mut source = compiler.compile(&options).map_err(fail)?.to_string();
    for texture in textures.iter().filter(|t| t.sampler.is_none()) {
        let binding = binding_of(&STORAGE_BINDINGS, &texture.texture, &mut spare_storage);
        source = texel_buffer_as_storage(&source, &texture.uniform, binding)?;
        buffers.push(Block { name: texture.texture.clone(), binding, size: 4, fields: Vec::new() });
    }
    Ok(Converted { source, blocks, buffers, textures, inputs: semantics })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_is_found_by_the_length_before_it() {
        let module = [0x0723_0203u32, 0x0001_0300, 0x000e_0000, 1, 0];
        let mut file = b"\x12main\0\0\0\0POSITION\0".to_vec();
        file.extend_from_slice(&((module.len() * 4) as u32).to_le_bytes());
        file.extend(module.iter().flat_map(|w| w.to_le_bytes()));
        file.extend_from_slice(&[0, 0, 0, 0, 0, 1, 2, 3, 4]);
        assert_eq!(spirv(&file).unwrap(), module);
        file.pop();
        assert!(spirv(&file).is_err());
    }

    #[test]
    fn a_name_is_found_under_its_first_two_digits() {
        assert_eq!(path("65585bbdba62e9639e451badaa72399d"), "shadercachevulkan/65/65585bbdba62e9639e451badaa72399d");
    }
}
