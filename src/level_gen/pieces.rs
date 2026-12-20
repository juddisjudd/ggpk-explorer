//! What each cell of a tile draws: the piece, the cell of that piece's `.tgt` and how it lies, worked out as the client does for a tile lying in one of its eight orientations (0x217d480 in PoE 2 1.0.0.4.3).

use crate::parsers::tdt::{Cell, EMPTY, FROM_SOUTH, FROM_WEST};

/// What one cell of a placed tile draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Drawn {
    /// The piece's place in the tile's list of `.tgt` files, or [`NOTHING`].
    pub piece: u8,
    /// The cell of the piece's `.tgt`, counted from its south-west corner.
    pub cell: [u8; 2],
    /// How many of the tile's step heights the cell is raised.
    pub step: i8,
    /// The client's orientation the cell lies in.
    pub orientation: u8,
    /// The tile's own cell this one is drawn for, before the tile is turned; the client keeps no such field.
    pub from: [u8; 2],
}

/// The piece of a cell that draws nothing.
pub const NOTHING: u8 = 0x3f;

/// The client's orientations composed: what lying as `a` comes to once laid as `b` (0x21776b0).
pub fn turn(a: u8, b: u8) -> u8 {
    TURNS[a.min(8) as usize][b.min(8) as usize]
}

const TURNS: [[u8; 9]; 9] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 0],
    [1, 2, 3, 0, 7, 4, 5, 6, 1],
    [2, 3, 0, 1, 6, 7, 4, 5, 2],
    [3, 0, 1, 2, 5, 6, 7, 4, 3],
    [4, 5, 6, 7, 0, 1, 2, 3, 4],
    [5, 6, 7, 4, 3, 0, 1, 2, 5],
    [6, 7, 4, 5, 2, 3, 0, 1, 6],
    [7, 4, 5, 6, 1, 2, 3, 0, 7],
    [8; 9],
];

/// For a piece lying in each orientation, the row of [`SOURCES`] that finds the piece's cell under a cell of its footprint (0x33b6fc0).
const SOURCE_OF: [u8; 9] = [0, 3, 2, 1, 4, 5, 6, 7, 8];

/// Whether the piece's column and row come from the footprint's row and column, then whether each counts from the start rather than the end (0x33b6fd0).
const SOURCES: [[u8; 3]; 9] = [[0, 1, 1], [1, 0, 1], [0, 0, 0], [1, 1, 0], [0, 0, 1], [1, 0, 0], [0, 1, 0], [1, 1, 1], [0, 1, 1]];

/// The cells of a placed tile, row by row from the south-west corner of where it lies.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub size: [usize; 2],
    pub cells: Vec<Drawn>,
}

/// What each cell of a tile `size` across draws once it lies in `orientation`; errs where `cells` runs short of the size, where the client throws.
pub fn table(size: [u32; 2], cells: &[Cell], orientation: u8) -> Result<Table, String> {
    let [w, h] = size.map(|n| n as usize);
    let cell = |x: usize, y: usize| cells.get(y * w + x).ok_or_else(|| format!("the tile lists {} cells for its {w} by {h}", cells.len()));
    // A cell no piece reaches keeps the client's zeroed entry: the first piece's first cell, unturned.
    let mut drawn: Vec<Drawn> = (0..w * h).map(|i| Drawn { from: [(i % w) as u8, (i / w) as u8], ..Drawn::default() }).collect();
    for y in 0..h {
        for x in 0..w {
            let anchor = cell(x, y)?;
            if anchor.flags & EMPTY != 0 {
                drawn[y * w + x] = Drawn { piece: NOTHING, from: [x as u8, y as u8], ..Drawn::default() };
                continue;
            }
            if anchor.flags & (FROM_WEST | FROM_SOUTH) != 0 {
                continue;
            }
            let [pw, ph] = footprint(&cell, [w, h], [x, y])?;
            let lies = turn(anchor.orientation, orientation);
            let [swap, column, row] = SOURCES[SOURCE_OF[anchor.orientation.min(8) as usize].min(8) as usize].map(usize::from);
            for dy in 0..ph {
                for dx in 0..pw {
                    let along = [pw - dx - 1, dx, ph - dy - 1, dy];
                    let at = [along[column + swap * 2], along[if swap == 1 { 0 } else { 2 } + row]];
                    let [cx, cy] = [x + dx, y + dy];
                    drawn[cy * w + cx] = Drawn { piece: anchor.piece, cell: at.map(|n| n as u8), step: anchor.step, orientation: lies, from: [cx as u8, cy as u8] };
                }
            }
        }
    }
    Ok(if orientation == 0 { Table { size: [w, h], cells: drawn } } else { turned(drawn, [w, h], orientation) })
}

/// How many cells a piece anchored at `at` spans east and north: the cells that carry it on (0x217d8b0).
fn footprint<'c>(cell: &dyn Fn(usize, usize) -> Result<&'c Cell, String>, [w, h]: [usize; 2], [x, y]: [usize; 2]) -> Result<[usize; 2], String> {
    let mut across = 1;
    while x + across < w && cell(x + across, y)?.flags & FROM_WEST != 0 {
        across += 1;
    }
    let mut up = 1;
    while y + up < h && cell(x, y + up)?.flags & FROM_SOUTH != 0 {
        up += 1;
    }
    Ok([across, up])
}

