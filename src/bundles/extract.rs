//! Reading single files out of the bundle system, from whichever source holds them.

use super::bundle::Bundle;
use super::cdn::CdnBundleLoader;
use super::index::{BundleInfo, FileInfo, Index, GGPK_LOOSE_FILE_SENTINEL};
use super::steam::{SteamBundleLoader, LOOSE_FILE_SENTINEL};
use crate::ggpk::reader::GgpkReader;

pub fn find_file_info_by_path<'a>(index: &'a Index, path: &str) -> Option<&'a FileInfo> {
    let lower = path.to_ascii_lowercase();
    let hashes = [super::index::murmur_hash64a(lower.as_bytes()), super::index::murmur_hash64a(path.as_bytes()), super::index::fnv1a64(lower.as_bytes()), super::index::fnv1a64(path.as_bytes())];
    hashes
        .iter()
        .filter_map(|hash| index.files.get(hash))
        .find(|f| f.path.eq_ignore_ascii_case(path))
        .or_else(|| index.files.values().find(|f| f.path.eq_ignore_ascii_case(path)))
        .or_else(|| index.unlisted(hashes[0]))
}

/// Synchronously extracts one file from the bundle system without going through the cache.
pub fn extract_bundle_file_sync(
    file_info: &FileInfo,
    index: &Index,
    reader: Option<&GgpkReader>,
    steam_loader: Option<&SteamBundleLoader>,
) -> Option<Vec<u8>> {
    if file_info.bundle_index == LOOSE_FILE_SENTINEL {
        let path = steam_loader?.loose_file_path(&file_info.path)?;
        return std::fs::read(path).ok();
    }
    if file_info.bundle_index == GGPK_LOOSE_FILE_SENTINEL {
        return read_ggpk_record(reader?, &file_info.path);
    }
    let data = decompress_bundle(file_info.bundle_index, index, reader, steam_loader)?;
    slice_file(&data, file_info).map(<[u8]>::to_vec)
}

/// A file's entry found by its path's hash alone, without the name scan `find_file_info_by_path` falls back to, which costs a pass over the whole index for each missing file.
pub fn find_by_hash<'a>(index: &'a Index, path: &str) -> Option<&'a FileInfo> {
    let forward;
    let path = if path.contains('\\') || path.contains("//") {
        let mut clean = String::with_capacity(path.len());
        for c in path.chars().map(|c| if c == '\\' { '/' } else { c }) {
            if !(c == '/' && clean.ends_with('/')) {
                clean.push(c);
            }
        }
        forward = clean;
        forward.as_str()
    } else {
        path
    };
    let lower = path.to_ascii_lowercase();
    let hashes = [super::index::murmur_hash64a(lower.as_bytes()), super::index::fnv1a64(lower.as_bytes()), super::index::murmur_hash64a(path.as_bytes()), super::index::fnv1a64(path.as_bytes())];
    hashes.iter().filter_map(|hash| index.files.get(hash)).find(|f| f.path.eq_ignore_ascii_case(path)).or_else(|| index.unlisted(hashes[0]))
}

const MAX_CACHED_CHUNKS: usize = 128;

#[derive(Default)]
struct FileByFileCache {
    headers: std::collections::HashMap<u32, Bundle>,
    chunks: std::collections::HashMap<(u32, usize), Vec<u8>>,
    order: std::collections::VecDeque<(u32, usize)>,
    lists: std::collections::HashMap<String, Vec<(String, bool)>>,
}

impl FileByFileCache {
    fn insert_chunk(&mut self, key: (u32, usize), data: Vec<u8>) {
        if self.chunks.contains_key(&key) {
            return;
        }
        if self.order.len() >= MAX_CACHED_CHUNKS {
            if let Some(old) = self.order.pop_front() {
                self.chunks.remove(&old);
            }
        }
        self.chunks.insert(key, data);
        self.order.push_back(key);
    }

