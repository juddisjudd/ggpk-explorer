use crate::model_export::materials::{sanitize_stem, EncodedTexture, ExportedMaterial};
use crate::model_export::{ExportFormat, ModelExportOptions, ModelExportReport};
use crate::parsers::model::pose::{Mat4, Skeleton};
use crate::ui::material_viewer::BlendKind;
use crate::ui::mesh_preview::MeshData;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

const ARRAY_BUFFER: u32 = 34962;
const ELEMENT_ARRAY_BUFFER: u32 = 34963;
const UNSIGNED_SHORT: u32 = 5123;
const UNSIGNED_INT: u32 = 5125;
const FLOAT: u32 = 5126;

const GLB_MAGIC: u32 = 0x4654_6C67;
const GLB_VERSION: u32 = 2;
const CHUNK_JSON: u32 = 0x4E4F_534A;
const CHUNK_BIN: u32 = 0x004E_4942;

pub struct GltfOutput {
    pub json: Value,
    pub bin: Vec<u8>,
    pub external_textures: Vec<(String, Vec<u8>)>,
    /// Pairs of `(gltf_material_name, source_mat_path)` for optional native Blender shader rebuild.
    pub material_bindings: Vec<(String, String)>,
    pub vertices: usize,
    pub triangles: usize,
    pub materials: usize,
    pub textures: usize,
    pub bones: usize,
    pub animations: usize,
    pub warnings: Vec<String>,
}

