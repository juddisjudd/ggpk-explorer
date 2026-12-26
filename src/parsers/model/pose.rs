//! An `.ast` posed at a moment, in the game's own layout: row vectors, translation in the last row, a bone's local transform times its parent's.

use super::ast::AstFile;

pub type Mat4 = [[f32; 4]; 4];

pub const IDENTITY: Mat4 = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

pub fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..4).map(|k| a[i][k] * b[k][j]).sum()))
}

/// Carries a point through a matrix.
pub fn apply(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|j| p[0] * m[0][j] + p[1] * m[1][j] + p[2] * m[2][j] + m[3][j])
}

/// Carries a direction through a matrix, leaving out its translation.
pub fn turn(m: &Mat4, d: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|j| d[0] * m[0][j] + d[1] * m[1][j] + d[2] * m[2][j])
}

/// The inverse of a transform whose last column is `0 0 0 1`.
pub fn inverse(m: &Mat4) -> Mat4 {
    let a = |r: usize, c: usize| m[r][c];
    let cofactor = [
        [a(1, 1) * a(2, 2) - a(1, 2) * a(2, 1), a(0, 2) * a(2, 1) - a(0, 1) * a(2, 2), a(0, 1) * a(1, 2) - a(0, 2) * a(1, 1)],
        [a(1, 2) * a(2, 0) - a(1, 0) * a(2, 2), a(0, 0) * a(2, 2) - a(0, 2) * a(2, 0), a(0, 2) * a(1, 0) - a(0, 0) * a(1, 2)],
        [a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0), a(0, 1) * a(2, 0) - a(0, 0) * a(2, 1), a(0, 0) * a(1, 1) - a(0, 1) * a(1, 0)],
    ];
    let det = a(0, 0) * cofactor[0][0] + a(0, 1) * cofactor[1][0] + a(0, 2) * cofactor[2][0];
    if det.abs() < 1e-12 {
        return IDENTITY;
    }
    let mut out = IDENTITY;
    for r in 0..3 {
        for c in 0..3 {
            out[r][c] = cofactor[r][c] / det;
        }
    }
    for c in 0..3 {
        out[3][c] = -(0..3).map(|k| m[3][k] * out[k][c]).sum::<f32>();
    }
    out
}

/// A rotation `[x, y, z, w]` as the rows that turn a row vector.
fn rotation_rows([x, y, z, w]: [f32; 4]) -> [[f32; 3]; 3] {
    [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w)],
        [2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w)],
        [2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y)],
    ]
}

/// The rotation whose rows `m` holds, inverse to `rotation_rows`.
fn rows_rotation(m: [[f32; 3]; 3]) -> [f32; 4] {
    let trace = m[0][0] + m[1][1] + m[2][2];
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [(m[1][2] - m[2][1]) / s, (m[2][0] - m[0][2]) / s, (m[0][1] - m[1][0]) / s, 0.25 * s]
    } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
        let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).sqrt() * 2.0;
        [0.25 * s, (m[0][1] + m[1][0]) / s, (m[2][0] + m[0][2]) / s, (m[1][2] - m[2][1]) / s]
    } else if m[1][1] > m[2][2] {
        let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).sqrt() * 2.0;
        [(m[0][1] + m[1][0]) / s, 0.25 * s, (m[1][2] + m[2][1]) / s, (m[2][0] - m[0][2]) / s]
    } else {
        let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).sqrt() * 2.0;
        [(m[2][0] + m[0][2]) / s, (m[1][2] + m[2][1]) / s, 0.25 * s, (m[0][1] - m[1][0]) / s]
    };
    unit(q)
}

fn unit(q: [f32; 4]) -> [f32; 4] {
    let length = q.iter().map(|v| v * v).sum::<f32>().sqrt();
    if length < 1e-12 { [0.0, 0.0, 0.0, 1.0] } else { q.map(|v| v / length) }
}

