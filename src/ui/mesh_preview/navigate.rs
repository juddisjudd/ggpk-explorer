//! Moving the camera the way Blender does, from the mouse, the number keys and a gizmo in the corner.

use super::{dot, look, Camera, MeshPreviewState};
use eframe::egui::{self, Color32, Pos2, Rect, Response, Sense, Stroke, Vec2};
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, FRAC_PI_6, PI};

const ZOOM: std::ops::RangeInclusive<f32> = 0.01..=60.0;
const STEP: f32 = PI / 12.0;

/// Where the camera stands: its turn about the up axis, its tilt down, how far back it is against the framed distance, the point it turns about, from the middle of the model in model radii, and its vertical field of view.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Pose {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    pub focus: [f32; 3],
    pub fov: f32,
}

impl Default for Pose {
    fn default() -> Self {
        Self { yaw: 0.6, pitch: 0.45, zoom: 1.0, focus: [0.0; 3], fov: FRAC_PI_4 }
    }
}

/// The game's camera as its client builds it: where the eye stands from the point it looks at before an area's `z_rotation` turns it, and its vertical field of view.
const GAME_EYE: [f32; 3] = [-1000.0, -1000.0, -1610.75];
const GAME_FOV: f32 = FRAC_PI_6;

/// The pose of the game's camera looking at `target`, its eye turned `turn` about the up axis as an area's `z_rotation` turns it.
pub(super) fn game_view(target: [f32; 3], turn: f32, frame: &Frame) -> Pose {
    let (s, c) = turn.sin_cos();
    let eye = [GAME_EYE[0] * c - GAME_EYE[1] * s, GAME_EYE[0] * s + GAME_EYE[1] * c, GAME_EYE[2]];
    let distance = dot(eye, eye).sqrt();
    let fwd = eye.map(|v| -v / distance);
    Pose { yaw: (-fwd[0]).atan2(fwd[1]), pitch: fwd[2].asin(), zoom: distance / frame.distance, focus: std::array::from_fn(|k| (target[k] - frame.centre[k]) / frame.radius), fov: GAME_FOV }
}

/// What the camera frames: the model's middle and size, how far back zoom 1 stands, and which way is up.
pub struct Frame {
    pub centre: [f32; 3],
    pub radius: f32,
    pub distance: f32,
    pub z_up: bool,
}

impl Frame {
    pub fn target(&self, pose: &Pose) -> [f32; 3] {
        std::array::from_fn(|k| self.centre[k] + pose.focus[k] * self.radius)
    }

    pub fn camera(&self, pose: &Pose, rect: Rect) -> Camera {
        Camera::orbit(pose, self.z_up, self.target(pose), self.distance * pose.zoom, rect)
    }
}

/// The views the number keys and the gizmo's balls give: name, key, yaw and pitch. With -Z up, +X lies on the right of the front view, as the game draws it, so the right view looks from +X.
const VIEWS: [(&str, &str, f32, f32); 6] = [
    ("Front", "1", 0.0, 0.0),
    ("Back", "Ctrl 1", PI, 0.0),
    ("Right", "3", FRAC_PI_2, 0.0),
    ("Left", "Ctrl 3", -FRAC_PI_2, 0.0),
    ("Top", "7", 0.0, FRAC_PI_2),
    ("Bottom", "Ctrl 7", 0.0, -FRAC_PI_2),
];

const RING: f32 = 40.0;
const REACH: f32 = 29.0;
const BALL: f32 = 9.0;
const BUTTON: f32 = 13.0;
const AXIS_COLOURS: [Color32; 3] = [Color32::from_rgb(239, 68, 68), Color32::from_rgb(74, 222, 128), Color32::from_rgb(96, 165, 250)];

struct Ball {
    at: Pos2,
    axis: usize,
    positive: bool,
    /// Above zero when it points away from the viewer.
    depth: f32,
    view: usize,
}

/// The gizmo in the viewport's top right: a ball for each end of each axis, then zoom, pan and frame buttons below it.
pub struct Gizmo {
    middle: Pos2,
    /// Farthest first, the order they are drawn in.
    balls: Vec<Ball>,
    buttons: [Pos2; 3],
    hovered_ball: Option<usize>,
    ring_hot: bool,
    hot_button: Option<usize>,
}

