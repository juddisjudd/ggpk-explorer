//! `.tdt` tile data: the header naming a tile's `.tgt` graphics, tag and size, then each cell's flags and the piece it is drawn from, read as the client's reader (0x2d8df10 in PoE 2 1.0.0.4.3) reads versions 8 to 15.

/// What a tile is drawn from and where a room may place it.
#[derive(Debug, Clone, PartialEq)]
pub struct TdtHeader {
    pub version: u32,
    /// One `.tgt` that covers the whole tile, or the pieces it is built from.
    pub tgts: Vec<String>,
    /// The `.tgt` files a cell names by its place in this list, empty names kept.
    pub pieces: Vec<String>,
    /// Whether each cell names its own piece; otherwise the tile is one piece drawn from its one `.tgt`.
    pub per_cell: bool,
    /// How far one step of a cell's `step` raises its piece.
    pub step_height: u8,
    /// The cells, row by row from the south-west; in a tile that copies another, only the cells its file lists before [`read_tile`] fills in the rest.
    pub cells: Vec<Cell>,
    /// Why the cells could not be read, where they could not.
    pub cells_unread: Option<String>,
    /// The slot tag a room asks for this tile by; empty for none.
    pub tag: String,
    /// Width and height in tiles.
    pub size: [u32; 2],
    /// The `.et` edge types of its four sides, empty where a side has none.
    pub edges: [String; 4],
    /// The tile this one copies; what `own` leaves out comes from it.
    pub base: Option<String>,
    /// Which parts a tile that copies another holds itself, as the flags byte after its base names them.
    pub own: u8,
    pub fit: TileFit,
    /// The eight orientations a room may lay it in, one bit each, where 0 or 255 leaves it to the tile set.
    pub orientations: Option<u8>,
}

/// The rest of what a room matches a tile by, after its edges and size.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TileFit {
    /// The `.gt` ground type at each corner, empty where there is none.
    pub grounds: [String; 4],
    pub heights: [u8; 4],
    /// Where each side's edge starts and ends along it, in thirds of a tile.
    pub edge_from: [u8; 4],
    pub edge_to: [u8; 4],
}

/// One cell of a tile: the client's twelve cell flags, and the piece it is drawn from with the piece's orientation and step where the tile names pieces per cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub flags: u16,
    pub piece: u8,
    pub orientation: u8,
    pub step: i8,
}

impl Default for Cell {
    // A cell the client adds to a tile starts with its first three flags set.
    fn default() -> Self {
        Cell { flags: 0b111, piece: 0, orientation: 0, step: 0 }
    }
}

/// A cell flag: the cell carries on the piece of the cell west of it.
pub const FROM_WEST: u16 = 0x200;
/// A cell flag: the cell carries on the piece of the cell south of it.
pub const FROM_SOUTH: u16 = 0x400;
/// A cell flag: nothing is drawn in the cell.
pub const EMPTY: u16 = 0x800;