/// The cells laid out for a tile lying in `orientation` moved to where they lie (0x218d8c0): mirrored east to west, swapped across the diagonal, then mirrored either way, as the orientation's bits say.
fn turned(mut cells: Vec<Drawn>, [w, h]: [usize; 2], orientation: u8) -> Table {
    let mirror = |cells: &mut Vec<Drawn>, w: usize| cells.chunks_mut(w.max(1)).for_each(<[Drawn]>::reverse);
    if orientation.wrapping_sub(4) < 4 {
        mirror(&mut cells, w);
    }
    let [mut w, mut h] = [w, h];
    if orientation & 1 != 0 && orientation < 8 {
        cells = (0..w * h).map(|i| cells[(i % h) * w + i / h]).collect();
        [w, h] = [h, w];
    }
    if (orientation & 3).wrapping_sub(1) < 2 {
        mirror(&mut cells, w);
    }
    if (orientation & 3).wrapping_sub(2) < 2 {
        for y in 0..h / 2 {
            for x in 0..w {
                cells.swap(y * w + x, (h - y - 1) * w + x);
            }
        }
    }
    Table { size: [w, h], cells }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(size: [u32; 2]) -> Vec<Cell> {
        let [w, h] = size;
        (0..h).flat_map(|y| (0..w).map(move |x| Cell { flags: if x > 0 { FROM_WEST } else { 0 } | if y > 0 { FROM_SOUTH } else { 0 }, ..Cell::default() })).collect()
    }

    /// Where the client's orientation `o` takes a cell of a grid `w` by `h`: 0 to 3 turn it a quarter anticlockwise each, 4 to 7 mirror it east to west first.
    fn lies_at(o: u8, [w, h]: [usize; 2], [x, y]: [usize; 2]) -> [usize; 2] {
        let [mut x, mut y, mut w, mut h] = [x, y, w, h];
        if o >= 4 {
            x = w - 1 - x;
        }
        for _ in 0..o % 4 {
            [x, y] = [h - 1 - y, x];
            [w, h] = [h, w];
        }
        [x, y]
    }

    #[test]
    fn a_tile_of_one_piece_lies_as_a_whole() {
        for size in [[1, 1], [2, 1], [3, 2], [4, 3]] {
            let [w, h] = size.map(|n| n as usize);
            for o in 0..8 {
                let t = table(size, &plain(size), o).unwrap();
                let lies = if o % 2 == 1 { [h, w] } else { [w, h] };
                assert_eq!(t.size, lies, "{size:?} {o}");
                for (y, x) in (0..h).flat_map(|y| (0..w).map(move |x| (y, x))) {
                    let [lx, ly] = lies_at(o, [w, h], [x, y]);
                    let d = t.cells[ly * lies[0] + lx];
                    assert_eq!((d.piece, d.cell, d.orientation, d.from), (0, [x as u8, y as u8], o, [x as u8, y as u8]), "{size:?} {o} {x},{y}");
                }
            }
        }
    }

    #[test]
    fn turns_compose_as_the_moves_they_name() {
        for a in 0..8 {
            for b in 0..8 {
                for cell in [[0, 0], [2, 1], [1, 2], [3, 0]] {
                    let after_a = lies_at(a, [4, 3], cell);
                    let size_a = if a % 2 == 1 { [3, 4] } else { [4, 3] };
                    assert_eq!(lies_at(b, size_a, after_a), lies_at(turn(a, b), [4, 3], cell), "{a} then {b}");
                }
            }
        }
    }

    #[test]
    fn a_turned_piece_draws_its_cells_where_it_lies() {
        // A 3 by 2 tile holding one piece turned a quarter, so its .tgt is 2 across and 3 up.
        for r in 0..8u8 {
            let size = if r % 2 == 1 { [2usize, 3] } else { [3, 2] };
            let mut cells = plain([3, 2]);
            cells[0] = Cell { piece: 4, orientation: r, ..cells[0] };
            let t = table([3, 2], &cells, 0).unwrap();
            for (n, d) in t.cells.iter().enumerate() {
                let footprint = [n % 3, n / 3];
                assert_eq!(lies_at(r, size, d.cell.map(usize::from)), footprint, "orientation {r}");
                assert_eq!((d.piece, d.orientation), (4, r));
            }
        }
    }

    #[test]
    fn empty_cells_draw_nothing_and_pieces_span_what_carries_them() {
        let mut cells = plain([3, 1]);
        cells[1].flags = 0;
        cells[1].piece = 2;
        cells[2].flags = EMPTY;
        let t = table([3, 1], &cells, 0).unwrap();
        assert_eq!(t.cells.iter().map(|d| d.piece).collect::<Vec<_>>(), [0, 2, NOTHING]);
        assert!(table([3, 1], &cells[..2], 0).is_err());
    }
}