impl Gizmo {
    fn lay_out(rect: Rect, cam: &Camera, z_up: bool) -> Self {
        let middle = Pos2::new(rect.right() - 14.0 - RING, rect.top() + 14.0 + RING);
        let mut balls: Vec<Ball> = (0..6)
            .map(|i| {
                let (axis, positive) = (i / 2, i % 2 == 0);
                let mut v = [0.0; 3];
                v[axis] = if positive { 1.0 } else { -1.0 };
                // The ball for an axis is the view from that end, looking back along it.
                let view = (0..VIEWS.len()).find(|&k| dot(look(VIEWS[k].2, VIEWS[k].3, z_up), v) < -0.99).unwrap_or(0);
                Ball { at: middle + Vec2::new(dot(v, cam.right), -dot(v, cam.up)) * REACH, axis, positive, depth: dot(v, cam.fwd), view }
            })
            .collect();
        balls.sort_by(|a, b| b.depth.total_cmp(&a.depth));
        let buttons = std::array::from_fn(|i| Pos2::new(middle.x, middle.y + RING + 10.0 + BUTTON + i as f32 * (BUTTON * 2.0 + 6.0)));
        Self { middle, balls, buttons, hovered_ball: None, ring_hot: false, hot_button: None }
    }

    fn ring_rect(&self) -> Rect {
        Rect::from_center_size(self.middle, Vec2::splat(RING * 2.0))
    }

    fn button_rect(&self, i: usize) -> Rect {
        Rect::from_center_size(self.buttons[i], Vec2::splat(BUTTON * 2.0))
    }

    /// The nearest ball under a point.
    fn ball_at(&self, p: Pos2) -> Option<usize> {
        (0..self.balls.len()).rev().find(|&i| self.balls[i].at.distance(p) <= BALL + 2.0)
    }

    pub fn draw(&self, painter: &egui::Painter, dark: bool) {
        let faint = |alpha: u8| if dark { Color32::from_white_alpha(alpha) } else { Color32::from_black_alpha(alpha) };
        if self.ring_hot {
            painter.circle_filled(self.middle, RING, faint(14));
        }
        for (i, ball) in self.balls.iter().enumerate() {
            let colour = AXIS_COLOURS[ball.axis];
            let hovered = self.hovered_ball == Some(i);
            if ball.positive {
                painter.line_segment([self.middle, ball.at], Stroke::new(2.0_f32, colour));
                painter.circle_filled(ball.at, BALL, colour);
                painter.text(ball.at, egui::Align2::CENTER_CENTER, ["X", "Y", "Z"][ball.axis], egui::FontId::proportional(11.0), Color32::from_rgb(18, 18, 22));
            } else {
                painter.circle_filled(ball.at, BALL - 1.5, colour.gamma_multiply(0.3));
                painter.circle_stroke(ball.at, BALL - 1.5, Stroke::new(1.2_f32, colour.gamma_multiply(0.85)));
                if hovered {
                    painter.text(ball.at, egui::Align2::CENTER_CENTER, ["-X", "-Y", "-Z"][ball.axis], egui::FontId::proportional(10.0), colour);
                }
            }
            if hovered {
                painter.circle_stroke(ball.at, BALL + 1.5, Stroke::new(1.5_f32, if dark { Color32::WHITE } else { Color32::BLACK }));
            }
        }
        let ink = if dark { Color32::from_gray(205) } else { Color32::from_gray(60) };
        let pen = Stroke::new(1.4_f32, ink);
        for (i, &c) in self.buttons.iter().enumerate() {
            painter.circle_filled(c, BUTTON, faint(if self.hot_button == Some(i) { 34 } else { 16 }));
            match i {
                0 => {
                    painter.circle_stroke(c + Vec2::new(-1.5, -1.5), 4.5, pen);
                    painter.line_segment([c + Vec2::new(1.8, 1.8), c + Vec2::new(5.5, 5.5)], Stroke::new(2.0_f32, ink));
                }
                1 => {
                    for d in [Vec2::X, -Vec2::X, Vec2::Y, -Vec2::Y] {
                        let tip = c + d * 6.5;
                        let side = Vec2::new(-d.y, d.x) * 2.5;
                        painter.line_segment([c, tip], pen);
                        painter.line_segment([tip, tip - d * 2.5 + side], pen);
                        painter.line_segment([tip, tip - d * 2.5 - side], pen);
                    }
                }
                _ => {
                    for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                        let corner = c + Vec2::new(dx, dy) * 5.5;
                        painter.line_segment([corner, corner - Vec2::new(dx * 3.5, 0.0)], pen);
                        painter.line_segment([corner, corner - Vec2::new(0.0, dy * 3.5)], pen);
                    }
                }
            }
        }
    }
}

