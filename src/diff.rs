use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::bundles::index::{is_shader_cache_path, murmur_hash64a, Index, GGPK_LOOSE_FILE_SENTINEL};
use crate::bundles::steam::LOOSE_FILE_SENTINEL;
use crate::dat::table_store;
use crate::settings::Game;

pub const SNAPSHOT_DIR: &str = "snapshots";
pub const SNAPSHOT_EXT: &str = "snapshot";

// Distinct from legacy uncompressed bincode (which starts with the u64 byte length of patch_version).
const SNAPSHOT_ZSTD_MAGIC: &[u8; 8] = b"GGPKZST1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotMeta {
    pub patch_version: String,
    pub source: String,
    pub created_at: i64,
    pub file_count: u64,
    pub bundle_count: u64,
}

impl SnapshotMeta {
    pub fn created_at_label(&self) -> String {
        chrono::DateTime::from_timestamp(self.created_at, 0)
            .map(|dt| dt.format("%Y-%m-%d %H:%M UTC").to_string())
            .unwrap_or_else(|| "Unknown".to_string())
    }
}

pub fn snapshot_dir(game: Game) -> PathBuf {
    let dir = crate::settings::AppSettings::cache_dir(game).join(SNAPSHOT_DIR);
    if !dir.exists() {
        let _ = std::fs::create_dir_all(&dir);
    }
    dir
}

fn safe_version_slug(version: &str) -> String {
    let slug: String = version
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    if slug.is_empty() { "unknown".to_string() } else { slug }
}

pub fn save_snapshot(meta: &SnapshotMeta, index: &Index, game: Game) -> io::Result<PathBuf> {
    let filename = format!("{}_{}.{}", meta.created_at, safe_version_slug(&meta.patch_version), SNAPSHOT_EXT);
    let path = snapshot_dir(game).join(filename);
    let tmp_path = path.with_extension(format!("{}.tmp.{}", SNAPSHOT_EXT, std::process::id()));
    let result = (|| -> io::Result<()> {
        let file = std::fs::File::create(&tmp_path)?;
        let mut writer = io::BufWriter::new(file);
        write_snapshot(&mut writer, meta, index)?;
        writer.flush()?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp_path, &path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(path)
}

fn write_snapshot(mut writer: impl Write, meta: &SnapshotMeta, index: &Index) -> io::Result<()> {
    writer.write_all(SNAPSHOT_ZSTD_MAGIC)?;
    bincode::serialize_into(&mut writer, meta).map_err(io::Error::other)?;
    let mut encoder = zstd::stream::write::Encoder::new(writer, 3)?;
    bincode::serialize_into(&mut encoder, &(&index.bundles, &index.files)).map_err(io::Error::other)?;
    encoder.finish()?;
    Ok(())
}

fn read_snapshot_meta_from(mut reader: impl Read) -> io::Result<SnapshotMeta> {
    let mut magic = [0u8; 8];
    reader.read_exact(&mut magic)?;
    if &magic == SNAPSHOT_ZSTD_MAGIC {
        bincode::deserialize_from(reader).map_err(io::Error::other)
    } else {
        bincode::deserialize_from(magic.as_slice().chain(reader)).map_err(io::Error::other)
    }
}

fn read_snapshot(mut reader: impl Read) -> io::Result<(SnapshotMeta, Index)> {
    let mut magic = [0u8; 8];
    reader.read_exact(&mut magic)?;
    if &magic == SNAPSHOT_ZSTD_MAGIC {
        let meta: SnapshotMeta = bincode::deserialize_from(&mut reader).map_err(io::Error::other)?;
        let decoder = zstd::stream::read::Decoder::new(reader)?;
        let (bundles, files) = bincode::deserialize_from(decoder).map_err(io::Error::other)?;
        Ok((meta, Index { bundles, files, ..Index::default() }))
    } else {
        let (meta, (bundles, files)) = bincode::deserialize_from(magic.as_slice().chain(reader)).map_err(io::Error::other)?;
        Ok((meta, Index { bundles, files, ..Index::default() }))
    }
}

pub fn take_snapshot(index: &Index, patch_version: &str, source: &str, game: Game) -> io::Result<PathBuf> {
    let meta = SnapshotMeta {
        patch_version: patch_version.to_string(),
        source: source.to_string(),
        created_at: chrono::Utc::now().timestamp(),
        file_count: index.files.len() as u64,
        bundle_count: index.bundles.len() as u64,
    };
    save_snapshot(&meta, index, game)
}

pub fn read_snapshot_meta(path: &Path) -> io::Result<SnapshotMeta> {
    let file = std::fs::File::open(path)?;
    read_snapshot_meta_from(io::BufReader::new(file))
}

pub fn load_snapshot(path: &Path) -> io::Result<(SnapshotMeta, Index)> {
    read_snapshot(io::BufReader::new(std::fs::File::open(path)?))
}

pub fn list_snapshots(game: Game) -> Vec<(PathBuf, SnapshotMeta)> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(snapshot_dir(game)) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some(SNAPSHOT_EXT) {
                continue;
            }
            if let Ok(meta) = read_snapshot_meta(&path) {
                out.push((path, meta));
            }
        }
    }
    out.sort_by(|a, b| b.1.created_at.cmp(&a.1.created_at));
    out
}