/// In a tile that copies another, the flags byte after the base's reference: a `.tgt` reference follows that replaces the base's graphics.
pub const OWN_GRAPHICS: u8 = 1;
/// The tile's own tag, four edges, size and the rest of its key follow.
pub const OWN_LAYOUT: u8 = 8;
/// Without its own layout, the tile's own size follows.
pub const OWN_SIZE: u8 = 0x10;
/// The tile's own orientation mask follows its sixteen flags.
pub const OWN_ORIENTATIONS: u8 = 0x20;
/// The parts a tile that copies nothing holds.
const ALL_OWN: u8 = OWN_GRAPHICS | OWN_LAYOUT | OWN_SIZE | OWN_ORIENTATIONS;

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
    let graphics = |text: &str| (text.split(';').filter(|s| !s.is_empty()).map(str::to_string).collect(), text.split(';').map(str::to_string).collect());
    let mut header = if let Some(base) = names_base {
        at += 4;
        let flags = *data.get(at).ok_or("the file ends inside its header")?;
        at += 1;
        let (tgts, pieces) = if flags & OWN_GRAPHICS != 0 { graphics(&string_at(&mut at)?) } else { (Vec::new(), Vec::new()) };
        let (mut tag, mut size, mut edges, mut fit) = (String::new(), [0, 0], Default::default(), TileFit::default());
        if flags & OWN_LAYOUT != 0 {
            tag = string_at(&mut at)?;
            edges = [string_at(&mut at)?, string_at(&mut at)?, string_at(&mut at)?, string_at(&mut at)?];
            let own = data.get(at..at + 2).ok_or("the file ends before the tile's size")?;
            size = [own[0] as u32, own[1] as u32];
            fit = fit_at(data, at + 2, &string_at);
            at += 2 + FIT_BYTES;
        } else if flags & OWN_SIZE != 0 {
            let own = data.get(at..at + 2).ok_or("the file ends before the tile's size")?;
            size = [own[0] as u32, own[1] as u32];
            at += 2;
        }
        let orientations = if flags & OWN_ORIENTATIONS != 0 { orientations_at(data, at, version) } else { None };
        TdtHeader { version, tgts, pieces, per_cell: false, step_height: 0, cells: Vec::new(), cells_unread: None, tag, size, edges, base: Some(base), own: flags, fit, orientations }
    } else {
        if version >= 7 {
            string_at(&mut at)?;
        }
        let (tgts, pieces) = graphics(&string_at(&mut at)?);
        let tag = string_at(&mut at)?;
        let edges = [string_at(&mut at)?, string_at(&mut at)?, string_at(&mut at)?, string_at(&mut at)?];
        let size = data.get(at..at + 2).ok_or("the file ends before the tile's size")?;
        let size = [size[0] as u32, size[1] as u32];
        let fit = fit_at(data, at + 2, &string_at);
        at += 2 + FIT_BYTES;
        let orientations = orientations_at(data, at, version);
        TdtHeader { version, tgts, pieces, per_cell: false, step_height: 0, cells: Vec::new(), cells_unread: None, tag, size, edges, base: None, own: ALL_OWN, fit, orientations }
    };
    if (8..=15).contains(&version) {
        let own = header.base.is_some().then_some(header.own);
        match read_cells(data, at, version, own, header.size) {
            Ok((per_cell, step_height, cells)) => (header.per_cell, header.step_height, header.cells) = (per_cell, step_height, cells),
            Err(why) => header.cells_unread = Some(why),
        }
    } else {
        header.cells_unread = Some(format!("the game reads no cells from a version {version} file"));
    }
    Ok(header)
}

/// Bytes read in order, as the client's reader takes them.
struct Bytes<'d> {
    data: &'d [u8],
    at: usize,
}

impl Bytes<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let bytes = self.data.get(self.at..self.at + n).ok_or("the file ends inside its cells")?;
        self.at += n;
        Ok(bytes)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
}

/// The tile flag for cells that each name their own piece, in the high byte of the sixteen flags after the header.
const PER_CELL: u8 = 2;

