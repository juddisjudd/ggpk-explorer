//! Particles and trails at a moment, worked out from time alone, so a paused or scrubbed animation shows the same effect each time.

use super::look::{Blend, Look};
use super::spec::{Count, Emitter, Face, Shape};
use super::{Anchor, Effects, ParticleMesh, When};
use crate::parsers::model::pose::{apply, turn, Mat4, Skeleton};
use std::collections::HashMap;
use std::sync::Arc;

/// Poses are taken this many times a second.
const TICKS: f64 = 60.0;
const MAX_BIRTHS: usize = 3000;
const MAX_SPRITES: usize = 30_000;
/// Model particles stop being added once the card would draw this many of their vertices in a frame.
const MAX_MODEL_VERTICES: usize = 3_000_000;
const STILL: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
/// Floats per vertex: position, texture coordinates, colour, then life, seed and atlas cell.
pub const VERTEX: usize = 12;
/// Floats per model particle: colour, life, seed and atlas cell, then its centre and the model's three axes.
pub const INSTANCE: usize = 19;

/// Where the animation is: the clip, its length, and seconds since it started, counted across loops.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clock {
    pub clip: Option<usize>,
    pub length: f32,
    pub looping: bool,
    pub now: f64,
}

impl Clock {
    fn lap(&self) -> i64 {
        if self.length > 0.0 && self.looping { (self.now / self.length as f64).floor() as i64 } else { 0 }
    }
}

/// Poses at the moments particles were born, kept while they live.
#[derive(Default)]
pub struct Poses {
    known: HashMap<(Option<usize>, i64), Arc<Vec<Mat4>>>,
}

impl Poses {
    fn at(&mut self, skeleton: &Skeleton, clock: &Clock, t: f64) -> Arc<Vec<Mat4>> {
        let tick = (t * TICKS).round() as i64;
        self.known
            .entry((clock.clip, tick))
            .or_insert_with(|| {
                let t = tick as f64 / TICKS;
                let in_clip = match clock.clip.and_then(|c| skeleton.clips.get(c)) {
                    Some(clip) if clock.length > 0.0 => {
                        let s = if clock.looping { t.rem_euclid(clock.length as f64) } else { t.clamp(0.0, clock.length as f64) };
                        s as f32 * clip.fps
                    }
                    _ => 0.0,
                };
                Arc::new(skeleton.pose(clock.clip, in_clip))
            })
            .clone()
    }

    fn forget(&mut self, clock: &Clock, keep: f64) {
        let now = (clock.now * TICKS) as i64;
        let (from, to) = (now - (keep * TICKS) as i64 - 2, now + 2);
        self.known.retain(|(clip, tick), _| *clip == clock.clip && (from..=to).contains(tick));
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Sprite {
    pub centre: [f32; 3],
    pub half: [f32; 2],
    pub roll: f32,
    pub motion: [f32; 3],
    pub colour: [f32; 4],
    /// The share of the alpha the look's life curve leaves.
    pub fade: f32,
    pub seed: f32,
    pub cell: f32,
    pub face: Face,
    /// The model drawn in place of the card, and how it is turned and sized before it faces the way the card would.
    pub mesh: Option<(usize, [[f32; 3]; 3])>,
}

#[derive(Debug, Clone, Copy)]
pub struct RibbonPoint {
    /// The two edges; for a trail from one bone both are its centre and `half` gives the width.
    pub a: [f32; 3],
    pub b: [f32; 3],
    pub half: f32,
    pub u: f32,
    pub colour: [f32; 4],
    pub fade: f32,
}

/// How the scene's lights reach a run of particles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Light {
    /// Not at all: it shows only its own colour and glow.
    #[default]
    None,
    /// From every side alike, whichever way it faces.
    Omni,
    /// As its surface faces each light.
    Facing,
}

#[derive(Clone)]
pub struct Batch {
    pub look: usize,
    pub blend: Blend,
    pub cells: [f32; 2],
    pub light: Light,
    pub sprites: Vec<Sprite>,
    pub ribbons: Vec<Vec<RibbonPoint>>,
}

#[derive(Default)]
pub struct Frame {
    pub batches: Vec<Batch>,
    pub particles: usize,
    pub time: f32,
}

fn mix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The same particle draws the same numbers every frame.
struct Dice(u64);

impl Dice {
    fn new(parts: &[u64]) -> Self {
        Self(parts.iter().fold(0x1234_5678, |h, p| mix64(h ^ p)))
    }