pub fn has_snapshot_for_version(patch_version: &str, game: Game) -> bool {
    list_snapshots(game).iter().any(|(_, m)| m.patch_version == patch_version)
}

#[derive(Debug, Clone)]
pub struct DiffEntry {
    pub path_hash: u64,
    pub path: String,
    pub old_size: Option<u32>,
    pub new_size: Option<u32>,
}

impl DiffEntry {
    pub fn display_path(&self) -> String {
        if self.path.is_empty() {
            format!("<unresolved {:016x}>", self.path_hash)
        } else {
            self.path.clone()
        }
    }

    pub fn size_delta(&self) -> i64 {
        self.new_size.unwrap_or(0) as i64 - self.old_size.unwrap_or(0) as i64
    }

    pub fn top_folder(&self) -> &str {
        if self.path.is_empty() {
            "<unresolved>"
        } else if let Some((first, _)) = self.path.split_once('/') {
            first
        } else {
            "<root>"
        }
    }

    pub fn table_stem(&self, game: Game) -> Option<String> {
        let lower = self.path.to_ascii_lowercase();
        let rest = lower.strip_prefix(table_store::table_dir(game))?;
        if rest.contains('/') {
            return None;
        }
        rest.strip_suffix(".datc64").map(str::to_string)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderBreakdown {
    pub folder: String,
    pub added: usize,
    pub removed: usize,
    pub modified: usize,
    pub touched: usize,
    pub net_bytes: i64,
}

impl FolderBreakdown {
    pub fn changed(&self) -> usize {
        self.added + self.removed + self.modified
    }
}

#[derive(Debug, Default)]
pub struct DiffResult {
    pub added: Vec<DiffEntry>,
    pub removed: Vec<DiffEntry>,
    pub modified: Vec<DiffEntry>,
    pub touched: Vec<DiffEntry>,
    pub same_size_dat_promoted: usize,
    pub unchanged_dat_filtered: usize,
    pub tables_only: bool,
}

impl DiffResult {
    pub fn total(&self) -> usize {
        self.added.len() + self.removed.len() + self.modified.len() + self.touched.len()
    }

    pub fn net_size_delta(&self) -> i64 {
        let sum = |list: &[DiffEntry]| list.iter().map(DiffEntry::size_delta).sum::<i64>();
        sum(&self.modified) + sum(&self.added) + sum(&self.removed)
    }

    pub fn folder_breakdown(&self) -> Vec<FolderBreakdown> {
        let mut folders: BTreeMap<String, FolderBreakdown> = BTreeMap::new();
        for (slot, list) in [(0, &self.added), (1, &self.removed), (2, &self.modified), (3, &self.touched)] {
            for entry in list {
                let key = entry.top_folder().to_ascii_lowercase();
                let row = folders.entry(key).or_insert_with(|| FolderBreakdown {
                    folder: entry.top_folder().to_string(),
                    added: 0,
                    removed: 0,
                    modified: 0,
                    touched: 0,
                    net_bytes: 0,
                });
                match slot {
                    0 => {
                        row.added += 1;
                        row.net_bytes += entry.size_delta();
                    }
                    1 => {
                        row.removed += 1;
                        row.net_bytes += entry.size_delta();
                    }
                    2 => {
                        row.modified += 1;
                        row.net_bytes += entry.size_delta();
                    }
                    _ => row.touched += 1,
                }
            }
        }
        let mut rows: Vec<FolderBreakdown> = folders.into_values().collect();
        rows.sort_unstable_by(|a, b| {
            b.changed()
                .cmp(&a.changed())
                .then_with(|| b.touched.cmp(&a.touched))
                .then_with(|| a.folder.cmp(&b.folder))
        });
        rows
    }

    /// Byte-checks top-level `.datc64` tables, dropping unchanged repacks and promoting same-size edits to `modified`.
    pub fn refine_with_tables(&mut self, game: Game, old_tables: &HashMap<String, Vec<u8>>, new_tables: &HashMap<String, Vec<u8>>) {
        if old_tables.is_empty() || new_tables.is_empty() {
            return;
        }
        let old_lower: HashMap<String, &Vec<u8>> = old_tables.iter().map(|(k, v)| (k.to_ascii_lowercase(), v)).collect();
        let new_lower: HashMap<String, &Vec<u8>> = new_tables.iter().map(|(k, v)| (k.to_ascii_lowercase(), v)).collect();

        let mut already_listed: HashSet<String> = HashSet::new();
        for list in [&self.added, &self.removed, &self.modified] {
            for e in list {
                if e.table_stem(game).is_some() {
                    already_listed.insert(e.path.to_ascii_lowercase());
                }
            }
        }

        let mut promoted = Vec::new();
        let mut kept_touched = Vec::with_capacity(self.touched.len());
        let mut checked_paths: HashSet<String> = HashSet::new();
        for entry in self.touched.drain(..) {
            if entry.table_stem(game).is_some() {
                let lower = entry.path.to_ascii_lowercase();
                if let (Some(ob), Some(nb)) = (old_lower.get(&lower), new_lower.get(&lower)) {
                    checked_paths.insert(lower);
                    if ob == nb {
                        self.unchanged_dat_filtered += 1;
                    } else {
                        self.same_size_dat_promoted += 1;
                        promoted.push(entry);
                    }
                    continue;
                }
            }
            kept_touched.push(entry);
        }
        self.touched = kept_touched;

        // Also catch same-size in-place edits whose bundle offset and bundle size did not move.
        for (lower_path, nb) in &new_lower {
            if already_listed.contains(lower_path) || checked_paths.contains(lower_path) {
                continue;
            }
            if let Some(ob) = old_lower.get(lower_path) {
                if ob != nb {
                    let hash = murmur_hash64a(lower_path.as_bytes());
                    self.same_size_dat_promoted += 1;
                    promoted.push(DiffEntry {
                        path_hash: hash,
                        path: lower_path.clone(),
                        old_size: Some(ob.len().min(u32::MAX as usize) as u32),
                        new_size: Some(nb.len().min(u32::MAX as usize) as u32),
                    });
                }
            }
        }

        if !promoted.is_empty() {
            self.modified.extend(promoted);
            sort_entries(&mut self.modified);
        }
    }
}

fn sort_entries(entries: &mut [DiffEntry]) {
    entries.sort_unstable_by(|a, b| {
        a.path
            .is_empty()
            .cmp(&b.path.is_empty())
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.path_hash.cmp(&b.path_hash))
    });
}

fn is_loose(f: &crate::bundles::index::FileInfo) -> bool {
    f.bundle_index == GGPK_LOOSE_FILE_SENTINEL || f.bundle_index == LOOSE_FILE_SENTINEL
}

fn bundle_of<'a>(index: &'a Index, f: &crate::bundles::index::FileInfo) -> Option<(&'a str, u32)> {
    index
        .bundles
        .get(f.bundle_index as usize)
        .map(|b| (b.name.as_str(), b.uncompressed_size))
}