/// From `at`, where the sixteen tile flags after the header start: whether cells name their own pieces, the step height and the cells this file lists. `own` is the parts a tile that copies another holds itself.
fn read_cells(data: &[u8], at: usize, version: u32, own: Option<u8>, size: [u32; 2]) -> Result<(bool, u8, Vec<Cell>), String> {
    let derived = own.is_some();
    let own = own.unwrap_or(ALL_OWN);
    let mut r = Bytes { data, at };
    let mut high = (r.u16()? >> 8) as u8;
    if version < 14 {
        high &= !1;
    }
    if version < 13 {
        high &= !PER_CELL;
    }
    let per_cell = high & PER_CELL != 0;
    if version > 9 && own & OWN_ORIENTATIONS != 0 {
        r.u8()?;
    }
    if own & OWN_SIZE != 0 && version >= 10 {
        // A count of one carries no byte.
        let n = r.u8()?;
        if n > 4 {
            return Err(format!("a cell group count of {n} is more than the game reads"));
        }
        if n >= 2 {
            r.take(n as usize)?;
        }
    }
    let graphics = own & OWN_GRAPHICS != 0;
    let step_height = if graphics && per_cell { r.u8()? } else { 0 };
    if derived && own & (OWN_LAYOUT | OWN_SIZE) == 0 {
        return Ok((per_cell, step_height, Vec::new()));
    }
    let count = r.u16()? as usize;
    let mut cells = Vec::with_capacity(count);
    for _ in 0..count {
        let mut cell = Cell { flags: 0, piece: 0, orientation: 0, step: 0 };
        if own & OWN_SIZE != 0 || (graphics && per_cell) {
            cell.flags = if version < 10 { r.u8()? as u16 } else { r.u16()? };
        }
        if own & OWN_LAYOUT != 0 {
            r.u8()?;
        }
        if graphics && per_cell {
            let piece = r.u8()?;
            if piece >= 0x3f {
                return Err(format!("a cell names piece {piece}, past the 63 the game allows"));
            }
            cell.piece = piece;
            // The client packs the orientation into three bits and the step into a sign and four bits.
            cell.orientation = r.u8()? & 7;
            let step = r.u8()? as i8;
            let size = (step.unsigned_abs() & 0xf) as i8;
            cell.step = if step < 0 { -size } else { size };
        }
        if own & OWN_SIZE != 0 {
            if cell.flags & 4 == 0 {
                skip_subtiles(&mut r, version)?;
            }
            if version < 10 && cell.flags & 3 != 3 {
                cell.flags |= 0x1e0;
            }
            if cell.flags & 3 != 3 {
                let n = r.u16()? as usize;
                r.take(n)?;
            }
        }
        cell.flags &= 0xfff;
        cells.push(cell);
    }
    if graphics && !per_cell {
        // One piece: every cell but the south-west one carries on its neighbours'.
        let [w, h] = size;
        for y in 0..h {
            for x in 0..w {
                if let Some(cell) = cells.get_mut((y * w + x) as usize) {
                    cell.flags = cell.flags & !(FROM_WEST | FROM_SOUTH) | if x > 0 { FROM_WEST } else { 0 } | if y > 0 { FROM_SOUTH } else { 0 };
                }
            }
        }
    }
    Ok((per_cell, step_height, cells))
}

/// Steps over a cell's sub-tile data: 529 raw bytes before version 10, else a packed run whose first byte holds its kind, how many more bytes its length takes, and the length's low bits.
fn skip_subtiles(r: &mut Bytes, version: u32) -> Result<(), String> {
    if version < 10 {
        r.take(SUBTILES)?;
        return Ok(());
    }
    let first = r.u8()?;
    let (kind, more) = (first & 7, (first >> 3) & 3);
    let mut len = (first >> 5) as usize;
    for i in 0..more {
        len |= (r.u8()? as usize) << (8 * i + 3);
    }
    match kind {
        0 => Ok(()),
        1..=4 => r.take(len).map(|_| ()),
        _ => Err(format!("sub-tile data of kind {kind} is not one the game reads")),
    }
}

/// The sub-tiles of one cell, 23 by 23.
const SUBTILES: usize = 529;

/// The four corner ground references and twelve bytes after a tile's size.
const FIT_BYTES: usize = 28;

/// The orientation mask after the sixteen tile flags at `at`, which files before version 10 do not have.
fn orientations_at(data: &[u8], at: usize, version: u32) -> Option<u8> {
    if version < 10 {
        return None;
    }
    data.get(at + 2).copied()
}