    fn roll(&mut self) -> f32 {
        self.0 = mix64(self.0);
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    fn between(&mut self, r: [f32; 2]) -> f32 {
        r[0] + (r[1] - r[0]) * self.roll()
    }

    fn signed(&mut self) -> f32 {
        self.roll() * 2.0 - 1.0
    }

    fn direction(&mut self) -> [f32; 3] {
        let z = self.signed();
        let a = self.roll() * std::f32::consts::TAU;
        let r = (1.0 - z * z).max(0.0).sqrt();
        [r * a.cos(), r * a.sin(), z]
    }

    /// A rotation drawn evenly from all of them, as the rows a point is carried by.
    fn turning(&mut self) -> [[f32; 3]; 3] {
        let (u, a, b) = (self.roll(), self.roll() * std::f32::consts::TAU, self.roll() * std::f32::consts::TAU);
        let (s, t) = ((1.0 - u).sqrt(), u.sqrt());
        let [x, y, z, w] = [s * a.sin(), s * a.cos(), t * b.sin(), t * b.cos()];
        [
            [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w)],
            [2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w)],
            [2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y)],
        ]
    }
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: [f32; 3], s: f32) -> [f32; 3] {
    a.map(|v| v * s)
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn length(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}

fn unit(a: [f32; 3]) -> [f32; 3] {
    let l = length(a);
    if l < 1e-6 { [0.0, 0.0, -1.0] } else { scale(a, 1.0 / l) }
}

/// A vector strayed at random by up to `cone` radians while preserving its length.
fn spread(dir: [f32; 3], cone: f32, dice: &mut Dice) -> [f32; 3] {
    let len = length(dir);
    if cone <= 1e-4 || len <= 1e-6 {
        return dir;
    }
    let dir = scale(dir, 1.0 / len);
    let hint = if dir[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
    let u = unit(cross(dir, hint));
    let v = cross(dir, u);
    let cos = 1.0 - dice.roll() * (1.0 - cone.min(std::f32::consts::PI).cos());
    let sin = (1.0 - cos * cos).max(0.0).sqrt();
    let a = dice.roll() * std::f32::consts::TAU;
    scale(add(add(scale(dir, cos), scale(u, sin * a.cos())), scale(v, sin * a.sin())), len)
}

/// The anchor's points in a pose, written into `out` to avoid per-particle heap allocations.
fn points_into(anchor: &Anchor, pose: &[Mat4], out: &mut Vec<[f32; 3]>) {
    out.clear();
    out.extend(anchor.bones.iter().filter_map(|(bone, offset)| pose.get(*bone).map(|m| apply(m, *offset))));
}

/// The point `s` of the way along a run of points, by length.
fn along(points: &[[f32; 3]], s: f32) -> ([f32; 3], [f32; 3]) {
    if points.len() < 2 {
        return (points.first().copied().unwrap_or([0.0; 3]), [0.0, 0.0, -1.0]);
    }
    let total: f32 = points.windows(2).map(|w| length(sub(w[1], w[0]))).sum();
    let mut left = s.clamp(0.0, 1.0) * total;
    for i in 0..points.len() - 1 {
        let d = sub(points[i + 1], points[i]);
        let l = length(d);
        if left <= l || i == points.len() - 2 {
            let k = if l > 1e-6 { (left / l).min(1.0) } else { 0.0 };
            return (add(points[i], scale(d, k)), unit(d));
        }
        left -= l;
    }
    (points[0], [0.0, 0.0, -1.0])
}

/// Where a particle starts and the way it is sent.
fn spawn(e: &Emitter, pose: &[Mat4], dice: &mut Dice, pts: &mut Vec<[f32; 3]>) -> ([f32; 3], [f32; 3]) {
    points_into(&e.anchor, pose, pts);
    let up = [0.0, 0.0, -1.0];
    let (mut at, dir) = match &e.shape {
        Shape::Point { lerp } => (along(pts, dice.between(*lerp)).0, up),
        Shape::Line { from, to, radius } => {
            let ends = [dice.between(*from), dice.between(*to)];
            let s = dice.between(ends);
            let (p, d) = along(pts, s);
            let out = unit(cross(d, dice.direction()));
            (add(p, scale(out, radius * dice.roll().sqrt())), out)
        }
        Shape::Sphere { radius, filled } => {
            let d = dice.direction();
            let r = if *filled > 0.5 { radius * dice.roll().cbrt() } else { *radius };
            (add(pts.first().copied().unwrap_or_default(), scale(d, r)), d)
        }
        Shape::Circle { radius, filled } => {
            let a = dice.roll() * std::f32::consts::TAU;
            let d = [a.cos(), a.sin(), 0.0];
            let r = if *filled > 0.5 { radius * dice.roll().sqrt() } else { *radius };
            (add(pts.first().copied().unwrap_or_default(), scale(d, r)), d)
        }
    };
    let offset = e.offset.map(|r| dice.between(r));
    if offset != [0.0; 3] {
        let first = e.anchor.bones.first().and_then(|(b, _)| pose.get(*b));
        at = add(at, first.map_or(offset, |m| turn(m, offset)));
    }
    (at, dir)
}

/// The cycles that are running, as `(index, start)`, for births between `from` and `to`.
fn cycles(e: &Emitter, start: f64, end: Option<f64>, from: f64, to: f64) -> Vec<(i64, f64)> {
    let cycle = e.cycle as f64;
    let last = end.map_or(to, |end| end.min(to));
    if !e.continuous {
        return if start <= last && start + cycle >= from { vec![(0, start)] } else { Vec::new() };
    }
    let first_raw = ((from - start) / cycle).floor().max(if end.is_some() { 0.0 } else { f64::MIN }) as i64;
    let last_k = ((last - start) / cycle).floor() as i64;
    // Cap keeps the newest 400 cycles rather than dropping current particles.
    let first = first_raw.max(last_k.saturating_sub(399));
    let mut out = Vec::new();
    let mut k = first;
    while k <= last_k && start + k as f64 * cycle <= last && out.len() < 400 {
        out.push((k, start + k as f64 * cycle));
        k += 1;
    }
    out
}

/// Birth times in one cycle, each with its number in the cycle.
fn births(e: &Emitter, id: u64, k: i64, begin: f64, from: f64, to: f64, out: &mut Vec<(f64, u64, f32)>) {
    let cycle = e.cycle as f64;
    match &e.count {
        Count::Rate(rate) => {
            const STEPS: usize = 16;
            let cycle_total: f64 = (0..STEPS)
                .map(|step| rate.at(((step as f64 + 0.5) / STEPS as f64) as f32).max(0.0) as f64 * cycle / STEPS as f64)
                .sum();
            // Carry fractional births across cycles so low-rate short-cycle emitters still spawn.
            let mut owed = if e.continuous && cycle_total > 0.0 {
                (k as f64 * cycle_total).rem_euclid(1.0)
            } else {
                0.0
            };
            let mut n = 0u64;
            for step in 0..STEPS {
                let (a, b) = (step as f64 / STEPS as f64, (step + 1) as f64 / STEPS as f64);
                let per_second = rate.at(((a + b) * 0.5) as f32).max(0.0) as f64;
                let due = per_second * cycle / STEPS as f64;
                let whole = (owed + due).floor();
                for i in 0..whole as u64 {
                    let t = begin + (a + (b - a) * ((i as f64 + 1.0 - owed) / due.max(1e-9)).min(1.0)) * cycle;
                    if t >= from && t <= to && out.len() < MAX_BIRTHS {
                        out.push((t, mix64(id ^ ((k as u64) << 20) ^ n), ((t - begin) / cycle) as f32));
                    }
                    n += 1;
                }
                owed += due - whole;
            }
        }
        Count::PerCycle { min, max, burst } => {
            let mut dice = Dice::new(&[id, k as u64, 7]);
            let total = dice.between([*min, *max]).round().max(0.0) as u64;
            let at_once = ((total as f32) * burst.clamp(0.0, 1.0)).round() as u64;
            for n in 0..total {
                let t = if n < at_once { begin } else { begin + cycle * ((n - at_once) as f64 + 0.5) / (total - at_once) as f64 };
                if t >= from && t <= to && out.len() < MAX_BIRTHS {
                    out.push((t, mix64(id ^ ((k as u64) << 20) ^ n), ((t - begin) / cycle) as f32));
                }
            }
        }
    }
}

/// The windows, in time since the clip first started, an effect runs in.
fn windows(when: &When, own: f32, once: bool, clock: &Clock, clip_name: Option<&str>) -> Vec<(f64, Option<f64>)> {
    let length = clock.length as f64;
    let lap = clock.lap();
    let laps = if clock.looping && length > 0.0 { lap - 1..=lap } else { 0..=0 };
    match when {
        When::Always if once => laps.map(|l| (l as f64 * length, None)).collect(),
        When::Always => vec![(0.0, None)],
        When::During { clip, start, end } => {
            if clip_name.is_none_or(|name| !name.eq_ignore_ascii_case(clip)) {
                return Vec::new();
            }
            laps.map(|l| {
                let base = l as f64 * length;
                let stop = end.unwrap_or(start + own).max(*start);
                (base + *start as f64, Some(base + stop as f64))
            })
            .collect()
        }
    }
}

/// Speed out from the start: `v0` slowed by drag toward the wind and pushed by the acceleration, after `t` seconds.
fn flight(e: &Emitter, v0: [f32; 3], t: f32) -> ([f32; 3], [f32; 3]) {
    if e.drag > 1e-4 {
        let k = e.drag;
        let terminal = add(scale(e.accel, 1.0 / k), e.wind);
        let decay = (-k * t).exp();
        let moved = add(scale(terminal, t), scale(sub(v0, terminal), (1.0 - decay) / k));
        (moved, add(terminal, scale(sub(v0, terminal), decay)))
    } else {
        let v0 = add(v0, e.wind);
        (add(scale(v0, t), scale(e.accel, 0.5 * t * t)), add(v0, scale(e.accel, t)))
    }
}

fn life_scale(look: &Look, f: f32, luck: f32) -> [f32; 3] {
    let mut s = look.size_life.iter().map(|c| c.at(f)).product::<f32>();
    s *= look.size_range[0] + (look.size_range[1] - look.size_range[0]) * luck;
    match &look.size_xyz {
        Some(xyz) => [s * xyz[0].at(f), s * xyz[1].at(f), s * xyz[2].at(f)],
        None => [s, s, s],
    }
}

fn shade(look: &Look, f: f32) -> ([f32; 4], f32) {
    let mut c = look.colour_life.as_ref().map_or([1.0; 4], |c| c.at(f));
    c = [c[0] * look.tint[0], c[1] * look.tint[1], c[2] * look.tint[2], c[3]];
    if let Some(b) = &look.brightness_life {
        let k = b.at(f);
        c = [c[0] * k, c[1] * k, c[2] * k, c[3]];
    }
    (c, look.alpha_life.as_ref().map_or(1.0, |a| a.at(f).clamp(0.0, 4.0)))
}

fn times(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|i| a[i] * b[i])
}

struct Builder<'a> {
    effects: &'a Effects,
    batches: Vec<Batch>,
    index: HashMap<(usize, u8, u32, u32, u8), usize>,
}

