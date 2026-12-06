#![allow(dead_code)]
use crate::dat::psg::PsgFile;
use crate::skill_tree::atlas_node_db::{tree_context_for_graph_type, SkillGraphDatabase, SkillGraphNodeInfo};
use crate::skill_tree::art::{
    is_connector_sheet, poe1_atlas_backdrop_layer_path, poe1_atlas_league_backdrop, poe1_atlas_league_offset,
    FrameArt, NodeFrameKind, SkillTreeArtSet, ATLAS_START, BACKGROUND_TILE, BREACH_BACKDROP, BREACH_START,
    MAIN_CIRCLE, MAIN_CIRCLE_ACTIVE, PLUS_FRAME_ACTIVE, PLUS_FRAME_NORMAL, POE1_ATLAS_BACKDROP_LAYERS,
    POE1_ATLAS_BG_WORLD_SCALE, POE1_ATLAS_LEGACY_BG, POE1_ATLAS_LEGACY_BG_ROOT_Y_OFFSET_FRAC,
    POE1_ATLAS_LEGACY_BG_WORLD_SCALE, POE1_ATLAS_START_HEIGHT_HALF, POE1_ATLAS_WORMHOLE_ACTIVE_ICON,
    POE1_ATLAS_WORMHOLE_DEFAULT_ICON, POE1_ATLAS_WORMHOLE_FRAME_ACTIVE, POE1_ATLAS_WORMHOLE_FRAME_NORMAL,
    POE1_BASE_CLASS_ILLUSTRATIONS, POE1_BLIGHTED_ACTIVE, POE1_BLIGHTED_NORMAL, POE1_START_INACTIVE,
    POE2_ATLAS_BG_TILE, POE2_ATLAS_GENERAL_START, POE2_ATLAS_MAIN_BG_ROOT_Y_OFFSET_FRAC,
    POE2_ATLAS_MAIN_BG_WORLD_SCALE, POE2_ATLAS_SUBTREE_BG_DEFAULT_SCALE,
};
use crate::skill_tree::{poe1_atlas_kind, Poe1AtlasKind};
use crate::skill_tree::geom;
use crate::skill_tree::layout::{
    self as skill_tree_layout, TreeLayout, ASCENDANCY_PLATE_SIZE, CLASS_ILLUSTRATION_SIZE, MAIN_CIRCLE_SIZE,
};
use eframe::egui::{self, pos2, vec2, Color32, Pos2, Rect, Vec2};
use std::collections::HashMap;
use std::sync::Arc;

const SHEET_SIZE: f32 = 1436.0;
/// Rows of the straight strip inside the sheet and the world height it is drawn at.
const SHEET_LINE_ROWS: (f32, f32) = (32.0, 56.0);
const LINE_WORLD_HEIGHT: f32 = 24.0;
/// Half-width of the band sampled around an orbit ring (stroke is ~12 px).
const ARC_BAND: f32 = 12.0;

/// Frame textures are authored at one pixel per world unit (the official web
/// tree draws them that way); icons sit inside at this fraction of the frame.
const ICON_TO_FRAME: f32 = 0.69;
/// Fallback frame sizes (px) when a texture hasn't loaded yet.
const FRAME_PASSIVE: f32 = 104.0;
const FRAME_NOTABLE: f32 = 152.0;
const FRAME_KEYSTONE: f32 = 220.0;
const FRAME_JEWEL: f32 = 104.0;
const FRAME_ASC_SMALL: f32 = 160.0;
const FRAME_ASC_NOTABLE: f32 = 208.0;
const FRAME_ASC_MIDDLE: f32 = 92.0;
/// `PassiveTreeMainCircleActive` (356 px) lights up one class-start roundel.
/// It is authored for the roundel at the top of the ring — the ring segment
/// arcs over the quatrefoil, which sits 47 px below the texture centre — so it
/// is rotated by the start node's own polar angle and pushed outward to match.
/// Sizes are in centre-ring pixels (see [`skill_tree_layout::RING_PX`]).
const ACTIVE_MARKER_SIZE: f32 = 356.0 * skill_tree_layout::RING_PX;
const ACTIVE_MARKER_OFFSET: f32 = 47.0 * skill_tree_layout::RING_PX;

const DIM: Color32 = Color32::from_rgb(120, 120, 120);
const FULL: Color32 = Color32::WHITE;
/// Cluster "mastery" rows (`IsJustIcon`) are not nodes in PoE 2: the client
/// draws the group's `MasteryBackgroundGraphic` pattern behind the cluster,
/// faded until the cluster is highlighted.
const MASTERY_PATTERN_SIZE: f32 = 400.0;
const POE1_MASTERY_PATTERN_SIZE: Vec2 = vec2(774.0, 766.0);
const MASTERY_ALPHA: u8 = 120;
// Official PoE 1 world sizes (2x the zoom-0.5 sprite dimensions).
const POE1_MASTERY_ICON_SIZE: f32 = 226.0;
const POE1_ATLAS_WORMHOLE_ICON_SIZE: f32 = 172.0;
const POE1_ATLAS_WORMHOLE_FRAME_SIZE: Vec2 = vec2(290.0, 294.0);

fn poe1_icon_size(info: &SkillGraphNodeInfo) -> Vec2 {
    if info.is_wormhole {
        Vec2::splat(POE1_ATLAS_WORMHOLE_ICON_SIZE)
    } else if info.is_keystone {
        vec2(136.0, 138.0)
    } else if info.is_notable {
        Vec2::splat(98.0)
    } else {
        Vec2::splat(68.0)
    }
}

/// Fallback frame size (world units) by node type.
fn frame_size(info: &SkillGraphNodeInfo, in_ascendancy: bool) -> f32 {
    if info.is_wormhole {
        POE1_ATLAS_WORMHOLE_FRAME_SIZE.y
    } else if info.is_ascendancy_start {
        FRAME_ASC_MIDDLE
    } else if info.is_keystone {
        FRAME_KEYSTONE
    } else if info.is_jewel_socket {
        FRAME_JEWEL
    } else if info.is_notable {
        if in_ascendancy { FRAME_ASC_NOTABLE } else { FRAME_NOTABLE }
    } else if in_ascendancy {
        FRAME_ASC_SMALL
    } else {
        FRAME_PASSIVE
    }
}

fn node_frame_kind(info: &SkillGraphNodeInfo) -> NodeFrameKind {
    if info.is_ascendancy_start {
        NodeFrameKind::AscendancyStart
    } else if info.is_keystone {
        NodeFrameKind::Keystone
    } else if info.is_notable {
        NodeFrameKind::Notable
    } else if info.is_jewel_socket {
        NodeFrameKind::Jewel
    } else if info.is_multiple_choice {
        NodeFrameKind::MultipleChoice
    } else {
        NodeFrameKind::Passive
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtherAscendancies {
    Show,
    Dim,
    Hide,
}

impl OtherAscendancies {
    fn label(self) -> &'static str {
        match self {
            Self::Show => "Show all",
            Self::Dim => "Dim others",
            Self::Hide => "Hide others",
        }
    }
}

pub struct PsgViewerState {
    pub pan: egui::Vec2,
    pub zoom: f32,
    pub show_graph: bool,
    pub hovered_node: Option<u32>,
    /// Skill graph node database (name/stats/art by PassiveSkillGraphId),
    /// shared across passive/atlas/league trees, set by content_view once
    /// resolved.
    pub skill_db: Option<Arc<SkillGraphDatabase>>,
    /// `Characters` row shown in the centre and highlighted at its start.
    pub selected_class: Option<usize>,
    /// `Ascendancy` row drawn at full colour; the others follow `other_ascendancies`.
    pub selected_ascendancy: Option<usize>,
    /// The user chose "None": show the base class with no ascendancy layer.
    pub ascendancy_none: bool,
    pub selected_descendancy: Option<usize>,
    pub other_ascendancies: OtherAscendancies,
    pub spread_poe1_ascendancies: bool,
    pub center_poe2_ascendancy: bool,
    /// Set by the toolbar's export button; `content_view` picks it up,
    /// asks for a folder and runs the export.
    pub export_requested: bool,
    /// Progress/result text of the last skill tree export.
    pub export_status: Option<String>,
    camera_initialized: bool,
    layout: Option<((usize, skill_tree_layout::LayoutOptions), Arc<TreeLayout>)>,
}

impl Default for PsgViewerState {
    fn default() -> Self {
        Self {
            pan: egui::Vec2::ZERO,
            zoom: 0.2,
            show_graph: true,
            hovered_node: None,
            skill_db: None,
            selected_class: None,
            selected_ascendancy: None,
            ascendancy_none: false,
            selected_descendancy: None,
            other_ascendancies: OtherAscendancies::Dim,
            spread_poe1_ascendancies: false,
            center_poe2_ascendancy: false,
            export_requested: false,
            export_status: None,
            camera_initialized: false,
            layout: None,
        }
    }
}

impl PsgViewerState {
    fn layout_for(&mut self, psg: &PsgFile) -> Arc<TreeLayout> {
        let poe2_on_hub = !psg.is_poe1() && psg.graph_type == 0 && self.center_poe2_ascendancy;
        let opts = skill_tree_layout::LayoutOptions {
            spread_poe1_ascendancies: self.spread_poe1_ascendancies,
            poe2_ascendancy_on_hub: poe2_on_hub,
            selected_ascendancy: if poe2_on_hub && !self.ascendancy_none { self.selected_ascendancy } else { None },
        };
        let key = (self.skill_db.as_ref().map(|db| Arc::as_ptr(db) as usize).unwrap_or(0), opts);
        if let Some((k, l)) = &self.layout {
            if *k == key {
                return l.clone();
            }
        }
        let layout = Arc::new(skill_tree_layout::compute_with_options(psg, self.skill_db.as_deref(), opts));
        self.layout = Some((key, layout.clone()));
        layout
    }

    /// Default to the first playable class and its first ascendancy once the
    /// database is available.
    fn ensure_selection(&mut self) {
        let Some(db) = &self.skill_db else { return };
        if self.selected_class.map(|c| !db.playable_characters().contains(&c)).unwrap_or(true) {
            self.selected_class = db.playable_characters().first().copied();
            self.selected_ascendancy = None;
            self.ascendancy_none = false;
        }
        if let Some(c) = self.selected_class {
            let options = db.ascendancies_of(c);
            if self.selected_ascendancy.map(|a| !options.contains(&a)).unwrap_or(!self.ascendancy_none) {
                self.selected_ascendancy = options.first().copied();
            }
        }
    }
}

pub struct PsgViewer<'a> {
    pub state: &'a mut PsgViewerState,
    pub psg: &'a PsgFile,
    pub texture_cache: &'a HashMap<String, egui::TextureHandle>,
    pub texture_sizes: &'a HashMap<String, [u32; 2]>,
    /// True while the skill graph database and/or its art textures are
    /// still being fetched/decoded in the background — drives a small
    /// loading indicator so pop-in doesn't look like nothing is happening.
    pub is_loading_art: bool,
    /// Textures still queued (shown next to the spinner).
    pub art_pending: usize,
}