    fn copy_range(&self, bundle_index: u32, chunk_size: usize, start: usize, len: usize) -> Option<Vec<u8>> {
        let end = start.checked_add(len)?;
        let (first, last) = (start / chunk_size, (end - 1) / chunk_size);
        let mut out = Vec::with_capacity(len);
        for c in first..=last {
            let chunk = self.chunks.get(&(bundle_index, c))?;
            let chunk_start = c * chunk_size;
            let lo = start.saturating_sub(chunk_start);
            let hi = (end - chunk_start).min(chunk.len());
            if hi < lo || hi > chunk.len() {
                return None;
            }
            out.extend_from_slice(&chunk[lo..hi]);
        }
        (out.len() == len).then_some(out)
    }
}

/// Files read one at a time, each decompressing only the chunks of its bundle that hold it, for a reader that asks for many small files.
pub struct FileByFile<'i> {
    index: &'i Index,
    reader: Option<&'i GgpkReader>,
    steam_loader: Option<&'i SteamBundleLoader>,
    cache: std::sync::Mutex<FileByFileCache>,
}

impl<'i> FileByFile<'i> {
    pub fn new(index: &'i Index, reader: Option<&'i GgpkReader>, steam_loader: Option<&'i SteamBundleLoader>) -> Self {
        Self { index, reader, steam_loader, cache: std::sync::Mutex::new(FileByFileCache::default()) }
    }

    pub fn holds(&self, path: &str) -> bool {
        find_by_hash(self.index, path).is_some()
    }

    /// What a folder holds directly, by name in the order Windows lists an NTFS folder (case ignored), each with whether it is a folder.
    pub fn list(&self, folder: &str) -> Vec<(String, bool)> {
        let folder = folder.replace('\\', "/");
        let folder = folder.trim_matches('/');
        let key = folder.to_ascii_lowercase();
        if let Ok(cache) = self.cache.lock() {
            if let Some(cached) = cache.lists.get(&key) {
                return cached.clone();
            }
        }
        let prefix = if folder.is_empty() { String::new() } else { format!("{folder}/") };
        let mut entries: std::collections::BTreeMap<String, (String, bool)> = std::collections::BTreeMap::new();
        for file in self.index.files.values() {
            let Some(rest) = file.path.get(..prefix.len()).filter(|head| head.eq_ignore_ascii_case(&prefix)).map(|_| &file.path[prefix.len()..]) else { continue };
            let (name, folder) = match rest.split_once('/') {
                Some((name, _)) => (name, true),
                None => (rest, false),
            };
            if !name.is_empty() {
                entries.entry(name.to_uppercase()).or_insert_with(|| (name.to_string(), folder));
            }
        }
        let result: Vec<(String, bool)> = entries.into_values().collect();
        if let Ok(mut cache) = self.cache.lock() {
            cache.lists.insert(key, result.clone());
        }
        result
    }

