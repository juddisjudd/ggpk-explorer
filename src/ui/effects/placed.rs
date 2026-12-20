//! The effects of objects standing in a level: each object's particles and trails worked out once a frame and copied to every spot it stands at, and the shapes whose materials draw as effects, held still.

use super::look::Look;
use super::sim::{self, Batch, Clock, Frame, Light, Poses, RibbonPoint, Sprite};
use super::spec::Face;
use super::{Effects, ParticleMesh};
use crate::parsers::model::pose::Skeleton;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Where a copy of an object stands: its turn and size, rows first, then where its origin is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub linear: [[f32; 3]; 3],
    pub at: [f32; 3],
}

impl Spot {
    pub(crate) fn point(&self, p: [f32; 3]) -> [f32; 3] {
        let [x, y, z] = self.turn(p);
        [x + self.at[0], y + self.at[1], z + self.at[2]]
    }

    fn turn(&self, v: [f32; 3]) -> [f32; 3] {
        self.linear.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
    }

    /// How much the spot sizes what stands there.
    pub(crate) fn size(&self) -> f32 {
        let column = |c: usize| (0..3).map(|r| self.linear[r][c] * self.linear[r][c]).sum::<f32>().sqrt();
        (column(0) * column(1) * column(2)).cbrt()
    }

    /// A particle of the object as it is seen at this spot; its model, if any, is `meshes` further on in the shared list.
    fn sprite(&self, s: &Sprite, meshes: usize) -> Sprite {
        let size = self.size();
        let mut out = Sprite { centre: self.point(s.centre), motion: self.turn(s.motion), half: s.half.map(|h| h * size), ..*s };
        let yaw = self.linear[1][0].atan2(self.linear[0][0]);
        match (s.mesh, s.face) {
            // A model lying on the ground keeps its axes in the object's frame, so they go to the world here and the card's own turn is spent.
            (Some((m, turned)), Face::Ground) => {
                let (c, sn) = (s.roll.cos(), s.roll.sin());
                let basis = [[c, sn, 0.0], [-sn, c, 0.0], [0.0, 0.0, 1.0]];
                let axis = |i: usize| self.turn((0..3).fold([0.0; 3], |sum, j| std::array::from_fn(|k| sum[k] + basis[j][k] * turned[i][j])));
                out.mesh = Some((m + meshes, [axis(0), axis(1), axis(2)]));
                out.roll = 0.0;
            }
            (Some((m, turned)), _) => out.mesh = Some((m + meshes, turned.map(|row| row.map(|v| v * size)))),
            (None, Face::Ground) => out.roll = s.roll + yaw,
            (None, _) => {}
        }
        out
    }

    fn ribbon_point(&self, p: &RibbonPoint) -> RibbonPoint {
        RibbonPoint { a: self.point(p.a), b: self.point(p.b), half: p.half * self.size(), ..*p }
    }
}

/// An object that plays effects, with every spot it stands at.
pub struct Player {
    pub effects: Effects,
    pub skeleton: Arc<Skeleton>,
    /// The clip it plays, which its effects may be tied to.
    pub clip: Option<usize>,
    /// Whether the clip is held at its end, so the effects it starts in its course have played.
    pub hold: bool,
    /// Whether the clip starts again when it ends, as its animation metadata marks it.
    pub looping: bool,
    pub spots: Vec<Spot>,
    /// How far into its clip each spot's copy started, one per spot; empty when every copy starts it together.
    pub starts: Vec<f64>,
}

/// One model drawn in an effect's look at every spot of the object it belongs to.
pub struct Still {
    pub look: Look,
    pub mesh: ParticleMesh,
    pub spots: Vec<Spot>,
}

/// A player's spots, by how far into its clip their copies started.
type Starts = Vec<(f64, Vec<Spot>)>;

/// Every effect of a level's objects, with the looks and models they are drawn in.
#[derive(Default)]
pub struct Placed {
    pub looks: Vec<Look>,
    pub meshes: Arc<[ParticleMesh]>,
    still: Vec<Batch>,
    /// Each player, with where its looks and its models start in the shared lists, and its spots by the moment their clip started.
    players: Vec<(Player, usize, usize, Starts)>,
    /// Each player's poses, one set for each moment its copies started at.
    poses: Mutex<Vec<Vec<Poses>>>,
}

impl Placed {
    pub fn new(players: Vec<Player>, still: Vec<Still>) -> Self {
        let (mut looks, mut meshes) = (Vec::new(), Vec::new());
        let mut joined = Vec::new();
        for player in players {
            let firsts = (looks.len(), meshes.len());
            looks.extend(player.effects.looks.iter().cloned());
            meshes.extend(player.effects.meshes.iter().cloned());
            let mut groups: Starts = Vec::new();
            for (i, spot) in player.spots.iter().enumerate() {
                let start = player.starts.get(i).copied().unwrap_or(0.0);
                match groups.iter_mut().find(|(s, _)| s.to_bits() == start.to_bits()) {
                    Some((_, spots)) => spots.push(*spot),
                    None => groups.push((start, vec![*spot])),
                }
            }
            joined.push((player, firsts.0, firsts.1, groups));
        }
        let mut batches = Vec::new();
        for Still { look, mesh, spots } in still.into_iter().filter(|s| s.look.left_out.is_none()) {
            let (blend, at) = (look.blend, meshes.len());
            // With no turn of its own, a model lying on the ground takes each axis from the spot's columns.
            let sprites = spots.iter().enumerate().map(|(i, s)| Sprite { centre: s.at, half: [1.0; 2], roll: 0.0, motion: [0.0; 3], colour: [1.0; 4], fade: 1.0, seed: (i as f32 * 0.618_034).fract(), cell: -1.0, face: Face::Ground, mesh: Some((at, transpose(&s.linear))) }).collect();
            batches.push(Batch { look: looks.len(), blend, cells: [1.0, 1.0], light: Light::Facing, sprites, ribbons: Vec::new() });
            looks.push(look);
            meshes.push(mesh);
        }
        let poses = Mutex::new(joined.iter().map(|(.., groups)| groups.iter().map(|_| Poses::default()).collect()).collect());
        Placed { looks, meshes: meshes.into(), still: batches, players: joined, poses }
    }