struct Canvas {
    rect: Rect,
    zoom: f32,
    pan: Vec2,
}

impl Canvas {
    fn to_screen(&self, p: Pos2) -> Pos2 {
        (p.to_vec2() * self.zoom + self.pan).to_pos2() + self.rect.center().to_vec2()
    }

    fn world_rect(&self, center: Pos2, size: Vec2) -> Rect {
        Rect::from_center_size(self.to_screen(center), size * self.zoom)
    }

    fn visible(&self, r: Rect) -> bool {
        self.rect.intersects(r)
    }
}

const UV_FULL: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));

fn draw_image(painter: &egui::Painter, cv: &Canvas, tex: &egui::TextureHandle, center: Pos2, size: Vec2, tint: Color32) {
    let rect = cv.world_rect(center, size);
    if cv.visible(rect) {
        painter.image(tex.id(), rect, UV_FULL, tint);
    }
}

/// Draws `tex` centred on `center` (world) rotated by `angle` (radians,
/// clockwise, 0 = as authored) — egui's image shape can't rotate, so build the quad.
fn draw_image_rotated(painter: &egui::Painter, cv: &Canvas, tex: &egui::TextureHandle, center: Pos2, size: Vec2, angle: f32, tint: Color32) {
    let rect = cv.world_rect(center, size);
    if !cv.visible(rect) {
        return;
    }
    let c = rect.center();
    let (s, co) = angle.sin_cos();
    let half = rect.size() / 2.0;
    let rot = |v: Vec2| vec2(v.x * co - v.y * s, v.x * s + v.y * co);
    let corners = [
        (c + rot(vec2(-half.x, -half.y)), pos2(0.0, 0.0)),
        (c + rot(vec2(half.x, -half.y)), pos2(1.0, 0.0)),
        (c + rot(vec2(half.x, half.y)), pos2(1.0, 1.0)),
        (c + rot(vec2(-half.x, half.y)), pos2(0.0, 1.0)),
    ];
    let mut mesh = egui::Mesh::with_texture(tex.id());
    for (p, uv) in corners {
        mesh.vertices.push(egui::epaint::Vertex { pos: p, uv, color: tint });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}

impl<'a> PsgViewer<'a> {
    pub fn new(
        state: &'a mut PsgViewerState,
        psg: &'a PsgFile,
        texture_cache: &'a HashMap<String, egui::TextureHandle>,
        texture_sizes: &'a HashMap<String, [u32; 2]>,
        is_loading_art: bool,
    ) -> Self {
        Self { state, psg, texture_cache, texture_sizes, is_loading_art, art_pending: 0 }
    }

    fn is_poe1_atlas(&self) -> bool {
        self.psg.is_poe1() && self.psg.graph_type == 1
    }

    fn poe1_atlas_center(&self, layout: &TreeLayout) -> Pos2 {
        self.psg
            .roots
            .first()
            .and_then(|r| node_pos(layout, r))
            .or_else(|| bbox_of(layout.node_pos.values().map(|&p| ui_pos(p))).map(|b| b.center()))
            .unwrap_or(Pos2::ZERO)
    }

    fn default_focus(&self, layout: &TreeLayout) -> (Pos2, f32) {
        if self.is_poe1_atlas() {
            match poe1_atlas_kind(self.psg) {
                Poe1AtlasKind::Radial => (self.poe1_atlas_center(layout), 0.06),
                Poe1AtlasKind::Legacy => {
                    let center = bbox_of(layout.node_pos.values().map(|&p| ui_pos(p)))
                        .map(|b| b.center())
                        .unwrap_or(Pos2::ZERO);
                    (center, 0.06)
                }
                Poe1AtlasKind::Blank => (self.poe1_atlas_center(layout), 0.2),
            }
        } else if self.psg.graph_type == 1 {
            let center = bbox_of(layout.node_pos.values().map(|&p| ui_pos(p)))
                .map(|b| b.center())
                .unwrap_or(Pos2::ZERO);
            (center, 0.07)
        } else if self.psg.graph_type == 2 {
            let center = bbox_of(layout.node_pos.values().map(|&p| ui_pos(p)))
                .map(|b| b.center())
                .unwrap_or(Pos2::ZERO);
            (center, 0.10)
        } else if self.psg.is_poe1() && self.psg.graph_type == 0 {
            (Pos2::ZERO, 0.08)
        } else {
            (Pos2::ZERO, 0.2)
        }
    }

    /// Looks up a DDS path in the shared texture cache, trying the literal
    /// path and a `.dds`-suffixed variant (DAT tables store some texture
    /// paths with the extension and some without).
    fn find_texture(&self, path: &str) -> Option<&egui::TextureHandle> {
        if path.is_empty() {
            return None;
        }
        self.texture_cache
            .get(path)
            .or_else(|| self.texture_cache.get(&format!("{}.dds", path)))
    }

    fn texture_orig_size(&self, path: &str, tex: &egui::TextureHandle) -> Vec2 {
        if let Some(&[w, h]) = self
            .texture_sizes
            .get(path)
            .or_else(|| self.texture_sizes.get(&format!("{}.dds", path)))
        {
            return vec2(w as f32, h as f32);
        }
        let [w, h] = tex.size();
        vec2(w as f32, h as f32)
    }

    fn show_toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Switch to JSON View").clicked() {
                self.state.show_graph = false;
            }
            if ui.button("Reset View").clicked() {
                let layout = self.state.layout_for(self.psg);
                let (focus, zoom) = self.default_focus(&layout);
                self.state.zoom = zoom;
                self.state.pan = -focus.to_vec2() * zoom;
            }
            ui.label(format!("Zoom: {:.2}", self.state.zoom));
            if ui.button("-").clicked() {
                self.state.zoom *= 0.8;
            }
            if ui.button("+").clicked() {
                self.state.zoom *= 1.25;
            }

            if self.psg.graph_type == 0 {
                if let Some(db) = self.state.skill_db.clone() {
                    ui.separator();
                    let class_name = self.state.selected_class.and_then(|c| db.characters.get(c)).map(|c| c.name.clone()).unwrap_or_else(|| "Class".into());
                    egui::ComboBox::from_id_salt("psg_class").selected_text(class_name).show_ui(ui, |ui| {
                        for c in db.playable_characters() {
                            if ui.selectable_label(self.state.selected_class == Some(c), &db.characters[c].name).clicked() {
                                self.state.selected_class = Some(c);
                                self.state.selected_ascendancy = None;
                                self.state.ascendancy_none = false;
                            }
                        }
                    });
                    if let Some(c) = self.state.selected_class {
                        let asc_name = self
                            .state
                            .selected_ascendancy
                            .and_then(|a| db.ascendancies.get(a))
                            .map(|a| a.name.clone())
                            .unwrap_or_else(|| if self.state.ascendancy_none { "None".into() } else { "Ascendancy".into() });
                        egui::ComboBox::from_id_salt("psg_ascendancy").selected_text(asc_name).show_ui(ui, |ui| {
                            if ui.selectable_label(self.state.ascendancy_none, "None (base class)").clicked() {
                                self.state.selected_ascendancy = None;
                                self.state.ascendancy_none = true;
                            }
                            for a in db.ascendancies_of(c) {
                                if ui.selectable_label(self.state.selected_ascendancy == Some(a), &db.ascendancies[a].name).clicked() {
                                    self.state.selected_ascendancy = Some(a);
                                    self.state.ascendancy_none = false;
                                }
                            }
                        });
                    }
                    if self.psg.is_poe1() && !db.descendancies.is_empty() {
                        let layout = self.state.layout_for(self.psg);
                        let mut desc_opts: Vec<(usize, String)> = layout
                            .descendancy_plates
                            .iter()
                            .filter_map(|p| {
                                let d = db.descendancies.get(p.descendancy)?;
                                let label = if d.name.is_empty() { d.id.clone() } else { d.name.clone() };
                                Some((p.descendancy, label))
                            })
                            .collect();
                        desc_opts.sort_by(|a, b| a.1.cmp(&b.1));
                        if !desc_opts.is_empty() {
                            let desc_label = self
                                .state
                                .selected_descendancy
                                .and_then(|id| desc_opts.iter().find(|(i, _)| *i == id).map(|(_, n)| n.as_str()))
                                .unwrap_or("No bloodline");
                            egui::ComboBox::from_id_salt("psg_descendancy").selected_text(desc_label).show_ui(ui, |ui| {
                                if ui.selectable_label(self.state.selected_descendancy.is_none(), "No bloodline").clicked() {
                                    self.state.selected_descendancy = None;
                                }
                                for (id, name) in &desc_opts {
                                    if ui.selectable_label(self.state.selected_descendancy == Some(*id), name).clicked() {
                                        self.state.selected_descendancy = Some(*id);
                                    }
                                }
                            });
                        }
                    }
                    let poe2_on_hub = !self.psg.is_poe1() && self.state.center_poe2_ascendancy;
                    if !poe2_on_hub {
                        egui::ComboBox::from_id_salt("psg_other_asc")
                            .selected_text(self.state.other_ascendancies.label())
                            .show_ui(ui, |ui| {
                                for mode in [OtherAscendancies::Dim, OtherAscendancies::Hide, OtherAscendancies::Show] {
                                    if ui.selectable_label(self.state.other_ascendancies == mode, mode.label()).clicked() {
                                        self.state.other_ascendancies = mode;
                                    }
                                }
                            });
                    }
                    if self.psg.is_poe1() {
                        ui.checkbox(&mut self.state.spread_poe1_ascendancies, "Spread ascendancies (PoB)")
                            .on_hover_text("Move ascendancies and bloodlines to Path of Building's non-overlapping layout");
                    } else {
                        ui.checkbox(&mut self.state.center_poe2_ascendancy, "Ascendancy in center")
                            .on_hover_text("Place the chosen ascendancy inside the centre ring, as in game");
                    }
                    if let Some(a) = self.state.selected_ascendancy {
                        if ui.small_button("Go to ascendancy").clicked() {
                            if !self.psg.is_poe1() && self.state.center_poe2_ascendancy {
                                self.state.pan = Vec2::ZERO;
                            } else {
                                let layout = self.state.layout_for(self.psg);
                                if let Some(p) = layout.plates.iter().find(|p| p.ascendancy == a) {
                                    self.state.pan = -ui_pos(p.center).to_vec2() * self.state.zoom;
                                }
                            }
                        }
                    }
                    if self.psg.is_poe1() {
                        if let Some(d) = self.state.selected_descendancy {
                            if ui.small_button("Go to bloodline").clicked() {
                                let layout = self.state.layout_for(self.psg);
                                if let Some(p) = layout.descendancy_plates.iter().find(|p| p.descendancy == d) {
                                    self.state.pan = -ui_pos(p.center).to_vec2() * self.state.zoom;
                                }
                            }
                        }
                    }
                }
            }

            ui.separator();
            let can_export = self.state.skill_db.is_some();
            let (export_label, export_hover) = if self.is_poe1_atlas() {
                (
                    "Export atlas tree…",
                    "Writes data.json, league.json, Ruthless variants, and sprite sheets in GGG's official atlastree-export layout",
                )
            } else {
                (
                    "Export tree…",
                    "Writes data.json, sprite sheets and an HTML viewer in the layout of GGG's official passive tree export",
                )
            };
            if ui
                .add_enabled(can_export, egui::Button::new(export_label))
                .on_hover_text(export_hover)
                .on_disabled_hover_text("Waiting for node data…")
                .clicked()
            {
                self.state.export_requested = true;
            }
            if let Some(status) = &self.state.export_status {
                ui.label(egui::RichText::new(status).size(11.0));
            }

            if self.is_loading_art {
                ui.add_space(8.0);
                ui.spinner();
                if self.art_pending > 0 {
                    ui.label(format!("Loading art… {} left", self.art_pending));
                } else {
                    ui.label("Loading node data…");
                }
            }
        });
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        if !self.state.show_graph {
            if ui.button("Switch to Graph View").clicked() {
                self.state.show_graph = true;
            }
            ui.separator();
            ui.label("Raw Data (Visualization Disabled):");
            return;
        }

        self.state.ensure_selection();
        self.show_toolbar(ui);

        egui::Frame::canvas(ui.style()).show(ui, |ui| {
            let (response, painter) = ui.allocate_painter(ui.available_size(), egui::Sense::drag());

            if response.dragged() {
                self.state.pan += response.drag_delta();
            }
            if response.hovered() {
                let zoom_delta = ui.input(|i| i.zoom_delta());
                self.state.zoom *= zoom_delta;
                ui.input(|i| {
                    if i.modifiers.is_none() {
                        let scroll = i.raw_scroll_delta.y;
                        if scroll > 0.0 {
                            self.state.zoom *= 1.1;
                        } else if scroll < 0.0 {
                            self.state.zoom *= 0.9;
                        }
                    }
                });
                self.state.zoom = self.state.zoom.clamp(0.02, 5.0);
            }

            let layout = self.state.layout_for(self.psg);
            if !self.state.camera_initialized {
                let (focus, zoom) = self.default_focus(&layout);
                self.state.zoom = zoom;
                self.state.pan = -focus.to_vec2() * zoom;
                self.state.camera_initialized = true;
            }
            let cv = Canvas { rect: response.rect, zoom: self.state.zoom, pan: self.state.pan };
            let db = self.state.skill_db.clone();
            let orbit_radii = self.psg.orbit_radii();
            let is_poe1_atlas = self.is_poe1_atlas();
            let is_poe1_char = self.psg.is_poe1() && self.psg.graph_type == 0;

            let bg_tile = if self.psg.graph_type == 1 && !self.psg.is_poe1() {
                self.find_texture(POE2_ATLAS_BG_TILE).map(|t| (t, 512.0)).or_else(|| self.find_texture(BACKGROUND_TILE).map(|t| (t, 128.0)))
            } else {
                self.find_texture(BACKGROUND_TILE).map(|t| (t, 128.0))
            };
            if let Some((tile, tile_px)) = bg_tile {
                let uv = Rect::from_min_max(Pos2::ZERO, (response.rect.size() / tile_px).to_pos2());
                painter.image(tile.id(), response.rect, uv, FULL);
            }

            let selected_asc = self.state.selected_ascendancy;
            let selected_desc = self.state.selected_descendancy;
            let other_mode = self.state.other_ascendancies;
            let hide_all_asc = self.state.ascendancy_none && self.psg.graph_type == 0;
            let is_char_tree = self.psg.graph_type == 0;
            let poe2_on_hub = is_char_tree && !self.psg.is_poe1() && self.state.center_poe2_ascendancy;
            let sub_hidden = move |asc: Option<usize>, desc: Option<usize>| -> bool {
                if !is_char_tree || poe2_on_hub {
                    return false;
                }
                if let Some(a) = asc {
                    if hide_all_asc {
                        return true;
                    }
                    if other_mode == OtherAscendancies::Hide && selected_asc != Some(a) {
                        return true;
                    }
                }
                if let Some(d) = desc {
                    if other_mode == OtherAscendancies::Hide && selected_desc != Some(d) {
                        return true;
                    }
                }
                false
            };
            let tint_for = move |asc: Option<usize>, desc: Option<usize>| -> Color32 {
                if other_mode != OtherAscendancies::Dim || !is_char_tree || poe2_on_hub {
                    return FULL;
                }
                if let Some(a) = asc {
                    if selected_asc.is_some() && selected_asc != Some(a) {
                        return DIM;
                    }
                }
                if let Some(d) = desc {
                    if selected_desc != Some(d) {
                        return DIM;
                    }
                }
                FULL
            };

            // ── Hover ─────────────────────────────────────────────
            let mut hovered = None;
            if response.hovered() {
                if let Some(cursor) = ui.input(|i| i.pointer.latest_pos()) {
                    let mut best = f32::MAX;
                    for (&id, &pos) in &layout.node_pos {
                        let pos = ui_pos(pos);
                        if layout.is_node_hidden(id) || sub_hidden(layout.node_ascendancy(id), layout.node_descendancy(id)) {
                            continue;
                        }
                        if is_poe1_atlas && self.psg.roots.contains(&id) {
                            continue;
                        }
                        let dist = (cursor - cv.to_screen(pos)).length();
                        let info = db.as_ref().and_then(|d| d.nodes.get(&id));
                        let hoverable_mastery = self.psg.is_poe1();
                        if info
                            .map(|i| {
                                (!hoverable_mastery && i.is_mastery)
                                    || !i.characters.is_empty()
                                    || (!self.psg.is_poe1() && i.is_multiple_choice_option)
                            })
                            .unwrap_or(false)
                        {
                            continue;
                        }
                        let world_r = info
                            .map(|i| {
                                if hoverable_mastery && i.is_mastery {
                                    POE1_MASTERY_ICON_SIZE / 2.0
                                } else {
                                    let in_sub = layout.node_ascendancy(id).is_some() || layout.node_descendancy(id).is_some();
                                    frame_size(i, in_sub) / 2.0
                                }
                            })
                            .unwrap_or(20.0);
                        let hit = (world_r * cv.zoom).max(12.0);
                        if dist < hit && dist < best {
                            best = dist;
                            hovered = Some(id);
                        }
                    }
                }
            }
            self.state.hovered_node = hovered;

            // ── Backdrops ─────────────────────────────────────────
            match self.psg.graph_type {
                // The atlas backdrops, main tree and subtrees alike, are drawn
                // together in `draw_atlas_subtrees` — they all need the
                // per-root flood fill to know which nodes they cover.
                1 => {}
                2 => {
                    if let Some(tex) = self.find_texture(BREACH_BACKDROP) {
                        if let Some(bbox) = bbox_of(layout.node_pos.values().map(|&p| ui_pos(p))) {
                            // 9960×8728 painted backdrop at one px per world unit.
                            draw_image(&painter, &cv, tex, bbox.center(), vec2(9960.0, 8728.0), FULL);
                        }
                    }
                }
                _ => {
                    if is_poe1_char {
                        for (x, y, path) in POE1_BASE_CLASS_ILLUSTRATIONS {
                            if let Some(tex) = self.find_texture(path) {
                                let size = self.texture_orig_size(path, tex);
                                draw_image(&painter, &cv, tex, pos2(x + size.x / 2.0, y + size.y / 2.0), size, FULL);
                            }
                        }
                    } else if let Some(db) = &db {
                        // Illustration first: the ring carries the six class-start
                        // roundels and its ornaments have to sit on top of the art.
                        let asc_art = (self.state.center_poe2_ascendancy && !self.state.ascendancy_none)
                            .then(|| self.state.selected_ascendancy.and_then(|a| db.ascendancies.get(a)).and_then(|a| a.illustration.as_deref()))
                            .flatten();
                        let class_art = self.state.selected_class.and_then(|c| db.characters.get(c)).and_then(|ch| ch.illustration.as_deref());
                        if let Some(tex) = asc_art.or(class_art).and_then(|p| self.find_texture(p)) {
                            draw_image(&painter, &cv, tex, Pos2::ZERO, Vec2::splat(CLASS_ILLUSTRATION_SIZE), FULL);
                        }
                    }
                }
            }

            // ── Ascendancy & bloodline plates ─────────────────────
            if let Some(db) = &db {
                if self.psg.graph_type == 0 {
                    for draw_selected in [false, true] {
                        for plate in &layout.plates {
                            if (selected_asc == Some(plate.ascendancy)) != draw_selected || sub_hidden(Some(plate.ascendancy), None) {
                                continue;
                            }
                            let a = &db.ascendancies[plate.ascendancy];
                            if let Some((path, tex)) = a.illustration.as_deref().and_then(|p| self.find_texture(p).map(|t| (p, t))) {
                                let size = if self.psg.is_poe1() {
                                    self.texture_orig_size(path, tex)
                                } else {
                                    Vec2::splat(ASCENDANCY_PLATE_SIZE)
                                };
                                draw_image(&painter, &cv, tex, ui_pos(plate.center), size, tint_for(Some(plate.ascendancy), None));
                            }
                        }
                        if is_poe1_char {
                            for dplate in &layout.descendancy_plates {
                                if (selected_desc == Some(dplate.descendancy)) != draw_selected || sub_hidden(None, Some(dplate.descendancy)) {
                                    continue;
                                }
                                let d = &db.descendancies[dplate.descendancy];
                                if let Some((path, tex)) = d.illustration.as_deref().and_then(|p| self.find_texture(p).map(|t| (p, t))) {
                                    let size = self.texture_orig_size(path, tex);
                                    draw_image(&painter, &cv, tex, ui_pos(dplate.center), size, tint_for(None, Some(dplate.descendancy)));
                                }
                            }
                        }
                    }
                }
            }

            // ── Atlas subtree backgrounds + decorators ────────────
            if self.psg.graph_type == 1 {
                if is_poe1_atlas {
                    let root = self.poe1_atlas_center(&layout);
                    match poe1_atlas_kind(self.psg) {
                        Poe1AtlasKind::Radial => {
                            for layer in POE1_ATLAS_BACKDROP_LAYERS {
                                let path = poe1_atlas_backdrop_layer_path(layer);
                                if let Some(tex) = self.find_texture(&path) {
                                    let size = self.texture_orig_size(&path, tex) * POE1_ATLAS_BG_WORLD_SCALE;
                                    draw_image(&painter, &cv, tex, root, size, FULL);
                                }
                            }
                        }
                        Poe1AtlasKind::Legacy => {
                            if let Some(tex) = self.find_texture(POE1_ATLAS_LEGACY_BG) {
                                let size = self.texture_orig_size(POE1_ATLAS_LEGACY_BG, tex) * POE1_ATLAS_LEGACY_BG_WORLD_SCALE;
                                let center = pos2(root.x, root.y - size.y * POE1_ATLAS_LEGACY_BG_ROOT_Y_OFFSET_FRAC);
                                draw_image(&painter, &cv, tex, center, size, FULL);
                            }
                        }
                        Poe1AtlasKind::Blank => {}
                    }
                } else if let Some(db) = &db {
                    self.draw_atlas_subtrees(&painter, &cv, db, &layout);
                }
            }

            // PoE 2's proxy groups stand in for nodes drawn elsewhere; PoE 1 draws its own.
            let skip_proxy = !self.psg.is_poe1();
            let tree_context = tree_context_for_graph_type(self.psg.graph_type);
            let art_set = db.as_ref().and_then(|d| d.art_sets.get(tree_context));
            let art_for_node = |id: u32| -> Option<&SkillTreeArtSet> {
                let db = db.as_deref()?;
                if let Some(d) = layout.node_descendancy(id) {
                    return db.ui_art_for_descendancy(d).or(art_set);
                }
                match layout.node_ascendancy(id) {
                    Some(a) => db.ui_art_for_ascendancy(a).or(art_set),
                    None => art_set,
                }
            };

            // ── Group backgrounds (only groups the game flags) ────
            if let Some(art) = art_set {
                for (gi, group) in self.psg.groups.iter().enumerate() {
                    if (skip_proxy && group.is_proxy)
                        || group.nodes.is_empty()
                        || layout.group_hidden[gi]
                        || sub_hidden(layout.group_ascendancy[gi], layout.group_descendancy[gi])
                    {
                        continue;
                    }
                    if !self.psg.is_poe1() && group.background_type == 0 && group.background_flag == 0 {
                        continue;
                    }
                    let set = layout.group_ascendancy[gi].and_then(|a| db.as_ref().and_then(|d| d.ui_art_for_ascendancy(a))).unwrap_or(art);
                    let large = (&set.group_background.large, set.group_background.large.to_ascii_lowercase().contains("half"));
                    let (path, half, offset): (String, bool, Vec2) = if is_poe1_atlas {
                        if let Some(league) = db.as_ref().and_then(|d| d.atlas_league_for_group(group)) {
                            let (ox, oy) = poe1_atlas_league_offset(league).unwrap_or((0, 0));
                            (poe1_atlas_league_backdrop(league), false, vec2(ox as f32, oy as f32))
                        } else {
                            let widest = group.nodes.iter().map(|n| n.radius).filter(|r| (1..=3).contains(r)).max();
                            let p = match (group.background_type, widest) {
                                (1, _) | (0, Some(1)) => &set.group_background.small,
                                (2, _) | (0, Some(2)) => &set.group_background.medium,
                                (3, _) | (0, Some(3)) => &set.group_background.large,
                                (5, _) => &set.group_background.small_blank,
                                (6, _) => &set.group_background.medium_blank,
                                _ => continue,
                            };
                            (p.clone(), false, Vec2::ZERO)
                        }
                    } else if self.psg.is_poe1() {
                        let widest = group.nodes.iter().map(|n| n.radius).filter(|r| (1..=3).contains(r)).max();
                        let (p, h) = match (group.background_type, widest) {
                            (1, _) | (0, Some(1)) => (&set.group_background.small, false),
                            (2, _) | (0, Some(2)) => (&set.group_background.medium, false),
                            (0, Some(3)) => large,
                            _ => continue,
                        };
                        (p.clone(), h, Vec2::ZERO)
                    } else {
                        let (p, h) = match group.background_type {
                            2 => (&set.group_background.small, false),
                            4 => (&set.group_background.medium, false),
                            _ => large,
                        };
                        (p.clone(), h, Vec2::ZERO)
                    };
                    let Some(tex) = self.find_texture(&path) else { continue };
                    let size = self.texture_orig_size(&path, tex);
                    let (w, h) = (size.x, size.y);
                    let origin = pos2(group.x, group.y) + ui_vec(layout.group_offset[gi]) + offset;
                    let tint = tint_for(layout.group_ascendancy[gi], layout.group_descendancy[gi]);
                    if half {
                        // Half images hold the top half; the bottom is the mirror.
                        let top = cv.world_rect(pos2(origin.x, origin.y - h / 2.0), vec2(w, h));
                        let bottom = cv.world_rect(pos2(origin.x, origin.y + h / 2.0), vec2(w, h));
                        if cv.visible(top.union(bottom)) {
                            painter.image(tex.id(), top, UV_FULL, tint);
                            painter.image(tex.id(), bottom, Rect::from_min_max(pos2(0.0, 1.0), pos2(1.0, 0.0)), tint);
                        }
                    } else {
                        draw_image(&painter, &cv, tex, origin, vec2(w, h), tint);
                    }
                }
            }

            // ── Cluster patterns ──────────────────────────────────
            // The faded glyph behind a cluster sits under its lines and nodes.
            if let Some(db) = &db {
                for (gi, group) in self.psg.groups.iter().enumerate() {
                    if (skip_proxy && group.is_proxy)
                        || layout.group_hidden[gi]
                        || sub_hidden(layout.group_ascendancy[gi], layout.group_descendancy[gi])
                    {
                        continue;
                    }
                    for node in &group.nodes {
                        let Some(info) = db.nodes.get(&node.skill_id).filter(|i| i.is_mastery) else { continue };
                        let Some(pos) = node_pos(&layout, &node.skill_id) else { continue };
                        if is_poe1_atlas {
                            if let Some(tex) = info.icon.as_deref().and_then(|p| self.find_texture(p)) {
                                draw_image(&painter, &cv, tex, pos, Vec2::splat(POE1_MASTERY_ICON_SIZE), FULL);
                            }
                            continue;
                        }
                        let pattern = info
                            .mastery_group
                            .and_then(|g| {
                                db.mastery_effect_images
                                    .get(&g)
                                    .map(String::as_str)
                                    .or_else(|| db.mastery_groups.get(&g).map(|m| m.active_effect_image.as_str()).filter(|p| !p.is_empty()))
                            });
                        if let Some(tex) = pattern.and_then(|p| self.find_texture(p)) {
                            let tint = tint_for(layout.group_ascendancy[gi], layout.group_descendancy[gi]);
                            let faded = Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), MASTERY_ALPHA);
                            let size = if self.psg.is_poe1() { POE1_MASTERY_PATTERN_SIZE } else { Vec2::splat(MASTERY_PATTERN_SIZE) };
                            draw_image(&painter, &cv, tex, pos, size, faded);
                        }
                    }
                }
            }

            // ── Connectors ────────────────────────────────────────
            let mut unique: HashMap<(u32, u32), i32> = HashMap::new();
            for (gi, group) in self.psg.groups.iter().enumerate() {
                if (skip_proxy && group.is_proxy) || layout.group_hidden[gi] {
                    continue;
                }
                for node in &group.nodes {
                    for conn in &node.connections {
                        if layout.is_node_hidden(conn.node_id) {
                            continue;
                        }
                        let (a, b) = if node.skill_id < conn.node_id { (node.skill_id, conn.node_id) } else { (conn.node_id, node.skill_id) };
                        let entry = unique.entry((a, b)).or_insert(0);
                        if conn.orbit == i32::MAX {
                            *entry = i32::MAX;
                        } else if conn.orbit != 0 && *entry != i32::MAX {
                            let sign = if node.skill_id < conn.node_id { 1 } else { -1 };
                            *entry = conn.orbit * sign;
                        }
                    }
                }
            }

            let poe2_on_hub = self.psg.graph_type == 0 && !self.psg.is_poe1() && self.state.center_poe2_ascendancy;
            let draw_connector = |((a, b), orbit_idx): ((u32, u32), i32)| {
                let (Some(pa), Some(pb)) = (node_pos(&layout, &a), node_pos(&layout, &b)) else { return };
                let (info_a, info_b) = (db.as_ref().and_then(|d| d.nodes.get(&a)), db.as_ref().and_then(|d| d.nodes.get(&b)));
                let skip_conn = |i: &SkillGraphNodeInfo| {
                    i.is_mastery || i.hide_connection || (!self.psg.is_poe1() && i.is_multiple_choice_option)
                };
                if info_a.map(skip_conn).unwrap_or(false) || info_b.map(skip_conn).unwrap_or(false) {
                    return;
                }
                let class_ring = !self.psg.is_poe1();
                let (start_a, start_b) = (
                    class_ring && info_a.map(|i| !i.characters.is_empty()).unwrap_or(false),
                    class_ring && info_b.map(|i| !i.characters.is_empty()).unwrap_or(false),
                );
                let pa = if start_a { ui_pos(skill_tree_layout::class_start_line_end(world_pos(pa), world_pos(pb))) } else { pa };
                let pb = if start_b { ui_pos(skill_tree_layout::class_start_line_end(world_pos(pb), world_pos(pa))) } else { pb };
                let asc_a = layout.node_ascendancy(a);
                let asc_b = layout.node_ascendancy(b);
                let desc_a = layout.node_descendancy(a);
                let desc_b = layout.node_descendancy(b);
                if asc_a != asc_b || desc_a != desc_b || sub_hidden(asc_a, desc_a) {
                    return;
                }
                let margin = 1400.0 * cv.zoom;
                let sa = cv.to_screen(pa);
                let sb = cv.to_screen(pb);
                if !cv.rect.expand(margin).contains(sa) && !cv.rect.expand(margin).contains(sb) {
                    return;
                }
                let active = self.state.hovered_node == Some(a) || self.state.hovered_node == Some(b);
                let tint = if poe2_on_hub { FULL } else { tint_for(asc_a, desc_a) };
                let sheet = art_for_node(a)
                    .map(|s| if active { &s.connection.active } else { &s.connection.normal })
                    .filter(|p| is_connector_sheet(p))
                    .and_then(|p| self.find_texture(p));

                let same_group = layout.node_group.get(&a) == layout.node_group.get(&b);
                let (ga, gb) = (layout.node_group.get(&a).copied(), layout.node_group.get(&b).copied());
                let (na, nb) = (self.node_in_group(ga, a), self.node_in_group(gb, b));

                let mut drawn = false;
                if orbit_idx != i32::MAX {
                    if let (Some(na), Some(nb)) = (na, nb) {
                        if same_group && na.radius == nb.radius && na.radius > 0 {
                            let gi = ga.unwrap();
                            let center = pos2(self.psg.groups[gi].x, self.psg.groups[gi].y) + ui_vec(layout.group_offset[gi]);
                            let r = orbit_radii[na.radius as usize];
                            let a1 = skill_tree_layout::orbit_angle(na.radius, na.position, &self.psg.passives_per_orbit);
                            let a2 = skill_tree_layout::orbit_angle(nb.radius, nb.position, &self.psg.passives_per_orbit);
                            self.draw_arc_between(&painter, &cv, sheet, center, r, na.radius as usize, a1, a2, tint, active);
                            drawn = true;
                        } else if orbit_idx != 0 {
                            let orbit = orbit_idx.unsigned_abs() as usize;
                            if let Some(&r) = orbit_radii.get(orbit) {
                                let d = pb - pa;
                                let dist = d.length();
                                if r > 0.0 && dist < r * 2.0 && dist > 0.0 {
                                    let perp = (r * r - dist * dist / 4.0).sqrt() * if orbit_idx > 0 { 1.0 } else { -1.0 };
                                    let center = pos2(pa.x + d.x / 2.0 + perp * (d.y / dist), pa.y + d.y / 2.0 - perp * (d.x / dist));
                                    let a1 = std::f32::consts::FRAC_PI_2 + (pa.y - center.y).atan2(pa.x - center.x);
                                    let a2 = std::f32::consts::FRAC_PI_2 + (pb.y - center.y).atan2(pb.x - center.x);
                                    self.draw_arc_between(&painter, &cv, sheet, center, r, orbit, a1, a2, tint, active);
                                    drawn = true;
                                }
                            }
                        }
                    }
                }
                if !drawn {
                    self.draw_line(&painter, &cv, sheet, pa, pb, tint, active);
                }
            };

            let mut deferred_asc_conns = Vec::new();
            for item in unique {
                if poe2_on_hub && layout.node_ascendancy(item.0 .0).is_some() {
                    deferred_asc_conns.push(item);
                } else {
                    draw_connector(item);
                }
            }

            // ── PoE 2 Atlas tier blockers ─────────────────────────
            if self.psg.graph_type == 1 && !self.psg.is_poe1() {
                if let Some(db) = &db {
                    for d in &db.decorators {
                        let center = pos2(d.x, d.y);
                        if let Some(tex) = self.find_texture(&d.background) {
                            let size = self.texture_orig_size(&d.background, tex) * d.scale;
                            draw_image_rotated(&painter, &cv, tex, center, size, d.rotation_deg.to_radians(), FULL);
                        }
                        if let Some(tex) = self.find_texture(&d.blocked) {
                            let size = self.texture_orig_size(&d.blocked, tex) * d.scale;
                            draw_image(&painter, &cv, tex, center, size, FULL);
                        }
                    }
                }
            }

            // ── PoE 1 Atlas / Character & Breach start emblems ────
            if is_poe1_atlas {
                if let Some(tex) = self.find_texture(ATLAS_START) {
                    let orig = self.texture_orig_size(ATLAS_START, tex);
                    let h = POE1_ATLAS_START_HEIGHT_HALF * 2.0;
                    let w = h * orig.x / orig.y.max(1.0);
                    let center = self.poe1_atlas_center(&layout);
                    draw_image(&painter, &cv, tex, center, vec2(w, h), FULL);
                }
            } else if is_poe1_char {
                if let Some(db) = &db {
                    for &root in &self.psg.roots {
                        let Some(pos) = node_pos(&layout, &root) else { continue };
                        let Some(info) = db.nodes.get(&root) else { continue };
                        if info.characters.is_empty() {
                            continue;
                        }
                        let selected = self.state.selected_class.is_some_and(|c| info.characters.contains(&c));
                        let active_bg = selected
                            .then(|| info.characters.first().and_then(|&c| db.characters.get(c)).map(|ch| ch.start_background.as_str()))
                            .flatten()
                            .filter(|p| !p.is_empty());
                        let path = active_bg.unwrap_or(POE1_START_INACTIVE);
                        if let Some(tex) = self.find_texture(path) {
                            let size = self.texture_orig_size(path, tex);
                            draw_image(&painter, &cv, tex, pos, size, FULL);
                        }
                    }
                }
            } else if self.psg.graph_type == 2 {
                if let Some(tex) = self.find_texture(BREACH_START) {
                    for root in &self.psg.roots {
                        if let Some(pos) = node_pos(&layout, root) {
                            draw_image(&painter, &cv, tex, pos, Vec2::splat(104.0), FULL);
                        }
                    }
                }
            }

            // ── Centre ring ───────────────────────────────────────
            // Painted after the connectors so the class-start lines end
            // under the roundel mounts, as in game.
            if self.psg.graph_type == 0 && !self.psg.is_poe1() {
                if let Some(tex) = self.find_texture(MAIN_CIRCLE) {
                    draw_image(&painter, &cv, tex, Pos2::ZERO, Vec2::splat(MAIN_CIRCLE_SIZE), FULL);
                }
                // Lights up the selected class's roundel, drawn over the ring.
                if let Some(db) = &db {
                    let start = self.state.selected_class.and_then(|c| {
                        self.psg.roots.iter().find(|r| db.nodes.get(r).map(|i| i.characters.contains(&c)).unwrap_or(false))
                    });
                    if let (Some(root), Some(tex)) = (start, self.find_texture(MAIN_CIRCLE_ACTIVE)) {
                        if let Some(p) = node_pos(&layout, root) {
                            let outward = p.to_vec2() / p.to_vec2().length().max(1.0);
                            let angle = p.x.atan2(-p.y);
                            let center = ui_pos(skill_tree_layout::class_start_anchor(world_pos(p))) + outward * ACTIVE_MARKER_OFFSET;
                            draw_image_rotated(&painter, &cv, tex, center, Vec2::splat(ACTIVE_MARKER_SIZE), angle, FULL);
                        }
                    }
                }
                for item in deferred_asc_conns {
                    draw_connector(item);
                }
            }

            // ── Nodes ─────────────────────────────────────────────
            for (gi, group) in self.psg.groups.iter().enumerate() {
                if (skip_proxy && group.is_proxy)
                    || layout.group_hidden[gi]
                    || sub_hidden(layout.group_ascendancy[gi], layout.group_descendancy[gi])
                {
                    continue;
                }
                for node in &group.nodes {
                    let Some(pos) = node_pos(&layout, &node.skill_id) else { continue };
                    let screen_pos = cv.to_screen(pos);
                    if !cv.rect.expand(80.0).contains(screen_pos) {
                        continue;
                    }
                    let is_hovered = self.state.hovered_node == Some(node.skill_id);
                    let info = db.as_ref().and_then(|d| d.nodes.get(&node.skill_id));
                    let tint = tint_for(layout.group_ascendancy[gi], layout.group_descendancy[gi]);

                    let Some(info) = info else {
                        painter.circle(screen_pos, 4.5 * cv.zoom, Color32::from_rgb(100, 150, 250), egui::Stroke::NONE);
                        continue;
                    };
                    if !info.characters.is_empty() {
                        // Class start: the plate or roundel is the node.
                        continue;
                    }
                    if !self.psg.is_poe1() && info.is_multiple_choice_option {
                        continue;
                    }
                    if info.is_mastery {
                        if is_poe1_char {
                            if let Some(group) = info.mastery_group.and_then(|g| db.as_ref().and_then(|d| d.mastery_groups.get(&g))) {
                                let icon = if is_hovered && !group.active_icon.is_empty() {
                                    group.active_icon.as_str()
                                } else {
                                    group.inactive_icon.as_str()
                                };
                                if let Some(tex) = self.find_texture(icon) {
                                    draw_image(&painter, &cv, tex, pos, Vec2::splat(POE1_MASTERY_ICON_SIZE), tint);
                                }
                            }
                        }
                        continue;
                    }
                    let is_subtree_entry = self.psg.roots.contains(&node.skill_id);
                    if (is_poe1_atlas || self.psg.graph_type == 2) && is_subtree_entry {
                        continue;
                    }
                    if self.psg.graph_type == 1 && is_subtree_entry {
                        let start_icon = info.atlas_subtree_icon.as_deref().unwrap_or(POE2_ATLAS_GENERAL_START);
                        if let Some(tex) = self.find_texture(start_icon) {
                            let size = self.texture_orig_size(start_icon, tex);
                            draw_image(&painter, &cv, tex, pos, size * 2.0, tint);
                            continue;
                        }
                    }

                    let in_asc = layout.group_ascendancy[gi].is_some() || layout.group_descendancy[gi].is_some();
                    let art = art_for_node(node.skill_id);
                    let frame: Option<(String, String)> = if info.is_wormhole {
                        Some((POE1_ATLAS_WORMHOLE_FRAME_NORMAL.to_string(), POE1_ATLAS_WORMHOLE_FRAME_ACTIVE.to_string()))
                    } else if info.is_anointment_only && self.psg.is_poe1() {
                        Some((POE1_BLIGHTED_NORMAL.to_string(), POE1_BLIGHTED_ACTIVE.to_string()))
                    } else if info.is_attribute {
                        Some((PLUS_FRAME_NORMAL.to_string(), PLUS_FRAME_ACTIVE.to_string()))
                    } else {
                        let f: Option<&FrameArt> = info
                            .node_frame_art
                            .and_then(|i| db.as_ref().and_then(|d| d.node_frames.get(i)))
                            .or_else(|| {
                                info.is_anointment_only
                                    .then(|| db.as_ref().and_then(|d| d.node_frames.iter().find(|f| f.id == "CharacterDeliriumAnointNotable")))
                                    .flatten()
                            })
                            .or_else(|| art.and_then(|a| a.frames.get(&node_frame_kind(info))));
                        f.map(|f| (f.normal.clone(), f.active.clone()))
                    };
                    let frame_path = frame.as_ref().map(|(n, a)| if is_hovered { a.as_str() } else { n.as_str() });
                    let frame_tex = frame_path.and_then(|p| self.find_texture(p));
                    let frame_dim = match (frame_path, frame_tex) {
                        (Some(p), Some(t)) => self.texture_orig_size(p, t),
                        _ if info.is_wormhole => POE1_ATLAS_WORMHOLE_FRAME_SIZE,
                        _ => Vec2::splat(frame_size(info, in_asc)),
                    };
                    let icon_dim = if info.is_ascendancy_start || info.is_jewel_socket {
                        Vec2::ZERO
                    } else if self.psg.is_poe1() {
                        poe1_icon_size(info)
                    } else {
                        Vec2::splat(frame_dim.x * ICON_TO_FRAME)
                    };
                    let icon_tex = if icon_dim.x > 0.0 {
                        if info.is_wormhole {
                            self.find_texture(if is_hovered { POE1_ATLAS_WORMHOLE_ACTIVE_ICON } else { POE1_ATLAS_WORMHOLE_DEFAULT_ICON })
                        } else {
                            info.icon.as_deref().and_then(|p| self.find_texture(p))
                        }
                    } else {
                        None
                    };

                    if icon_tex.is_none() && frame_tex.is_none() {
                        let (r, color) = if info.is_keystone {
                            (10.0, Color32::from_rgb(255, 90, 120))
                        } else if info.is_notable {
                            (7.5, Color32::from_rgb(255, 200, 50))
                        } else if info.is_jewel_socket {
                            (7.0, Color32::from_rgb(0, 220, 180))
                        } else {
                            (4.5, Color32::from_rgb(100, 150, 250))
                        };
                        painter.circle(screen_pos, r * cv.zoom, color, egui::Stroke::new(1.0_f32, Color32::from_gray(20)));
                        continue;
                    }
                    if let Some(tex) = icon_tex {
                        draw_image(&painter, &cv, tex, pos, icon_dim, tint);
                    }
                    if let Some(tex) = frame_tex {
                        draw_image(&painter, &cv, tex, pos, frame_dim, tint);
                    }
                }
            }

            if let Some(hovered_id) = self.state.hovered_node {
                self.show_tooltip(ui, hovered_id, db.as_deref());
            }
        });
    }

    fn node_in_group(&self, gi: Option<usize>, id: u32) -> Option<&crate::dat::psg::PsgNode> {
        self.psg.groups.get(gi?)?.nodes.iter().find(|n| n.skill_id == id)
    }

    /// Arc on orbit `orbit` (radius `r`) from angle `a1` to `a2` (clockwise
    /// from north). The sheet holds all nine orbit rings concentric on its
    /// bottom-right corner, so a single quad would show every smaller ring
    /// too; instead the arc is tessellated as a thin band whose UVs follow the
    /// ring at radius `r` inside the sheet. The sheet only holds a quarter
    /// ring, so the band restarts at every 90° boundary — a triangle spanning
    /// one would interpolate its UVs straight across the sheet.
    #[allow(clippy::too_many_arguments)]
    fn draw_arc_between(&self, painter: &egui::Painter, cv: &Canvas, sheet: Option<&egui::TextureHandle>, center: Pos2, r: f32, orbit: usize, a1: f32, a2: f32, tint: Color32, active: bool) {
        use std::f32::consts::{FRAC_PI_2, PI, TAU};
        let (mut lo, mut hi) = if a1 <= a2 { (a1, a2) } else { (a2, a1) };
        let mut arc = hi - lo;
        if arc >= PI {
            std::mem::swap(&mut lo, &mut hi);
            arc = TAU - arc;
        }
        let _ = orbit;
        let Some(sheet) = sheet else {
            self.draw_arc_fallback(painter, cv, center, r, lo, arc, tint, active);
            return;
        };
        let bounds = Rect::from_center_size(cv.to_screen(center), Vec2::splat((r + ARC_BAND) * 2.0 * cv.zoom));
        if !cv.visible(bounds) {
            return;
        }
        let mut mesh = egui::Mesh::with_texture(sheet.id());
        let end = lo + arc;
        let mut start = lo;
        while end - start > 1e-4 {
            let quadrant = ((start + 1e-4) / FRAC_PI_2).floor();
            let stop = end.min((quadrant + 1.0) * FRAC_PI_2);
            let span = stop - start;
            let steps = ((span / 4.0_f32.to_radians()).ceil() as usize).clamp(1, 96);
            let base = mesh.vertices.len() as u32;
            for i in 0..=steps {
                let t = start + span * i as f32 / steps as f32;
                let dir = vec2(t.sin(), -t.cos());
                // Position within this quarter of the ring, mapped onto the sheet's quarter-arc.
                let q = (t - quadrant * FRAC_PI_2).clamp(0.0, FRAC_PI_2);
                for rho in [r - ARC_BAND, r + ARC_BAND] {
                    let uv = pos2(1.0 - rho * q.cos() / SHEET_SIZE, 1.0 - rho * q.sin() / SHEET_SIZE);
                    mesh.vertices.push(egui::epaint::Vertex { pos: cv.to_screen(center + dir * rho), uv, color: tint });
                }
                if i > 0 {
                    let b = base + (i * 2) as u32;
                    mesh.add_triangle(b - 2, b - 1, b);
                    mesh.add_triangle(b - 1, b + 1, b);
                }
            }
            start = stop;
        }
        painter.add(egui::Shape::mesh(mesh));
    }

    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    fn draw_arc_fallback(&self, painter: &egui::Painter, cv: &Canvas, center: Pos2, r: f32, start: f32, arc: f32, tint: Color32, active: bool) {
        let steps = 16;
        let points: Vec<Pos2> = (0..=steps)
            .map(|i| {
                let th = start + arc * i as f32 / steps as f32;
                cv.to_screen(pos2(center.x + r * th.sin(), center.y - r * th.cos()))
            })
            .collect();
        painter.add(egui::Shape::line(points, fallback_stroke(cv, tint, active)));
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_line(&self, painter: &egui::Painter, cv: &Canvas, sheet: Option<&egui::TextureHandle>, a: Pos2, b: Pos2, tint: Color32, active: bool) {
        let Some(sheet) = sheet else {
            painter.line_segment([cv.to_screen(a), cv.to_screen(b)], fallback_stroke(cv, tint, active));
            return;
        };
        let d = b - a;
        let len = d.length();
        if len <= 0.0 {
            return;
        }
        let n = vec2(-d.y, d.x) / len * (LINE_WORLD_HEIGHT / 2.0);
        let (v0, v1) = (SHEET_LINE_ROWS.0 / SHEET_SIZE, SHEET_LINE_ROWS.1 / SHEET_SIZE);
        let u_end = len / SHEET_SIZE;
        let quad = [(a - n, pos2(0.0, v0)), (b - n, pos2(u_end, v0)), (b + n, pos2(u_end, v1)), (a + n, pos2(0.0, v1))];
        let bounds = Rect::from_points(&[cv.to_screen(a), cv.to_screen(b)]).expand(LINE_WORLD_HEIGHT * cv.zoom);
        if !cv.visible(bounds) {
            return;
        }
        let mut mesh = egui::Mesh::with_texture(sheet.id());
        for (pt, uv) in quad {
            mesh.vertices.push(egui::epaint::Vertex { pos: cv.to_screen(pt), uv, color: tint });
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(egui::Shape::mesh(mesh));
    }

    /// Atlas subtree themed backgrounds (Abyss/Breach/…): membership is a
    /// flood-fill from each root through the psg's own connections, the art
    /// comes from `PassiveSkills.AtlasSubTree` on the root node.
    fn draw_atlas_subtrees(&self, painter: &egui::Painter, cv: &Canvas, db: &SkillGraphDatabase, layout: &TreeLayout) {
        if self.psg.roots.is_empty() {
            return;
        }
        let root_of = self.psg.root_membership();
        let mut bbox: HashMap<u32, Rect> = HashMap::new();
        for (&node, &root) in &root_of {
            if let Some(p) = node_pos(layout, &node) {
                bbox.entry(root).and_modify(|r| *r = r.union(Rect::from_min_max(p, p))).or_insert(Rect::from_min_max(p, p));
            }
        }
        // The main tree's root is the one with no subtree art of its own. Its
        // backdrop covers only the nodes that hang off it — sizing it to the
        // whole graph stretches it over the league subtrees sitting outside.
        for &root in &self.psg.roots {
            let Some(info) = db.nodes.get(&root) else { continue };
            if info.atlas_subtree_background.is_some() {
                continue;
            }
            let Some(tex) = self.find_texture(crate::skill_tree::atlas_node_db::ATLAS_MAIN_TREE_BG_PATH) else { continue };
            let orig = self.texture_orig_size(crate::skill_tree::atlas_node_db::ATLAS_MAIN_TREE_BG_PATH, tex);
            let size = orig * POE2_ATLAS_MAIN_BG_WORLD_SCALE;
            let center = if let Some(rp) = node_pos(layout, &root) {
                pos2(rp.x, rp.y - size.y * POE2_ATLAS_MAIN_BG_ROOT_Y_OFFSET_FRAC)
            } else if let Some(b) = bbox.get(&root) {
                b.center()
            } else {
                continue;
            };
            draw_image(painter, cv, tex, center, size, FULL);
        }

        for &root in &self.psg.roots {
            let Some(info) = db.nodes.get(&root) else { continue };
            let Some((bg, ix, iy, scale)) = &info.atlas_subtree_background else { continue };
            let Some(pos) = node_pos(layout, &root) else { continue };
            let Some(tex) = self.find_texture(bg) else { continue };
            let mult = if *scale > 0.0 { *scale } else { POE2_ATLAS_SUBTREE_BG_DEFAULT_SCALE };
            let size = self.texture_orig_size(bg, tex) * mult;
            draw_image(painter, cv, tex, pos + vec2(*ix, *iy), size, FULL);
        }
    }

    fn show_tooltip(&self, ui: &egui::Ui, hovered_id: u32, db: Option<&SkillGraphDatabase>) {
        egui::show_tooltip(ui.ctx(), ui.layer_id(), egui::Id::new(hovered_id), |ui| {
            let Some(info) = db.and_then(|d| d.nodes.get(&hovered_id)) else {
                ui.label(format!("Skill ID: {}", hovered_id));
                return;
            };
            let dark = ui.visuals().dark_mode;
            let name_color = if info.is_keystone {
                Color32::from_rgb(255, 90, 120)
            } else if info.is_notable {
                Color32::from_rgb(255, 200, 50)
            } else if info.is_jewel_socket {
                Color32::from_rgb(0, 220, 180)
            } else if dark {
                Color32::WHITE
            } else {
                Color32::from_rgb(24, 24, 28)
            };
            let display_name = if info.name.is_empty() { format!("Skill ID: {}", hovered_id) } else { info.name.clone() };
            ui.label(egui::RichText::new(&display_name).color(name_color).strong().size(15.0));
            let mut type_label = if info.is_wormhole {
                "Atlas Gateway"
            } else if info.is_mastery {
                if self.is_poe1_atlas() { "Atlas Mastery" } else { "Mastery" }
            } else if info.is_keystone {
                "Keystone Passive Skill"
            } else if info.is_notable {
                "Notable Passive Skill"
            } else if info.is_jewel_socket {
                "Jewel Socket"
            } else if info.is_attribute {
                "Attribute"
            } else {
                "Passive Skill"
            }
            .to_string();
            if let Some(a) = info.ascendancy.and_then(|a| db.and_then(|d| d.ascendancies.get(a))) {
                type_label = format!("{} · {}", a.name, type_label);
            } else if let Some(d) = info.descendancy.and_then(|i| db.and_then(|db| db.descendancies.get(i))) {
                if !d.name.is_empty() {
                    type_label = format!("{} · {}", d.name, type_label);
                }
            }
            if info.is_anointment_only {
                type_label.push_str(" · Anoint only");
            }
            if info.is_free {
                type_label.push_str(" · Free");
            }
            let type_color = if dark { Color32::from_rgb(150, 150, 150) } else { Color32::from_rgb(100, 100, 110) };
            let stat_color = if dark { Color32::from_rgb(180, 210, 255) } else { Color32::from_rgb(37, 99, 235) };
            ui.label(egui::RichText::new(type_label).color(type_color).size(11.0).italics());

            let mut lines: Vec<String> = info.stat_lines.iter().map(|s| clean_markup(s)).collect();
            if info.skill_points_granted > 0 {
                lines.push(format!(
                    "Grants {} Passive Skill Point{}",
                    info.skill_points_granted,
                    if info.skill_points_granted == 1 { "" } else { "s" }
                ));
            }
            if info.weapon_points_granted > 0 {
                lines.push(format!("{} Passive Skill Points become Weapon Set Skill Points", info.weapon_points_granted));
            }
            if !lines.is_empty() {
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);
                for stat in &lines {
                    ui.label(egui::RichText::new(stat).color(stat_color).size(12.0));
                }
            }
            if info.is_mastery && !self.is_poe1_atlas() {
                if let Some(group) = info.mastery_group.and_then(|g| db.and_then(|d| d.mastery_groups.get(&g))) {
                    if !group.effects.is_empty() {
                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new("Mastery Effects:").color(type_color).size(11.0).italics());
                        for effect in &group.effects {
                            let joined = effect.stat_lines.iter().map(|s| clean_markup(s)).collect::<Vec<_>>().join(" / ");
                            if !joined.is_empty() {
                                ui.label(egui::RichText::new(format!("- {}", joined)).color(stat_color).size(12.0));
                            }
                        }
                    }
                }
            }
            if info.is_multiple_choice {
                let options: Vec<&SkillGraphNodeInfo> = self
                    .psg
                    .groups
                    .iter()
                    .flat_map(|g| &g.nodes)
                    .find(|n| n.skill_id == hovered_id)
                    .into_iter()
                    .flat_map(|n| &n.connections)
                    .filter_map(|c| db.and_then(|d| d.nodes.get(&c.node_id)))
                    .filter(|o| o.is_multiple_choice_option)
                    .collect();
                if !options.is_empty() {
                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new("Options:").color(type_color).size(11.0).italics());
                    for opt in options {
                        let stats = opt.stat_lines.iter().map(|s| clean_markup(s)).collect::<Vec<_>>().join("; ");
                        ui.label(egui::RichText::new(format!("- {}: {}", opt.name, stats)).color(stat_color).size(12.0));
                    }
                }
            }
            if let Some(choices) = db.and_then(|d| d.variant_effects.get(&hovered_id)) {
                let choice_lines: Vec<String> = choices
                    .iter()
                    .filter_map(|g| db.and_then(|d| d.nodes.get(g)))
                    .flat_map(|n| n.stat_lines.iter().map(|s| clean_markup(s)))
                    .collect();
                if !choice_lines.is_empty() {
                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new("Choices:").color(type_color).size(11.0).italics());
                    for line in choice_lines {
                        ui.label(egui::RichText::new(format!("- {}", line)).color(stat_color).size(12.0));
                    }
                }
            }
            if !info.reminder_lines.is_empty() {
                ui.add_space(4.0);
                for rem in &info.reminder_lines {
                    ui.label(egui::RichText::new(clean_markup(rem)).italics().size(11.0).color(type_color));
                }
            }
            if let Some(flavour) = &info.flavour_text {
                if !flavour.is_empty() {
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(flavour).italics().size(11.0).color(Color32::GRAY));
                }
            }
        });
    }
}