    pub fn read(&self, path: &str) -> Option<Vec<u8>> {
        let info = find_by_hash(self.index, path)?;
        if matches!(info.bundle_index, GGPK_LOOSE_FILE_SENTINEL | LOOSE_FILE_SENTINEL) {
            return extract_bundle_file_sync(info, self.index, self.reader, self.steam_loader);
        }
        let (start, len) = (info.file_offset as usize, info.file_size as usize);
        if len == 0 {
            return Some(Vec::new());
        }
        if let Ok(cache) = self.cache.lock() {
            if let Some(header) = cache.headers.get(&info.bundle_index) {
                let chunk_size = header.chunk_size as usize;
                if chunk_size > 0 {
                    if let Some(out) = cache.copy_range(info.bundle_index, chunk_size, start, len) {
                        return Some(out);
                    }
                }
            }
        }
        let bundle = self.index.bundles.get(info.bundle_index as usize)?;
        let in_ggpk = self.reader.and_then(|r| bundle_candidates(&bundle.name).iter().find_map(|c| read_ggpk_slice(r, c)));
        let fetched;
        let raw = match in_ggpk {
            Some(slice) => slice,
            None => {
                fetched = self.steam_loader?.fetch_bundle(&bundle.name).ok()?;
                &fetched[..]
            }
        };
        let header = Bundle::read_header(std::io::Cursor::new(raw)).ok()?;
        let chunk_size = header.chunk_size as usize;
        let end = start.checked_add(len)?;
        if chunk_size == 0 || end > header.uncompressed_size as usize {
            return header.decompress_range_from_slice(raw, start, len).ok();
        }
        let (first, last) = (start / chunk_size, (end - 1) / chunk_size);
        let needed = last - first + 1;
        // Bypass the chunk cache for huge files so they neither evict their own early chunks nor thrash the cache.
        if needed > MAX_CACHED_CHUNKS / 2 {
            return header.decompress_range_from_slice(raw, start, len).ok();
        }
        let mut missing = Vec::new();
        if let Ok(cache) = self.cache.lock() {
            for c in first..=last {
                if !cache.chunks.contains_key(&(info.bundle_index, c)) {
                    missing.push(c);
                }
            }
        } else {
            missing.extend(first..=last);
        }
        let mut decoded = Vec::with_capacity(missing.len());
        for c in missing {
            let bytes = header.decompress_chunk_from_slice(raw, c).ok()?;
            decoded.push((c, bytes));
        }
        if let Ok(mut cache) = self.cache.lock() {
            cache.headers.entry(info.bundle_index).or_insert_with(|| header.clone());
            for (c, bytes) in decoded {
                cache.insert_chunk((info.bundle_index, c), bytes);
            }
            if let Some(out) = cache.copy_range(info.bundle_index, chunk_size, start, len) {
                return Some(out);
            }
        }
        header.decompress_range_from_slice(raw, start, len).ok()
    }
}

fn bundle_candidates(name: &str) -> [String; 4] {
    [format!("Bundles2/{name}.bundle.bin"), format!("Bundles2/{name}"), format!("{name}.bundle.bin"), name.to_string()]
}