/// The four corner grounds and twelve bytes after a tile's size, or nothing where the file ends first.
fn fit_at(data: &[u8], mut at: usize, string_at: &dyn Fn(&mut usize) -> Result<String, String>) -> TileFit {
    if data.len() < at + FIT_BYTES {
        return TileFit::default();
    }
    let mut grounds: [String; 4] = Default::default();
    for ground in &mut grounds {
        *ground = string_at(&mut at).unwrap_or_default();
    }
    let bytes = &data[at..at + 12];
    let four = |from: usize| [bytes[from], bytes[from + 1], bytes[from + 2], bytes[from + 3]];
    TileFit { grounds, heights: four(0), edge_from: four(4), edge_to: four(8) }
}

/// The header of the tile at `path` with what it copies from its base filled in.
pub fn read_tile(path: &str, fetch: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<TdtHeader, String> {
    let mut chain = vec![parse_header(&fetch(path).ok_or_else(|| format!("{path} is not in the index"))?)?];
    while let Some(base) = chain.last().and_then(|h| h.base.clone()) {
        if chain.len() > 4 {
            return Err(format!("{path} copies tiles more than four deep"));
        }
        chain.push(parse_header(&fetch(&base).ok_or_else(|| format!("{base}, the tile {path} copies, is not in the index"))?)?);
    }
    let mut tile = chain.pop().expect("the chain starts with the tile itself");
    while let Some(header) = chain.pop() {
        tile = copied(tile, header);
    }
    Ok(tile)
}

/// `own`, a tile that copies `from`, with what it does not hold itself taken from `from`, as the client lays the copy's file over a copy of its base.
fn copied(from: TdtHeader, own: TdtHeader) -> TdtHeader {
    let flags = own.own;
    // An empty graphics reference leaves the base's graphics in place.
    let own_graphics = flags & OWN_GRAPHICS != 0 && !own.pieces.join(";").is_empty();
    let (tgts, pieces, step_height) = if own_graphics { (own.tgts, own.pieces, own.step_height) } else { (from.tgts, from.pieces, from.step_height) };
    let per_cell = if flags & OWN_GRAPHICS != 0 { own.per_cell } else { from.per_cell };
    let (tag, edges, fit) = if flags & OWN_LAYOUT != 0 { (own.tag, own.edges, own.fit) } else { (from.tag, from.edges, from.fit) };
    let size = if flags & (OWN_LAYOUT | OWN_SIZE) != 0 { own.size } else { from.size };
    let orientations = if flags & OWN_ORIENTATIONS != 0 { own.orientations } else { from.orientations };
    let mut cells = from.cells;
    if flags & (OWN_LAYOUT | OWN_SIZE) != 0 {
        cells.resize(own.cells.len(), Cell::default());
        for (cell, mine) in cells.iter_mut().zip(&own.cells) {
            if flags & OWN_SIZE != 0 {
                cell.flags = cell.flags & !0x1ff | mine.flags & 0x1ff;
            }
            if flags & OWN_GRAPHICS != 0 {
                cell.flags = cell.flags & !0xe00 | mine.flags & 0xe00;
                (cell.piece, cell.orientation, cell.step) = (mine.piece, mine.orientation, mine.step);
            }
        }
    }
    let cells_unread = own.cells_unread.or(from.cells_unread);
    TdtHeader { version: from.version, tgts, pieces, per_cell, step_height, cells, cells_unread, tag, size, edges, base: None, own: flags | from.own, fit, orientations }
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
    fn reads_corner_grounds_heights_edge_spans_and_the_orientation_mask() {
        let mut data = tile(14, &["A/one.tgt", "x.et", "a.gt"], &[-1, 0, -1, 10, -1, -1, -1], [3, 2]);
        data.extend([15u32, 15, 0xffff_ffff, 15].iter().flat_map(|r| r.to_le_bytes()));
        data.extend([0, 1, 1, 0, 1, 6, 9, 6, 9, 6, 9, 6]);
        data.extend([0xc4, 0x04, 0b0011_0001]);
        let header = parse_header(&data).unwrap();
        assert_eq!(header.fit.grounds, ["a.gt", "a.gt", "", "a.gt"]);
        assert_eq!((header.fit.heights, header.fit.edge_from, header.fit.edge_to), ([0, 1, 1, 0], [1, 6, 9, 6], [9, 6, 9, 6]));
        assert_eq!(header.orientations, Some(0b0011_0001));
    }

    #[test]
    fn a_derived_tile_can_hold_only_its_size_and_orientations() {
        let mut base = tile(14, &["B/base.tgt", "door", "x.et"], &[-1, 0, 11, 16, -1, -1, -1], [1, 2]);
        base.extend([0; 28]);
        base.extend([0, 0, 0xff]);
        let mut own = tile(14, &["B/base.tdt"], &[], [0, 0]);
        own.truncate(own.len() - 2);
        own.extend(0u32.to_le_bytes().into_iter().chain([OWN_SIZE | OWN_ORIENTATIONS, 2, 1, 0, 0, 0b10]));
        let fetch = |p: &str| match p {
            "B/base.tdt" => Some(base.clone()),
            "A/own.tdt" => Some(own.clone()),
            _ => None,
        };
        let read = read_tile("A/own.tdt", &fetch).unwrap();
        assert_eq!((read.tag.as_str(), read.edges[0].as_str(), read.size, read.orientations), ("door", "x.et", [2, 1], Some(0b10)));
        assert_eq!(read.tgts, ["B/base.tgt"]);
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

    /// `cargo test --release tdt_cells_real_data -- --ignored --nocapture`: every tile's cells read to the end of what the game reads, one cell a tile tile.
    #[test]
    #[ignore]
    fn tdt_cells_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let paths: Vec<String> = index.files.values().map(|f| f.path.clone()).filter(|p| p.to_ascii_lowercase().ends_with(".tdt")).collect();
        let read = crate::bundles::extract::extract_many(&paths, &index, Some(&reader), None);
        let files: std::collections::HashMap<String, Vec<u8>> = paths.iter().zip(read).filter_map(|(p, b)| Some((p.to_ascii_lowercase(), b?))).collect();
        let fetch = |p: &str| files.get(&p.to_ascii_lowercase()).cloned();
        let mut versions = std::collections::BTreeMap::new();
        let (mut unread, mut wrong_count, mut per_cell, mut derived_per_cell, mut stepped, mut holes) = (Vec::new(), Vec::new(), 0, 0, Vec::new(), 0);
        for (path, data) in &files {
            let Ok(raw) = parse_header(data) else { continue };
            *versions.entry(raw.version).or_insert(0) += 1;
            let Ok(tile) = read_tile(path, &fetch) else { continue };
            if let Some(why) = &tile.cells_unread {
                unread.push(format!("{path}: {why}"));
                continue;
            }
            if tile.cells.len() != (tile.size[0] * tile.size[1]) as usize {
                wrong_count.push(format!("{path}: {} cells for {:?}", tile.cells.len(), tile.size));
            }
            if tile.per_cell {
                per_cell += 1;
                derived_per_cell += raw.base.is_some() as usize;
                if tile.cells.iter().any(|c| c.step != 0) {
                    stepped.push(format!("{path} {}", tile.step_height));
                }
            } else {
                holes += tile.cells.iter().any(|c| c.flags & EMPTY != 0) as usize;
            }
        }
        println!("{} files by version {versions:?}", files.len());
        println!("{} with pieces per cell ({derived_per_cell} copy another, {} raise a piece), {holes} single-piece tiles with empty cells", per_cell, stepped.len());
        stepped.sort();
        for line in &stepped {
            println!("  raised: {line}");
        }
        println!("{} unread, first {:?}", unread.len(), &unread[..unread.len().min(5)]);
        println!("{} with a cell count off their size, first {:?}", wrong_count.len(), &wrong_count[..wrong_count.len().min(5)]);
        assert!(unread.iter().all(|u| u.contains("reads no cells")));
    }
}