fn finite(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// Converts a PoE position (left-handed, -Z up, cm) into glTF space (right-handed, +Y up, meters).
pub fn pos_to_gltf(p: [f32; 3], scale: f32) -> [f32; 3] {
    [finite(p[0]) * scale, -finite(p[2]) * scale, -finite(p[1]) * scale]
}

/// Converts a PoE direction vector into glTF space without scaling.
pub fn dir_to_gltf(d: [f32; 3]) -> [f32; 3] {
    [finite(d[0]), -finite(d[2]), -finite(d[1])]
}

pub fn scale_to_gltf(s: [f32; 3]) -> [f32; 3] {
    let f = |v: f32| if v.is_finite() { v } else { 1.0 };
    [f(s[0]), f(s[2]), f(s[1])]
}

/// Converts a PoE local rotation quaternion `[x, y, z, w]` into glTF right-handed space.
pub fn quat_to_gltf(q: [f32; 4]) -> [f32; 4] {
    let raw = [-finite(q[0]), finite(q[2]), finite(q[1]), finite(q[3])];
    normalize_quat(raw)
}

fn normalize_quat(q: [f32; 4]) -> [f32; 4] {
    let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if len < 1e-12 {
        [0.0, 0.0, 0.0, 1.0]
    } else {
        [q[0] / len, q[1] / len, q[2] / len, q[3] / len]
    }
}

fn normalize_vec3(v: [f32; 3]) -> Option<[f32; 3]> {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (len > 1e-8 && len.is_finite()).then(|| [v[0] / len, v[1] / len, v[2] / len])
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Converts a PoE row-vector transform `M_row` into a glTF column-major matrix via `C * M_row^T * C^-1`.
pub fn mat4_to_gltf_col_major(m_row: &Mat4, scale: f32) -> [f32; 16] {
    // M_col[r][c] = M_row[c][r]. Similarity transform with R = diag_perm(x, -z, -y) and uniform scale.
    let col = |r: usize, c: usize| finite(m_row[c][r]);
    let map_axis = |i: usize| -> (usize, f32) {
        match i {
            0 => (0, 1.0),
            1 => (2, -1.0),
            _ => (1, -1.0),
        }
    };
    let mut g = [[0.0f32; 4]; 4];
    for (r, row) in g.iter_mut().take(3).enumerate() {
        let (pr, sr) = map_axis(r);
        for (c, cell) in row.iter_mut().take(3).enumerate() {
            let (pc, sc) = map_axis(c);
            *cell = sr * sc * col(pr, pc);
        }
        row[3] = sr * scale * col(pr, 3);
    }
    g[3] = [0.0, 0.0, 0.0, 1.0];

    [
        g[0][0], g[1][0], g[2][0], g[3][0],
        g[0][1], g[1][1], g[2][1], g[3][1],
        g[0][2], g[1][2], g[2][2], g[3][2],
        g[0][3], g[1][3], g[2][3], g[3][3],
    ]
}

struct BinBuilder {
    data: Vec<u8>,
    buffer_views: Vec<Value>,
    accessors: Vec<Value>,
}

impl BinBuilder {
    fn new() -> Self {
        Self { data: Vec::new(), buffer_views: Vec::new(), accessors: Vec::new() }
    }

    fn align4(&mut self) {
        while !self.data.len().is_multiple_of(4) {
            self.data.push(0);
        }
    }

    fn push_bytes(&mut self, bytes: &[u8], target: Option<u32>) -> usize {
        self.align4();
        let offset = self.data.len();
        self.data.extend_from_slice(bytes);
        let mut view = json!({
            "buffer": 0,
            "byteOffset": offset,
            "byteLength": bytes.len(),
        });
        if let Some(t) = target {
            view["target"] = json!(t);
        }
        let idx = self.buffer_views.len();
        self.buffer_views.push(view);
        idx
    }

    fn push_f32_accessor(
        &mut self,
        values: &[f32],
        count: usize,
        accessor_type: &str,
        target: Option<u32>,
        min_max: Option<(&[f32], &[f32])>,
    ) -> usize {
        let mut bytes = Vec::with_capacity(values.len() * 4);
        for &v in values {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let view = self.push_bytes(&bytes, target);
        let mut acc = json!({
            "bufferView": view,
            "componentType": FLOAT,
            "count": count,
            "type": accessor_type,
        });
        if let Some((min, max)) = min_max {
            acc["min"] = json!(min);
            acc["max"] = json!(max);
        }
        let idx = self.accessors.len();
        self.accessors.push(acc);
        idx
    }

    fn push_u16_vec4_accessor(&mut self, values: &[[u16; 4]]) -> usize {
        let mut bytes = Vec::with_capacity(values.len() * 8);
        for quad in values {
            for &v in quad {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
        let view = self.push_bytes(&bytes, Some(ARRAY_BUFFER));
        let idx = self.accessors.len();
        self.accessors.push(json!({
            "bufferView": view,
            "componentType": UNSIGNED_SHORT,
            "count": values.len(),
            "type": "VEC4",
        }));
        idx
    }

    fn push_indices(&mut self, indices: &[u32], max_vertex: usize) -> usize {
        let (comp_type, bytes) = if max_vertex < 65535 {
            let mut b = Vec::with_capacity(indices.len() * 2);
            for &i in indices {
                b.extend_from_slice(&(i as u16).to_le_bytes());
            }
            (UNSIGNED_SHORT, b)
        } else {
            let mut b = Vec::with_capacity(indices.len() * 4);
            for &i in indices {
                b.extend_from_slice(&i.to_le_bytes());
            }
            (UNSIGNED_INT, b)
        };
        let view = self.push_bytes(&bytes, Some(ELEMENT_ARRAY_BUFFER));
        let idx = self.accessors.len();
        self.accessors.push(json!({
            "bufferView": view,
            "componentType": comp_type,
            "count": indices.len(),
            "type": "SCALAR",
        }));
        idx
    }
}

struct ImageTable {
    format: ExportFormat,
    texture_folder: String,
    images: Vec<Value>,
    textures: Vec<Value>,
    external: Vec<(String, Vec<u8>)>,
    dedup: HashMap<Vec<u8>, usize>,
    used_names: HashMap<String, usize>,
}

impl ImageTable {
    fn new(format: ExportFormat, stem: &str) -> Self {
        Self {
            format,
            texture_folder: format!("{stem}_textures"),
            images: Vec::new(),
            textures: Vec::new(),
            external: Vec::new(),
            dedup: HashMap::new(),
            used_names: HashMap::new(),
        }
    }

    fn add(&mut self, tex: &EncodedTexture, bin: &mut BinBuilder) -> usize {
        if let Some(&existing) = self.dedup.get(&tex.png) {
            return existing;
        }
        let count = self.used_names.entry(tex.name.clone()).or_insert(0);
        *count += 1;
        let unique_name = if *count == 1 { tex.name.clone() } else { format!("{}_{}", tex.name, *count) };

        let image_idx = self.images.len();
        match self.format {
            ExportFormat::Glb => {
                let view = bin.push_bytes(&tex.png, None);
                self.images.push(json!({
                    "bufferView": view,
                    "mimeType": "image/png",
                    "name": unique_name,
                }));
            }
            ExportFormat::Gltf => {
                let filename = format!("{unique_name}.png");
                let uri = format!("{}/{filename}", self.texture_folder);
                self.images.push(json!({
                    "uri": uri,
                    "mimeType": "image/png",
                    "name": unique_name,
                }));
                self.external.push((filename, tex.png.clone()));
            }
        }

        let tex_idx = self.textures.len();
        self.textures.push(json!({
            "sampler": 0,
            "source": image_idx,
            "name": unique_name,
        }));
        self.dedup.insert(tex.png.clone(), tex_idx);
        tex_idx
    }
}

fn any_perpendicular(n: [f32; 3]) -> [f32; 3] {
    let ref_v = if n[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
    normalize_vec3(cross3(ref_v, n)).unwrap_or([1.0, 0.0, 0.0])
}

fn build_material_json(
    mat: &ExportedMaterial,
    images: &mut ImageTable,
    bin: &mut BinBuilder,
    uses_emissive_strength: &mut bool,
) -> Value {
    let mut pbr = json!({
        "baseColorFactor": mat.base_color_factor,
        "metallicFactor": mat.metallic_factor,
        "roughnessFactor": mat.roughness_factor,
    });
    if let Some(base) = &mat.base_color {
        let idx = images.add(base, bin);
        pbr["baseColorTexture"] = json!({ "index": idx });
    }
    let orm_tex = mat.orm.as_ref().map(|orm| images.add(orm, bin));
    if let Some(idx) = orm_tex {
        pbr["metallicRoughnessTexture"] = json!({ "index": idx });
    }

    let mut out = json!({
        "name": mat.name,
        "pbrMetallicRoughness": pbr,
        "doubleSided": mat.double_sided,
    });

    if let Some(normal) = &mat.normal {
        let idx = images.add(normal, bin);
        out["normalTexture"] = json!({ "index": idx });
    }
    if mat.has_occlusion {
        if let Some(idx) = orm_tex {
            out["occlusionTexture"] = json!({ "index": idx });
        }
    }
    if let Some(emissive) = &mat.emissive {
        let idx = images.add(emissive, bin);
        out["emissiveTexture"] = json!({ "index": idx });
        out["emissiveFactor"] = json!(mat.emissive_factor);
        if mat.emissive_strength > 1.0001 {
            *uses_emissive_strength = true;
            out["extensions"] = json!({
                "KHR_materials_emissive_strength": {
                    "emissiveStrength": mat.emissive_strength,
                }
            });
        }
    }

    match mat.blend {
        BlendKind::Opaque => out["alphaMode"] = json!("OPAQUE"),
        BlendKind::Mask(cut) => {
            out["alphaMode"] = json!("MASK");
            out["alphaCutoff"] = json!(cut.clamp(0.0, 1.0));
        }
        BlendKind::Blend => out["alphaMode"] = json!("BLEND"),
    }

    out
}

fn collect_clip_frames(skeleton: &Skeleton, clip_idx: usize, depth: usize, out: &mut Vec<f32>) {
    if depth >= 8 {
        return;
    }
    let Some(clip) = skeleton.clips.get(clip_idx) else { return };
    if let Some(base) = clip.base {
        collect_clip_frames(skeleton, base, depth + 1, out);
    }
    for t in &clip.tracks {
        out.extend(t.scales.iter().map(|k| k[0]));
        out.extend(t.rotations.iter().map(|k| k[0]));
        out.extend(t.positions.iter().map(|k| k[0]));
    }
}

fn collect_clip_bones(skeleton: &Skeleton, clip_idx: usize, depth: usize, out: &mut BTreeSet<usize>) {
    if depth >= 8 {
        return;
    }
    let Some(clip) = skeleton.clips.get(clip_idx) else { return };
    if let Some(base) = clip.base {
        collect_clip_bones(skeleton, base, depth + 1, out);
    }
    for t in &clip.tracks {
        if t.bone < skeleton.len() && skeleton.follows[t.bone].is_none() {
            out.insert(t.bone);
        }
    }
}

fn dedup_keys<const K: usize>(keys: &[[f32; K]], fps: f32) -> Vec<(f32, [f32; K])> {
    let mut out: Vec<(f32, [f32; K])> = Vec::with_capacity(keys.len());
    for &k in keys {
        let t = (finite(k[0]) / fps).max(0.0);
        if let Some(last) = out.last_mut() {
            if (t - last.0).abs() < 1e-5 {
                last.1 = k;
                continue;
            }
            if t < last.0 {
                continue;
            }
        }
        out.push((t, k));
    }
    out
}

fn push_time_accessor(bin: &mut BinBuilder, times: &[f32]) -> usize {
    let min = times.iter().copied().fold(f32::INFINITY, f32::min);
    let max = times.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    bin.push_f32_accessor(times, times.len(), "SCALAR", None, Some((&[min], &[max])))
}

fn build_animations(
    skeleton: &Skeleton,
    bone_nodes: &[usize],
    options: &ModelExportOptions,
    bin: &mut BinBuilder,
) -> Vec<Value> {
    let mut anims = Vec::new();
    for (clip_idx, clip) in skeleton.clips.iter().enumerate() {
        if let Some(filter) = options.clip_filter.as_deref() {
            if !clip.name.eq_ignore_ascii_case(filter) {
                continue;
            }
        }
        let mut samplers = Vec::new();
        let mut channels = Vec::new();

        if clip.base.is_none() {
            for track in &clip.tracks {
                if track.bone >= skeleton.len() || skeleton.follows[track.bone].is_some() {
                    continue;
                }
                let node = bone_nodes[track.bone];

                if !track.positions.is_empty() {
                    let keys = dedup_keys(&track.positions, clip.fps);
                    let times: Vec<f32> = keys.iter().map(|(t, _)| *t).collect();
                    let mut vals = Vec::with_capacity(keys.len() * 3);
                    for &(_, k) in &keys {
                        vals.extend_from_slice(&pos_to_gltf([k[1], k[2], k[3]], options.scale));
                    }
                    let input = push_time_accessor(bin, &times);
                    let output = bin.push_f32_accessor(&vals, keys.len(), "VEC3", None, None);
                    let s_idx = samplers.len();
                    samplers.push(json!({ "input": input, "output": output, "interpolation": "LINEAR" }));
                    channels.push(json!({ "sampler": s_idx, "target": { "node": node, "path": "translation" } }));
                }

                if !track.rotations.is_empty() {
                    let keys = dedup_keys(&track.rotations, clip.fps);
                    let times: Vec<f32> = keys.iter().map(|(t, _)| *t).collect();
                    let mut vals = Vec::with_capacity(keys.len() * 4);
                    let mut prev: Option<[f32; 4]> = None;
                    for &(_, k) in &keys {
                        let mut q = quat_to_gltf([k[1], k[2], k[3], k[4]]);
                        if let Some(p) = prev {
                            if p[0] * q[0] + p[1] * q[1] + p[2] * q[2] + p[3] * q[3] < 0.0 {
                                q = q.map(|v| -v);
                            }
                        }
                        prev = Some(q);
                        vals.extend_from_slice(&q);
                    }
                    let input = push_time_accessor(bin, &times);
                    let output = bin.push_f32_accessor(&vals, keys.len(), "VEC4", None, None);
                    let s_idx = samplers.len();
                    samplers.push(json!({ "input": input, "output": output, "interpolation": "LINEAR" }));
                    channels.push(json!({ "sampler": s_idx, "target": { "node": node, "path": "rotation" } }));
                }

                if !track.scales.is_empty() {
                    let keys = dedup_keys(&track.scales, clip.fps);
                    let times: Vec<f32> = keys.iter().map(|(t, _)| *t).collect();
                    let mut vals = Vec::with_capacity(keys.len() * 3);
                    for &(_, k) in &keys {
                        vals.extend_from_slice(&scale_to_gltf([k[1], k[2], k[3]]));
                    }
                    let input = push_time_accessor(bin, &times);
                    let output = bin.push_f32_accessor(&vals, keys.len(), "VEC3", None, None);
                    let s_idx = samplers.len();
                    samplers.push(json!({ "input": input, "output": output, "interpolation": "LINEAR" }));
                    channels.push(json!({ "sampler": s_idx, "target": { "node": node, "path": "scale" } }));
                }
            }
        } else {
            let mut bones = BTreeSet::new();
            collect_clip_bones(skeleton, clip_idx, 0, &mut bones);
            if !bones.is_empty() {
                let mut raw_frames = vec![0.0f32, clip.frames.max(0.0)];
                collect_clip_frames(skeleton, clip_idx, 0, &mut raw_frames);
                raw_frames.retain(|f| f.is_finite() && *f >= 0.0 && *f <= clip.frames.max(0.0) + 1e-4);
                raw_frames.sort_by(f32::total_cmp);
                let mut frames: Vec<f32> = Vec::with_capacity(raw_frames.len());
                for f in raw_frames {
                    if frames.last().is_none_or(|&prev| (f - prev).abs() > 1e-4) {
                        frames.push(f);
                    }
                }
                let times: Vec<f32> = frames.iter().map(|&f| f / clip.fps).collect();
                let evaluated: Vec<_> = frames.iter().map(|&f| skeleton.local(clip_idx, f, 0)).collect();
                let time_acc = push_time_accessor(bin, &times);

                for bone in bones {
                    let node = bone_nodes[bone];
                    let mut pos_vals = Vec::with_capacity(frames.len() * 3);
                    let mut rot_vals = Vec::with_capacity(frames.len() * 4);
                    let mut scl_vals = Vec::with_capacity(frames.len() * 3);
                    let mut prev_q: Option<[f32; 4]> = None;
                    for pose in &evaluated {
                        let p = pose[bone];
                        pos_vals.extend_from_slice(&pos_to_gltf(p.position, options.scale));
                        let mut q = quat_to_gltf(p.rotation);
                        if let Some(pq) = prev_q {
                            if pq[0] * q[0] + pq[1] * q[1] + pq[2] * q[2] + pq[3] * q[3] < 0.0 {
                                q = q.map(|v| -v);
                            }
                        }
                        prev_q = Some(q);
                        rot_vals.extend_from_slice(&q);
                        scl_vals.extend_from_slice(&scale_to_gltf(p.scale));
                    }

                    let out_p = bin.push_f32_accessor(&pos_vals, frames.len(), "VEC3", None, None);
                    let s_p = samplers.len();
                    samplers.push(json!({ "input": time_acc, "output": out_p, "interpolation": "LINEAR" }));
                    channels.push(json!({ "sampler": s_p, "target": { "node": node, "path": "translation" } }));

                    let out_r = bin.push_f32_accessor(&rot_vals, frames.len(), "VEC4", None, None);
                    let s_r = samplers.len();
                    samplers.push(json!({ "input": time_acc, "output": out_r, "interpolation": "LINEAR" }));
                    channels.push(json!({ "sampler": s_r, "target": { "node": node, "path": "rotation" } }));

                    let out_s = bin.push_f32_accessor(&scl_vals, frames.len(), "VEC3", None, None);
                    let s_s = samplers.len();
                    samplers.push(json!({ "input": time_acc, "output": out_s, "interpolation": "LINEAR" }));
                    channels.push(json!({ "sampler": s_s, "target": { "node": node, "path": "scale" } }));
                }
            }
        }

        if !channels.is_empty() {
            anims.push(json!({
                "name": clip.name,
                "channels": channels,
                "samplers": samplers,
            }));
        }
    }
    anims
}

pub fn build_gltf(
    model_name: &str,
    mesh: Option<&MeshData>,
    skeleton: Option<&Skeleton>,
    materials: &HashMap<String, ExportedMaterial>,
    options: &ModelExportOptions,
) -> Result<GltfOutput, String> {
    if mesh.is_none() && skeleton.is_none_or(Skeleton::is_empty) {
        return Err("Nothing to export: the file has no mesh or skeleton.".to_string());
    }

    let stem = sanitize_stem(model_name);
    let mut bin = BinBuilder::new();
    let mut images = ImageTable::new(options.format, &stem);
    let mut gltf_materials: Vec<Value> = Vec::new();
    let mut mat_index: HashMap<String, usize> = HashMap::new();
    let mut used_mat_names: HashMap<String, usize> = HashMap::new();
    let mut material_bindings: Vec<(String, String)> = Vec::new();
    let mut uses_emissive_strength = false;
    let mut warnings = Vec::new();

    let mut nodes: Vec<Value> = Vec::new();
    let mut scene_nodes: Vec<usize> = Vec::new();
    let mut skins: Vec<Value> = Vec::new();
    let mut bone_nodes: Vec<usize> = Vec::new();
    let mut bone_count = 0usize;

    if let Some(skel) = skeleton.filter(|s| !s.is_empty()) {
        bone_count = skel.len();
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); skel.len()];
        let mut roots: Vec<usize> = Vec::new();
        for i in 0..skel.len() {
            let parent = skel.follows[i].or(skel.parents[i]).filter(|&p| p < skel.len() && p != i);
            match parent {
                Some(p) => children[p].push(i),
                None => roots.push(i),
            }
        }

        let armature_node = nodes.len();
        let first_bone = armature_node + 1;
        bone_nodes = (0..skel.len()).map(|i| first_bone + i).collect();

        let root_children: Vec<usize> = roots.iter().map(|&r| bone_nodes[r]).collect();
        nodes.push(json!({
            "name": format!("{stem}_Armature"),
            "children": root_children,
        }));
        scene_nodes.push(armature_node);

        for i in 0..skel.len() {
            let bone_name = if skel.names[i].is_empty() { format!("bone_{i}") } else { skel.names[i].clone() };
            let mut node = json!({ "name": bone_name });
            if skel.follows[i].is_none() {
                let p = skel.rest[i];
                let t = pos_to_gltf(p.position, options.scale);
                let r = quat_to_gltf(p.rotation);
                let s = scale_to_gltf(p.scale);
                if t.iter().any(|&v| v.abs() > 1e-6) {
                    node["translation"] = json!(t);
                }
                if (r[0].abs() + r[1].abs() + r[2].abs()) > 1e-6 || (r[3] - 1.0).abs() > 1e-6 {
                    node["rotation"] = json!(r);
                }
                if s.iter().any(|&v| (v - 1.0).abs() > 1e-6) {
                    node["scale"] = json!(s);
                }
            }
            if !children[i].is_empty() {
                let kids: Vec<usize> = children[i].iter().map(|&c| bone_nodes[c]).collect();
                node["children"] = json!(kids);
            }
            nodes.push(node);
        }

        if mesh.is_some_and(MeshData::is_skinned) {
            let mut ibm_floats = Vec::with_capacity(skel.len() * 16);
            for unbind in &skel.unbind {
                ibm_floats.extend_from_slice(&mat4_to_gltf_col_major(unbind, options.scale));
            }
            let ibm_acc = bin.push_f32_accessor(&ibm_floats, skel.len(), "MAT4", None, None);
            skins.push(json!({
                "name": format!("{stem}_Skin"),
                "skeleton": armature_node,
                "joints": bone_nodes,
                "inverseBindMatrices": ibm_acc,
            }));
        }
    }

    let mut meshes_json = Vec::new();
    let mut exported_vertices = 0usize;
    let mut exported_triangles = 0usize;

    if let Some(m) = mesh.filter(|m| !m.positions.is_empty() && !m.indices.is_empty()) {
        let shape_list: Vec<(String, usize, usize, Option<String>)> = if m.shapes.is_empty() {
            vec![(stem.clone(), 0, m.indices.len() / 3, m.materials.first().cloned().flatten())]
        } else {
            m.shapes
                .iter()
                .enumerate()
                .map(|(i, (name, start, count))| (name.clone(), *start, *count, m.materials.get(i).cloned().flatten()))
                .collect()
        };

        let is_hidden_shape = |mat_key: &Option<String>| -> bool {
            if options.include_hidden {
                return false;
            }
            mat_key
                .as_ref()
                .and_then(|k| materials.get(k))
                .is_some_and(|mat| mat.hidden)
        };

        let mut kept_shapes: Vec<_> = shape_list
            .iter()
            .filter(|(_, _, count, mat_key)| *count > 0 && !is_hidden_shape(mat_key))
            .cloned()
            .collect();
        if kept_shapes.is_empty() {
            kept_shapes = shape_list.into_iter().filter(|(_, _, count, _)| *count > 0).collect();
            if !kept_shapes.is_empty() {
                warnings.push("All shapes used hidden materials; exported them anyway so the model is not empty.".to_string());
            }
        }

        // Compact vertices to only those referenced by exported triangles, flipping CW -> CCW winding.
        let mut remap: Vec<u32> = vec![u32::MAX; m.positions.len()];
        let mut used_old: Vec<usize> = Vec::new();
        let mut shape_indices: Vec<(Option<String>, Vec<u32>)> = Vec::with_capacity(kept_shapes.len());

        for (_, start, count, mat_key) in &kept_shapes {
            let tri_slice = m.indices.get(start * 3..(start + count) * 3).unwrap_or(&[]);
            let mut idxs = Vec::with_capacity(tri_slice.len());
            for &[a_u32, b_u32, c_u32] in tri_slice.as_chunks::<3>().0 {
                let (a, b, c) = (a_u32 as usize, b_u32 as usize, c_u32 as usize);
                if a >= m.positions.len() || b >= m.positions.len() || c >= m.positions.len() {
                    continue;
                }
                if a == b || b == c || a == c {
                    continue;
                }
                // Swap [a, b, c] -> [a, c, b] to preserve front-facing winding after left->right reflection.
                for old in [a, c, b] {
                    let mapped = if remap[old] == u32::MAX {
                        let new_idx = used_old.len() as u32;
                        remap[old] = new_idx;
                        used_old.push(old);
                        new_idx
                    } else {
                        remap[old]
                    };
                    idxs.push(mapped);
                }
            }
            if !idxs.is_empty() {
                exported_triangles += idxs.len() / 3;
                shape_indices.push((mat_key.clone(), idxs));
            }
        }

        if !used_old.is_empty() {
            exported_vertices = used_old.len();
            let mut positions = Vec::with_capacity(used_old.len() * 3);
            let mut p_min = [f32::INFINITY; 3];
            let mut p_max = [f32::NEG_INFINITY; 3];
            let mut pos_vec3 = Vec::with_capacity(used_old.len());
            for &old in &used_old {
                let p = pos_to_gltf(m.positions[old], options.scale);
                for k in 0..3 {
                    p_min[k] = p_min[k].min(p[k]);
                    p_max[k] = p_max[k].max(p[k]);
                }
                pos_vec3.push(p);
                positions.extend_from_slice(&p);
            }

            // Compute area-weighted fallback normals for vertices whose source normal is missing.
            let mut face_normals = vec![[0.0f32; 3]; used_old.len()];
            for (_, idxs) in &shape_indices {
                for &[a_u32, b_u32, c_u32] in idxs.as_chunks::<3>().0 {
                    let [a, b, c] = [a_u32 as usize, b_u32 as usize, c_u32 as usize];
                    let e1 = [pos_vec3[b][0] - pos_vec3[a][0], pos_vec3[b][1] - pos_vec3[a][1], pos_vec3[b][2] - pos_vec3[a][2]];
                    let e2 = [pos_vec3[c][0] - pos_vec3[a][0], pos_vec3[c][1] - pos_vec3[a][1], pos_vec3[c][2] - pos_vec3[a][2]];
                    let fn_v = cross3(e1, e2);
                    for v in [a, b, c] {
                        for k in 0..3 {
                            face_normals[v][k] += fn_v[k];
                        }
                    }
                }
            }

            let mut normals = Vec::with_capacity(used_old.len() * 3);
            let mut norm_vec3 = Vec::with_capacity(used_old.len());
            for (new_i, &old) in used_old.iter().enumerate() {
                let raw_n = m.normals.get(old).copied().unwrap_or([0.0; 3]);
                let n = normalize_vec3(dir_to_gltf(raw_n))
                    .or_else(|| normalize_vec3(face_normals[new_i]))
                    .unwrap_or([0.0, 1.0, 0.0]);
                norm_vec3.push(n);
                normals.extend_from_slice(&n);
            }

            let has_tangents = used_old.iter().any(|&old| {
                m.tangents
                    .get(old)
                    .is_some_and(|t| t[3] != 0.0 && (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]) > 0.01)
            });
            let tangent_acc = if has_tangents {
                let mut tangents = Vec::with_capacity(used_old.len() * 4);
                for (new_i, &old) in used_old.iter().enumerate() {
                    let n = norm_vec3[new_i];
                    let raw = m.tangents.get(old).copied().unwrap_or([0.0; 4]);
                    let t_dir = dir_to_gltf([raw[0], raw[1], raw[2]]);
                    let proj = dot3(t_dir, n);
                    let ortho = [t_dir[0] - n[0] * proj, t_dir[1] - n[1] * proj, t_dir[2] - n[2] * proj];
                    let (t, w) = match normalize_vec3(ortho) {
                        Some(unit_t) if raw[3] != 0.0 => (unit_t, if raw[3] < 0.0 { -1.0 } else { 1.0 }),
                        _ => (any_perpendicular(n), 1.0),
                    };
                    tangents.extend_from_slice(&[t[0], t[1], t[2], w]);
                }
                Some(bin.push_f32_accessor(&tangents, used_old.len(), "VEC4", Some(ARRAY_BUFFER), None))
            } else {
                None
            };

            let mut uvs0 = Vec::with_capacity(used_old.len() * 2);
            for &old in &used_old {
                let uv = m.uvs.get(old).copied().unwrap_or([0.0, 0.0]);
                uvs0.push(finite(uv[0]));
                uvs0.push(finite(uv[1]));
            }

            let has_uv1 = m.game.len() == m.positions.len()
                && used_old.iter().any(|&old| m.game[old].uv2 != [0.0, 0.0]);
            let uv1_acc = if has_uv1 {
                let mut uvs1 = Vec::with_capacity(used_old.len() * 2);
                for &old in &used_old {
                    let uv = m.game[old].uv2;
                    uvs1.push(finite(uv[0]));
                    uvs1.push(finite(uv[1]));
                }
                Some(bin.push_f32_accessor(&uvs1, used_old.len(), "VEC2", Some(ARRAY_BUFFER), None))
            } else {
                None
            };

            let pos_acc = bin.push_f32_accessor(&positions, used_old.len(), "VEC3", Some(ARRAY_BUFFER), Some((&p_min, &p_max)));
            let norm_acc = bin.push_f32_accessor(&normals, used_old.len(), "VEC3", Some(ARRAY_BUFFER), None);
            let uv0_acc = bin.push_f32_accessor(&uvs0, used_old.len(), "VEC2", Some(ARRAY_BUFFER), None);

            let skin_accs = if m.is_skinned() && bone_count > 0 {
                let max_joint = (bone_count - 1) as u16;
                let mut joints = Vec::with_capacity(used_old.len());
                let mut weights = Vec::with_capacity(used_old.len() * 4);
                for &old in &used_old {
                    let (raw_b, raw_w) = m.skin.get(old).copied().unwrap_or(([0; 4], [255, 0, 0, 0]));
                    let sum: f32 = raw_w.iter().map(|&w| w as f32).sum();
                    if sum <= 0.0 {
                        joints.push([0, 0, 0, 0]);
                        weights.extend_from_slice(&[1.0, 0.0, 0.0, 0.0]);
                    } else {
                        let clamped = raw_b.map(|b| b.min(max_joint));
                        joints.push(clamped);
                        for &w in &raw_w {
                            weights.push(w as f32 / sum);
                        }
                    }
                }
                let j_acc = bin.push_u16_vec4_accessor(&joints);
                let w_acc = bin.push_f32_accessor(&weights, used_old.len(), "VEC4", Some(ARRAY_BUFFER), None);
                Some((j_acc, w_acc))
            } else {
                None
            };

            let mut primitives = Vec::with_capacity(shape_indices.len());
            for (mat_key, idxs) in shape_indices {
                let idx_acc = bin.push_indices(&idxs, used_old.len());
                let mut attrs = json!({
                    "POSITION": pos_acc,
                    "NORMAL": norm_acc,
                    "TEXCOORD_0": uv0_acc,
                });
                if let Some(t_acc) = tangent_acc {
                    attrs["TANGENT"] = json!(t_acc);
                }
                if let Some(u1_acc) = uv1_acc {
                    attrs["TEXCOORD_1"] = json!(u1_acc);
                }
                if let Some((j_acc, w_acc)) = skin_accs {
                    attrs["JOINTS_0"] = json!(j_acc);
                    attrs["WEIGHTS_0"] = json!(w_acc);
                }

                let mut prim = json!({
                    "attributes": attrs,
                    "indices": idx_acc,
                    "mode": 4,
                });

                if let Some(key) = mat_key {
                    let m_idx = if let Some(&existing) = mat_index.get(&key) {
                        existing
                    } else {
                        let base_name = materials
                            .get(&key)
                            .map(|m| m.name.clone())
                            .unwrap_or_else(|| sanitize_stem(&key));
                        let count = used_mat_names.entry(base_name.clone()).or_insert(0);
                        *count += 1;
                        let unique_name = if *count == 1 { base_name } else { format!("{base_name}_{count}") };
                        let mut built = if let Some(mat) = materials.get(&key) {
                            build_material_json(mat, &mut images, &mut bin, &mut uses_emissive_strength)
                        } else {
                            json!({
                                "name": unique_name,
                                "pbrMetallicRoughness": {
                                    "baseColorFactor": [0.8, 0.8, 0.8, 1.0],
                                    "metallicFactor": 0.0,
                                    "roughnessFactor": 0.75,
                                },
                            })
                        };
                        built["name"] = json!(unique_name);
                        let idx = gltf_materials.len();
                        gltf_materials.push(built);
                        material_bindings.push((unique_name, key.clone()));
                        mat_index.insert(key, idx);
                        idx
                    };
                    prim["material"] = json!(m_idx);
                }
                primitives.push(prim);
            }

            meshes_json.push(json!({
                "name": stem,
                "primitives": primitives,
            }));

            let mesh_node_idx = nodes.len();
            let mut mesh_node = json!({
                "name": stem,
                "mesh": 0,
            });
            if !skins.is_empty() {
                mesh_node["skin"] = json!(0);
            }
            nodes.push(mesh_node);
            scene_nodes.push(mesh_node_idx);
        }
    }

    let animations = if options.include_animations {
        if let Some(skel) = skeleton.filter(|s| !s.is_empty()) {
            build_animations(skel, &bone_nodes, options, &mut bin)
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    bin.align4();

    let mut buffer_json = json!({ "byteLength": bin.data.len() });
    if options.format == ExportFormat::Gltf {
        buffer_json["uri"] = json!(format!("{stem}.bin"));
    }

    let mut root = json!({
        "asset": {
            "version": "2.0",
            "generator": format!("GGPK Explorer {}", env!("CARGO_PKG_VERSION")),
        },
        "scene": 0,
        "scenes": [{ "name": stem, "nodes": scene_nodes }],
        "nodes": nodes,
    });

    if !bin.data.is_empty() {
        root["buffers"] = json!([buffer_json]);
        root["bufferViews"] = json!(bin.buffer_views);
    }
    if !bin.accessors.is_empty() {
        root["accessors"] = json!(bin.accessors);
    }
    if !meshes_json.is_empty() {
        root["meshes"] = json!(meshes_json);
    }
    if !gltf_materials.is_empty() {
        root["materials"] = json!(gltf_materials);
    }
    if !images.textures.is_empty() {
        root["samplers"] = json!([{
            "magFilter": 9729,
            "minFilter": 9987,
            "wrapS": 10497,
            "wrapT": 10497,
        }]);
        root["textures"] = json!(images.textures);
        root["images"] = json!(images.images);
    }
    if !skins.is_empty() {
        root["skins"] = json!(skins);
    }
    if !animations.is_empty() {
        root["animations"] = json!(animations);
    }
    if uses_emissive_strength {
        root["extensionsUsed"] = json!(["KHR_materials_emissive_strength"]);
    }

    Ok(GltfOutput {
        json: root,
        bin: bin.data,
        external_textures: images.external,
        material_bindings,
        vertices: exported_vertices,
        triangles: exported_triangles,
        materials: gltf_materials.len(),
        textures: images.textures.len(),
        bones: bone_count,
        animations: animations.len(),
        warnings,
    })
}

pub fn encode_glb(json: &Value, bin: &[u8]) -> Result<Vec<u8>, String> {
    let mut json_bytes = serde_json::to_vec(json).map_err(|e| format!("Failed to serialize glTF JSON: {e}"))?;
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let bin_padded_len = (bin.len() + 3) & !3;
    let has_bin = !bin.is_empty();
    let total_len = 12 + 8 + json_bytes.len() + if has_bin { 8 + bin_padded_len } else { 0 };

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&GLB_MAGIC.to_le_bytes());
    out.extend_from_slice(&GLB_VERSION.to_le_bytes());
    out.extend_from_slice(&(total_len as u32).to_le_bytes());

    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_JSON.to_le_bytes());
    out.extend_from_slice(&json_bytes);

    if has_bin {
        out.extend_from_slice(&(bin_padded_len as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_BIN.to_le_bytes());
        out.extend_from_slice(bin);
        out.resize(out.len() + (bin_padded_len - bin.len()), 0);
    }

    Ok(out)
}

pub fn write_output(output: &GltfOutput, target: &Path, format: ExportFormat) -> Result<ModelExportReport, String> {
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("Failed to create output folder: {e}"))?;
    }

    match format {
        ExportFormat::Glb => {
            let glb = encode_glb(&output.json, &output.bin)?;
            std::fs::write(target, glb).map_err(|e| format!("Failed to write {}: {e}", target.display()))?;
        }
        ExportFormat::Gltf => {
            let parent = target.parent().unwrap_or_else(|| Path::new("."));
            let stem = target
                .file_stem()
                .and_then(|s| s.to_str())
                .map(sanitize_stem)
                .unwrap_or_else(|| "model".to_string());

            let mut patched_json = output.json.clone();
            let bin_name = format!("{stem}.bin");
            if !output.bin.is_empty() {
                if let Some(buf) = patched_json.pointer_mut("/buffers/0") {
                    buf["uri"] = json!(bin_name);
                }
                std::fs::write(parent.join(&bin_name), &output.bin)
                    .map_err(|e| format!("Failed to write {bin_name}: {e}"))?;
            }

            if !output.external_textures.is_empty() {
                let tex_folder = format!("{stem}_textures");
                let tex_dir = parent.join(&tex_folder);
                std::fs::create_dir_all(&tex_dir)
                    .map_err(|e| format!("Failed to create texture folder: {e}"))?;
                if let Some(imgs) = patched_json.get_mut("images").and_then(Value::as_array_mut) {
                    for (img, (filename, bytes)) in imgs.iter_mut().zip(&output.external_textures) {
                        img["uri"] = json!(format!("{tex_folder}/{filename}"));
                        std::fs::write(tex_dir.join(filename), bytes)
                            .map_err(|e| format!("Failed to write texture {filename}: {e}"))?;
                    }
                }
            }

            let pretty = serde_json::to_string_pretty(&patched_json)
                .map_err(|e| format!("Failed to serialize glTF JSON: {e}"))?;
            std::fs::write(target, pretty).map_err(|e| format!("Failed to write {}: {e}", target.display()))?;
        }
    }

    Ok(ModelExportReport {
        output_path: PathBuf::from(target),
        vertices: output.vertices,
        triangles: output.triangles,
        materials: output.materials,
        textures: output.textures,
        bones: output.bones,
        animations: output.animations,
        blender_script: None,
        warnings: output.warnings.clone(),
    })
}