impl Builder<'_> {
    fn batch(&mut self, look: usize, blend: Option<Blend>, cells: [f32; 2], light: Light) -> &mut Batch {
        let blend = blend.unwrap_or(self.effects.looks[look].blend);
        let key = (look, blend as u8, cells[0].to_bits(), cells[1].to_bits(), light as u8);
        let at = *self.index.entry(key).or_insert_with(|| {
            self.batches.push(Batch { look, blend, cells, light, sprites: Vec::new(), ribbons: Vec::new() });
            self.batches.len() - 1
        });
        &mut self.batches[at]
    }
}

/// Every particle and trail alive at `clock.now`.
pub fn frame(effects: &Effects, skeleton: &Skeleton, clock: &Clock, poses: &mut Poses) -> Frame {
    let clip_name = clock.clip.and_then(|c| skeleton.clips.get(c)).map(|c| c.name.as_str());
    let now = clock.now;
    let mut b = Builder { effects, batches: Vec::new(), index: HashMap::new() };
    let mut particles = 0;
    let mut keep = 0.5_f64;
    let present = poses.at(skeleton, clock, now);
    let mut pts_buf: Vec<[f32; 3]> = Vec::new();
    for (ei, e) in effects.emitters.iter().enumerate() {
        let longest = e.life[1].max(e.life[0]) as f64;
        keep = keep.max(longest);
        let mut born = Vec::new();
        for (start, end) in windows(&e.when, e.cycle, !e.continuous, clock, clip_name) {
            for (k, begin) in cycles(e, start, end, now - longest, now).into_iter().rev() {
                births(e, ei as u64, k, begin, (now - longest).max(start), now.min(end.unwrap_or(f64::MAX)).min(now), &mut born);
            }
        }
        for (t, id, phase) in born {
            let mut dice = Dice::new(&[id]);
            let life = dice.between(e.life).max(0.02);
            let age = (now - t) as f32;
            if !(0.0..life).contains(&age) {
                continue;
            }
            let f = age / life;
            let pose = if e.locked { present.clone() } else { poses.at(skeleton, clock, t) };
            let (at, dir) = spawn(e, &pose, &mut dice, &mut pts_buf);
            let mut v0 = scale(spread(dir, e.cone, &mut dice), e.along.varied(phase, dice.signed()));
            if let Some(local) = &e.local {
                let v = std::array::from_fn(|i| local[i].varied(phase, dice.signed()));
                let first = e.anchor.bones.first().and_then(|(bone, _)| pose.get(*bone));
                v0 = add(v0, spread(first.map_or(v, |m| turn(m, v)), e.cone, &mut dice));
            }
            if let Some(world) = &e.world {
                let v = std::array::from_fn(|i| world[i].varied(phase, dice.signed()));
                v0 = add(v0, spread(v, e.cone, &mut dice));
            }
            let (moved, velocity) = flight(e, v0, age);
            let mut centre = add(at, moved);
            if e.turbulence > 0.0 {
                let wobble = e.turbulence * 0.08 * age.min(1.0);
                let s = dice.roll() * 100.0;
                centre = add(centre, [(age * 2.1 + s).sin() * wobble, (age * 1.7 + s * 1.3).sin() * wobble, (age * 2.5 + s * 0.7).sin() * wobble]);
            }
            if e.floor {
                centre[2] = centre[2].min(0.0);
            }
            let size = e.size.varied(phase, dice.signed()).max(0.0) * e.life_size.as_ref().map_or(1.0, |c| c.varied(f, dice.signed()).max(0.0));
            let tint = e.tint.as_ref().map_or([1.0; 4], |c| c.at(phase));
            let colour = times(tint, e.life_colour.as_ref().map_or([1.0; 4], |c| c.at(f)));
            let stretch = e.stretch.as_ref().map_or(1.0, |c| c.at(f).max(0.05));
            let roll = dice.between(e.roll) + dice.between(e.spin) * age;
            let seed = dice.roll();
            let cell = if e.frame_rate > 0.0 { (f * e.frames[0] * e.frames[1] * e.frame_rate).floor() } else { -1.0 };
            let size_luck = dice.roll();
            let look_roll = dice.roll();
            let mesh = e.mesh.map(|m| (m, if e.tumble { dice.turning() } else { STILL }));
            for &look_at in e.looks.iter().filter(|&&at| effects.looks[at].left_out.is_none()) {
                let look = &effects.looks[look_at];
                let scale_xyz = life_scale(look, f, size_luck);
                let (life_colour, fade) = shade(look, f);
                let speed = length(velocity);
                let stretch = if e.face == Face::Motion && e.stretch.is_none() { 1.0 + (speed / 400.0).min(2.0) } else { stretch };
                // A model is drawn at its own size times the particle's, whatever size a card would be.
                let k = [size * scale_xyz[0], size * scale_xyz[1] * stretch, size * scale_xyz[2]];
                let sprite = Sprite {
                    centre: add(centre, look.lift),
                    half: [e.card * k[0], e.card * k[1]],
                    roll: roll + look.roll[0] + (look.roll[1] - look.roll[0]) * look_roll,
                    motion: velocity,
                    colour: times(colour, life_colour),
                    fade,
                    seed,
                    cell: match (look.flipbook_loop, look.layers.iter().find(|l| l.frames[0] * l.frames[1] > 1.0)) {
                        (Some(rate), Some(layer)) => ((now as f32 * rate + seed * 20.0).rem_euclid(1.0) * layer.frames[0] * layer.frames[1]).floor(),
                        _ => look.flipbook.map_or(cell, |fl| (f * fl[0] * fl[1]).floor().min(fl[0] * fl[1] - 1.0)),
                    },
                    face: e.face,
                    mesh: mesh.map(|(m, turned)| (m, turned.map(|row| std::array::from_fn(|j| row[j] * k[j])))),
                };
                if sprite.half[0] > 1e-3 && sprite.colour[3] * sprite.fade > 1e-3 && particles < MAX_SPRITES {
                    particles += 1;
                    let omni = (e.omni || look.omni_light) && !look.accurate_light;
                    b.batch(look_at, e.blend, e.frames, if omni { Light::Omni } else { Light::Facing }).sprites.push(sprite);
                }
            }
        }
    }
    for t in &effects.trails {
        let Some(look_at) = t.look.filter(|&at| effects.looks[at].left_out.is_none()) else { continue };
        keep = keep.max(t.duration as f64);
        for (start, end) in windows(&t.when, 0.5, false, clock, clip_name) {
            let (from, to) = ((now - t.duration as f64).max(start), now.min(end.unwrap_or(f64::MAX)));
            if to <= from {
                continue;
            }
            let look = &effects.looks[look_at];
            let mut ribbon = Vec::new();
            let (first, last) = ((from * TICKS).ceil() as i64, (to * TICKS).floor() as i64);
            let ticks = std::iter::once(to).chain((first..=last).rev().map(|k| k as f64 / TICKS)).chain(std::iter::once(from));
            let mut prev_s: Option<f64> = None;
            let mut prev_mid: Option<[f32; 3]> = None;
            let mut distance = 0.0_f32;
            for s in ticks {
                if prev_s.is_some_and(|p| (p - s).abs() < 1e-5) {
                    continue;
                }
                prev_s = Some(s);
                let pose = if (s - now).abs() < 1e-6 { present.clone() } else { poses.at(skeleton, clock, s) };
                points_into(&t.anchor, &pose, &mut pts_buf);
                let (Some(a), Some(z)) = (pts_buf.first().copied(), pts_buf.last().copied()) else { continue };
                let f = ((now - s) as f32 / t.duration).clamp(0.0, 1.0);
                let spread = t.scale.at(f);
                let size = if look.size_life.is_empty() { t.width } else { look.size_life.iter().map(|c| c.at(f)).product::<f32>() };
                let middle = scale(add(a, z), 0.5);
                if let Some(prev) = prev_mid {
                    distance += length(sub(middle, prev));
                }
                prev_mid = Some(middle);
                let u = if look.standing { distance * 0.01 * t.texture_stretch } else { f * t.texture_stretch };
                let (life_colour, fade) = shade(look, f);
                ribbon.push(RibbonPoint {
                    a: add(middle, scale(sub(a, middle), spread)),
                    b: add(middle, scale(sub(z, middle), spread)),
                    half: 0.5 * spread * size,
                    u,
                    colour: times(t.colour.at(f), life_colour),
                    fade,
                });
            }
            if ribbon.len() >= 2 {
                b.batch(look_at, None, [1.0, 1.0], Light::None).ribbons.push(ribbon);
            }
        }
    }
    poses.forget(clock, keep);
    Frame { batches: b.batches, particles, time: now as f32 }
}