pub fn diff_indexes(old: &Index, new: &Index) -> DiffResult {
    let include_loose = old.files.values().any(is_loose) && new.files.values().any(is_loose);
    let skip = |f: &crate::bundles::index::FileInfo| -> bool {
        (!include_loose && is_loose(f)) || is_shader_cache_path(&f.path)
    };

    let mut result = DiffResult::default();

    for (hash, nf) in &new.files {
        if skip(nf) {
            continue;
        }
        match old.files.get(hash).filter(|of| !skip(of)) {
            None => result.added.push(DiffEntry {
                path_hash: *hash,
                path: nf.path.clone(),
                old_size: None,
                new_size: Some(nf.file_size),
            }),
            Some(of) => {
                if of.file_size != nf.file_size {
                    result.modified.push(DiffEntry {
                        path_hash: *hash,
                        path: if nf.path.is_empty() { of.path.clone() } else { nf.path.clone() },
                        old_size: Some(of.file_size),
                        new_size: Some(nf.file_size),
                    });
                } else if !is_loose(of) && !is_loose(nf) {
                    let moved = of.file_offset != nf.file_offset
                        || bundle_of(old, of) != bundle_of(new, nf);
                    if moved {
                        result.touched.push(DiffEntry {
                            path_hash: *hash,
                            path: if nf.path.is_empty() { of.path.clone() } else { nf.path.clone() },
                            old_size: Some(of.file_size),
                            new_size: Some(nf.file_size),
                        });
                    }
                }
            }
        }
    }

    for (hash, of) in &old.files {
        if skip(of) {
            continue;
        }
        if new.files.get(hash).filter(|nf| !skip(nf)).is_none() {
            result.removed.push(DiffEntry {
                path_hash: *hash,
                path: of.path.clone(),
                old_size: Some(of.file_size),
                new_size: None,
            });
        }
    }

    sort_entries(&mut result.added);
    sort_entries(&mut result.removed);
    sort_entries(&mut result.modified);
    sort_entries(&mut result.touched);

    result
}