fn clean_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while !rest.is_empty() {
        let next_bracket = rest.find('[');
        let next_angle = rest.find('<');
        let angle_first = match (next_bracket, next_angle) {
            (Some(b), Some(a)) => a < b,
            (None, Some(_)) => true,
            _ => false,
        };
        if angle_first {
            let a = next_angle.unwrap();
            out.push_str(&rest[..a]);
            let after = &rest[a + 1..];
            if let Some(gt) = after.find(">{").filter(|&i| !after[..i].contains('<')) {
                let body = &after[gt + 2..];
                if let Some(close) = body.find('}') {
                    out.push_str(&body[..close]);
                    rest = &body[close + 1..];
                    continue;
                }
            }
            out.push('<');
            rest = after;
        } else if let Some(b) = next_bracket {
            out.push_str(&rest[..b]);
            let after = &rest[b + 1..];
            if let Some(end) = after.find(']') {
                let inner = &after[..end];
                out.push_str(inner.rsplit_once('|').map_or(inner, |(_, label)| label));
                rest = &after[end + 1..];
            } else {
                out.push('[');
                rest = after;
            }
        } else {
            out.push_str(rest);
            break;
        }
    }
    out
}

fn fallback_stroke(cv: &Canvas, tint: Color32, active: bool) -> egui::Stroke {
    let base = if active { Color32::from_rgb(0, 220, 255) } else { Color32::from_rgb(160, 115, 60) };
    let color = if tint == DIM { Color32::from_rgb(base.r() / 2, base.g() / 2, base.b() / 2) } else { base };
    let width = ((if active { 18.0 } else { 12.0 }) * cv.zoom).max(if active { 2.0 } else { 1.0 });
    egui::Stroke::new(width, color)
}