/// Many files at once, each bundle decompressed once and the bundles read in parallel; in the order asked, `None` where a file is missing.
pub fn extract_many(paths: &[String], index: &Index, reader: Option<&GgpkReader>, steam_loader: Option<&SteamBundleLoader>) -> Vec<Option<Vec<u8>>> {
    use rayon::prelude::*;
    let infos: Vec<Option<&FileInfo>> = paths.iter().map(|path| find_by_hash(index, path)).collect();
    let mut by_bundle: std::collections::HashMap<u32, Vec<usize>> = std::collections::HashMap::new();
    for (i, info) in infos.iter().enumerate() {
        if let Some(info) = info {
            by_bundle.entry(info.bundle_index).or_default().push(i);
        }
    }
    let read: Vec<(usize, Vec<u8>)> = by_bundle
        .into_par_iter()
        .flat_map_iter(|(bundle, wanted)| {
            let loose = matches!(bundle, GGPK_LOOSE_FILE_SENTINEL | LOOSE_FILE_SENTINEL);
            let unpacked = if loose { None } else { decompress_bundle(bundle, index, reader, steam_loader) };
            wanted
                .into_iter()
                .filter_map(|i| {
                    let info = infos[i]?;
                    let data = match &unpacked {
                        Some(unpacked) => slice_file(unpacked, info)?.to_vec(),
                        None if loose => read_file(info, index, reader, steam_loader, None).ok()?,
                        None => reader.and_then(|r| read_ggpk_record(r, &info.path))?,
                    };
                    Some((i, data))
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let mut out = vec![None; paths.len()];
    for (i, data) in read {
        out[i] = Some(data);
    }
    out
}

/// Compressed bytes of one bundle, from the GGPK if it has them, else the Steam install.
pub fn fetch_bundle_raw(
    bundle_info: &BundleInfo,
    reader: Option<&GgpkReader>,
    steam_loader: Option<&SteamBundleLoader>,
) -> Option<Vec<u8>> {
    let from_ggpk = reader.and_then(|reader| {
        let candidates = [
            format!("Bundles2/{}.bundle.bin", bundle_info.name),
            format!("Bundles2/{}", bundle_info.name),
            format!("{}.bundle.bin", bundle_info.name),
            bundle_info.name.clone(),
        ];
        candidates.iter().find_map(|c| read_ggpk_record(reader, c))
    });
    from_ggpk.or_else(|| steam_loader.and_then(|s| s.fetch_bundle(&bundle_info.name).ok()))
}

/// Decompresses a whole bundle (the raw payload for `bundle_index`).
pub fn decompress_bundle(
    bundle_index: u32,
    index: &Index,
    reader: Option<&GgpkReader>,
    steam_loader: Option<&SteamBundleLoader>,
) -> Option<Vec<u8>> {
    let bundle_info = index.bundles.get(bundle_index as usize)?;
    if let Some(reader) = reader {
        let candidates = [
            format!("Bundles2/{}.bundle.bin", bundle_info.name),
            format!("Bundles2/{}", bundle_info.name),
            format!("{}.bundle.bin", bundle_info.name),
            bundle_info.name.clone(),
        ];
        if let Some(slice) = candidates.iter().find_map(|c| read_ggpk_slice(reader, c)) {
            return decompress_slice(slice);
        }
    }
    decompress_slice(&steam_loader?.fetch_bundle(&bundle_info.name).ok()?)
}

/// The viewer's read of a file: the GGPK or Steam install first, then the
/// patch CDN, and last the GGPK's own copy of the file outside any bundle.
/// Blocks on the network when it reaches the CDN, so call it off the UI thread.
pub fn read_file(
    file_info: &FileInfo,
    index: &Index,
    reader: Option<&GgpkReader>,
    steam_loader: Option<&SteamBundleLoader>,
    cdn_loader: Option<&CdnBundleLoader>,
) -> Result<Vec<u8>, String> {
    if file_info.bundle_index == LOOSE_FILE_SENTINEL {
        let steam = steam_loader.ok_or_else(|| format!("No Steam install to read {} from", file_info.path))?;
        let path = steam
            .loose_file_path(&file_info.path)
            .ok_or_else(|| format!("Loose file not found on disk: {}", file_info.path))?;
        return std::fs::read(&path).map_err(|e| format!("Failed to read loose file: {}", e));
    }
    if file_info.bundle_index == GGPK_LOOSE_FILE_SENTINEL {
        return reader
            .and_then(|r| read_ggpk_record(r, &file_info.path))
            .ok_or_else(|| format!("Failed to read loose GGPK file: {}", file_info.path));
    }
    let bundle_info = index
        .bundles
        .get(file_info.bundle_index as usize)
        .ok_or_else(|| format!("No bundle {} in the index for {}", file_info.bundle_index, file_info.path))?;

    let mut cdn_error = None;
    let raw = fetch_bundle_raw(bundle_info, reader, steam_loader).or_else(|| match cdn_loader {
        Some(cdn) => {
            println!("Bundle missing from GGPK. Attempting CDN fetch for: {}", bundle_info.name);
            cdn.fetch_bundle(&bundle_info.name)
                .map_err(|e| cdn_error = Some(format!("CDN fetch failed: {}", e)))
                .ok()
        }
        None => {
            cdn_error = Some("bundle not in the install and no CDN loader".to_string());
            None
        }
    });

    if let Some(data) = raw.and_then(decompress) {
        return slice_file(&data, file_info)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| format!("Decompressed bounds check failed for '{}'", file_info.path));
    }

    // Some GGPKs still carry the file itself outside its bundle.
    if let Some(data) = reader.and_then(|r| read_ggpk_record(r, &file_info.path)) {
        let size = file_info.file_size as usize;
        return match data.get(..size) {
            Some(file) => Ok(file.to_vec()),
            None => Err(format!("Decompressed bounds check failed for '{}'", file_info.path)),
        };
    }

    let mut msg = format!("Failed to load or decompress data for '{}' (bundle not found and GGPK lookup failed)", file_info.path);
    if let Some(e) = cdn_error {
        msg = format!("{}: {}", msg, e);
    }
    Err(msg)
}

/// DAT-stored texture paths under `Art/2DArt/UIImages/...` (group
/// backgrounds, node frames) are missing a `Textures/Interface/2D/` segment
/// that the actual bundle path has — confirmed against the real index:
/// `Art/2DArt/UIImages/InGame/PassiveSkillScreenGroupBackgroundSmall` in the
/// DAT resolves to
/// `Art/Textures/Interface/2D/2DArt/UIImages/InGame/PassiveSkillScreenGroupBackgroundSmall.dds`
/// on disk. Icon (`SkillIcons`) and connector (`PassiveTree`) paths don't
/// need this — only try it for the `UIImages` case.
pub fn dds_path_candidates(path: &str) -> Vec<String> {
    let mut candidates = vec![path.to_string(), format!("{}.dds", path)];
    let lower = path.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("art/2dart/uiimages") {
        let suffix = &path[path.len() - rest.len()..];
        let corrected = format!("Art/Textures/Interface/2D/2DArt/UIImages{}", suffix);
        candidates.push(format!("{}.dds", corrected));
        candidates.push(corrected);
    }
    candidates
}

/// Index entry for a DAT-style texture path (with or without `.dds`, with or
/// without the `Textures/Interface/2D` segment).
pub fn resolve_texture_path<'a>(index: &'a Index, path: &str) -> Option<&'a FileInfo> {
    dds_path_candidates(path)
        .iter()
        .find_map(|candidate| find_file_info_by_path(index, candidate))
}

fn read_ggpk_slice<'a>(reader: &'a GgpkReader, path: &str) -> Option<&'a [u8]> {
    let rec = reader.read_file_by_path(path).ok().flatten()?;
    reader.get_data_slice(rec.data_offset, rec.data_length).ok()
}