    pub fn is_empty(&self) -> bool {
        self.still.is_empty() && self.players.is_empty()
    }

    /// Every particle and trail alive `now` seconds in, at every spot, and the still models.
    pub fn frame(&self, now: f64) -> Frame {
        let mut frame = Frame { batches: self.still.clone(), particles: self.still.iter().map(|b| b.sprites.len()).sum(), time: now as f32 };
        let mut index: HashMap<(usize, u8, u32, u32, u8), usize> = HashMap::new();
        let mut poses = self.poses.lock().unwrap_or_else(|e| e.into_inner());
        for ((player, looks, meshes, groups), poses) in self.players.iter().zip(poses.iter_mut()) {
            let length = player.clip.and_then(|c| player.skeleton.clips.get(c)).map_or(0.0, |c| c.seconds());
            for ((start, spots), poses) in groups.iter().zip(poses.iter_mut()) {
                let clock = if player.hold { Clock { clip: player.clip, length, looping: false, now: now + length as f64 } } else { Clock { clip: player.clip, length, looping: player.looping, now: now + start } };
                let own = sim::frame(&player.effects, &player.skeleton, &clock, poses);
                frame.particles += own.particles * spots.len();
                for batch in &own.batches {
                    let look = batch.look + looks;
                    let key = (look, batch.blend as u8, batch.cells[0].to_bits(), batch.cells[1].to_bits(), batch.light as u8);
                    let at = *index.entry(key).or_insert_with(|| {
                        frame.batches.push(Batch { look, blend: batch.blend, cells: batch.cells, light: batch.light, sprites: Vec::new(), ribbons: Vec::new() });
                        frame.batches.len() - 1
                    });
                    let target = &mut frame.batches[at];
                    for spot in spots {
                        target.sprites.extend(batch.sprites.iter().map(|s| spot.sprite(s, *meshes)));
                        target.ribbons.extend(batch.ribbons.iter().map(|r| r.iter().map(|p| spot.ribbon_point(p)).collect()));
                    }
                }
            }
        }
        frame
    }
}

fn transpose(m: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    std::array::from_fn(|r| std::array::from_fn(|c| m[c][r]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turned_quarter() -> Spot {
        Spot { linear: [[0.0, -2.0, 0.0], [2.0, 0.0, 0.0], [0.0, 0.0, 2.0]], at: [100.0, 50.0, -10.0] }
    }

    #[test]
    fn a_particle_at_a_spot_is_moved_turned_and_sized_with_the_object() {
        let spot = turned_quarter();
        let sprite = Sprite { centre: [10.0, 0.0, -5.0], half: [3.0, 4.0], roll: 0.0, motion: [1.0, 0.0, 0.0], colour: [1.0; 4], fade: 1.0, seed: 0.5, cell: -1.0, face: Face::Ground, mesh: None };
        let placed = spot.sprite(&sprite, 0);
        assert_eq!(placed.centre, [100.0, 70.0, -20.0]);
        assert_eq!(placed.motion, [0.0, 2.0, 0.0]);
        assert_eq!(placed.half, [6.0, 8.0]);
        assert!((placed.roll - std::f32::consts::FRAC_PI_2).abs() < 1e-6, "a card lying on the ground turns with the object");
    }

    #[test]
    fn a_still_model_takes_its_axes_from_the_spot() {
        let spot = turned_quarter();
        let placed = Placed::new(Vec::new(), vec![Still { look: Look::default(), mesh: ParticleMesh { corners: Vec::new(), normals: Vec::new() }, spots: vec![spot] }]);
        let frame = placed.frame(0.0);
        let sprite = frame.batches[0].sprites[0];
        let (_, axes) = sprite.mesh.unwrap();
        let x_axis = axes[0];
        assert_eq!(x_axis, [0.0, 2.0, 0.0], "the model's x runs where the spot turns x");
        assert_eq!(sprite.centre, spot.at);
    }

    #[test]
    fn a_model_lying_on_the_ground_turns_with_the_object() {
        let spot = turned_quarter();
        let unturned = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let sprite = Sprite { centre: [0.0; 3], half: [1.0; 2], roll: 0.0, motion: [0.0; 3], colour: [1.0; 4], fade: 1.0, seed: 0.5, cell: -1.0, face: Face::Ground, mesh: Some((0, unturned)) };
        let (m, axes) = spot.sprite(&sprite, 3).mesh.unwrap();
        assert_eq!(m, 3, "the model is found past the earlier objects' models");
        assert_eq!(axes[0], [0.0, 2.0, 0.0]);
        assert_eq!(axes[1], [-2.0, 0.0, 0.0]);
    }
}