/// Diffs two sets of top-level DAT tables by exact byte content when no full index snapshot is available.
pub fn diff_table_maps(old_tables: &HashMap<String, Vec<u8>>, new_tables: &HashMap<String, Vec<u8>>) -> DiffResult {
    let old_lower: HashMap<String, (&String, &Vec<u8>)> = old_tables.iter().map(|(k, v)| (k.to_ascii_lowercase(), (k, v))).collect();
    let new_lower: HashMap<String, (&String, &Vec<u8>)> = new_tables.iter().map(|(k, v)| (k.to_ascii_lowercase(), (k, v))).collect();

    let mut result = DiffResult { tables_only: true, ..Default::default() };

    for (lower, (path, nb)) in &new_lower {
        let hash = murmur_hash64a(lower.as_bytes());
        let new_size = nb.len().min(u32::MAX as usize) as u32;
        match old_lower.get(lower) {
            None => result.added.push(DiffEntry {
                path_hash: hash,
                path: (*path).clone(),
                old_size: None,
                new_size: Some(new_size),
            }),
            Some((_, ob)) if ob != nb => {
                let old_size = ob.len().min(u32::MAX as usize) as u32;
                result.modified.push(DiffEntry {
                    path_hash: hash,
                    path: (*path).clone(),
                    old_size: Some(old_size),
                    new_size: Some(new_size),
                });
            }
            Some(_) => {}
        }
    }

    for (lower, (path, ob)) in &old_lower {
        if !new_lower.contains_key(lower) {
            let hash = murmur_hash64a(lower.as_bytes());
            result.removed.push(DiffEntry {
                path_hash: hash,
                path: (*path).clone(),
                old_size: Some(ob.len().min(u32::MAX as usize) as u32),
                new_size: None,
            });
        }
    }

    sort_entries(&mut result.added);
    sort_entries(&mut result.removed);
    sort_entries(&mut result.modified);

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundles::index::{BundleInfo, FileInfo};

    fn make_index(bundles: Vec<(&str, u32)>, files: Vec<(u64, u32, u32, u32, &str)>) -> Index {
        let bundles = bundles
            .into_iter()
            .map(|(name, size)| BundleInfo { name: name.to_string(), uncompressed_size: size })
            .collect();
        let mut map = HashMap::new();
        for (hash, bundle_index, offset, size, path) in files {
            map.insert(
                hash,
                FileInfo {
                    path_hash: hash,
                    bundle_index,
                    file_offset: offset,
                    file_size: size,
                    path: path.to_string(),
                },
            );
        }
        Index { bundles, files: map, ..Index::default() }
    }

    #[test]
    fn diff_detects_all_categories() {
        let old = make_index(
            vec![("a.bundle.bin", 1000), ("b.bundle.bin", 2000)],
            vec![
                (1, 0, 0, 100, "data/kept.dat"),
                (2, 0, 100, 50, "data/resized.dat"),
                (3, 1, 0, 75, "data/gone.dat"),
                (4, 1, 75, 25, "data/moved.txt"),
            ],
        );
        let new = make_index(
            vec![("a.bundle.bin", 1000), ("b.bundle.bin", 1800)],
            vec![
                (1, 0, 0, 100, "data/kept.dat"),
                (2, 0, 100, 60, "data/resized.dat"),
                (4, 1, 0, 25, "data/moved.txt"),
                (5, 1, 25, 10, "data/fresh.dat"),
            ],
        );

        let diff = diff_indexes(&old, &new);
        assert_eq!(diff.added.len(), 1);
        assert_eq!(diff.added[0].path, "data/fresh.dat");
        assert_eq!(diff.removed.len(), 1);
        assert_eq!(diff.removed[0].path, "data/gone.dat");
        assert_eq!(diff.modified.len(), 1);
        assert_eq!(diff.modified[0].path, "data/resized.dat");
        assert_eq!(diff.modified[0].old_size, Some(50));
        assert_eq!(diff.modified[0].new_size, Some(60));
        assert_eq!(diff.modified[0].size_delta(), 10);
        assert_eq!(diff.touched.len(), 1);
        assert_eq!(diff.touched[0].path, "data/moved.txt");
        assert_eq!(diff.net_size_delta(), 10 + 10 - 75);
    }

    #[test]
    fn diff_skips_loose_when_only_one_side_has_them() {
        let old = make_index(vec![("a.bundle.bin", 100)], vec![(1, 0, 0, 10, "data/x.dat")]);
        let new = make_index(
            vec![("a.bundle.bin", 100)],
            vec![
                (1, 0, 0, 10, "data/x.dat"),
                (2, GGPK_LOOSE_FILE_SENTINEL, 0, 500, "FMOD/audio.bank"),
            ],
        );
        let diff = diff_indexes(&old, &new);
        assert_eq!(diff.total(), 0);
    }

    #[test]
    fn diff_compares_loose_sizes_when_both_sides_have_them() {
        let old = make_index(vec![], vec![(2, GGPK_LOOSE_FILE_SENTINEL, 0, 500, "FMOD/audio.bank")]);
        let new = make_index(vec![], vec![(2, GGPK_LOOSE_FILE_SENTINEL, 0, 600, "FMOD/audio.bank")]);
        let diff = diff_indexes(&old, &new);
        assert_eq!(diff.modified.len(), 1);
        assert_eq!(diff.total(), 1);
    }

    #[test]
    fn diff_ignores_shader_cache() {
        let old = make_index(vec![("a.bundle.bin", 100)], vec![]);
        let new = make_index(
            vec![("a.bundle.bin", 100)],
            vec![(9, 0, 0, 10, "shadercachedx12/ab/somehash")],
        );
        let diff = diff_indexes(&old, &new);
        assert_eq!(diff.total(), 0);
    }

    #[test]
    fn snapshot_meta_reads_without_decompressing_index() {
        let index = make_index(vec![("a.bundle.bin", 100)], vec![(1, 0, 0, 10, "data/x.dat")]);
        let meta = SnapshotMeta {
            patch_version: "1.2.3".to_string(),
            source: "test".to_string(),
            created_at: 1_700_000_000,
            file_count: 1,
            bundle_count: 1,
        };
        let mut bytes = Vec::new();
        write_snapshot(&mut bytes, &meta, &index).unwrap();
        assert!(bytes.starts_with(SNAPSHOT_ZSTD_MAGIC));
        let head = read_snapshot_meta_from(&bytes[..]).unwrap();
        assert_eq!(head.patch_version, "1.2.3");
        let (meta2, index2) = read_snapshot(&bytes[..]).unwrap();
        assert_eq!(meta2.file_count, 1);
        assert_eq!(index2.files.len(), 1);
    }

    #[test]
    fn legacy_uncompressed_snapshot_still_loads() {
        let index = make_index(vec![("a.bundle.bin", 100)], vec![(1, 0, 0, 10, "data/x.dat")]);
        let meta = SnapshotMeta {
            patch_version: "0.5.5.3".to_string(),
            source: "legacy".to_string(),
            created_at: 1_700_000_000,
            file_count: 1,
            bundle_count: 1,
        };
        let bytes = bincode::serialize(&(&meta, (&index.bundles, &index.files))).unwrap();
        let head = read_snapshot_meta_from(&bytes[..]).unwrap();
        assert_eq!(head.patch_version, "0.5.5.3");
        let (meta2, index2) = read_snapshot(&bytes[..]).unwrap();
        assert_eq!(meta2.source, "legacy");
        assert_eq!(index2.files.len(), 1);
    }

    #[test]
    fn refine_with_tables_promotes_same_size_edits_and_drops_unchanged_repacks() {
        let old = make_index(
            vec![("a.bundle.bin", 1000)],
            vec![
                (1, 0, 0, 10, "data/balance/repacked_same.datc64"),
                (2, 0, 10, 10, "data/balance/repacked_changed.datc64"),
                (3, 0, 20, 10, "data/balance/inplace_changed.datc64"),
            ],
        );
        let new = make_index(
            vec![("a.bundle.bin", 1000)],
            vec![
                (1, 0, 5, 10, "data/balance/repacked_same.datc64"),
                (2, 0, 15, 10, "data/balance/repacked_changed.datc64"),
                (3, 0, 20, 10, "data/balance/inplace_changed.datc64"),
            ],
        );
        let mut diff = diff_indexes(&old, &new);
        assert_eq!(diff.touched.len(), 2);
        assert_eq!(diff.modified.len(), 0);

        let old_tables = HashMap::from([
            ("data/balance/repacked_same.datc64".to_string(), vec![1, 2, 3]),
            ("data/balance/repacked_changed.datc64".to_string(), vec![1, 2, 3]),
            ("data/balance/inplace_changed.datc64".to_string(), vec![9, 9, 9]),
        ]);
        let new_tables = HashMap::from([
            ("data/balance/repacked_same.datc64".to_string(), vec![1, 2, 3]),
            ("data/balance/repacked_changed.datc64".to_string(), vec![1, 2, 4]),
            ("data/balance/inplace_changed.datc64".to_string(), vec![9, 9, 8]),
        ]);

        diff.refine_with_tables(Game::Poe2, &old_tables, &new_tables);
        assert_eq!(diff.unchanged_dat_filtered, 1);
        assert_eq!(diff.same_size_dat_promoted, 2);
        assert_eq!(diff.touched.len(), 0);
        let modified: Vec<&str> = diff.modified.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(modified, vec!["data/balance/inplace_changed.datc64", "data/balance/repacked_changed.datc64"]);
    }

    #[test]
    fn diff_table_maps_detects_added_removed_and_same_size_changes() {
        let old = HashMap::from([
            ("data/balance/a.datc64".to_string(), vec![1, 2]),
            ("data/balance/b.datc64".to_string(), vec![3, 4]),
            ("data/balance/same.datc64".to_string(), vec![5, 6]),
        ]);
        let new = HashMap::from([
            ("data/balance/a.datc64".to_string(), vec![1, 9]),
            ("data/balance/c.datc64".to_string(), vec![7, 8]),
            ("data/balance/same.datc64".to_string(), vec![5, 6]),
        ]);
        let diff = diff_table_maps(&old, &new);
        assert!(diff.tables_only);
        assert_eq!(diff.modified.len(), 1);
        assert_eq!(diff.added.len(), 1);
        assert_eq!(diff.removed.len(), 1);
        assert_eq!(diff.modified[0].path, "data/balance/a.datc64");
        assert_eq!(diff.added[0].path, "data/balance/c.datc64");
        assert_eq!(diff.removed[0].path, "data/balance/b.datc64");
    }

    #[test]
    fn folder_breakdown_ranks_by_changed_files() {
        let old = make_index(
            vec![("a.bundle.bin", 1000)],
            vec![
                (1, 0, 0, 100, "art/icon1.dds"),
                (2, 0, 100, 100, "data/a.datc64"),
                (3, 0, 200, 100, "data/b.datc64"),
            ],
        );
        let new = make_index(
            vec![("a.bundle.bin", 1000)],
            vec![
                (1, 0, 50, 100, "art/icon1.dds"),
                (2, 0, 100, 150, "data/a.datc64"),
                (3, 0, 250, 120, "data/b.datc64"),
            ],
        );
        let diff = diff_indexes(&old, &new);
        let folders = diff.folder_breakdown();
        assert_eq!(folders.len(), 2);
        assert_eq!(folders[0].folder, "data");
        assert_eq!(folders[0].modified, 2);
        assert_eq!(folders[0].net_bytes, 70);
        assert_eq!(folders[1].folder, "art");
        assert_eq!(folders[1].touched, 1);
    }
}