/// `a` then `b`, as one rotation.
fn compose(b: [f32; 4], a: [f32; 4]) -> [f32; 4] {
    let ([bx, by, bz, bw], [ax, ay, az, aw]) = (b, a);
    [bw * ax + bx * aw + by * az - bz * ay, bw * ay - bx * az + by * aw + bz * ax, bw * az + bx * ay - by * ax + bz * aw, bw * aw - bx * ax - by * ay - bz * az]
}

/// Scale, rotation and translation: what a track keys for one bone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Parts {
    pub(crate) scale: [f32; 3],
    pub(crate) rotation: [f32; 4],
    pub(crate) position: [f32; 3],
}

impl Parts {
    fn of(m: &Mat4) -> Self {
        let rows: [[f32; 3]; 3] = std::array::from_fn(|r| [m[r][0], m[r][1], m[r][2]]);
        let scale = rows.map(|row| row.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-9));
        let turned = std::array::from_fn(|r| rows[r].map(|v| v / scale[r]));
        Self { scale, rotation: rows_rotation(turned), position: [m[3][0], m[3][1], m[3][2]] }
    }

    fn matrix(&self) -> Mat4 {
        let r = rotation_rows(self.rotation);
        let mut m = IDENTITY;
        for row in 0..3 {
            for col in 0..3 {
                m[row][col] = r[row][col] * self.scale[row];
            }
            m[3][row] = self.position[row];
        }
        m
    }

    /// `offset` laid on top of these, the way a clip keyed as offsets from another is played.
    fn layered(&self, offset: &Parts) -> Parts {
        Parts {
            scale: std::array::from_fn(|i| self.scale[i] * offset.scale[i]),
            rotation: unit(compose(self.rotation, offset.rotation)),
            position: std::array::from_fn(|i| self.position[i] + offset.position[i]),
        }
    }
}

/// The value at `frame` of keys `[frame, values…]`, sorted by frame: held before the first and after the last.
fn sample<const N: usize, const K: usize>(keys: &[[f32; K]], frame: f32) -> Option<[f32; N]> {
    let values = |key: &[f32; K]| -> [f32; N] { std::array::from_fn(|i| key[i + 1]) };
    let after = keys.partition_point(|key| key[0] <= frame);
    match (after.checked_sub(1).map(|i| &keys[i]), keys.get(after)) {
        (None, first) => first.map(values),
        (Some(last), None) => Some(values(last)),
        (Some(a), Some(b)) => {
            let along = ((frame - a[0]) / (b[0] - a[0]).max(1e-6)).clamp(0.0, 1.0);
            let (a, mut b) = (values(a), values(b));
            // Of a rotation's two signs, the one nearer the previous key turns the short way round.
            if N == 4 && (0..N).map(|i| a[i] * b[i]).sum::<f32>() < 0.0 {
                b = b.map(|v| -v);
            }
            Some(std::array::from_fn(|i| a[i] + (b[i] - a[i]) * along))
        }
    }
}

pub(crate) struct Track {
    pub(crate) bone: usize,
    pub(crate) scales: Vec<[f32; 4]>,
    pub(crate) rotations: Vec<[f32; 5]>,
    pub(crate) positions: Vec<[f32; 4]>,
}

impl Track {
    fn at(&self, frame: f32, rest: &Parts) -> Parts {
        Parts {
            scale: sample(&self.scales, frame).unwrap_or(rest.scale),
            rotation: sample(&self.rotations, frame).map(unit).unwrap_or(rest.rotation),
            position: sample(&self.positions, frame).unwrap_or(rest.position),
        }
    }
}

pub struct Clip {
    pub name: String,
    pub fps: f32,
    /// The last keyframe, counted in frames.
    pub frames: f32,
    /// The clip this one is keyed as offsets from, when the file names one.
    pub base: Option<usize>,
    pub(crate) tracks: Vec<Track>,
}

impl Clip {
    pub fn seconds(&self) -> f32 {
        self.frames / self.fps
    }
}

