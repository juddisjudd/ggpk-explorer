//! `.tdt` tile data: the header naming a tile's `.tgt` graphics, tag and size, laid out as zao's poe-cpp reads versions 5 to 7 (the sub-tile records after it are not read).

/// What a tile is drawn from and where a room may place it.
#[derive(Debug, Clone, PartialEq)]
pub struct TdtHeader {
    pub version: u32,
    /// One `.tgt` that covers the whole tile, or the pieces it is built from.
    pub tgts: Vec<String>,
    /// The slot tag a room asks for this tile by; empty for none.
    pub tag: String,
    /// Width and height in tiles.
    pub size: [u32; 2],
    /// The `.et` edge types of its four sides, empty where a side has none.
    pub edges: [String; 4],
    /// The tile this one copies; its tag and size are the base's unless `size` is set.
    pub base: Option<String>,
}

/// In a tile that copies another, the flags byte after the base's reference: a `.tgt` reference follows that replaces the base's graphics.
const OWN_GRAPHICS: u8 = 1;
/// The tile's own tag, four edges and size follow.
const OWN_LAYOUT: u8 = 8;

pub fn parse_header(data: &[u8]) -> Result<TdtHeader, String> {
    let mut at = 0usize;
    let u32_at = |at: &mut usize| -> Result<u32, String> {
        let bytes = data.get(*at..*at + 4).ok_or("the file ends inside its header")?;
        *at += 4;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    };
    let version = u32_at(&mut at)?;
    if version < 5 {
        return Err(format!("version {version} names its graphics per sub-tile, which is not read"));
    }
    let units = u32_at(&mut at)? as usize;
    let table = data.get(at..at + units * 2).ok_or("the string table runs past the end of the file")?;
    at += units * 2;
    let words: Vec<u16> = table.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    // A reference is the offset in UTF-16 units of the string it names.
    let mut strings = std::collections::HashMap::new();
    let mut start = 0;
    for piece in words.split(|w| *w == 0) {
        strings.insert(start as u32, String::from_utf16_lossy(piece));
        start += piece.len() + 1;
    }
    let string_at = |at: &mut usize| -> Result<String, String> { Ok(strings.get(&u32_at(at)?).cloned().unwrap_or_default()) };
    let names_base = data.get(at..at + 4).and_then(|r| strings.get(&u32::from_le_bytes(r.try_into().unwrap()))).filter(|s| s.to_ascii_lowercase().ends_with(".tdt")).cloned();
    if let Some(base) = names_base {
        at += 4;
        let flags = *data.get(at).ok_or("the file ends inside its header")?;
        at += 1;
        let tgts = if flags & OWN_GRAPHICS != 0 { vec![string_at(&mut at)?] } else { Vec::new() };
        let (mut tag, mut size, mut edges) = (String::new(), [0, 0], Default::default());
        if flags & OWN_LAYOUT != 0 {
            tag = string_at(&mut at)?;
            edges = [string_at(&mut at)?, string_at(&mut at)?, string_at(&mut at)?, string_at(&mut at)?];
            let own = data.get(at..at + 2).ok_or("the file ends before the tile's size")?;
            size = [own[0] as u32, own[1] as u32];
        }
        return Ok(TdtHeader { version, tgts, tag, size, edges, base: Some(base) });
    }
    if version >= 7 {
        string_at(&mut at)?;
    }
    let tgts = string_at(&mut at)?.split(';').filter(|s| !s.is_empty()).map(str::to_string).collect();
    let tag = string_at(&mut at)?;
    let edges = [string_at(&mut at)?, string_at(&mut at)?, string_at(&mut at)?, string_at(&mut at)?];
    let size = data.get(at..at + 2).ok_or("the file ends before the tile's size")?;
    Ok(TdtHeader { version, tgts, tag, size: [size[0] as u32, size[1] as u32], edges, base: None })
}