/// The turn from one angle to another the short way round.
fn wrap(angle: f32) -> f32 {
    (angle + PI).rem_euclid(2.0 * PI) - PI
}

impl Pose {
    fn turn(&mut self, yaw: f32, pitch: f32) {
        self.yaw += yaw;
        self.pitch = (self.pitch + pitch).clamp(-FRAC_PI_2, FRAC_PI_2);
    }

    fn orbit(&mut self, d: Vec2) {
        self.turn(d.x * 0.01, d.y * 0.01);
    }

    /// Moves the turning point so the scene follows the pointer.
    fn pan(&mut self, d: Vec2, cam: &Camera, frame: &Frame) {
        let scale = frame.distance * self.zoom / cam.focal / frame.radius;
        for k in 0..3 {
            self.focus[k] += (cam.up[k] * d.y - cam.right[k] * d.x) * scale;
        }
    }

    /// Zooms by `factor`, keeping what lies under `at` on the turning point's plane where it is.
    fn zoom_at(&mut self, factor: f32, at: Pos2, cam: &Camera, frame: &Frame) {
        let zoom = (self.zoom * factor).clamp(*ZOOM.start(), *ZOOM.end());
        let shift = frame.distance * (self.zoom - zoom) / cam.focal / frame.radius;
        let off = at - cam.center;
        for k in 0..3 {
            self.focus[k] += (cam.right[k] * off.x - cam.up[k] * off.y) * shift;
        }
        self.zoom = zoom;
    }

    /// One step of the glide toward `goal`, true once there.
    fn glide(&mut self, goal: &Pose, dt: f32) -> bool {
        let t = 1.0 - (-dt * 16.0).exp();
        let (yaw, pitch, zoom, fov) = (wrap(goal.yaw - self.yaw), goal.pitch - self.pitch, (goal.zoom / self.zoom).ln(), goal.fov - self.fov);
        let focus: [f32; 3] = std::array::from_fn(|k| goal.focus[k] - self.focus[k]);
        if yaw.abs().max(pitch.abs()).max(zoom.abs()).max(fov.abs()).max(focus.iter().fold(0.0, |m, f| m.max(f.abs()))) < 1e-3 {
            *self = Pose { yaw: self.yaw + yaw, ..*goal };
            return true;
        }
        self.yaw += yaw * t;
        self.pitch += pitch * t;
        self.zoom *= (zoom * t).exp();
        self.fov += fov * t;
        for k in 0..3 {
            self.focus[k] += focus[k] * t;
        }
        false
    }
}