#[derive(Default)]
pub struct Skeleton {
    pub names: Vec<String>,
    pub parents: Vec<Option<usize>>,
    /// Every bone after its parent.
    pub(crate) order: Vec<usize>,
    pub(crate) rest: Vec<Parts>,
    /// Each bone's place in the model in the bind pose.
    pub bind: Vec<Mat4>,
    pub(crate) unbind: Vec<Mat4>,
    /// For a bone of an attached object, the holder's bone it moves with.
    pub(crate) follows: Vec<Option<usize>>,
    pub clips: Vec<Clip>,
}

impl Skeleton {
    pub fn from_ast(ast: &AstFile) -> Self {
        let n = ast.bones.len();
        let mut parents = vec![None; n];
        for (i, bone) in ast.bones.iter().enumerate() {
            let mut child = bone.child.map(usize::from);
            let mut guard = 0;
            while let Some(c) = child.filter(|&c| c < n && c != i && parents[c].is_none() && guard < 256) {
                parents[c] = Some(i);
                child = ast.bones[c].sibling.map(usize::from);
                guard += 1;
            }
        }
        let mut order = Vec::with_capacity(n);
        let mut placed = vec![false; n];
        while order.len() < n {
            let before = order.len();
            for i in 0..n {
                if !placed[i] && parents[i].is_none_or(|p| placed[p]) {
                    placed[i] = true;
                    order.push(i);
                }
            }
            if order.len() == before {
                // A loop of parents: cut it so every bone still gets a place.
                let stray = (0..n).find(|&i| !placed[i]).expect("a bone is left");
                parents[stray] = None;
            }
        }
        let local: Vec<Mat4> = ast.bones.iter().map(|b| b.transform).collect();
        let mut bind = vec![IDENTITY; n];
        for &i in &order {
            bind[i] = match parents[i] {
                Some(p) => mul(&local[i], &bind[p]),
                None => local[i],
            };
        }
        let names: Vec<String> = ast.bones.iter().map(|b| b.name.clone()).collect();
        let clip_names: Vec<&str> = ast.animations.iter().map(|a| a.name.as_str()).collect();
        let clips = ast
            .animations
            .iter()
            .map(|a| {
                let tracks: Vec<Track> = a
                    .tracks
                    .iter()
                    .flatten()
                    .filter(|t| (t.header.bone_index as usize) < n)
                    .map(|t| Track { bone: t.header.bone_index as usize, scales: sorted(&t.scales), rotations: sorted(&t.rotations), positions: sorted(&t.positions) })
                    .collect();
                let frames = tracks
                    .iter()
                    .flat_map(|t| t.scales.iter().map(|k| k[0]).chain(t.rotations.iter().map(|k| k[0])).chain(t.positions.iter().map(|k| k[0])))
                    .fold(0.0_f32, f32::max);
                let base = a.parent_name.as_deref().filter(|p| !p.is_empty() && *p != a.name).and_then(|p| clip_names.iter().position(|n| *n == p));
                Clip { name: a.name.clone(), fps: (a.framerate as f32).max(1.0), frames, base, tracks }
            })
            .collect();
        Self { names, parents, order, rest: local.iter().map(Parts::of).collect(), unbind: bind.iter().map(inverse).collect(), bind, follows: vec![None; n], clips }
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// Each bone's local parts at `frame` of a clip, its base clip's keys under its own when it has one.
    pub(crate) fn local(&self, clip: usize, frame: f32, depth: usize) -> Vec<Parts> {
        let Some(c) = self.clips.get(clip) else { return self.rest.clone() };
        let (mut parts, offsets) = match c.base.filter(|_| depth < 8) {
            Some(base) => (self.local(base, frame.min(self.clips[base].frames), depth + 1), true),
            None => (self.rest.clone(), false),
        };
        for track in &c.tracks {
            parts[track.bone] = if offsets {
                let zero = Parts { scale: [1.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], position: [0.0; 3] };
                parts[track.bone].layered(&track.at(frame, &zero))
            } else {
                track.at(frame, &self.rest[track.bone])
            };
        }
        parts
    }

    /// Each bone's place in the model at `frame` of `clip`, or in the bind pose for `None`.
    pub fn pose(&self, clip: Option<usize>, frame: f32) -> Vec<Mat4> {
        let Some(clip) = clip else { return self.bind.clone() };
        let local: Vec<Mat4> = self.local(clip, frame, 0).iter().map(Parts::matrix).collect();
        let mut world = vec![IDENTITY; local.len()];
        for &i in &self.order {
            world[i] = match (self.follows[i], self.parents[i]) {
                (Some(f), _) => world[f],
                (None, Some(p)) => mul(&local[i], &world[p]),
                (None, None) => local[i],
            };
        }
        world
    }

    /// Hangs `other` from bone `at` (or the origin) through a new bone `name` placed at `offset`, and returns it; `other`'s bones named in `follow` move with this skeleton's of that name, and each clip here plays `other`'s clip of the same name.
    pub fn attach(&mut self, name: &str, other: &Skeleton, at: Option<usize>, offset: Mat4, follow: &[String]) -> usize {
        let socket = self.len();
        let first = socket + 1;
        self.names.push(name.to_string());
        self.parents.push(at);
        self.rest.push(Parts::of(&offset));
        self.unbind.push(IDENTITY);
        self.follows.push(None);
        for b in 0..other.len() {
            let shared = follow.iter().any(|f| f.eq_ignore_ascii_case(&other.names[b]));
            self.follows.push(shared.then(|| self.names[..socket].iter().position(|n| n.eq_ignore_ascii_case(&other.names[b]))).flatten());
            self.names.push(other.names[b].clone());
            self.parents.push(Some(other.parents[b].map_or(socket, |p| p + first)));
            self.rest.push(other.rest[b]);
            self.unbind.push(other.unbind[b]);
        }
        let added: Vec<usize> = std::iter::once(socket).chain(other.order.iter().map(|b| b + first)).collect();
        self.order.extend(&added);
        self.bind.resize(self.names.len(), IDENTITY);
        for i in added {
            self.bind[i] = match (self.follows[i], self.parents[i]) {
                (Some(f), _) => self.bind[f],
                (None, Some(p)) => mul(&self.rest[i].matrix(), &self.bind[p]),
                (None, None) => self.rest[i].matrix(),
            };
        }
        for clip in &mut self.clips {
            let Some(theirs) = other.clips.iter().find(|c| c.name.eq_ignore_ascii_case(&clip.name) && c.base.is_some() == clip.base.is_some()) else { continue };
            let k = clip.fps / theirs.fps;
            clip.tracks.extend(theirs.tracks.iter().map(|t| Track { bone: t.bone + first, scales: retimed(&t.scales, k), rotations: retimed(&t.rotations, k), positions: retimed(&t.positions, k) }));
        }
        socket
    }

    /// For each bone, the matrix that carries a vertex bound to it from the bind pose to where `pose` puts the bone.
    pub fn skinning(&self, pose: &[Mat4]) -> Vec<Mat4> {
        self.unbind.iter().zip(pose).map(|(unbind, world)| mul(unbind, world)).collect()
    }
}

fn retimed<const K: usize>(keys: &[[f32; K]], k: f32) -> Vec<[f32; K]> {
    keys.iter().map(|key| std::array::from_fn(|i| if i == 0 { key[0] * k } else { key[i] })).collect()
}

fn sorted<const K: usize>(keys: &[[f32; K]]) -> Vec<[f32; K]> {
    let mut keys = keys.to_vec();
    keys.sort_by(|a, b| a[0].total_cmp(&b[0]));
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::model::ast::{Animation, Bone, Header, Track as AstTrack, TrackHeader};

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-4)
    }

    fn bone(name: &str, sibling: Option<u8>, child: Option<u8>, transform: Mat4) -> Bone {
        Bone { sibling, child, transform, unk1: Some(0), name: name.into() }
    }

    fn translate(x: f32, y: f32, z: f32) -> Mat4 {
        let mut m = IDENTITY;
        m[3] = [x, y, z, 1.0];
        m
    }

    fn track(bone: u32, rotations: Vec<[f32; 5]>, positions: Vec<[f32; 4]>) -> AstTrack {
        let header = TrackHeader { unk1: 0, bone_index: bone, num_scales: 0, num_rotations: rotations.len() as u32, num_positions: positions.len() as u32, num_unk2: 0, num_unk3: 0, num_unk4: 0, unk5: None };
        AstTrack { header, scales: Vec::new(), rotations, positions, unk2s: Vec::new(), unk3s: Vec::new(), unk4s: Vec::new() }
    }

    fn animation(name: &str, parent: &str, tracks: Vec<AstTrack>) -> Animation {
        Animation { num_tracks: tracks.len() as u8, unk1: 0, framerate: 30, unk2: 0, unk3: None, data_location: None, name: name.into(), parent_name: Some(parent.into()), tracks: Some(tracks) }
    }

    /// A root, a hip 100 up (-Z) from it, and a knee 40 along the hip's own +X.
    fn leg(animations: Vec<Animation>) -> AstFile {
        let header = Header { version: 12, num_bones: 3, unk1: 0, num_animations: animations.len() as u16, unk3: 0, unk4: 0, num_lights: 0 };
        let quarter = rotation_rows([0.0, 0.0, std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2]);
        let mut hip = translate(0.0, 0.0, -100.0);
        for r in 0..3 {
            hip[r][..3].copy_from_slice(&quarter[r]);
        }
        let bones = vec![bone("root", None, Some(1), IDENTITY), bone("hip", None, Some(2), hip), bone("knee", None, None, translate(40.0, 0.0, 0.0))];
        AstFile { header, bones, lights: Vec::new(), animations, bundle: None }
    }

    #[test]
    fn bones_chain_their_own_transform_onto_their_parents() {
        let skeleton = Skeleton::from_ast(&leg(Vec::new()));
        assert_eq!(skeleton.parents, vec![None, Some(0), Some(1)]);
        // The hip turns a quarter about Z, so the knee's +X lands on the model's +Y.
        assert!(close(&skeleton.bind[2][3][..3], &[0.0, 40.0, -100.0]), "{:?}", skeleton.bind[2][3]);
        let skinning = skeleton.skinning(&skeleton.pose(None, 0.0));
        assert!(skinning.iter().all(|m| m.iter().flatten().zip(IDENTITY.iter().flatten()).all(|(a, b)| (a - b).abs() < 1e-5)));
    }

    #[test]
    fn a_rotation_survives_the_trip_through_rows_and_back() {
        for q in [[0.0, 0.0, 0.0, 1.0], [0.3, -0.2, 0.5, 0.78], [0.9, 0.1, -0.1, 0.4], [0.0, 1.0, 0.0, 0.0]] {
            let q = unit(q);
            let back = rows_rotation(rotation_rows(q));
            let same = close(&back, &q) || close(&back, &q.map(|v| -v));
            assert!(same, "{:?} came back as {:?}", q, back);
        }
    }

    #[test]
    fn keys_are_blended_between_frames_and_held_past_the_ends() {
        let keys = [[0.0, 0.0, 0.0, 0.0], [10.0, 10.0, 20.0, 30.0]];
        assert_eq!(sample::<3, 4>(&keys, 5.0), Some([5.0, 10.0, 15.0]));
        assert_eq!(sample::<3, 4>(&keys, -3.0), Some([0.0, 0.0, 0.0]));
        assert_eq!(sample::<3, 4>(&keys, 99.0), Some([10.0, 20.0, 30.0]));
        assert_eq!(sample::<3, 4>(&[], 1.0), None);
    }

    #[test]
    fn a_clip_moves_a_bone_and_the_bones_below_it() {
        let lift = track(1, Vec::new(), vec![[0.0, 0.0, 0.0, -100.0], [10.0, 0.0, 0.0, -150.0]]);
        let skeleton = Skeleton::from_ast(&leg(vec![animation("lift", "", vec![lift])]));
        assert_eq!(skeleton.clips[0].frames, 10.0);
        let pose = skeleton.pose(Some(0), 5.0);
        assert!(close(&pose[1][3][..3], &[0.0, 0.0, -125.0]), "{:?}", pose[1][3]);
        assert!(close(&pose[2][3][..3], &[0.0, 40.0, -125.0]), "the knee keeps its place below the hip: {:?}", pose[2][3]);
        let moved = apply(&skeleton.skinning(&pose)[2], [0.0, 40.0, -100.0]);
        assert!(close(&moved, &[0.0, 40.0, -125.0]), "a vertex at the knee follows it: {:?}", moved);
    }

    #[test]
    fn a_clip_keyed_as_offsets_is_laid_over_its_base() {
        let base = animation("stand", "", vec![track(1, Vec::new(), vec![[0.0, 0.0, 0.0, -100.0], [10.0, 0.0, 0.0, -100.0]])]);
        let nudge = animation("nudge", "stand", vec![track(1, Vec::new(), vec![[0.0, 5.0, 0.0, 0.0], [10.0, 5.0, 0.0, 0.0]])]);
        let skeleton = Skeleton::from_ast(&leg(vec![base, nudge]));
        assert_eq!(skeleton.clips[1].base, Some(0));
        assert!(close(&skeleton.pose(Some(1), 3.0)[1][3][..3], &[5.0, 0.0, -100.0]));
    }

    #[test]
    fn an_attached_skeleton_hangs_from_its_bone_and_plays_the_clip_of_the_same_name() {
        let lift = track(1, Vec::new(), vec![[0.0, 0.0, 0.0, -100.0], [10.0, 0.0, 0.0, -150.0]]);
        let mut holder = Skeleton::from_ast(&leg(vec![animation("lift", "", vec![lift])]));
        let swing = track(2, Vec::new(), vec![[0.0, 40.0, 0.0, 0.0], [10.0, 60.0, 0.0, 0.0]]);
        let held = Skeleton::from_ast(&leg(vec![animation("LIFT", "", vec![swing])]));
        let socket = holder.attach("held", &held, Some(2), translate(0.0, 0.0, 5.0), &["hip".to_string()]);
        assert_eq!((socket, holder.len()), (3, 7));
        let pose = holder.pose(Some(0), 5.0);
        assert!(close(&pose[socket][3][..3], &[0.0, 40.0, -120.0]), "the socket sits 5 below the knee: {:?}", pose[socket][3]);
        assert!(close(&pose[socket + 1][3][..3], &pose[socket][3][..3]), "the held root sits on the socket");
        assert_eq!(pose[socket + 2], pose[1], "the held hip moves with the holder's hip");
        assert!(close(&pose[socket + 3][3][..3], &[0.0, 50.0, -125.0]), "the held knee plays its own lift: {:?}", pose[socket + 3][3]);
        let bound = holder.skinning(&holder.pose(None, 0.0));
        let moved = apply(&bound[socket + 1], [1.0, 2.0, 3.0]);
        assert!(close(&moved, &[-2.0, 41.0, -92.0]), "a vertex of the held root lands in the socket's space: {:?}", moved);
    }

    #[test]
    fn inverse_undoes_a_transform() {
        let mut m = Parts { scale: [2.0, 1.0, 0.5], rotation: unit([0.2, 0.4, -0.1, 0.9]), position: [3.0, -7.0, 11.0] }.matrix();
        m = mul(&m, &translate(1.0, 2.0, 3.0));
        let product = mul(&m, &inverse(&m));
        assert!(product.iter().flatten().zip(IDENTITY.iter().flatten()).all(|(a, b)| (a - b).abs() < 1e-4), "{:?}", product);
    }
}