fn ui_pos(p: geom::Pos2) -> Pos2 {
    pos2(p.x, p.y)
}

fn ui_vec(v: geom::Vec2) -> Vec2 {
    vec2(v.x, v.y)
}

fn world_pos(p: Pos2) -> geom::Pos2 {
    geom::pos2(p.x, p.y)
}

fn node_pos(layout: &TreeLayout, id: &u32) -> Option<Pos2> {
    layout.node_pos.get(id).map(|&p| ui_pos(p))
}

fn bbox_of(points: impl Iterator<Item = Pos2>) -> Option<Rect> {
    let mut rect: Option<Rect> = None;
    for p in points {
        rect = Some(match rect {
            Some(r) => r.union(Rect::from_min_max(p, p)),
            None => Rect::from_min_max(p, p),
        });
    }
    rect
}

#[cfg(test)]
mod tests {
    use super::clean_markup;

    #[test]
    fn clean_markup_strips_links_and_tags() {
        assert_eq!(clean_markup("Deals [Fire|Fire Damage] and [Ignite]"), "Deals Fire Damage and Ignite");
        assert_eq!(clean_markup("Grants Skill: <underline>{Raise Zombie}"), "Grants Skill: Raise Zombie");
        assert_eq!(clean_markup("Plain text [unclosed <tag"), "Plain text [unclosed <tag");
    }
}