/// The header of the tile at `path` with what it copies from its base filled in.
pub fn read_tile(path: &str, fetch: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<TdtHeader, String> {
    let mut header = parse_header(&fetch(path).ok_or_else(|| format!("{path} is not in the index"))?)?;
    for _ in 0..4 {
        let Some(base) = header.base.take() else { return Ok(header) };
        let from = parse_header(&fetch(&base).ok_or_else(|| format!("{base}, the tile {path} copies, is not in the index"))?)?;
        let tgts = if header.tgts.is_empty() { from.tgts } else { header.tgts };
        let (tag, size, edges) = if header.size == [0, 0] { (from.tag, from.size, from.edges) } else { (header.tag, header.size, header.edges) };
        header = TdtHeader { version: from.version, tgts, tag, size, edges, base: from.base };
    }
    Err(format!("{path} copies tiles more than four deep"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(version: u32, strings: &[&str], refs: &[i32], size: [u8; 2]) -> Vec<u8> {
        let table: Vec<u16> = strings.iter().flat_map(|s| s.encode_utf16().chain([0])).collect();
        let mut out = version.to_le_bytes().to_vec();
        out.extend((table.len() as u32).to_le_bytes());
        out.extend(table.iter().flat_map(|w| w.to_le_bytes()));
        out.extend(refs.iter().flat_map(|r| r.to_le_bytes()));
        out.extend(size);
        out
    }

    #[test]
    fn reads_the_graphics_tag_and_size_by_string_offset() {
        let data = tile(14, &["A/one.tgt;A/two.tgt", "arena", "x.et"], &[-1, 0, 20, -1, -1, -1, 26], [39, 33]);
        let header = parse_header(&data).unwrap();
        assert_eq!(header.tgts, ["A/one.tgt", "A/two.tgt"]);
        assert_eq!(header.tag, "arena");
        assert_eq!(header.size, [39, 33]);
    }

    #[test]
    fn a_reference_to_no_string_start_is_empty() {
        let data = tile(14, &["A/one.tgt"], &[9, 0, 9, -1, -1, -1, -1], [3, 3]);
        assert_eq!(parse_header(&data).unwrap().tag, "");
    }

    #[test]
    fn versions_before_seven_have_no_leading_reference() {
        let data = tile(6, &["A/one.tgt", "door"], &[0, 10, -1, -1, -1, -1], [1, 2]);
        let header = parse_header(&data).unwrap();
        assert_eq!((header.tgts.len(), header.tag.as_str(), header.size), (1, "door", [1, 2]));
    }

    #[test]
    fn a_derived_tile_takes_its_base_and_swaps_in_its_own_graphics() {
        let mut base = tile(14, &["B/base.tgt", "door"], &[-1, 0, 11, -1, -1, -1, -1], [1, 2]);
        base.extend([0; 40]);
        let mut own = tile(14, &["A/own.tgt", "B/base.tdt"], &[], [0, 0]);
        own.truncate(own.len() - 2);
        own.extend(10u32.to_le_bytes().into_iter().chain([OWN_GRAPHICS]).chain(0u32.to_le_bytes()).chain([0, 0]));
        let header = parse_header(&own).unwrap();
        assert_eq!((header.base.as_deref(), header.tgts.clone()), (Some("B/base.tdt"), vec!["A/own.tgt".to_string()]));
        let fetch = |p: &str| match p {
            "B/base.tdt" => Some(base.clone()),
            "A/own.tdt" => Some(own.clone()),
            _ => None,
        };
        let read = read_tile("A/own.tdt", &fetch).unwrap();
        assert_eq!((read.tgts, read.tag.as_str(), read.size, read.base), (vec!["A/own.tgt".to_string()], "door", [1, 2], None));
    }

    #[test]
    fn a_derived_tile_with_its_own_layout_keeps_its_tag_and_size() {
        let mut own = tile(14, &["boat", "B/base.tdt"], &[], [0, 0]);
        own.truncate(own.len() - 2);
        own.extend(5u32.to_le_bytes().into_iter().chain([OWN_LAYOUT]).chain(0u32.to_le_bytes()).chain([0xff; 16]).chain([6, 4]));
        let header = parse_header(&own).unwrap();
        assert_eq!((header.tag.as_str(), header.size, header.tgts.len()), ("boat", [6, 4], 0));
    }

    #[test]
    fn a_cut_short_file_is_an_error() {
        let data = tile(14, &["A/one.tgt"], &[0, 0, 0], [3, 3]);
        assert!(parse_header(&data).is_err());
        assert!(parse_header(&tile(4, &[], &[], [1, 1])).is_err());
    }

    /// `cargo test --release tdt_headers_real_data -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn tdt_headers_real_data() {
        let files = crate::parsers::real_files("tdt", 600);
        let read: Vec<TdtHeader> = files.iter().filter_map(|(_, data)| parse_header(data).ok()).collect();
        let derived = read.iter().filter(|h| h.base.is_some()).count();
        println!("{} of {} tile headers read, {} copy another tile", read.len(), files.len(), derived);
        assert!(read.len() * 100 >= files.len() * 99);
        assert!(read.iter().filter(|h| h.base.is_none()).all(|h| h.size[0] >= 1 && h.size[1] >= 1 && h.size[0] <= 128 && h.size[1] <= 128));
        assert!(read.iter().filter(|h| !h.tgts.is_empty()).count() * 10 >= read.len() * 9);
    }
}
