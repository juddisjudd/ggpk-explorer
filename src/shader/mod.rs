//! Materials drawn with the game's own shaders: the client names each material's shaders, and the shipped Vulkan cache holds them compiled.

pub mod cache;
pub mod ffx;
pub mod graph;
pub mod names;
pub mod params;
mod client;

#[cfg(test)]
mod tests {
    use super::*;

    fn read(index: &crate::bundles::index::Index, reader: &crate::ggpk::reader::GgpkReader, path: &str) -> Option<Vec<u8>> {
        let file = crate::bundles::extract::find_file_info_by_path(index, path)?;
        crate::bundles::extract::extract_bundle_file_sync(file, index, Some(reader), None)
    }

    #[test]
    #[ignore]
    fn a_shipped_shader_converts_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let names = std::env::var("SHADER_CONVERT").unwrap_or_else(|_| "65585bbdba62e9639e451badaa72399d,33076e8f1855f93714f92c774cfa361f".into());
        for name in names.split(',') {
            let file = read(&index, &reader, &cache::path(name)).unwrap_or_else(|| panic!("{name} is not shipped"));
            let converted = cache::to_glsl(&cache::spirv(&file).unwrap()).unwrap_or_else(|e| panic!("{name}: {e}"));
            let names = |blocks: &[cache::Block]| blocks.iter().map(|b| format!("{} {} bytes", b.name, b.size)).collect::<Vec<_>>();
            println!("{name}: {} bytes, blocks {:?}, buffers {:?}, {} textures", converted.source.len(), names(&converted.blocks), names(&converted.buffers), converted.textures.len());
            for block in converted.blocks.iter().chain(&converted.buffers) {
                assert!(block.fields.iter().all(|f| !f.name.is_empty()));
                if std::env::var("SHADER_FIELDS").is_ok() {
                    for field in &block.fields {
                        println!("  field {}.{} {} {}", block.name, field.name, field.offset, field.size);
                    }
                }
                for path in [&["scene_view_projection_transform"][..], &["instances", "world_transform"], &["light_matrix"], &["position"]] {
                    if let Some((field, at)) = block.find(path) {
                        println!("  {}.{} at {at}, {} bytes", block.name, path.join("."), field.size);
                    }
                }
            }
            for texture in &converted.textures {
                println!("  {} = {} through {:?}", texture.uniform, texture.texture, texture.sampler);
            }
            if let Ok(dir) = std::env::var("SHADER_GLSL_OUT") {
                std::fs::write(std::path::Path::new(&dir).join(format!("{name}.glsl")), &converted.source).unwrap();
            }
        }
    }

    #[test]
    #[ignore]
    fn the_whole_node_library_reads_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let mut total = 0;
        for path in ffx::LIBRARY {
            let data = read(&index, &reader, path).unwrap_or_else(|| panic!("{path} is not in the index"));
            let blocks = ffx::parse(&crate::parsers::utils::decode_text_lossy(&data)).unwrap_or_else(|e| panic!("{path}: {e}"));
            total += blocks.len();
        }
        println!("{total} blocks");
        assert!(total > 1700, "every fragment, extension point, declaration and group: {total}");
    }

    #[test]
    #[ignore]
    fn graphs_read_real_data() {
        let files = crate::parsers::real_files("fxgraph", 3000);
        let mut other = std::collections::BTreeMap::<String, usize>::new();
        for (path, data) in &files {
            let graph = graph::Graph::parse(data).unwrap_or_else(|e| panic!("{path}: {e}"));
            for key in graph.other.keys().chain(graph.nodes.iter().flat_map(|n| n.other.keys())) {
                *other.entry(key.clone()).or_default() += 1;
            }
        }
        println!("{} graphs; keys not read: {other:?}", files.len());
        assert!(files.len() > 2000);
    }
}
