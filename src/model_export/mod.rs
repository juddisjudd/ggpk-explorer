//! Exports PoE models (`.fmt`, `.smd`, `.sm`, `.tgm`, `.ast`, `.ao`, `.aoc`) to glTF 2.0 (`.glb` or `.gltf` + PNG textures) for Blender.

pub mod blender_nodes;
pub mod gltf;
pub mod materials;

use crate::bundles::cdn::CdnBundleLoader;
use crate::bundles::extract::{find_by_hash, find_file_info_by_path, resolve_texture_path, FileByFile};
use crate::bundles::index::Index;
use crate::bundles::steam::SteamBundleLoader;
use crate::dat::schema::Schema;
use crate::ggpk::reader::GgpkReader;
use crate::parsers::model::pose::Skeleton;
use crate::ui::animated_object_viewer::{carried_items, AnimatedObject};
use crate::ui::mesh_preview::MeshData;
use crate::ui::skinned_mesh_viewer::SkinnedMesh;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Glb,
    Gltf,
}

impl ExportFormat {
    pub fn from_path(path: &Path) -> Self {
        match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
            Some("gltf") => Self::Gltf,
            _ => Self::Glb,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelExportOptions {
    pub format: ExportFormat,
    /// PoE models are in centimetres; `0.01` converts to Blender metres.
    pub scale: f32,
    pub include_animations: bool,
    pub include_hidden: bool,
    pub clip_filter: Option<String>,
    /// Also write `<stem>_blender.py` + raw PNGs to rebuild PoE `.fxgraph` shaders as native Blender Shader Nodes.
    pub blender_nodes: bool,
}

impl Default for ModelExportOptions {
    fn default() -> Self {
        Self {
            format: ExportFormat::Glb,
            scale: 0.01,
            include_animations: true,
            include_hidden: false,
            clip_filter: None,
            blender_nodes: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelExportReport {
    pub output_path: PathBuf,
    pub vertices: usize,
    pub triangles: usize,
    pub materials: usize,
    pub textures: usize,
    pub bones: usize,
    pub animations: usize,
    pub blender_script: Option<blender_nodes::BlenderShaderReport>,
    pub warnings: Vec<String>,
}

impl ModelExportReport {
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.triangles > 0 {
            parts.push(format!("{} tris", self.triangles));
        }
        if self.materials > 0 {
            parts.push(format!("{} materials", self.materials));
        }
        if self.textures > 0 {
            parts.push(format!("{} textures", self.textures));
        }
        if self.bones > 0 {
            parts.push(format!("{} bones", self.bones));
        }
        if self.animations > 0 {
            parts.push(format!("{} animations", self.animations));
        }
        if let Some(script) = &self.blender_script {
            parts.push(format!("{} shader layers -> .py", script.graph_layers));
        }
        let name = self
            .output_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("model");
        if parts.is_empty() {
            format!("Exported {name}")
        } else {
            format!("Exported {name} ({})", parts.join(", "))
        }
    }
}

pub fn is_exportable_model_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".fmt")
        || lower.ends_with(".smd")
        || lower.ends_with(".sm")
        || lower.ends_with(".tgm")
        || lower.ends_with(".ast")
        || lower.ends_with(".ao")
        || lower.ends_with(".aoc")
}

/// Exports an already-assembled mesh and/or skeleton, resolving its materials and full-res textures from the index.
#[allow(clippy::too_many_arguments)]
pub fn export_loaded_model(
    model_name: &str,
    mesh: Option<&MeshData>,
    skeleton: Option<&Skeleton>,
    index: &Index,
    reader: Option<&GgpkReader>,
    steam: Option<&SteamBundleLoader>,
    cdn: Option<&CdnBundleLoader>,
    target: &Path,
    options: &ModelExportOptions,
) -> Result<ModelExportReport, String> {
    let by_file = FileByFile::new(index, reader, steam);
    let read_file = |p: &str| -> Option<Vec<u8>> {
        by_file.read(p).or_else(|| {
            let info = find_by_hash(index, p).or_else(|| find_file_info_by_path(index, p))?;
            crate::bundles::extract::read_file(info, index, reader, steam, cdn).ok()
        })
    };
    let read_texture = |p: &str| -> Option<Vec<u8>> {
        let info = resolve_texture_path(index, p)
            .or_else(|| find_file_info_by_path(index, &format!("{p}.header")))?;
        if !info.path.is_empty() {
            if let Some(bytes) = by_file.read(&info.path) {
                return Some(bytes);
            }
        }
        crate::bundles::extract::read_file(info, index, reader, steam, cdn).ok()
    };

    let mat_paths: Vec<String> = mesh
        .map(|m| m.materials.iter().flatten().cloned().collect())
        .unwrap_or_default();
    let loaded_mats = materials::load_materials(&mat_paths, &read_file, &read_texture);

    let output = gltf::build_gltf(model_name, mesh, skeleton, &loaded_mats, options)?;
    let mut report = gltf::write_output(&output, target, options.format)?;
    if options.blender_nodes && !output.material_bindings.is_empty() {
        let shader_report = blender_nodes::write_blender_shader_script(
            target,
            &output.material_bindings,
            &read_file,
            &read_texture,
        )?;
        report.blender_script = Some(shader_report);
    }
    Ok(report)
}

/// Loads a model asset by virtual game path (`.ao`, `.aoc`, `.sm`, `.smd`, `.fmt`, `.tgm`, `.ast`) and exports it.
#[allow(clippy::too_many_arguments)]
pub fn export_asset_path(
    asset_path: &str,
    index: &Arc<Index>,
    reader: Option<&GgpkReader>,
    steam: Option<&SteamBundleLoader>,
    cdn: Option<&CdnBundleLoader>,
    schema: Option<&Schema>,
    is_poe2: bool,
    target: &Path,
    options: &ModelExportOptions,
) -> Result<ModelExportReport, String> {
    let by_file = FileByFile::new(index, reader, steam);
    let fetch = |p: &str| -> Option<Vec<u8>> {
        by_file.read(p).or_else(|| {
            let info = find_by_hash(index, p).or_else(|| find_file_info_by_path(index, p))?;
            crate::bundles::extract::read_file(info, index, reader, steam, cdn).ok()
        })
    };

    let normalized = crate::ui::links::normalize(asset_path);
    let lower = normalized.to_ascii_lowercase();
    let model_name = normalized.rsplit('/').next().unwrap_or(&normalized);

    if lower.ends_with(".ao") || lower.ends_with(".aoc") {
        let items = schema.map(|s| carried_items(&fetch, s, is_poe2));
        let mine = items.as_ref().and_then(|m| m.get(&lower));
        let mut loader = |p: &str| fetch(p);
        let object = AnimatedObject::load_carrying(&normalized, mine, &mut loader)
            .ok_or_else(|| format!("{normalized} names no skeleton or mesh."))?;
        export_loaded_model(
            model_name,
            object.mesh.as_ref(),
            object.skeleton.as_ref(),
            index,
            reader,
            steam,
            cdn,
            target,
            options,
        )
    } else if lower.ends_with(".sm") {
        let bytes = fetch(&normalized).ok_or_else(|| format!("{normalized} was not found in the index."))?;
        let text = crate::parsers::utils::decode_text_lossy(&bytes);
        let mut loader = |p: &str| fetch(p);
        let sm = SkinnedMesh::load(&text, &mut loader)?;
        let mesh = sm.mesh?;
        export_loaded_model(model_name, Some(&mesh), None, index, reader, steam, cdn, target, options)
    } else if crate::parsers::model::is_model_path(&normalized) {
        let bytes = fetch(&normalized).ok_or_else(|| format!("{normalized} was not found in the index."))?;
        let parsed = crate::parsers::model::parse_model(&normalized, &bytes)?;
        match parsed {
            crate::parsers::model::ModelFile::Ast(ast) => {
                let skeleton = Skeleton::from_ast(&ast);
                export_loaded_model(model_name, None, Some(&skeleton), index, reader, steam, cdn, target, options)
            }
            other => {
                let mesh = crate::ui::mesh_preview::extract(&other)
                    .ok_or_else(|| format!("{normalized} has no exportable geometry."))?;
                export_loaded_model(model_name, Some(&mesh), None, index, reader, steam, cdn, target, options)
            }
        }
    } else {
        Err(format!(
            "Unsupported model format for {normalized}. Expected .ao, .aoc, .sm, .smd, .fmt, .tgm, or .ast."
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::gltf::{build_gltf, encode_glb, mat4_to_gltf_col_major, pos_to_gltf, quat_to_gltf, scale_to_gltf, write_output};
    use super::materials::{build_orm_map, load_materials, unpack_normal_map};
    use super::{ExportFormat, ModelExportOptions};
    use crate::parsers::model::ast::{Animation, AstFile, Bone, Header, Track, TrackHeader};
    use crate::parsers::model::pose::{apply, Skeleton, IDENTITY};
    use crate::ui::material_viewer::SurfaceMap;
    use crate::ui::mesh_preview::MeshData;
    use image::{ImageFormat, Rgba, RgbaImage};
    use std::collections::HashMap;
    use std::io::Cursor;

    fn png_bytes(img: &RgbaImage) -> Vec<u8> {
        let mut buf = Vec::new();
        img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Png).unwrap();
        buf
    }

    fn read_accessor_f32(json: &serde_json::Value, bin: &[u8], acc_idx: usize) -> Vec<f32> {
        let acc = &json["accessors"][acc_idx];
        let view = &json["bufferViews"][acc["bufferView"].as_u64().unwrap() as usize];
        let offset = view["byteOffset"].as_u64().unwrap() as usize;
        let len = view["byteLength"].as_u64().unwrap() as usize;
        bin[offset..offset + len]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| f32::from_le_bytes(c))
            .collect()
    }

    fn read_accessor_u16(json: &serde_json::Value, bin: &[u8], acc_idx: usize) -> Vec<u16> {
        let acc = &json["accessors"][acc_idx];
        let view = &json["bufferViews"][acc["bufferView"].as_u64().unwrap() as usize];
        let offset = view["byteOffset"].as_u64().unwrap() as usize;
        let len = view["byteLength"].as_u64().unwrap() as usize;
        bin[offset..offset + len]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect()
    }

    fn mat4_col_mul(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
        let mut out = [0.0f32; 16];
        for col in 0..4 {
            for row in 0..4 {
                out[col * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[col * 4 + k]).sum();
            }
        }
        out
    }

    fn mat4_col_apply(m: &[f32; 16], p: [f32; 3]) -> [f32; 3] {
        [
            m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
            m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
            m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
        ]
    }

    fn trs_col_mat(t: [f32; 3], q: [f32; 4], s: [f32; 3]) -> [f32; 16] {
        let [x, y, z, w] = q;
        let r00 = 1.0 - 2.0 * (y * y + z * z);
        let r01 = 2.0 * (x * y - z * w);
        let r02 = 2.0 * (x * z + y * w);
        let r10 = 2.0 * (x * y + z * w);
        let r11 = 1.0 - 2.0 * (x * x + z * z);
        let r12 = 2.0 * (y * z - x * w);
        let r20 = 2.0 * (x * z - y * w);
        let r21 = 2.0 * (y * z + x * w);
        let r22 = 1.0 - 2.0 * (x * x + y * y);
        [
            r00 * s[0], r10 * s[0], r20 * s[0], 0.0,
            r01 * s[1], r11 * s[1], r21 * s[1], 0.0,
            r02 * s[2], r12 * s[2], r22 * s[2], 0.0,
            t[0], t[1], t[2], 1.0,
        ]
    }

    fn simple_mesh() -> MeshData {
        // Front-facing triangle in PoE LH -Z up space: A top, B bottom-right, C bottom-left (CW on screen).
        let mut m = MeshData::bones(Vec::new(), Vec::new());
        m.positions = vec![[0.0, 0.0, -100.0], [100.0, 0.0, 0.0], [-100.0, 0.0, 0.0]];
        m.normals = vec![[0.0, -1.0, 0.0]; 3];
        m.tangents = vec![[1.0, 0.0, 0.0, 1.0]; 3];
        m.uvs = vec![[0.5, 0.0], [1.0, 1.0], [0.0, 1.0]];
        m.indices = vec![0, 1, 2];
        m.shapes = vec![("body".into(), 0, 1)];
        m.materials = vec![Some("art/body.mat".into())];
        m.min = [-100.0, 0.0, -100.0];
        m.max = [100.0, 0.0, 0.0];
        m
    }

    #[test]
    fn coordinate_conversion_and_winding_match_gltf_right_handed_convention() {
        let mesh = simple_mesh();
        let out = build_gltf("Hero.fmt", Some(&mesh), None, &HashMap::new(), &ModelExportOptions::default()).unwrap();
        let prim = &out.json["meshes"][0]["primitives"][0];
        let pos = read_accessor_f32(&out.json, &out.bin, prim["attributes"]["POSITION"].as_u64().unwrap() as usize);
        let norm = read_accessor_f32(&out.json, &out.bin, prim["attributes"]["NORMAL"].as_u64().unwrap() as usize);
        let idxs = read_accessor_u16(&out.json, &out.bin, prim["indices"].as_u64().unwrap() as usize);

        let v = |i: usize| [pos[i * 3], pos[i * 3 + 1], pos[i * 3 + 2]];
        let [a, b, c] = [v(idxs[0] as usize), v(idxs[1] as usize), v(idxs[2] as usize)];
        // PoE (0, 0, -100) cm -> glTF (0, +1.0, 0) m; second vertex is PoE C (-100,0,0) -> (-1,0,0).
        assert!((a[0] - 0.0).abs() < 1e-5 && (a[1] - 1.0).abs() < 1e-5 && (a[2] - 0.0).abs() < 1e-5);
        assert!((b[0] + 1.0).abs() < 1e-5 && (b[1] - 0.0).abs() < 1e-5 && (b[2] - 0.0).abs() < 1e-5);
        assert!((c[0] - 1.0).abs() < 1e-5 && (c[1] - 0.0).abs() < 1e-5 && (c[2] - 0.0).abs() < 1e-5);
        // PoE front normal (0, -1, 0) -> glTF +Z (0, 0, +1).
        assert!((norm[0]).abs() < 1e-5 && (norm[1]).abs() < 1e-5 && (norm[2] - 1.0).abs() < 1e-5);

        let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let geo_n = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        // Reversed winding produces +Z geometric normal matching the vertex normal.
        assert!(geo_n[2] > 0.0);
    }

    #[test]
    fn normal_and_orm_unpacking_converts_directx_y_and_gloss_correctly() {
        let mut surface = RgbaImage::new(2, 1);
        // Pixel 0: DirectX normal tilted down (+Y_dx -> G=255), AO=200, Gloss=204 (0.8 -> Roughness 0.2 = 51)
        surface.put_pixel(0, 0, Rgba([128, 255, 200, 204]));
        // Pixel 1: flat normal (128, 128), AO=128, Gloss=0 (Roughness 1.0 = 255)
        surface.put_pixel(1, 0, Rgba([128, 128, 128, 0]));

        let norm = unpack_normal_map(&surface, SurfaceMap::NormalGlossAo);
        // DirectX G=255 flips to OpenGL G=0.
        assert_eq!(norm.get_pixel(0, 0).0[1], 0);
        // Flat normal has B ~ 255.
        assert!(norm.get_pixel(1, 0).0[2] >= 254);

        let mut albedo = RgbaImage::new(2, 1);
        albedo.put_pixel(0, 0, Rgba([255, 255, 255, 230]));
        albedo.put_pixel(1, 0, Rgba([255, 255, 255, 0]));

        let (orm, has_occ, has_metal) = build_orm_map(Some((&surface, SurfaceMap::NormalGlossAo)), None, Some(&albedo), 0.0).unwrap();
        assert!(has_occ);
        assert!(has_metal);
        assert_eq!(orm.get_pixel(0, 0).0, [200, 51, 230]);
        assert_eq!(orm.get_pixel(1, 0).0, [128, 255, 0]);

        let (orm_rough, _, _) = build_orm_map(Some((&surface, SurfaceMap::NormalRoughAo)), None, None, 0.5).unwrap();
        assert_eq!(orm_rough.get_pixel(0, 0).0, [200, 204, 128]);
    }

    #[test]
    fn skeletal_skinning_and_layered_animations_match_poe_pose_evaluator() {
        let mut child_mat = IDENTITY;
        child_mat[3] = [0.0, 10.0, -50.0, 1.0];
        let angle = 0.6_f32;
        let q_rot = [0.0, 0.0, (angle * 0.5).sin(), (angle * 0.5).cos()];
        let q_off = [(0.3_f32 * 0.5).sin(), 0.0, 0.0, (0.3_f32 * 0.5).cos()];

        let ast = AstFile {
            header: Header { version: 11, num_bones: 2, unk1: 0, num_animations: 2, unk3: 0, unk4: 0, num_lights: 0 },
            bones: vec![
                Bone { sibling: None, child: Some(1), transform: IDENTITY, unk1: None, name: "root".into() },
                Bone { sibling: None, child: None, transform: child_mat, unk1: None, name: "arm".into() },
            ],
            lights: Vec::new(),
            animations: vec![
                Animation {
                    num_tracks: 1, unk1: 0, framerate: 30, unk2: 0, unk3: None, data_location: None,
                    name: "base".into(), parent_name: None,
                    tracks: Some(vec![Track {
                        header: TrackHeader { unk1: 0, bone_index: 1, num_scales: 1, num_rotations: 2, num_positions: 2, num_unk2: 0, num_unk3: 0, num_unk4: 0, unk5: None },
                        scales: vec![[0.0, 1.2, 0.9, 1.1]],
                        rotations: vec![[0.0, 0.0, 0.0, 0.0, 1.0], [30.0, q_rot[0], q_rot[1], q_rot[2], q_rot[3]]],
                        positions: vec![[0.0, 0.0, 10.0, -50.0], [30.0, 20.0, 15.0, -60.0]],
                        unk2s: Vec::new(), unk3s: Vec::new(), unk4s: Vec::new(),
                    }]),
                },
                Animation {
                    num_tracks: 1, unk1: 0, framerate: 30, unk2: 0, unk3: None, data_location: None,
                    name: "layered".into(), parent_name: Some("base".into()),
                    tracks: Some(vec![Track {
                        header: TrackHeader { unk1: 0, bone_index: 1, num_scales: 0, num_rotations: 1, num_positions: 1, num_unk2: 0, num_unk3: 0, num_unk4: 0, unk5: None },
                        scales: Vec::new(),
                        rotations: vec![[30.0, q_off[0], q_off[1], q_off[2], q_off[3]]],
                        positions: vec![[30.0, 5.0, -3.0, 4.0]],
                        unk2s: Vec::new(), unk3s: Vec::new(), unk4s: Vec::new(),
                    }]),
                },
            ],
            bundle: None,
        };

        let mut skel = Skeleton::from_ast(&ast);
        // Attach a weapon socket to bone 1 ("arm") to verify socket IBM + attachment transforms too.
        let mut sock_off = IDENTITY;
        sock_off[3] = [12.0, -4.0, -8.0, 1.0];
        let socket = skel.attach("weapon at arm", &Skeleton::default(), Some(1), sock_off, &[]);

        let mut mesh = simple_mesh();
        mesh.skin = vec![
            ([0, 0, 0, 0], [255, 0, 0, 0]),
            ([1, 0, 0, 0], [255, 0, 0, 0]),
            ([socket as u16, 0, 0, 0], [255, 0, 0, 0]),
        ];

        let opts = ModelExportOptions::default();
        let out = build_gltf("Rigged.ao", Some(&mesh), Some(&skel), &HashMap::new(), &opts).unwrap();
        assert_eq!(out.bones, 3);
        assert_eq!(out.animations, 2);

        let ibm_data = read_accessor_f32(&out.json, &out.bin, out.json["skins"][0]["inverseBindMatrices"].as_u64().unwrap() as usize);
        let ibms: Vec<[f32; 16]> = ibm_data.as_chunks::<16>().0.to_vec();

        // Check both the direct clip (0) and the layered offset clip (1) at frame 30.
        for clip_idx in [0usize, 1usize] {
            let poe_world = skel.pose(Some(clip_idx), 30.0);
            let poe_skin = skel.skinning(&poe_world);

            let local_parts = skel.local(clip_idx, 30.0, 0);
            let gltf_local: Vec<[f32; 16]> = local_parts
                .iter()
                .map(|p| trs_col_mat(pos_to_gltf(p.position, opts.scale), quat_to_gltf(p.rotation), scale_to_gltf(p.scale)))
                .collect();
            let w0 = gltf_local[0];
            let w1 = mat4_col_mul(&w0, &gltf_local[1]);
            let w2 = mat4_col_mul(&w1, &gltf_local[2]);
            let gltf_world = [w0, w1, w2];

            for (vert_i, bone_i) in [(0, 0), (1, 1), (2, socket)] {
                let p_poe = mesh.positions[vert_i];
                let expected = pos_to_gltf(apply(&poe_skin[bone_i], p_poe), opts.scale);
                let joint_mat = mat4_col_mul(&gltf_world[bone_i], &ibms[bone_i]);
                let actual = mat4_col_apply(&joint_mat, pos_to_gltf(p_poe, opts.scale));
                for k in 0..3 {
                    assert!(
                        (actual[k] - expected[k]).abs() < 1e-4,
                        "clip {clip_idx} bone {bone_i} axis {k}: got {}, expected {}",
                        actual[k],
                        expected[k]
                    );
                }
            }
        }

        // Also check the similarity transform directly against mat4_to_gltf_col_major.
        let m = mat4_to_gltf_col_major(&skel.bind[1], opts.scale);
        let expected_origin = pos_to_gltf(apply(&skel.bind[1], [0.0, 0.0, 0.0]), opts.scale);
        let actual_origin = mat4_col_apply(&m, [0.0, 0.0, 0.0]);
        for k in 0..3 {
            assert!((actual_origin[k] - expected_origin[k]).abs() < 1e-5);
        }
    }

    #[test]
    fn glb_and_gltf_outputs_include_pbr_textures_and_hdr_emissive_strength() {
        let mut tex_albedo = RgbaImage::new(2, 2);
        tex_albedo.pixels_mut().for_each(|p| *p = Rgba([200, 120, 60, 255]));
        let mut tex_normal = RgbaImage::new(2, 2);
        tex_normal.pixels_mut().for_each(|p| *p = Rgba([128, 128, 220, 180]));
        let mut tex_glow = RgbaImage::new(2, 2);
        tex_glow.pixels_mut().for_each(|p| *p = Rgba([255, 100, 50, 255]));

        let mat_json = serde_json::json!({
            "version": 4,
            "defaultgraph": { "overriden_blend_mode": "Opaque" },
            "graphinstances": [
                {
                    "parent": "Metadata/Materials/DielectricSpecGlossBN.fxgraph",
                    "custom_parameters": [
                        { "name": "AlbedoTransparency_TEX", "parameters": [{ "path": "Art/body_albedo.dds", "srgb": true }] },
                        { "name": "NormalGlossAO_TEX", "parameters": [{ "path": "Art/body_normal.dds", "srgb": false }] }
                    ]
                },
                {
                    "parent": "Metadata/Materials/GlowAdd.fxgraph",
                    "custom_parameters": [
                        { "name": "Glow_TEX", "parameters": [{ "path": "Art/body_glow.dds", "srgb": true }] },
                        { "name": "Glow_MULT1", "parameters": [{ "value": 5.0 }] },
                        { "name": "Glow_MULT3", "parameters": [{ "value": [1.0, 0.5, 0.0] }] }
                    ]
                }
            ]
        });
        let mat_bytes = format!("version 4\n{}", mat_json).into_bytes();
        let albedo_png = png_bytes(&tex_albedo);
        let normal_png = png_bytes(&tex_normal);
        let glow_png = png_bytes(&tex_glow);

        let read_file = |p: &str| -> Option<Vec<u8>> {
            p.eq_ignore_ascii_case("art/body.mat").then(|| mat_bytes.clone())
        };
        let read_tex = |p: &str| -> Option<Vec<u8>> {
            match p.to_ascii_lowercase().as_str() {
                "art/body_albedo.dds" => Some(albedo_png.clone()),
                "art/body_normal.dds" => Some(normal_png.clone()),
                "art/body_glow.dds" => Some(glow_png.clone()),
                _ => None,
            }
        };

        let mats = load_materials(&["art/body.mat".into()], &read_file, &read_tex);
        assert_eq!(mats.len(), 1);

        let mesh = simple_mesh();
        let glb_out = build_gltf("Body.fmt", Some(&mesh), None, &mats, &ModelExportOptions::default()).unwrap();
        assert_eq!(glb_out.textures, 4);
        assert_eq!(glb_out.json["extensionsUsed"], serde_json::json!(["KHR_materials_emissive_strength"]));
        assert_eq!(
            glb_out.json["materials"][0]["extensions"]["KHR_materials_emissive_strength"]["emissiveStrength"],
            serde_json::json!(5.0)
        );
        let glb_bytes = encode_glb(&glb_out.json, &glb_out.bin).unwrap();
        assert_eq!(&glb_bytes[0..4], b"glTF");
        assert_eq!(u32::from_le_bytes(glb_bytes[4..8].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(glb_bytes[8..12].try_into().unwrap()) as usize, glb_bytes.len());

        // Test .gltf + external .bin + _textures/*.png layout on disk.
        let tmp_dir = std::env::temp_dir().join(format!("ggpk_model_export_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let gltf_opts = ModelExportOptions { format: ExportFormat::Gltf, ..Default::default() };
        let gltf_out = build_gltf("Body.fmt", Some(&mesh), None, &mats, &gltf_opts).unwrap();
        let gltf_path = tmp_dir.join("Body.gltf");
        let report = write_output(&gltf_out, &gltf_path, ExportFormat::Gltf).unwrap();
        assert_eq!(report.textures, 4);
        assert!(gltf_path.exists());
        assert!(tmp_dir.join("Body.bin").exists());
        assert!(tmp_dir.join("Body_textures").join("body_basecolor.png").exists());
        assert!(tmp_dir.join("Body_textures").join("body_normal.png").exists());
        assert!(tmp_dir.join("Body_textures").join("body_orm.png").exists());
        assert!(tmp_dir.join("Body_textures").join("body_emissive.png").exists());
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn blender_shader_script_generates_layered_fxgraph_payload_and_raw_textures() {
        let mut tex = RgbaImage::new(2, 2);
        tex.pixels_mut().for_each(|p| *p = Rgba([180, 120, 90, 200]));
        let tex_png = png_bytes(&tex);

        let ffx_text = b"EXTENSIONPOINT AlbedoColor\n\tgroup Material\n\tpixel\n\tdefaultstage Texturing\n\ttype float4\n\nEXTENSIONPOINT Glossiness\n\tgroup Material\n\tpixel\n\tdefaultstage Texturing\n\ttype float\n\nFRAGMENT InputTexture\n\tuniform texture texture_object\n\tout texture out_texture\n\nFRAGMENT SampleInputTexture\n\tin texture in_texture\n\tin float2 uv\n\tout float4 color\n\nFRAGMENT ConstantFloat\n\tuniform float constant1 \"x\" \"0\" \"1\" \"0.5\"\n\tout float output\n\nFRAGMENT Multiply\n\tin float a\n\tin float b\n\tout float output\n".to_vec();

        let fxgraph_bytes = serde_json::json!({
            "version": 6,
            "nodes": [
                { "type": "InputTexture", "index": 0, "ui_position": [-300.0, 0.0], "custom_parameter": "Albedo_TEX", "parameters": [{ "srgb": true }] },
                { "type": "SampleInputTexture", "index": 0, "ui_position": [-100.0, 0.0] },
                { "type": "AlbedoColor", "index": 0, "stage": "Texturing", "ui_position": [200.0, 0.0] },
                { "type": "ConstantFloat", "index": 0, "ui_position": [-100.0, -200.0], "custom_parameter": "Gloss", "parameters": [{ "value": 0.4 }] },
                { "type": "Glossiness", "index": 0, "stage": "Texturing", "ui_position": [200.0, -200.0] }
            ],
            "links": [
                { "src": { "type": "InputTexture", "index": 0, "variable": "out_texture" }, "dst": { "type": "SampleInputTexture", "index": 0, "variable": "in_texture" } },
                { "src": { "type": "SampleInputTexture", "index": 0, "variable": "color" }, "dst": { "type": "AlbedoColor", "index": 0, "stage": "Texturing", "variable": "input" } },
                { "src": { "type": "ConstantFloat", "index": 0, "variable": "output" }, "dst": { "type": "Glossiness", "index": 0, "stage": "Texturing", "variable": "input" } }
            ]
        }).to_string().into_bytes();

        let mat_bytes = format!(
            "version 4\n{}",
            serde_json::json!({
                "version": 4,
                "graphinstances": [{
                    "parent": "Metadata/Materials/TestBase.fxgraph",
                    "custom_parameters": [
                        { "name": "Albedo_TEX", "parameters": [{ "path": "Art/test_albedo.dds", "srgb": true }] },
                        { "name": "Gloss", "parameters": [{ "value": 0.75 }] }
                    ]
                }]
            })
        ).into_bytes();

        let read_file = |p: &str| -> Option<Vec<u8>> {
            match p.to_ascii_lowercase().as_str() {
                "shaders/renderer/common.ffx" => Some(ffx_text.clone()),
                "art/body.mat" => Some(mat_bytes.clone()),
                "metadata/materials/testbase.fxgraph" => Some(fxgraph_bytes.clone()),
                _ => None,
            }
        };
        let read_tex = |p: &str| -> Option<Vec<u8>> {
            p.eq_ignore_ascii_case("art/test_albedo.dds").then(|| tex_png.clone())
        };

        let tmp_dir = std::env::temp_dir().join(format!("ggpk_blender_nodes_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let glb_path = tmp_dir.join("Hero.glb");
        let mesh = simple_mesh();
        let glb_out = build_gltf("Hero.fmt", Some(&mesh), None, &HashMap::new(), &ModelExportOptions::default()).unwrap();
        write_output(&glb_out, &glb_path, ExportFormat::Glb).unwrap();

        let report = super::blender_nodes::write_blender_shader_script(
            &glb_path,
            &glb_out.material_bindings,
            &read_file,
            &read_tex,
        ).unwrap();

        assert_eq!(report.materials, 1);
        assert_eq!(report.graph_layers, 1);
        assert_eq!(report.textures, 1);
        assert_eq!(report.fallback_nodes, 0);
        assert!(report.script_path.exists());
        assert!(tmp_dir.join("Hero_shader_textures").join("test_albedo.png").exists());
        let py = std::fs::read_to_string(&report.script_path).unwrap();
        assert!(py.contains("PoE_SpecGlossToPrincipled"));
        assert!(py.contains("0.75"));
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    #[ignore]
    fn export_real_model_with_blender_nodes_real_data() {
        use std::sync::Arc;
        let settings = crate::settings::AppSettings::load();
        let game = settings.game;
        let (reader, steam, index) = if let Some(ggpk) = settings.ggpk_path_for(game) {
            let reader = Arc::new(crate::ggpk::reader::GgpkReader::open(ggpk).expect("open ggpk"));
            let cache = crate::settings::AppSettings::index_cache_path(game);
            let index = crate::bundles::index::Index::load_from_cache(&cache).unwrap_or_else(|_| {
                let rec = reader.read_file_by_path("Bundles2/_.index.bin").unwrap().unwrap();
                let mut idx = crate::cli::read_index_bundle(reader.get_data_slice(rec.data_offset, rec.data_length).unwrap()).unwrap();
                idx.add_ggpk_streamed_textures(&reader);
                idx
            });
            (Some(reader), None, Arc::new(index))
        } else if let Some(steam_dir) = settings.steam_path_for(game) {
            let steam = crate::bundles::steam::SteamBundleLoader::new(std::path::PathBuf::from(steam_dir));
            let cache = crate::settings::AppSettings::index_cache_path(game);
            let index = crate::bundles::index::Index::load_from_cache(&cache).unwrap_or_else(|_| {
                let bytes = steam.load_index_bytes().expect("load steam index");
                let mut idx = crate::cli::read_index_bundle(&bytes).unwrap();
                steam.add_streamed_textures_to_index(&mut idx);
                idx
            });
            (None, Some(steam), Arc::new(index))
        } else {
            panic!("No install configured");
        };

        // Pick a real monster .ao with skeleton + materials + animations.
        let filter = std::env::var("MODEL_EXPORT_FILTER").ok().map(|s| s.to_ascii_lowercase());
        let mut aos: Vec<String> = index
            .files
            .values()
            .filter(|f| {
                let l = f.path.to_ascii_lowercase();
                if let Some(sub) = &filter {
                    l.contains(sub) && (l.ends_with(".ao") || l.ends_with(".sm") || l.ends_with(".fmt"))
                } else {
                    l.starts_with("metadata/monsters/") && l.ends_with(".ao")
                }
            })
            .map(|f| f.path.clone())
            .collect();
        aos.sort();

        let out_dir = std::path::PathBuf::from("tmp/blender_nodes_verify");
        let _ = std::fs::remove_dir_all(&out_dir);
        std::fs::create_dir_all(&out_dir).unwrap();

        let opts = ModelExportOptions { blender_nodes: true, ..Default::default() };
        let mut exported = None;
        let step = if filter.is_some() { 1 } else { (aos.len() / 80).max(1) };
        for candidate in aos.iter().step_by(step) {
            let out_glb = out_dir.join("sample_monster.glb");
            if let Ok(rep) = super::export_asset_path(
                candidate,
                &index,
                reader.as_deref(),
                steam.as_ref(),
                None,
                None,
                game.is_poe2(),
                &out_glb,
                &opts,
            ) {
                if filter.is_some() || (rep.triangles > 500 && rep.bones > 5 && rep.animations > 0 && rep.blender_script.as_ref().is_some_and(|s| s.graph_layers >= 2)) {
                    println!("Exported real monster: {candidate}");
                    println!("  {}", rep.summary());
                    if let Some(s) = &rep.blender_script {
                        println!(
                            "  Shader script: {} ({} mats, {} layers, {} textures, {} translated / {} fallback nodes)",
                            s.script_path.display(),
                            s.materials,
                            s.graph_layers,
                            s.textures,
                            s.translated_nodes,
                            s.fallback_nodes,
                        );
                    }
                    exported = Some(rep);
                    break;
                }
            }
        }
        assert!(exported.is_some(), "expected to export at least one real monster .ao");
    }

    #[test]
    #[ignore]
    fn survey_model_fxgraphs_real_data() {
        use crate::bundles::extract::{find_by_hash, FileByFile};
        use crate::shader::{ffx, graph};
        use std::collections::{BTreeMap, HashMap};

        let settings = crate::settings::AppSettings::load();
        let game = settings.game;
        let (reader, steam, index) = if let Some(ggpk) = settings.ggpk_path_for(game) {
            let reader = crate::ggpk::reader::GgpkReader::open(ggpk).expect("open ggpk");
            let cache = crate::settings::AppSettings::index_cache_path(game);
            let index = crate::bundles::index::Index::load_from_cache(&cache).unwrap_or_else(|_| {
                let rec = reader.read_file_by_path("Bundles2/_.index.bin").unwrap().unwrap();
                let mut idx = crate::cli::read_index_bundle(reader.get_data_slice(rec.data_offset, rec.data_length).unwrap()).unwrap();
                idx.add_ggpk_streamed_textures(&reader);
                idx
            });
            (Some(reader), None, index)
        } else if let Some(steam_dir) = settings.steam_path_for(game) {
            let steam = crate::bundles::steam::SteamBundleLoader::new(std::path::PathBuf::from(steam_dir));
            let cache = crate::settings::AppSettings::index_cache_path(game);
            let index = crate::bundles::index::Index::load_from_cache(&cache).unwrap_or_else(|_| {
                let bytes = steam.load_index_bytes().expect("load steam index");
                let mut idx = crate::cli::read_index_bundle(&bytes).unwrap();
                steam.add_streamed_textures_to_index(&mut idx);
                idx
            });
            (None, Some(steam), index)
        } else {
            panic!("No ggpk or steam install configured in AppSettings");
        };

        let by_file = FileByFile::new(&index, reader.as_ref(), steam.as_ref());
        let mut ffx_blocks: HashMap<String, ffx::Block> = HashMap::new();
        for path in ffx::LIBRARY {
            if let Some(data) = by_file.read(path) {
                if let Ok(blocks) = ffx::parse(&crate::parsers::utils::decode_text_lossy(&data)) {
                    for b in blocks {
                        ffx_blocks.entry(b.name.clone()).or_insert(b);
                    }
                }
            }
        }
        println!("Loaded {} ffx blocks from library", ffx_blocks.len());

        let mut mats: Vec<String> = index
            .files
            .values()
            .filter(|f| {
                let l = f.path.to_ascii_lowercase();
                l.starts_with("art/models/") && l.ends_with(".mat")
            })
            .map(|f| f.path.clone())
            .collect();
        mats.sort();
        let step = (mats.len() / 1500).max(1);
        let sample: Vec<String> = mats.iter().step_by(step).take(1500).cloned().collect();
        println!("Total Art/Models/*.mat = {}, sampling {}", mats.len(), sample.len());

        let mut graph_counts: HashMap<String, usize> = HashMap::new();
        let mut parsed_graphs: HashMap<String, graph::Graph> = HashMap::new();
        let mut mat_ok = 0usize;
        for path in &sample {
            let Some(bytes) = by_file.read(path) else { continue };
            let text = crate::parsers::utils::decode_text_lossy(&bytes);
            let Some((_, body)) = crate::parsers::utils::split_json_body(&text) else { continue };
            let Ok(doc) = serde_json::from_str::<serde_json::Value>(body) else { continue };
            mat_ok += 1;
            for inst in doc.get("graphinstances").and_then(|v| v.as_array()).into_iter().flatten() {
                if let Some(parent) = inst.get("parent").and_then(|v| v.as_str()) {
                    let norm = crate::ui::links::normalize(parent).to_ascii_lowercase();
                    *graph_counts.entry(norm.clone()).or_default() += 1;
                    if !parsed_graphs.contains_key(&norm) {
                        if let Some(g) = find_by_hash(&index, &norm)
                            .and_then(|info| by_file.read(&info.path))
                            .and_then(|gbytes| graph::Graph::parse(&gbytes).ok())
                        {
                            parsed_graphs.insert(norm, g);
                        }
                    }
                }
            }
        }
        println!("Parsed {mat_ok} mats, {} unique fxgraphs ({} parsed)", graph_counts.len(), parsed_graphs.len());

        let mut frag_counts: HashMap<String, usize> = HashMap::new();
        let mut ext_counts: HashMap<String, usize> = HashMap::new();
        let mut unknown_counts: HashMap<String, usize> = HashMap::new();
        let mut total_frag_uses = 0usize;
        for (gpath, &uses) in &graph_counts {
            let Some(g) = parsed_graphs.get(gpath) else { continue };
            for n in &g.nodes {
                match ffx_blocks.get(&n.kind).map(|b| b.kind) {
                    Some(ffx::Kind::Fragment) => {
                        *frag_counts.entry(n.kind.clone()).or_default() += uses;
                        total_frag_uses += uses;
                    }
                    Some(ffx::Kind::ExtensionPoint) => {
                        *ext_counts.entry(n.kind.clone()).or_default() += uses;
                    }
                    _ => {
                        *unknown_counts.entry(n.kind.clone()).or_default() += uses;
                    }
                }
            }
        }

        let mut top_graphs: Vec<_> = graph_counts.iter().collect();
        top_graphs.sort_by(|a, b| b.1.cmp(a.1));
        println!("\n=== TOP 25 FXGRAPHS ===");
        for (p, c) in top_graphs.iter().take(25) {
            let nodes = parsed_graphs.get(*p).map_or(0, |g| g.nodes.len());
            println!("  {:5}  ({:3} nodes)  {}", c, nodes, p);
        }

        let mut top_exts: Vec<_> = ext_counts.iter().collect();
        top_exts.sort_by(|a, b| b.1.cmp(a.1));
        println!("\n=== EXTENSION POINTS ({}) ===", top_exts.len());
        for (k, c) in top_exts.iter().take(35) {
            let ty = ffx_blocks.get(*k).and_then(|b| b.ty.as_deref()).unwrap_or("?");
            let stage = ffx_blocks.get(*k).and_then(|b| b.default_stage.as_deref()).unwrap_or("?");
            println!("  {:6}  {:<28} ty={:<10} stage={}", c, k, ty, stage);
        }

        let mut top_frags: Vec<_> = frag_counts.iter().collect();
        top_frags.sort_by(|a, b| b.1.cmp(a.1));
        println!("\n=== TOP 75 FRAGMENT NODES (of {} unique, {} total weighted uses) ===", top_frags.len(), total_frag_uses);
        let mut cum = 0usize;
        for (idx, (k, c)) in top_frags.iter().take(75).enumerate() {
            cum += *c;
            let pct = 100.0 * cum as f64 / total_frag_uses.max(1) as f64;
            let block = &ffx_blocks[*k];
            let ins: Vec<String> = block.params.iter().filter(|p| p.direction != ffx::Direction::Out).map(|p| format!("{}:{}", p.name, p.ty)).collect();
            let outs: Vec<String> = block.params.iter().filter(|p| p.direction != ffx::Direction::In).map(|p| format!("{}:{}", p.name, p.ty)).collect();
            let unis: Vec<String> = block.uniforms.iter().map(|u| format!("{}:{}", u.name, u.ty)).collect();
            println!(
                "  {:2}. {:6} ({:5.1}%) {:<30} in=[{}] out=[{}] uni=[{}]",
                idx + 1,
                c,
                pct,
                k,
                ins.join(", "),
                outs.join(", "),
                unis.join(", ")
            );
        }

        if !unknown_counts.is_empty() {
            let mut unk: Vec<_> = unknown_counts.iter().collect();
            unk.sort_by(|a, b| b.1.cmp(a.1));
            println!("\n=== UNKNOWN NODE TYPES ({}) ===", unk.len());
            for (k, c) in unk.iter().take(20) {
                println!("  {:6}  {}", c, k);
            }
        }

        // Also dump HLSL bodies of top 45 fragment nodes so we know exact math!
        println!("\n=== TOP 45 FRAGMENT HLSL BODIES ===");
        for (k, _) in top_frags.iter().take(45) {
            let block = &ffx_blocks[*k];
            let body = block.code.body.as_deref().unwrap_or("").trim().replace('\r', "");
            let compact: String = body.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ; ");
            let trunc = if compact.len() > 220 { &compact[..220] } else { &compact };
            println!("  {}: {}", k, trunc);
        }
        let _ = BTreeMap::<String, usize>::new();
    }
}