/// One batch's run of vertices, or of instances of one particle model.
#[derive(Debug, Clone, Copy)]
pub struct Run {
    pub batch: usize,
    pub first: usize,
    pub count: usize,
    pub model: Option<usize>,
}

/// What a frame's particles are drawn from: cards and ribbons as `VERTEX` floats a vertex, model particles as `INSTANCE` floats each.
#[derive(Default)]
pub struct Pieces {
    pub vertices: Vec<f32>,
    pub instances: Vec<f32>,
    pub runs: Vec<Run>,
}

fn vertex(out: &mut Vec<f32>, p: [f32; 3], uv: [f32; 2], colour: [f32; 4], fade: f32, seed: f32, cell: f32) {
    out.extend_from_slice(&p);
    out.extend_from_slice(&uv);
    out.extend_from_slice(&colour);
    out.extend_from_slice(&[fade, seed, cell]);
}

/// The frame as triangles facing a camera that looks along `fwd` from `eye`, its screen axes `right` and `up`.
pub fn triangles(frame: &Frame, meshes: &[ParticleMesh], right: [f32; 3], up: [f32; 3], fwd: [f32; 3], eye: [f32; 3]) -> Pieces {
    let Pieces { vertices: mut out, mut instances, mut runs } = Pieces::default();
    let mut model_vertices = 0;
    for (bi, batch) in frame.batches.iter().enumerate() {
        let first = out.len() / VERTEX;
        let mut order: Vec<usize> = (0..batch.sprites.len()).collect();
        if batch.blend != Blend::Additive {
            let depth = |s: &Sprite| dot(sub(s.centre, eye), fwd);
            order.sort_by(|a, b| depth(&batch.sprites[*b]).total_cmp(&depth(&batch.sprites[*a])));
        }
        let mut models: Vec<(usize, Vec<f32>)> = Vec::new();
        for s in order.iter().map(|i| &batch.sprites[*i]) {
            let (c, sn) = (s.roll.cos(), s.roll.sin());
            let (x, y) = match s.face {
                Face::Camera => (add(scale(right, c), scale(up, sn)), add(scale(right, -sn), scale(up, c))),
                Face::Ground => ([c, sn, 0.0], [-sn, c, 0.0]),
                Face::Motion => {
                    let flat = sub(s.motion, scale(fwd, dot(s.motion, fwd)));
                    if length(flat) < 1e-3 {
                        (right, up)
                    } else {
                        let axis = unit(flat);
                        (unit(cross(fwd, axis)), axis)
                    }
                }
            };
            if let Some((m, turned)) = s.mesh {
                let Some(mesh) = meshes.get(m).filter(|mesh| model_vertices + mesh.corners.len() <= MAX_MODEL_VERTICES) else { continue };
                model_vertices += mesh.corners.len();
                let basis = [x, y, cross(x, y)];
                let axis = |i: usize| (0..3).fold([0.0; 3], |sum, j| add(sum, scale(basis[j], turned[i][j])));
                let at = match models.iter().position(|(n, _)| *n == m) {
                    Some(at) => at,
                    None => {
                        models.push((m, Vec::new()));
                        models.len() - 1
                    }
                };
                let list = &mut models[at].1;
                list.extend_from_slice(&s.colour);
                list.extend_from_slice(&[s.fade, s.seed, s.cell]);
                list.extend_from_slice(&s.centre);
                (0..3).for_each(|i| list.extend_from_slice(&axis(i)));
                continue;
            }
            let corner = |sx: f32, sy: f32| add(s.centre, add(scale(x, sx * s.half[0]), scale(y, sy * s.half[1])));
            let quad = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
            for (sx, sy) in quad {
                vertex(&mut out, corner(sx, sy), [0.5 + 0.5 * sx, 0.5 - 0.5 * sy], s.colour, s.fade, s.seed, s.cell);
            }
        }
        for ribbon in &batch.ribbons {
            let edges: Vec<([f32; 3], [f32; 3])> = (0..ribbon.len())
                .map(|i| {
                    let p = &ribbon[i];
                    if p.half <= 0.0 || length(sub(p.a, p.b)) > 1e-3 {
                        return (p.a, p.b);
                    }
                    let tangent = sub(ribbon[(i + 1).min(ribbon.len() - 1)].a, ribbon[i.saturating_sub(1)].a);
                    let side = unit(cross(tangent, sub(eye, p.a)));
                    (sub(p.a, scale(side, p.half)), add(p.a, scale(side, p.half)))
                })
                .collect();
            for i in 0..ribbon.len() - 1 {
                let (p, q) = (&ribbon[i], &ribbon[i + 1]);
                let ((pa, pb), (qa, qb)) = (edges[i], edges[i + 1]);
                for (at, uv, point) in [(pa, [p.u, 0.0], p), (pb, [p.u, 1.0], p), (qb, [q.u, 1.0], q), (pa, [p.u, 0.0], p), (qb, [q.u, 1.0], q), (qa, [q.u, 0.0], q)] {
                    vertex(&mut out, at, uv, point.colour, point.fade, 0.5, -1.0);
                }
            }
        }
        let count = out.len() / VERTEX - first;
        if count > 0 {
            runs.push(Run { batch: bi, first, count, model: None });
        }
        for (m, list) in models {
            runs.push(Run { batch: bi, first: instances.len() / INSTANCE, count: list.len() / INSTANCE, model: Some(m) });
            instances.extend(list);
        }
    }
    Pieces { vertices: out, instances, runs }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::effects::curve::Curve;

    fn emitter(count: Count, continuous: bool) -> Emitter {
        Emitter { count, continuous, cycle: 1.0, life: [0.5, 0.5], ..Emitter::default() }
    }

    #[test]
    fn a_model_particle_is_drawn_as_its_triangles_at_the_particle_size() {
        let doubled = STILL.map(|row| row.map(|v| v * 2.0));
        let sprite = Sprite { centre: [10.0, 0.0, -50.0], half: [20.0; 2], roll: 0.0, motion: [0.0; 3], colour: [1.0; 4], fade: 1.0, seed: 0.5, cell: -1.0, face: Face::Ground, mesh: Some((0, doubled)) };
        let frame = Frame { batches: vec![Batch { look: 0, blend: Blend::Additive, cells: [1.0, 1.0], light: Light::Facing, sprites: vec![sprite], ribbons: Vec::new() }], particles: 1, time: 0.0 };
        let meshes = [ParticleMesh { corners: vec![([1.0, 0.0, 0.0], [1.0, 0.0]), ([0.0, 1.0, 0.0], [0.0, 1.0]), ([0.0, 0.0, -3.0], [0.0, 0.0])], normals: vec![[0.0, 0.0, 1.0]; 3] }];
        let pieces = triangles(&frame, &meshes, [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [0.0, -500.0, -50.0]);
        assert!(pieces.vertices.is_empty());
        assert_eq!((pieces.instances.len(), pieces.runs[0].count, pieces.runs[0].model), (INSTANCE, 1, Some(0)));
        let i = &pieces.instances;
        let place = |p: [f32; 3]| -> [f32; 3] { std::array::from_fn(|k| i[7 + k] + p[0] * i[10 + k] + p[1] * i[13 + k] + p[2] * i[16 + k]) };
        let corners: Vec<[f32; 3]> = meshes[0].corners.iter().map(|(p, _)| place(*p)).collect();
        assert_eq!(corners, vec![[12.0, 0.0, -50.0], [10.0, 2.0, -50.0], [10.0, 0.0, -56.0]]);
        assert_eq!(&i[..7], &[1.0, 1.0, 1.0, 1.0, 1.0, 0.5, -1.0]);
    }

    #[test]
    fn a_random_turn_keeps_lengths_and_handedness() {
        let mut dice = Dice::new(&[42]);
        for _ in 0..20 {
            let r = dice.turning();
            for row in r {
                assert!((dot(row, row) - 1.0).abs() < 1e-4);
            }
            assert!((dot(cross(r[0], r[1]), r[2]) - 1.0).abs() < 1e-4);
        }
    }

    #[test]
    fn a_steady_rate_gives_that_many_births_a_second() {
        let e = emitter(Count::Rate(Curve::constant(20.0)), true);
        let mut out = Vec::new();
        for (k, begin) in cycles(&e, 0.0, None, 3.0, 5.0) {
            births(&e, 1, k, begin, 3.0, 5.0, &mut out);
        }
        assert!((39..=41).contains(&out.len()), "{} births", out.len());
        assert!(out.iter().all(|(t, _, _)| (3.0..=5.0).contains(t)));
    }

    #[test]
    fn a_burst_comes_at_the_start_of_each_cycle() {
        let e = emitter(Count::PerCycle { min: 4.0, max: 4.0, burst: 1.0 }, true);
        let mut out = Vec::new();
        for (k, begin) in cycles(&e, 0.0, Some(2.5), 0.0, 10.0) {
            births(&e, 1, k, begin, 0.0, 10.0, &mut out);
        }
        let mut times: Vec<f64> = out.iter().map(|(t, _, _)| *t).collect();
        times.dedup();
        assert_eq!(times, vec![0.0, 1.0, 2.0]);
        assert_eq!(out.len(), 12);
    }

    #[test]
    fn drag_brings_a_particle_to_the_wind_and_gravity_pulls_down() {
        let mut e = emitter(Count::Rate(Curve::constant(1.0)), true);
        e.drag = 4.0;
        e.wind = [100.0, 0.0, 0.0];
        let (_, v) = flight(&e, [0.0, 0.0, -500.0], 5.0);
        assert!((v[0] - 100.0).abs() < 1.0 && v[2].abs() < 1.0);
        e.drag = 0.0;
        e.wind = [0.0; 3];
        e.accel = [0.0, 0.0, 981.0];
        let (moved, _) = flight(&e, [0.0; 3], 1.0);
        assert!((moved[2] - 490.5).abs() < 0.1);
    }

    #[test]
    fn an_event_runs_in_this_lap_and_the_last() {
        let clock = Clock { clip: Some(0), length: 2.0, looping: true, now: 5.0 };
        let when = When::During { clip: "attack".to_string(), start: 0.5, end: Some(1.0) };
        assert_eq!(windows(&when, 1.0, false, &clock, Some("Attack")), vec![(2.5, Some(3.0)), (4.5, Some(5.0))]);
        assert!(windows(&when, 1.0, false, &clock, Some("idle")).is_empty());
    }
}