/// Turns, moves and zooms the camera from the viewport's mouse, the keys and the gizmo, and glides toward any view asked for; returns the gizmo to draw over the picture.
/// `game_turn` is the area's turn of the game's camera, where the game view is offered.
pub(super) fn steer(ui: &mut egui::Ui, viewport: &Response, rect: Rect, frame: &Frame, state: &mut MeshPreviewState, game_turn: Option<f32>, allow_primary_drag: bool, pick: impl FnOnce([f32; 3], [f32; 3]) -> Option<[f32; 3]>) -> Gizmo {
    let cam = frame.camera(&state.pose, rect);
    let mut gizmo = Gizmo::lay_out(rect, &cam, frame.z_up);
    // Placed after the viewport, the gizmo takes the pointer wherever it lies over it.
    let ring = ui.interact(gizmo.ring_rect(), viewport.id.with("orbit"), Sense::click_and_drag());
    let buttons: [Response; 3] = std::array::from_fn(|i| ui.interact(gizmo.button_rect(i), viewport.id.with(("button", i)), if i == 2 { Sense::click() } else { Sense::drag() }));
    gizmo.hovered_ball = ring.hover_pos().and_then(|p| gizmo.ball_at(p));
    gizmo.ring_hot = ring.hovered() || ring.dragged();
    gizmo.hot_button = buttons.iter().position(|b| b.hovered() || b.dragged());
    let ring = match gizmo.hovered_ball {
        Some(i) => {
            let (name, key, ..) = VIEWS[gizmo.balls[i].view];
            ring.on_hover_text(format!("{} ({})", name, key))
        }
        None => ring.on_hover_text("Drag to orbit; double-click the model to turn around that point"),
    };
    let [zoom, pan, fit] = buttons;
    let (zoom, pan, fit) = (zoom.on_hover_text("Drag to zoom (wheel, Ctrl+middle-drag)"), pan.on_hover_text("Drag to pan (right-drag, Shift+middle-drag)"), fit.on_hover_text("Frame the model (Home)"));
    let framed = |base: Pose| Pose { zoom: 1.0, focus: [0.0; 3], fov: Pose::default().fov, ..base };

    let (shift, ctrl, dt) = ui.input(|i| (i.modifiers.shift, i.modifiers.ctrl || i.modifiers.command, i.stable_dt.min(0.1)));
    let before = state.pose;
    let pose = &mut state.pose;
    if allow_primary_drag && viewport.dragged_by(egui::PointerButton::Primary) {
        let d = viewport.drag_delta();
        if shift && state.lit {
            state.light = [state.light[0] + d.x * 0.01, (state.light[1] + d.y * 0.01).clamp(0.1, 1.5)];
        } else {
            pose.orbit(d);
        }
    }
    if viewport.dragged_by(egui::PointerButton::Middle) {
        let d = viewport.drag_delta();
        match (shift, ctrl) {
            (true, _) => pose.pan(d, &cam, frame),
            (false, true) => pose.zoom = (pose.zoom * (d.y * 0.005).exp()).clamp(*ZOOM.start(), *ZOOM.end()),
            _ => pose.orbit(d),
        }
    }
    if viewport.dragged_by(egui::PointerButton::Secondary) {
        pose.pan(viewport.drag_delta(), &cam, frame);
    }
    if ring.dragged() {
        pose.orbit(ring.drag_delta());
    }
    if zoom.dragged() {
        pose.zoom = (pose.zoom * (zoom.drag_delta().y * 0.005).exp()).clamp(*ZOOM.start(), *ZOOM.end());
    }
    if pan.dragged() {
        pose.pan(pan.drag_delta(), &cam, frame);
    }
    if let (true, Some(at)) = (viewport.hovered(), viewport.hover_pos()) {
        let (scroll, pinch) = ui.input(|i| (i.raw_scroll_delta.y, i.zoom_delta()));
        // Ctrl and the wheel come through as a pinch, so the wheel counts only without one.
        let factor = if pinch != 1.0 { 1.0 / pinch } else { (-scroll * 0.0015).exp() };
        if factor != 1.0 {
            pose.zoom_at(factor, at, &cam, frame);
        }
    }
    let moved = *pose != before;

    let base = state.goal.unwrap_or(*pose);
    let mut asked: Option<Pose> = None;
    if ring.clicked() {
        if let Some(i) = gizmo.hovered_ball {
            let (.., yaw, pitch) = VIEWS[gizmo.balls[i].view];
            asked = Some(Pose { yaw, pitch, ..base });
        }
    }
    if fit.clicked() {
        asked = Some(framed(base));
    }
    let mut game_at = std::mem::take(&mut state.game_view).then_some(cam.center);
    let turn_at = viewport.double_clicked().then(|| viewport.interact_pointer_pos()).flatten();
    let over = viewport.hovered() || ring.hovered() || zoom.hovered() || pan.hovered() || fit.hovered();
    if over && !ui.ctx().wants_keyboard_input() {
        use egui::Key;
        let pressed = |key: Key| ui.input(|i| i.key_pressed(key));
        let view = |k: usize| Some(Pose { yaw: VIEWS[k].2, pitch: VIEWS[k].3, ..base });
        let side = usize::from(ctrl);
        if pressed(Key::Num1) {
            asked = view(side);
        }
        if pressed(Key::Num3) {
            let lr = if frame.z_up { side } else { 1 - side };
            asked = view(2 + lr);
        }
        if pressed(Key::Num7) {
            asked = view(4 + side);
        }
        if pressed(Key::Num9) {
            asked = Some(Pose { yaw: base.yaw + PI, pitch: -base.pitch, ..base });
        }
        for (key, d) in [(Key::Num4, Vec2::new(-1.0, 0.0)), (Key::Num6, Vec2::new(1.0, 0.0)), (Key::Num8, Vec2::new(0.0, -1.0)), (Key::Num2, Vec2::new(0.0, 1.0))] {
            if pressed(key) {
                let mut next = base;
                if ctrl {
                    next.pan(d * rect.height() * 0.1, &cam, frame);
                } else {
                    next.turn(d.x * STEP, d.y * STEP);
                }
                asked = Some(next);
            }
        }
        for (key, factor) in [(Key::Plus, 1.0 / 1.25), (Key::Equals, 1.0 / 1.25), (Key::Minus, 1.25)] {
            if pressed(key) {
                asked = Some(Pose { zoom: (base.zoom * factor).clamp(*ZOOM.start(), *ZOOM.end()), ..base });
            }
        }
        if pressed(Key::Home) || pressed(Key::Period) {
            asked = Some(framed(base));
        }
        if pressed(Key::G) {
            game_at = viewport.hover_pos();
        }
    }
    let ray = |at: Pos2| {
        let off = at - cam.center;
        super::norm(std::array::from_fn(|k| cam.fwd[k] * cam.focal + cam.right[k] * off.x - cam.up[k] * off.y))
    };
    match (game_turn.zip(game_at), turn_at) {
        (Some((turn, at)), _) => {
            let target = pick(cam.eye, ray(at)).unwrap_or_else(|| frame.target(&base));
            asked = Some(game_view(target, turn, frame));
        }
        (None, Some(at)) => {
            if let Some(hit) = pick(cam.eye, ray(at)) {
                asked = Some(Pose { focus: std::array::from_fn(|k| (hit[k] - frame.centre[k]) / frame.radius), ..base });
            }
        }
        (None, None) => {}
    }

    if let Some(goal) = asked {
        state.goal = Some(goal);
    } else if moved {
        state.goal = None;
    }
    if let Some(goal) = state.goal {
        if state.pose.glide(&goal, dt) {
            state.goal = None;
        } else {
            ui.ctx().request_repaint();
        }
    }
    gizmo
}