fn read_ggpk_record(reader: &GgpkReader, path: &str) -> Option<Vec<u8>> {
    read_ggpk_slice(reader, path).map(<[u8]>::to_vec)
}

fn decompress_slice(raw: &[u8]) -> Option<Vec<u8>> {
    let mut cursor = std::io::Cursor::new(raw);
    let header = Bundle::read_header(&mut cursor).ok()?;
    header.decompress_from_slice(raw).ok()
}

fn decompress(raw: Vec<u8>) -> Option<Vec<u8>> {
    decompress_slice(&raw)
}

fn slice_file<'a>(bundle: &'a [u8], file_info: &FileInfo) -> Option<&'a [u8]> {
    let start = file_info.file_offset as usize;
    bundle.get(start..start + file_info.file_size as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index_of(paths: &[&str]) -> Index {
        let files = paths
            .iter()
            .map(|p| {
                let hash = super::super::index::murmur_hash64a(p.to_ascii_lowercase().as_bytes());
                (hash, FileInfo { path_hash: hash, bundle_index: 0, file_offset: 0, file_size: 0, path: p.to_string() })
            })
            .collect();
        Index { files, ..Index::default() }
    }

    #[test]
    fn a_path_is_found_by_its_hash_with_either_slash_and_any_case() {
        let index = index_of(&["art/models/misc/shrines/ritualshrine/ritualshrine_01.sm"]);
        assert!(find_by_hash(&index, "Art\\Models\\Misc\\Shrines\\RitualShrine\\RitualShrine_01.sm").is_some());
        assert!(find_by_hash(&index, "Art/Models/Misc/Shrines/RitualShrine/RitualShrine_01.sm").is_some());
        assert!(find_by_hash(&index, "Art/Models/Misc/Shrines//RitualShrine/RitualShrine_01.sm").is_some(), "a doubled slash is one");
        assert!(find_by_hash(&index, "art/models/misc/shrines/ritualshrine/ritualshrine_02.sm").is_none());
    }

    #[test]
    fn a_folder_lists_its_files_and_folders_once_each_in_name_order() {
        let index = index_of(&["art/b.dds", "art/A.dds", "art/sub/c.dds", "art/sub/d.dds", "artwork/e.dds"]);
        let files = FileByFile::new(&index, None, None);
        let names = |folder: &str| files.list(folder);
        assert_eq!(names("Art"), [("A.dds".to_string(), false), ("b.dds".to_string(), false), ("sub".to_string(), true)]);
        assert_eq!(names("art\\sub\\"), [("c.dds".to_string(), false), ("d.dds".to_string(), false)]);
        assert!(names("missing").is_empty());
    }
}