#[cfg(test)]
mod real_snapshot_tests {
    use super::*;

    #[test]
    #[ignore]
    fn patch_report_real_snapshots() {
        let snaps = list_snapshots(Game::Poe2);
        assert!(snaps.len() >= 2, "need two snapshots, found {}", snaps.len());
        let (new_path, new_meta) = &snaps[0];
        let (old_path, old_meta) = &snaps[1];
        println!(
            "old {} ({}, {} files)\nnew {} ({}, {} files)",
            old_meta.patch_version, old_meta.created_at_label(), old_meta.file_count,
            new_meta.patch_version, new_meta.created_at_label(), new_meta.file_count
        );

        let (_, old_index) = load_snapshot(old_path).unwrap();
        let (_, new_index) = load_snapshot(new_path).unwrap();
        let diff = diff_indexes(&old_index, &new_index);
        println!(
            "\nadded {}  removed {}  modified {}  touched {}  (total {})",
            diff.added.len(), diff.removed.len(), diff.modified.len(), diff.touched.len(), diff.total()
        );

        let rows = diff.folder_breakdown();
        println!("\n{:<28} {:>8} {:>8} {:>8} {:>8}", "top folder", "added", "removed", "modif", "touched");
        for row in rows.iter().take(25) {
            println!("{:<28} {:>8} {:>8} {:>8} {:>8}", row.folder, row.added, row.removed, row.modified, row.touched);
        }

        let is_data = |p: &str| p.starts_with("data/") && (p.ends_with(".datc64") || p.ends_with(".dat64") || p.ends_with(".dat"));
        println!("\n--- data tables ---");
        for (label, list) in [("added", &diff.added), ("removed", &diff.removed), ("modified", &diff.modified)] {
            let hits: Vec<String> = list.iter().map(|e| e.display_path()).filter(|p| is_data(p)).collect();
            println!("{} ({}):", label, hits.len());
            for p in &hits {
                println!("  {}", p);
            }
        }
        let touched_data = diff.touched.iter().map(|e| e.display_path()).filter(|p| is_data(p)).count();
        println!("touched (repacked, content may be unchanged): {}", touched_data);
    }
}