/// The nearest point where the ray from `eye` along `dir` meets one of `triangles`, from either side.
pub(super) fn pick(positions: &[[f32; 3]], indices: &[u32], triangles: impl IntoIterator<Item = usize>, eye: [f32; 3], dir: [f32; 3]) -> Option<[f32; 3]> {
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let mut nearest = f32::INFINITY;
    for tri in triangles {
        let Some(corners) = indices.get(tri * 3..tri * 3 + 3) else { break };
        let (Some(&a), Some(&b), Some(&c)) = (positions.get(corners[0] as usize), positions.get(corners[1] as usize), positions.get(corners[2] as usize)) else { continue };
        let (e1, e2) = (sub(b, a), sub(c, a));
        let p = super::cross(dir, e2);
        let det = dot(e1, p);
        if det.abs() < 1e-12 {
            continue;
        }
        let s = sub(eye, a);
        let u = dot(s, p) / det;
        let q = super::cross(s, e1);
        let v = dot(dir, q) / det;
        let t = dot(e2, q) / det;
        if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && t > 0.0 && t < nearest {
            nearest = t;
        }
    }
    nearest.is_finite().then(|| std::array::from_fn(|k| eye[k] + dir[k] * nearest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Frame {
        Frame { centre: [0.0, 0.0, -50.0], radius: 50.0, distance: 130.0, z_up: true }
    }

    fn rect() -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))
    }

    #[test]
    fn zooming_at_the_pointer_keeps_what_is_under_it() {
        let (frame, rect) = (frame(), rect());
        let mut pose = Pose::default();
        let cam = frame.camera(&pose, rect);
        let at = Pos2::new(600.0, 200.0);
        let reach = frame.distance * pose.zoom / cam.focal;
        let target = frame.target(&pose);
        let under: [f32; 3] = std::array::from_fn(|k| target[k] + (cam.right[k] * (at.x - cam.center.x) - cam.up[k] * (at.y - cam.center.y)) * reach);
        pose.zoom_at(0.5, at, &cam, &frame);
        let (screen, _) = frame.camera(&pose, rect).project(under).unwrap();
        assert!(screen.distance(at) < 0.01, "{:?} moved to {:?}", at, screen);
        assert_eq!(pose.zoom, 0.5);
    }

    #[test]
    fn panning_moves_the_scene_with_the_pointer() {
        let (frame, rect) = (frame(), rect());
        let mut pose = Pose::default();
        let cam = frame.camera(&pose, rect);
        let target = frame.target(&pose);
        let (before, _) = cam.project(target).unwrap();
        pose.pan(Vec2::new(40.0, -25.0), &cam, &frame);
        let (after, _) = frame.camera(&pose, rect).project(target).unwrap();
        assert!((after - before - Vec2::new(40.0, -25.0)).length() < 0.01, "{:?} then {:?}", before, after);
    }

    #[test]
    fn each_ball_is_the_view_from_its_end_of_the_axis() {
        let gizmo = Gizmo::lay_out(rect(), &frame().camera(&Pose::default(), rect()), true);
        let view_of = |axis: usize, positive: bool| VIEWS[gizmo.balls.iter().find(|b| b.axis == axis && b.positive == positive).unwrap().view].0;
        // The game's up is -Z, so the top view looks from -Z, the front from -Y, and +X is on the front view's right.
        assert_eq!([view_of(2, false), view_of(2, true), view_of(1, false), view_of(0, true)], ["Top", "Bottom", "Front", "Right"]);
    }

    #[test]
    fn the_right_view_looks_from_the_right_of_the_front_view() {
        let (frame, rect) = (frame(), rect());
        let view = |k: usize| frame.camera(&Pose { yaw: VIEWS[k].2, pitch: VIEWS[k].3, ..Pose::default() }, rect);
        let front = view(0);
        let side = |k: usize| dot(std::array::from_fn(|i| view(k).eye[i] - frame.centre[i]), front.right);
        assert!(side(2) > 0.0 && side(3) < 0.0, "right {} left {}", side(2), side(3));
    }

    #[test]
    fn a_glide_takes_the_short_way_round_and_arrives() {
        let mut pose = Pose { yaw: 3.0, ..Pose::default() };
        let goal = Pose { yaw: -3.0, pitch: FRAC_PI_2, zoom: 2.0, focus: [0.1, 0.0, 0.0], fov: 0.5 };
        let first = {
            let mut p = pose;
            p.glide(&goal, 1.0 / 60.0);
            p.yaw
        };
        assert!(first > 3.0, "it should turn up through pi, not back through zero: {}", first);
        let frames = (0..200).take_while(|_| !pose.glide(&goal, 1.0 / 60.0)).count();
        assert!(frames < 60, "{} frames", frames);
        assert!((wrap(pose.yaw - goal.yaw)).abs() < 1e-5 && pose.pitch == goal.pitch && pose.zoom == goal.zoom && pose.fov == goal.fov);
    }

    #[test]
    fn the_game_view_stands_and_looks_as_the_clients_camera_does() {
        let (frame, rect) = (frame(), rect());
        let target = [120.0, -40.0, -5.0];
        let close = |a: [f32; 3], b: [f32; 3], within: f32| (0..3).all(|k| (a[k] - b[k]).abs() < within);
        // The client's look-at, run on its own code, gives these axes for the eye at (-1000, -1000, -1610.75) from the point.
        let cam = frame.camera(&game_view(target, 0.0, &frame), rect);
        assert!(close(cam.right, [std::f32::consts::FRAC_1_SQRT_2, -std::f32::consts::FRAC_1_SQRT_2, 0.0], 1e-3) && close(cam.up, [0.5314, 0.5314, -0.6598], 1e-3) && close(cam.fwd, [0.4665, 0.4665, 0.7515], 1e-3), "{:?} {:?} {:?}", cam.right, cam.up, cam.fwd);
        assert!((cam.focal - 300.0 / 15_f32.to_radians().tan()).abs() < 0.01);
        // Its `z_rotation` turns the eye's offset by 0.5 to here.
        let cam = frame.camera(&game_view(target, 0.5, &frame), rect);
        let eye = [target[0] - 398.157, target[1] - 1357.008, target[2] - 1610.75];
        assert!(close(cam.eye, eye, 0.05), "{:?} against {:?}", cam.eye, eye);
    }

    #[test]
    fn picking_finds_the_nearest_triangle_on_the_ray() {
        let positions = [[-1.0, -1.0, 5.0], [1.0, -1.0, 5.0], [0.0, 1.0, 5.0], [-1.0, -1.0, 2.0], [1.0, -1.0, 2.0], [0.0, 1.0, 2.0]];
        let hit = pick(&positions, &[0, 1, 2, 3, 4, 5], 0..2, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
        assert!((hit[2] - 2.0).abs() < 1e-6);
        assert!(pick(&positions, &[0, 1, 2], 0..1, [5.0, 5.0, 0.0], [0.0, 0.0, 1.0]).is_none());
    }
}
