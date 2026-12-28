//! The game's shader node source and graphs, as text files in the install.

pub mod ffx;
pub mod graph;

#[cfg(test)]
mod tests {
    use super::*;

    fn read(index: &crate::bundles::index::Index, reader: &crate::ggpk::reader::GgpkReader, path: &str) -> Option<Vec<u8>> {
        let file = crate::bundles::extract::find_file_info_by_path(index, path)?;
        crate::bundles::extract::extract_bundle_file_sync(file, index, Some(reader), None)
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
