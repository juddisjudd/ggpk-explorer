//! `.tgm` tile geometry files (main mesh + ground mesh).
//! Layout ported from poe_data_tools (`file_parsers/tgm`).

use super::cursor::{Cur, PResult};
use super::dolm::{bbox_json, parse_dolm, read_index_buffer, Dolm, IndexBuffer, Vertex};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ShapeExtentsV8 {
    pub ordinal: u16,
    pub bbox: [f32; 6],
    pub index_base: u32,
    pub index_count: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct MeshV8 {
    pub shape_extents: Vec<ShapeExtentsV8>,
    pub indices: IndexBuffer,
    pub vertices: Vec<Vertex>,
}

#[derive(Debug, Clone, Serialize)]
pub struct V8Section {
    pub vertex_format: u8,
    pub extra_header: Option<u32>,
    /// `[main, ground]`
    pub meshes: Vec<MeshV8>,
    pub tail_entries: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TailEntry {
    pub uint1: u32,
    pub floats: Vec<f32>,
    pub uint2: u32,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShapeExtentsV9 {
    pub ordinal: u32,
    pub v12_u16: Option<u16>,
    pub bbox: [f32; 6],
}

#[derive(Debug, Clone, Serialize)]
pub struct Geometry {
    pub dolm: Dolm,
    pub shape_extents: Vec<ShapeExtentsV9>,
}

#[derive(Debug, Clone, Serialize)]
pub struct V9Section {
    pub num_shapes: u16,
    pub extra_u16: u16,
    pub extra_u8: u8,
    /// `[main, ground]`
    pub geometries: Vec<Geometry>,
    pub tail: Vec<TailEntry>,
}

/// A cell's share of one of the tile's meshes: its vertices, its indices and the shapes they hold.
#[derive(Debug, Clone, Serialize)]
pub struct CellPart {
    pub mesh: u16,
    pub vertices: u32,
    pub indices: u32,
    pub first_index: u32,
    pub index_bytes: u32,
    pub vertex_format: u32,
    pub shapes: Vec<CellShape>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CellShape {
    pub ordinal: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<u32>,
    pub bbox: [f32; 6],
    pub first_index: u32,
    pub indices: u32,
}

/// One cell of a version 15 tile, in its own frame 250 units across.
#[derive(Debug, Clone, Serialize)]
pub struct Cell {
    pub bbox: [f32; 6],
    pub kind: u8,
    pub main: Option<CellPart>,
    pub ground: Option<CellPart>,
    pub tail: Vec<TailEntry>,
}

/// Version 15 keeps a whole tile in one file: its cells, then the meshes they index into.
#[derive(Debug, Clone, Serialize)]
pub struct V15Section {
    pub size: [u16; 2],
    /// Row by row from the south-west cell, east first; none where a cell is empty.
    pub cells: Vec<Option<Cell>>,
    /// Each mesh with the flag byte before it.
    pub meshes: Vec<(u8, Dolm)>,
}

impl V15Section {
    /// Each cell with where its frame sits in the tile, in world units east and north.
    pub fn placed_cells(&self) -> impl Iterator<Item = (&Cell, [f32; 2])> {
        let width = self.size[0].max(1) as usize;
        self.cells.iter().enumerate().filter_map(move |(i, cell)| {
            let cell = cell.as_ref()?;
            Some((cell, [(i % width) as f32 * CELL, (i / width) as f32 * CELL]))
        })
    }

    fn bounds(&self) -> [f32; 6] {
        let mut b = [f32::MAX, f32::MIN, f32::MAX, f32::MIN, f32::MAX, f32::MIN];
        for (cell, [x, y]) in self.placed_cells() {
            let offset = [x, x, y, y, 0.0, 0.0];
            for axis in 0..3 {
                b[axis * 2] = b[axis * 2].min(cell.bbox[axis * 2] + offset[axis * 2]);
                b[axis * 2 + 1] = b[axis * 2 + 1].max(cell.bbox[axis * 2 + 1] + offset[axis * 2 + 1]);
            }
        }
        if b[0] > b[1] {
            [0.0; 6]
        } else {
            b
        }
    }
}

const CELL: f32 = crate::parsers::arm::WORLD_UNITS_PER_TILE;

#[derive(Debug, Clone, Serialize)]
pub enum Section {
    V8(V8Section),
    V9(V9Section),
    V15(V15Section),
}

#[derive(Debug, Clone, Serialize)]
pub struct TgmFile {
    pub version: u8,
    pub bbox: [f32; 6],
    pub section: Section,
}

#[derive(Clone, Copy)]
struct GeomInfo {
    num_shapes: u16,
    num_vertices: u32,
    num_triangles: u32,
}

fn read_vertex_v8(cur: &mut Cur, version: u8, vf: u8, is_main: bool) -> PResult<Vertex> {
    let pos = cur.f32s::<3>()?;
    let normal = cur.i8s::<4>()?;
    let tangent = cur.i8s::<4>()?;
    let (tex_coord0, tail_float, tex_coord1) = if is_main {
        (Some(cur.f16s::<2>()?), None, None)
    } else {
        let tc0 = if version >= 4 && vf == 3 { Some(cur.f16s::<2>()?) } else { None };
        let tail = if version >= 4 && vf == 2 { Some(cur.f16s::<2>()?) } else { None };
        let tc1 = if version >= 4 && vf == 3 { Some(cur.f16s::<2>()?) } else { None };
        (tc0, tail, tc1)
    };
    Ok(Vertex { pos, normal, tangent, tex_coord0, tail_float, skin_bones: None, skin_weights: None, skin_extra: None, tex_coord1, extra_vformat_6: None })
}

fn read_mesh_v8(cur: &mut Cur, version: u8, vf: u8, gi: GeomInfo, is_main: bool) -> PResult<MeshV8> {
    cur.check_count(gi.num_shapes as usize, 34)?;
    let mut shape_extents = Vec::with_capacity(gi.num_shapes as usize);
    for _ in 0..gi.num_shapes {
        shape_extents.push(ShapeExtentsV8 { ordinal: cur.u16()?, bbox: cur.f32s::<6>()?, index_base: cur.u32()?, index_count: cur.u32()? });
    }
    cur.check_count(gi.num_vertices as usize, 20)?;
    let mut vertices = Vec::with_capacity(gi.num_vertices as usize);
    for _ in 0..gi.num_vertices {
        vertices.push(read_vertex_v8(cur, version, vf, is_main)?);
    }
    let indices = read_index_buffer(cur, gi.num_vertices, gi.num_triangles)?;
    Ok(MeshV8 { shape_extents, indices, vertices })
}

fn parse_v8(cur: &mut Cur, version: u8) -> PResult<V8Section> {
    let mut infos = [GeomInfo { num_shapes: 0, num_vertices: 0, num_triangles: 0 }; 2];
    for gi in infos.iter_mut() {
        *gi = GeomInfo { num_shapes: cur.u16()?, num_vertices: cur.u32()?, num_triangles: cur.u32()? };
    }
    let vertex_format = cur.u8()?;
    let num_tail_entries = cur.u8()?;
    let extra_header = if version == 8 { Some(cur.u32()?) } else { None };
    let mut meshes = Vec::with_capacity(2);
    for (gi, is_main) in infos.iter().zip([true, false]) {
        meshes.push(read_mesh_v8(cur, version, vertex_format, *gi, is_main)?);
    }
    let tail_width = match version {
        0..=2 => 70,
        3 => 74,
        4 => 78,
        5 | 6 => 83,
        _ => 87,
    };
    let mut tail_entries = Vec::with_capacity(num_tail_entries as usize);
    for _ in 0..num_tail_entries {
        tail_entries.push(cur.bytes(tail_width)?);
    }
    Ok(V8Section { vertex_format, extra_header, meshes, tail_entries })
}

fn parse_v9(cur: &mut Cur, version: u8) -> PResult<V9Section> {
    let num_shapes = cur.u16()?;
    let extra_u16 = cur.u16()?;
    let extra_u8 = cur.u8()?;
    let tail_count = cur.u8()?;

    let mut geometries = Vec::with_capacity(2);
    for is_main in [true, false] {
        let dolm = parse_dolm(cur)?;
        let n = dolm.lods.first().map(|m| m.shape_extents.len()).unwrap_or(0);
        let mut shape_extents = Vec::with_capacity(n);
        for _ in 0..n {
            let ordinal = if version == 9 || !is_main { cur.u16()? as u32 } else { cur.u32()? };
            let v12_u16 = if version >= 12 && is_main { Some(cur.u16()?) } else { None };
            let bbox = cur.f32s::<6>()?;
            shape_extents.push(ShapeExtentsV9 { ordinal, v12_u16, bbox });
        }
        geometries.push(Geometry { dolm, shape_extents });
    }

    let tail = (0..tail_count).map(|_| read_tail_entry(cur)).collect::<PResult<Vec<_>>>()?;
    Ok(V9Section { num_shapes, extra_u16, extra_u8, geometries, tail })
}

fn read_tail_entry(cur: &mut Cur) -> PResult<TailEntry> {
    let uint1 = cur.u32()?;
    let floats = (0..12).map(|_| cur.f32()).collect::<PResult<Vec<_>>>()?;
    let uint2 = cur.u32()?;
    let bytes = cur.bytes(31)?;
    Ok(TailEntry { uint1, floats, uint2, bytes })
}

fn read_cell_part(cur: &mut Cur, [first, vertices, indices, first_index, index_bytes, vertex_format]: [u32; 6], main: bool) -> PResult<CellPart> {
    let count = (first >> 16) as usize;
    cur.check_count(count, if main { 38 } else { 34 })?;
    let mut shapes = Vec::with_capacity(count);
    for _ in 0..count {
        let ordinal = cur.u16()?;
        let flags = if main { Some(cur.u32()?) } else { None };
        shapes.push(CellShape { ordinal, flags, bbox: cur.f32s::<6>()?, first_index: cur.u32()?, indices: cur.u32()? });
    }
    Ok(CellPart { mesh: first as u16, vertices, indices, first_index, index_bytes, vertex_format, shapes })
}

fn read_cell(cur: &mut Cur) -> PResult<Option<Cell>> {
    let parts = cur.u8()?;
    if parts == 0 {
        return Ok(None);
    }
    let bbox = cur.f32s::<6>()?;
    let kind = cur.u8()?;
    let tail_count = cur.u8()?;
    let main = if parts & 1 != 0 { Some(cur.u32s::<6>()?) } else { None };
    let ground = if parts & 2 != 0 { Some(cur.u32s::<6>()?) } else { None };
    let main = main.map(|head| read_cell_part(cur, head, true)).transpose()?;
    let ground = ground.map(|head| read_cell_part(cur, head, false)).transpose()?;
    let tail = (0..tail_count).map(|_| read_tail_entry(cur)).collect::<PResult<Vec<_>>>()?;
    Ok(Some(Cell { bbox, kind, main, ground, tail }))
}

fn parse_v15(cur: &mut Cur) -> PResult<V15Section> {
    let size = [cur.u16()?, cur.u16()?];
    let num_meshes = cur.u16()?;
    let num_cells = size[0] as usize * size[1] as usize;
    cur.check_count(num_cells, 1)?;
    let cells = (0..num_cells).map(|_| read_cell(cur)).collect::<PResult<Vec<_>>>()?;
    let mut meshes = Vec::with_capacity(num_meshes as usize);
    for _ in 0..num_meshes {
        let flag = cur.u8()?;
        meshes.push((flag, parse_dolm(cur)?));
    }
    let highest = cells.iter().flatten().flat_map(|c| [&c.main, &c.ground]).flatten().map(|p| p.mesh as usize).max();
    if let Some(mesh) = highest.filter(|&m| m >= meshes.len()) {
        return Err(cur.err(format!("a cell names mesh {mesh} of {}", meshes.len())));
    }
    Ok(V15Section { size, cells, meshes })
}

pub fn parse_tgm(data: &[u8]) -> PResult<TgmFile> {
    let mut cur = Cur::new(data);
    let version = cur.u8()?;
    let (bbox, section) = match version {
        0..=8 => (cur.f32s::<6>()?, Section::V8(parse_v8(&mut cur, version)?)),
        9..=14 => (cur.f32s::<6>()?, Section::V9(parse_v9(&mut cur, version)?)),
        15 => {
            let section = parse_v15(&mut cur)?;
            (section.bounds(), Section::V15(section))
        }
        _ => return Err(cur.err(format!("tgm version {version} is newer than this reader"))),
    };
    if !cur.at_end() {
        return Err(cur.err(format!("{} trailing bytes", cur.remaining())));
    }
    Ok(TgmFile { version, bbox, section })
}

impl TgmFile {
    pub fn total_vertices(&self) -> usize {
        match &self.section {
            Section::V8(s) => s.meshes.iter().map(|m| m.vertices.len()).sum(),
            Section::V9(s) => s.geometries.iter().map(|g| g.dolm.total_vertices()).sum(),
            Section::V15(s) => s.meshes.iter().map(|(_, m)| m.total_vertices()).sum(),
        }
    }

    pub fn total_triangles(&self) -> usize {
        match &self.section {
            Section::V8(s) => s.meshes.iter().map(|m| m.indices.len() / 3).sum(),
            Section::V9(s) => s.geometries.iter().map(|g| g.dolm.total_triangles()).sum(),
            Section::V15(s) => s.meshes.iter().map(|(_, m)| m.total_triangles()).sum(),
        }
    }

    pub fn summary(&self) -> serde_json::Value {
        let names = ["main", "ground"];
        let geometry = match &self.section {
            Section::V8(s) => serde_json::json!({
                "format": "v8",
                "vertex_format": s.vertex_format,
                "meshes": s.meshes.iter().enumerate().map(|(i, m)| serde_json::json!({
                    "role": names[i.min(1)],
                    "vertices": m.vertices.len(),
                    "triangles": m.indices.len() / 3,
                    "shapes": m.shape_extents.iter().map(|s| serde_json::json!({
                        "ordinal": s.ordinal, "bbox": bbox_json(&s.bbox), "index_base": s.index_base, "index_count": s.index_count
                    })).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "tail_entries": s.tail_entries.len(),
            }),
            Section::V9(s) => serde_json::json!({
                "format": "DOLm",
                "num_shapes": s.num_shapes,
                "geometries": s.geometries.iter().enumerate().map(|(i, g)| {
                    let mut v = g.dolm.summary();
                    v["role"] = serde_json::Value::from(names[i.min(1)]);
                    v["shape_bounds"] = serde_json::Value::Array(g.shape_extents.iter().map(|s| serde_json::json!({
                        "ordinal": s.ordinal, "bbox": bbox_json(&s.bbox)
                    })).collect());
                    v
                }).collect::<Vec<_>>(),
                "tail": s.tail.iter().map(|t| serde_json::json!({ "uint1": t.uint1, "floats": t.floats, "uint2": t.uint2 })).collect::<Vec<_>>(),
            }),
            Section::V15(s) => {
                let part = |p: &CellPart| serde_json::json!({
                    "mesh": p.mesh, "vertices": p.vertices, "indices": p.indices, "first_index": p.first_index, "shapes": p.shapes.len()
                });
                serde_json::json!({
                    "format": "cells",
                    "size": s.size,
                    "cells": s.placed_cells().map(|(c, at)| serde_json::json!({
                        "at": at,
                        "bbox": bbox_json(&c.bbox),
                        "main": c.main.as_ref().map(part),
                        "ground": c.ground.as_ref().map(part),
                        "tail": c.tail.len(),
                    })).collect::<Vec<_>>(),
                    "meshes": s.meshes.iter().map(|(flag, m)| {
                        let mut v = m.summary();
                        v["flag"] = serde_json::Value::from(*flag);
                        v
                    }).collect::<Vec<_>>(),
                })
            }
        };
        serde_json::json!({
            "kind": "tgm",
            "version": self.version,
            "stats": {
                "vertices": self.total_vertices(),
                "triangles": self.total_triangles(),
            },
            "bbox": bbox_json(&self.bbox),
            "geometry": geometry,
        })
    }
}

/// A version 15 tile two cells across, each cell a flat ground quad in its own frame.
#[cfg(test)]
pub(crate) fn two_cell_tile() -> Vec<u8> {
    let float = |b: &mut Vec<u8>, v: f32| b.extend(v.to_le_bytes());
    let mut b = vec![15u8];
    for v in [2u16, 1, 1] {
        b.extend(v.to_le_bytes());
    }
    for cell in 0..2u32 {
        b.push(2);
        for v in [0.0, 250.0, 0.0, 250.0, 0.0, 0.0] {
            float(&mut b, v);
        }
        b.extend([1, 0]);
        for v in [1u32 << 16, 4, 6, cell * 6, 2, 0x230] {
            b.extend(v.to_le_bytes());
        }
        b.extend(0u16.to_le_bytes());
        for v in [0.0, 250.0, 0.0, 250.0, 0.0, 0.0] {
            float(&mut b, v);
        }
        for v in [cell * 6, 6] {
            b.extend(v.to_le_bytes());
        }
    }
    b.push(1);
    b.extend(b"DOLm");
    b.extend(6u16.to_le_bytes());
    b.push(1);
    b.extend(0u16.to_le_bytes());
    for v in [0x230u32, 4, 8] {
        b.extend(v.to_le_bytes());
    }
    for cell in 0..2u16 {
        for i in [0, 1, 2, 1, 3, 2] {
            b.extend((cell * 4 + i).to_le_bytes());
        }
    }
    for _ in 0..2 {
        for [x, y] in [[0.0, 0.0], [0.0, 250.0], [250.0, 0.0], [250.0, 250.0]] {
            for v in [x, y, 0.0] {
                float(&mut b, v);
            }
            b.extend([0, 0, 0x81, 0x80, 0x7f, 0, 0, 0x81]);
        }
    }
    b.extend(0u32.to_le_bytes());
    float(&mut b, 125_000.0);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_15_tile_keeps_its_cells_then_the_meshes_they_index() {
        let tile = parse_tgm(&two_cell_tile()).unwrap();
        let Section::V15(s) = &tile.section else { panic!("read as an older version") };
        assert_eq!(s.size, [2, 1]);
        let placed: Vec<_> = s.placed_cells().map(|(c, at)| (c.ground.as_ref().unwrap().first_index, at)).collect();
        assert_eq!(placed, vec![(0, [0.0, 0.0]), (6, [250.0, 0.0])]);
        assert_eq!(tile.bbox, [0.0, 500.0, 0.0, 250.0, 0.0, 0.0]);
        assert_eq!(s.meshes[0].1.surface_area, Some(125_000.0));
        assert_eq!((tile.total_vertices(), tile.total_triangles()), (8, 4));
    }

    #[test]
    fn a_short_or_newer_tile_is_refused() {
        let tile = two_cell_tile();
        assert!(parse_tgm(&tile[..tile.len() - 1]).is_err());
        let mut newer = tile;
        newer[0] = 16;
        assert!(parse_tgm(&newer).is_err());
    }
}
