//! Interactive hideout editor: browse HideoutDoodads, place/move/rotate/flip decorations, undo/redo, and export valid `.hideout` files.

use crate::parsers::hideout::{DoodadAsset, DoodadCatalog, HideoutFile, PlacedDoodad};
use crate::ui::hideout_viewer::TILE;
use crate::ui::mesh_preview::{DoodadMarker, OverlayEvent};
use eframe::egui::{self, Color32, RichText};
use std::sync::Arc;

const STEPS: f32 = crate::parsers::arm::SUBTILES_PER_TILE;
const MAX_UNDO: usize = 50;
const LIST_ROW_H: f32 = 22.0;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Placed,
    Catalog,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum OwnershipFilter {
    All,
    #[default]
    Free,
    Mtx,
}

#[derive(Default)]
pub struct HideoutEditor {
    pub active: bool,
    pub area_id: String,
    pub draft: Option<Arc<HideoutFile>>,
    /// Base `HideoutFile` currently baked into the GPU VBO; transforms and deletes update via GPU palette without changing this.
    pub built_base: Option<Arc<HideoutFile>>,
    built_slots: Vec<Option<usize>>,
    pub live_preview: Option<(usize, [f32; 3], f32)>,
    pub revision: u64,
    pub selected: Option<usize>,
    pub placing: Option<DoodadAsset>,
    pub placing_angle_deg: f32,
    pub placing_variation: usize,
    pub placing_flipped: bool,
    pub moving_selected: bool,
    undo: Vec<(HideoutFile, Option<usize>, Vec<Option<usize>>)>,
    redo: Vec<(HideoutFile, Option<usize>, Vec<Option<usize>>)>,
    tab: Tab,
    placed_filter: String,
    catalog_filter: String,
    ownership_filter: OwnershipFilter,
    category_filter: Option<String>,
    pub show_markers: bool,
    pub status: Option<String>,
}

impl HideoutEditor {
    pub fn open_for(&mut self, area_id: &str, base: HideoutFile) {
        let empty = base.doodads.is_empty();
        let len = base.doodads.len();
        self.show_markers = len <= 100;
        self.active = true;
        self.area_id = area_id.to_string();
        let arc = Arc::new(base);
        self.draft = Some(Arc::clone(&arc));
        self.built_base = Some(arc);
        self.built_slots = (0..len).map(Some).collect();
        self.live_preview = None;
        self.revision = self.revision.wrapping_add(1).max(1);
        self.selected = None;
        self.placing = None;
        self.placing_angle_deg = 0.0;
        self.placing_variation = 0;
        self.placing_flipped = false;
        self.moving_selected = false;
        self.undo.clear();
        self.redo.clear();
        self.status = None;
        if empty {
            self.tab = Tab::Catalog;
        }
    }

    pub fn close(&mut self) {
        self.active = false;
        self.placing = None;
        self.moving_selected = false;
        self.live_preview = None;
    }

    pub fn reset(&mut self) {
        self.active = false;
        self.area_id.clear();
        self.draft = None;
        self.built_base = None;
        self.built_slots.clear();
        self.live_preview = None;
        self.selected = None;
        self.placing = None;
        self.placing_angle_deg = 0.0;
        self.placing_variation = 0;
        self.placing_flipped = false;
        self.moving_selected = false;
        self.undo.clear();
        self.redo.clear();
        self.status = None;
    }

    pub fn is_editing(&self, area_id: &str) -> bool {
        self.active && self.area_id == area_id && self.draft.is_some()
    }

    /// Applies a transform-only edit (move/rotate/flip) without rebuilding the 3D scene.
    fn mutate_transform(&mut self, f: impl FnOnce(&mut HideoutFile)) {
        let Some(current) = self.draft.as_ref() else { return };
        let prev = (**current).clone();
        let prev_sel = self.selected;
        let prev_slots = self.built_slots.clone();
        let mut next = prev.clone();
        f(&mut next);
        if next != prev {
            self.undo.push((prev, prev_sel, prev_slots));
            if self.undo.len() > MAX_UNDO {
                self.undo.remove(0);
            }
            self.redo.clear();
            self.draft = Some(Arc::new(next));
            self.revision = self.revision.wrapping_add(1).max(1);
        }
    }

    /// Applies a structural edit (add/duplicate/variation change) that requires updating the baked GPU scene.
    fn mutate_structure(&mut self, f: impl FnOnce(&mut HideoutFile)) {
        let Some(current) = self.draft.as_ref() else { return };
        let prev = (**current).clone();
        let prev_sel = self.selected;
        let prev_slots = self.built_slots.clone();
        let mut next = prev.clone();
        f(&mut next);
        if next != prev {
            self.undo.push((prev, prev_sel, prev_slots));
            if self.undo.len() > MAX_UNDO {
                self.undo.remove(0);
            }
            self.redo.clear();
            let len = next.doodads.len();
            let arc = Arc::new(next);
            self.draft = Some(Arc::clone(&arc));
            self.built_base = Some(arc);
            self.built_slots = (0..len).map(Some).collect();
            self.live_preview = None;
            self.revision = self.revision.wrapping_add(1).max(1);
        }
    }

    fn slots_match_built_base(&self, draft: &HideoutFile, slots: &[Option<usize>]) -> bool {
        let Some(base) = self.built_base.as_ref() else { return false };
        if slots.len() != draft.doodads.len() {
            return false;
        }
        draft.doodads.iter().zip(slots).all(|(d, s)| {
            let Some(slot) = *s else { return false };
            base.doodads.get(slot).is_some_and(|b| b.hash == d.hash && b.variation() == d.variation())
        })
    }

    pub fn undo(&mut self) {
        let Some((prev, prev_sel, prev_slots)) = self.undo.pop() else { return };
        if let Some(current) = self.draft.as_ref() {
            self.redo.push(((**current).clone(), self.selected, self.built_slots.clone()));
        }
        let len = prev.doodads.len();
        let reuse = self.slots_match_built_base(&prev, &prev_slots);
        let arc = Arc::new(prev);
        self.draft = Some(Arc::clone(&arc));
        if reuse {
            self.built_slots = prev_slots;
        } else {
            self.built_base = Some(arc);
            self.built_slots = (0..len).map(Some).collect();
        }
        self.selected = prev_sel.filter(|&i| i < len);
        self.live_preview = None;
        self.moving_selected = false;
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    pub fn redo(&mut self) {
        let Some((next, next_sel, next_slots)) = self.redo.pop() else { return };
        if let Some(current) = self.draft.as_ref() {
            self.undo.push(((**current).clone(), self.selected, self.built_slots.clone()));
        }
        let len = next.doodads.len();
        let reuse = self.slots_match_built_base(&next, &next_slots);
        let arc = Arc::new(next);
        self.draft = Some(Arc::clone(&arc));
        if reuse {
            self.built_slots = next_slots;
        } else {
            self.built_base = Some(arc);
            self.built_slots = (0..len).map(Some).collect();
        }
        self.selected = next_sel.filter(|&i| i < len);
        self.live_preview = None;
        self.moving_selected = false;
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    pub fn delete_selected(&mut self) {
        let Some(idx) = self.selected else { return };
        let Some(current) = self.draft.as_ref() else { return };
        if idx >= current.doodads.len() {
            return;
        }
        let prev = (**current).clone();
        let prev_sel = self.selected;
        let prev_slots = self.built_slots.clone();
        let mut next = prev.clone();
        next.doodads.remove(idx);
        if idx < self.built_slots.len() {
            self.built_slots.remove(idx);
        }
        self.undo.push((prev, prev_sel, prev_slots));
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
        let len = next.doodads.len();
        self.draft = Some(Arc::new(next));
        self.selected = if len == 0 { None } else { Some(idx.min(len - 1)) };
        self.live_preview = None;
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    pub fn duplicate_selected(&mut self) {
        let Some(idx) = self.selected else { return };
        let mut new_idx = None;
        self.mutate_structure(|h| {
            if let Some(mut copy) = h.doodads.get(idx).cloned() {
                copy.x += 12;
                copy.y += 12;
                new_idx = Some(h.doodads.len());
                h.doodads.push(copy);
            }
        });
        if new_idx.is_some() {
            self.selected = new_idx;
        }
    }

    pub fn place_at_world(&mut self, asset: &DoodadAsset, world: [f32; 3], outer_buffer: i32) {
        let (gx, gy) = world_to_grid(world, outer_buffer);
        let mut doodad = PlacedDoodad {
            name: asset.name.clone(),
            hash: asset.hash,
            x: gx,
            y: gy,
            r: 0,
            fv: 0,
        };
        doodad.set_angle_degrees(self.placing_angle_deg);
        doodad.set_variation(self.placing_variation);
        doodad.set_flipped(self.placing_flipped);
        let mut inserted = None;
        self.mutate_structure(|h| {
            inserted = Some(h.doodads.len());
            h.doodads.push(doodad);
        });
        self.selected = inserted;
    }

    pub fn placing_hud_info(&self) -> Option<crate::ui::mesh_preview::SelectedHudInfo> {
        let p = self.placing.as_ref()?;
        let count = p.variations.len().max(1);
        Some(crate::ui::mesh_preview::SelectedHudInfo {
            name: p.name.clone(),
            angle_deg: self.placing_angle_deg.rem_euclid(360.0),
            variation: self.placing_variation % count,
            variation_count: count,
            flipped: self.placing_flipped,
            is_mtx: p.is_mtx,
        })
    }

    fn arm_placing(&mut self, asset: DoodadAsset) {
        let same = self.placing.as_ref().is_some_and(|p| p.hash == asset.hash);
        if same {
            self.placing = None;
            return;
        }
        self.placing = Some(asset);
        self.placing_angle_deg = 0.0;
        self.placing_variation = 0;
        self.placing_flipped = false;
        self.moving_selected = false;
    }

    pub fn move_selected_to_world(&mut self, world: [f32; 3], outer_buffer: i32) {
        let Some(idx) = self.selected else { return };
        let (gx, gy) = world_to_grid(world, outer_buffer);
        self.mutate_transform(|h| {
            if let Some(d) = h.doodads.get_mut(idx) {
                d.x = gx;
                d.y = gy;
            }
        });
    }

    /// Realtime per-slot GPU transforms (`None` = deleted) reflecting all edits and any live drag/carry preview.
    pub fn gpu_overrides(&self, outer_buffer: i32, ground_z: &dyn Fn([f32; 2]) -> f32) -> Option<Vec<Option<crate::ui::hideout_viewer::DoodadTransform>>> {
        let base_len = self.built_base.as_ref()?.doodads.len();
        let draft = self.draft.as_ref()?;
        let mut overrides = vec![None; base_len];
        for (i, d) in draft.doodads.iter().enumerate() {
            let Some(slot) = self.built_slots.get(i).copied().flatten() else { continue };
            if slot >= base_len {
                continue;
            }
            let (at, angle) = match self.live_preview {
                Some((pi, p_pos, p_ang)) if pi == i => ([p_pos[0], p_pos[1], ground_z([p_pos[0], p_pos[1]])], p_ang),
                _ => {
                    let xy = grid_to_world(d.x, d.y, outer_buffer);
                    ([xy[0], xy[1], ground_z(xy)], d.angle_radians())
                }
            };
            overrides[slot] = Some(crate::ui::hideout_viewer::DoodadTransform { at, angle, flipped: d.flipped() });
        }
        Some(overrides)
    }

    pub fn selected_hud_info(&self, catalog: Option<&DoodadCatalog>) -> Option<crate::ui::mesh_preview::SelectedHudInfo> {
        let idx = self.selected?;
        let d = self.draft.as_ref()?.doodads.get(idx)?;
        let asset = catalog.and_then(|c| c.resolve(d));
        Some(crate::ui::mesh_preview::SelectedHudInfo {
            name: d.name.clone(),
            angle_deg: d.angle_degrees(),
            variation: d.variation(),
            variation_count: asset.map_or(1, |a| a.variations.len().max(1)),
            flipped: d.flipped(),
            is_mtx: asset.is_some_and(|a| a.is_mtx),
        })
    }

    pub fn apply_overlay_event(&mut self, event: &OverlayEvent, catalog: Option<&DoodadCatalog>, outer_buffer: i32) {
        self.live_preview = event.live_preview;
        if event.cancel_mode {
            self.live_preview = None;
            if self.placing.is_some() {
                self.placing = None;
            } else {
                self.moving_selected = false;
            }
            return;
        }
        if event.toggle_move_mode {
            self.live_preview = None;
            if self.selected.is_some() {
                self.moving_selected = !self.moving_selected;
                if self.moving_selected {
                    self.placing = None;
                }
            }
            return;
        }
        if event.delete {
            self.moving_selected = false;
            self.delete_selected();
            return;
        }
        if event.duplicate {
            self.moving_selected = false;
            self.duplicate_selected();
            return;
        }
        if event.deselect {
            self.selected = None;
            self.moving_selected = false;
            self.live_preview = None;
            return;
        }
        if let Some(world) = event.moved_selected.or(event.shift_clicked_ground) {
            self.move_selected_to_world(world, outer_buffer);
            self.moving_selected = false;
            self.live_preview = None;
            return;
        }
        if let Some(rad) = event.rotated_selected {
            self.live_preview = None;
            if let Some(idx) = self.selected {
                let deg = rad.to_degrees();
                self.mutate_transform(|h| {
                    if let Some(d) = h.doodads.get_mut(idx) {
                        d.set_angle_degrees(deg);
                    }
                });
            }
            return;
        }
        if let Some(delta) = event.rotate_delta_deg {
            if self.placing.is_some() {
                self.placing_angle_deg = (self.placing_angle_deg + delta).rem_euclid(360.0);
            } else if let Some(idx) = self.selected {
                self.mutate_transform(|h| {
                    if let Some(d) = h.doodads.get_mut(idx) {
                        let next = d.angle_degrees() + delta;
                        d.set_angle_degrees(next);
                    }
                });
            }
            return;
        }
        if event.variation_delta != 0 {
            if let Some(p) = &self.placing {
                let count = p.variations.len().max(1);
                if count > 1 {
                    self.placing_variation = (self.placing_variation as isize + event.variation_delta as isize).rem_euclid(count as isize) as usize;
                }
            } else if let Some(idx) = self.selected {
                let count = self
                    .draft
                    .as_ref()
                    .and_then(|h| h.doodads.get(idx))
                    .and_then(|d| catalog.and_then(|c| c.resolve(d)))
                    .map_or(1, |a| a.variations.len().max(1));
                if count > 1 {
                    self.mutate_structure(|h| {
                        if let Some(d) = h.doodads.get_mut(idx) {
                            let next = (d.variation() as isize + event.variation_delta as isize).rem_euclid(count as isize) as usize;
                            d.set_variation(next);
                        }
                    });
                }
            }
            return;
        }
        if event.toggle_flip {
            if self.placing.is_some() {
                self.placing_flipped = !self.placing_flipped;
            } else if let Some(idx) = self.selected {
                self.mutate_transform(|h| {
                    if let Some(d) = h.doodads.get_mut(idx) {
                        let next = !d.flipped();
                        d.set_flipped(next);
                    }
                });
            }
            return;
        }
        if let Some(world) = event.clicked_ground {
            if let Some(asset) = self.placing.clone() {
                self.place_at_world(&asset, world, outer_buffer);
            }
            return;
        }
        if let Some(idx) = event.clicked_marker {
            self.selected = Some(idx);
            self.moving_selected = false;
            self.live_preview = None;
            self.tab = Tab::Placed;
        }
    }

    pub fn markers(
        &self,
        outer_buffer: i32,
        doodad_bounds: &[Option<([f32; 3], [f32; 3])>],
        ground_z: &dyn Fn([f32; 2]) -> f32,
    ) -> Vec<DoodadMarker> {
        let Some(draft) = self.draft.as_ref() else { return Vec::new() };
        draft
            .doodads
            .iter()
            .enumerate()
            .map(|(index, d)| {
                let xy = grid_to_world(d.x, d.y, outer_buffer);
                let z = ground_z(xy);
                let bounds = self
                    .built_slots
                    .get(index)
                    .copied()
                    .flatten()
                    .and_then(|slot| doodad_bounds.get(slot).copied().flatten());
                DoodadMarker {
                    index,
                    pos: [xy[0], xy[1], z],
                    angle: d.angle_radians(),
                    flipped: d.flipped(),
                    selected: self.selected == Some(index),
                    label: d.name.clone(),
                    bounds,
                }
            })
            .collect()
    }

    /// Shows the editor side panel (selected decoration inspector + Placed/Catalog tabs).
    pub fn show_panel(&mut self, ui: &mut egui::Ui, catalog: Option<&DoodadCatalog>, center_world: [f32; 3], outer_buffer: i32) {
        let dark = ui.visuals().dark_mode;
        let muted = if dark { Color32::from_rgb(142, 144, 156) } else { Color32::from_rgb(104, 108, 120) };
        let card_fill = if dark { Color32::from_rgb(24, 24, 30) } else { Color32::from_rgb(244, 245, 249) };
        let card_stroke = egui::Stroke::new(1.0_f32, if dark { Color32::from_rgb(44, 44, 54) } else { Color32::from_rgb(218, 221, 230) });

        // Handle keyboard shortcuts when no text box has focus.
        if !ui.ctx().wants_keyboard_input() {
            let (undo, redo, del, rot_ccw, rot_cw, mv, flip, dup, esc) = ui.input(|i| {
                let ctrl = i.modifiers.ctrl || i.modifiers.command;
                (
                    ctrl && i.key_pressed(egui::Key::Z) && !i.modifiers.shift,
                    ctrl && (i.key_pressed(egui::Key::Y) || (i.modifiers.shift && i.key_pressed(egui::Key::Z))),
                    i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace),
                    !ctrl && i.key_pressed(egui::Key::Q),
                    !ctrl && (i.key_pressed(egui::Key::E) || i.key_pressed(egui::Key::R)),
                    !ctrl && i.key_pressed(egui::Key::M),
                    !ctrl && i.key_pressed(egui::Key::F),
                    !ctrl && i.key_pressed(egui::Key::D),
                    i.key_pressed(egui::Key::Escape),
                )
            });
            if undo {
                self.undo();
            } else if redo {
                self.redo();
            } else if del {
                self.moving_selected = false;
                self.delete_selected();
            } else if rot_ccw || rot_cw {
                let delta = if rot_ccw { -45.0 } else { 45.0 };
                if self.placing.is_some() {
                    self.placing_angle_deg = (self.placing_angle_deg + delta).rem_euclid(360.0);
                } else if let Some(idx) = self.selected {
                    self.mutate_transform(|h| {
                        if let Some(d) = h.doodads.get_mut(idx) {
                            let next = d.angle_degrees() + delta;
                            d.set_angle_degrees(next);
                        }
                    });
                }
            } else if mv && self.selected.is_some() {
                self.moving_selected = !self.moving_selected;
                if self.moving_selected {
                    self.placing = None;
                } else {
                    self.live_preview = None;
                }
            } else if flip {
                if self.placing.is_some() {
                    self.placing_flipped = !self.placing_flipped;
                } else if let Some(idx) = self.selected {
                    self.mutate_transform(|h| {
                        if let Some(d) = h.doodads.get_mut(idx) {
                            let next = !d.flipped();
                            d.set_flipped(next);
                        }
                    });
                }
            } else if dup && self.selected.is_some() {
                self.duplicate_selected();
            } else if esc {
                if self.placing.is_some() {
                    self.placing = None;
                } else if self.moving_selected {
                    self.moving_selected = false;
                } else {
                    self.selected = None;
                }
            }
        }

        ui.add_space(4.0);
        // Top action strip: Undo, Redo, Export, and MTX counter.
        let mtx_ink = if dark { Color32::from_rgb(250, 204, 21) } else { Color32::from_rgb(180, 83, 9) };
        ui.horizontal(|ui| {
            if ui.add_enabled(!self.undo.is_empty(), egui::Button::new("Undo")).on_hover_text("Ctrl+Z").clicked() {
                self.undo();
            }
            if ui.add_enabled(!self.redo.is_empty(), egui::Button::new("Redo")).on_hover_text("Ctrl+Y").clicked() {
                self.redo();
            }
            ui.checkbox(&mut self.show_markers, "Dots").on_hover_text("Show unselected decoration dots in the 3D view");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Export...").on_hover_text("Export .hideout file").clicked() {
                    self.export_dialog();
                }
            });
        });
        if let (Some(draft), Some(cat)) = (self.draft.as_ref(), catalog) {
            let mtx_count = draft.doodads.iter().filter(|d| cat.resolve(d).is_some_and(|a| a.is_mtx)).count();
            if mtx_count > 0 {
                ui.label(RichText::new(format!("Contains {mtx_count} MTX decoration{}", if mtx_count == 1 { "" } else { "s" })).small().color(mtx_ink));
            }
        }
        if let Some(status) = &self.status {
            ui.label(RichText::new(status).small().color(Color32::from_rgb(74, 222, 128)));
        }
        ui.add_space(4.0);

        // Armed placement banner.
        if let Some(placing) = self.placing.clone() {
            let accent = if dark { Color32::from_rgb(74, 222, 128) } else { Color32::from_rgb(21, 128, 61) };
            egui::Frame::none()
                .fill(accent.gamma_multiply(0.12))
                .stroke(egui::Stroke::new(1.0_f32, accent.gamma_multiply(0.45)))
                .rounding(egui::Rounding::same(6.0))
                .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("Placing: {}", placing.name)).small().strong().color(accent));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Done").clicked() {
                                self.placing = None;
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Click ground in 3D view").small().color(muted));
                        if ui.small_button("Drop at center").clicked() {
                            self.place_at_world(&placing, center_world, outer_buffer);
                        }
                    });
                });
            ui.add_space(6.0);
        }

        // Selected decoration inspector card.
        if let Some(idx) = self.selected {
            let current = self.draft.as_ref().and_then(|d| d.doodads.get(idx)).cloned();
            if let Some(mut d) = current {
                let resolved_asset = catalog.and_then(|c| c.resolve(&d));
                let var_count = resolved_asset.map_or(1, |a| a.variations.len().max(1));
                let is_mtx = resolved_asset.is_some_and(|a| a.is_mtx);
                let mut changed = false;
                let mut var_changed = false;
                let mut do_dup = false;
                let mut do_del = false;
                egui::Frame::none()
                    .fill(card_fill)
                    .stroke(card_stroke)
                    .rounding(egui::Rounding::same(6.0))
                    .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.add(egui::Label::new(RichText::new(&d.name).strong()).truncate());
                            if is_mtx {
                                egui::Frame::none()
                                    .fill(mtx_ink.gamma_multiply(0.15))
                                    .rounding(egui::Rounding::same(3.0))
                                    .inner_margin(egui::Margin::symmetric(4.0, 0.5))
                                    .show(ui, |ui| ui.label(RichText::new("MTX").size(9.5).color(mtx_ink)));
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Delete").on_hover_text("Del").clicked() {
                                    do_del = true;
                                }
                                if ui.small_button("Dup").on_hover_text("Duplicate decoration").clicked() {
                                    do_dup = true;
                                }
                            });
                        });
                        ui.label(RichText::new("Drag 3D gizmo to move/rotate · R +45° · Del remove").size(10.5).color(muted));
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("X").small().color(muted));
                            if ui.add(egui::DragValue::new(&mut d.x).speed(1.0)).changed() {
                                changed = true;
                            }
                            ui.add_space(6.0);
                            ui.label(RichText::new("Y").small().color(muted));
                            if ui.add(egui::DragValue::new(&mut d.y).speed(1.0)).changed() {
                                changed = true;
                            }
                        });
                        ui.add_space(2.0);
                        let mut deg = d.angle_degrees();
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Angle").small().color(muted));
                            if ui.add(egui::Slider::new(&mut deg, 0.0..=359.0).suffix("°").fixed_decimals(0)).changed() {
                                d.set_angle_degrees(deg);
                                changed = true;
                            }
                        });
                        ui.horizontal(|ui| {
                            for delta in [-90.0_f32, -45.0, 45.0, 90.0] {
                                let label = if delta > 0.0 { format!("+{:.0}°", delta) } else { format!("{:.0}°", delta) };
                                if ui.small_button(label).clicked() {
                                    let next = d.angle_degrees() + delta;
                                    d.set_angle_degrees(next);
                                    changed = true;
                                }
                            }
                        });
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            let mut var = d.variation();
                            if var_count > 1 {
                                ui.label(RichText::new(format!("Var ({}/{})", var + 1, var_count)).small().color(muted));
                                if ui.small_button("-").clicked() {
                                    var = (var + var_count - 1) % var_count;
                                    d.set_variation(var);
                                    var_changed = true;
                                }
                                if ui.small_button("+").clicked() {
                                    var = (var + 1) % var_count;
                                    d.set_variation(var);
                                    var_changed = true;
                                }
                            }
                            let mut flipped = d.flipped();
                            if ui.checkbox(&mut flipped, "Flip").changed() {
                                d.set_flipped(flipped);
                                changed = true;
                            }
                        });
                    });
                if do_del {
                    self.delete_selected();
                } else if do_dup {
                    self.duplicate_selected();
                } else if var_changed {
                    self.mutate_structure(|h| {
                        if let Some(slot) = h.doodads.get_mut(idx) {
                            *slot = d;
                        }
                    });
                } else if changed {
                    self.mutate_transform(|h| {
                        if let Some(slot) = h.doodads.get_mut(idx) {
                            *slot = d;
                        }
                    });
                }
                ui.add_space(6.0);
            }
        }

        // Tabs: Placed vs Add decoration catalog.
        let placed_count = self.draft.as_ref().map_or(0, |d| d.doodads.len());
        let catalog_label = match catalog {
            Some(c) if !c.is_empty() => format!("Add ({})", c.entries().len()),
            _ => "Add".to_string(),
        };
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Placed, format!("Placed ({placed_count})"));
            ui.selectable_value(&mut self.tab, Tab::Catalog, catalog_label);
        });
        ui.separator();

        match self.tab {
            Tab::Placed => self.show_placed_list(ui, catalog, dark, muted, mtx_ink),
            Tab::Catalog => self.show_catalog_list(ui, catalog, dark, muted, mtx_ink),
        }
    }

    fn show_placed_list(&mut self, ui: &mut egui::Ui, catalog: Option<&DoodadCatalog>, dark: bool, muted: Color32, mtx_ink: Color32) {
        ui.add(egui::TextEdit::singleline(&mut self.placed_filter).hint_text("Filter placed doodads").desired_width(f32::INFINITY));
        ui.add_space(4.0);
        let Some(draft) = self.draft.as_ref() else { return };
        if draft.doodads.is_empty() {
            ui.label(RichText::new("No decorations placed yet.").small().color(muted));
            ui.add_space(4.0);
            if ui.button("Browse decorations to add").clicked() {
                self.tab = Tab::Catalog;
            }
            return;
        }
        let needle = self.placed_filter.trim().to_ascii_lowercase();
        let indices: Vec<usize> = draft
            .doodads
            .iter()
            .enumerate()
            .filter(|(_, d)| needle.is_empty() || d.name.to_ascii_lowercase().contains(&needle))
            .map(|(i, _)| i)
            .collect();
        if indices.is_empty() {
            ui.label(RichText::new("No placed decorations match.").small().color(muted));
            return;
        }
        let mut clicked = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().id_salt("hideout_editor_placed").auto_shrink([false, false]).show_rows(ui, LIST_ROW_H, indices.len(), |ui, range| {
                for &idx in &indices[range] {
                    let d = &draft.doodads[idx];
                    let selected = self.selected == Some(idx);
                    let is_mtx = catalog.and_then(|c| c.resolve(d)).is_some_and(|a| a.is_mtx);
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), LIST_ROW_H), egui::Sense::click());
                    if selected {
                        ui.painter().rect_filled(rect, 3.0, ui.visuals().selection.bg_fill);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 3.0, if dark { Color32::from_rgb(30, 32, 40) } else { Color32::from_rgb(235, 238, 245) });
                    }
                    let coords = if is_mtx { format!("MTX · {},{}", d.x, d.y) } else { format!("{},{}", d.x, d.y) };
                    let c_galley = ui.painter().layout_no_wrap(coords, egui::FontId::monospace(10.0), if is_mtx { mtx_ink } else { muted });
                    let mut job = egui::text::LayoutJob::simple_singleline(d.name.clone(), egui::FontId::proportional(12.0), if selected { ui.visuals().strong_text_color() } else { ui.visuals().text_color() });
                    job.wrap = egui::text::TextWrapping { max_width: (rect.width() - c_galley.size().x - 16.0).max(40.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
                    let n_galley = ui.painter().layout_job(job);
                    ui.painter().galley(egui::pos2(rect.left() + 6.0, rect.center().y - n_galley.size().y * 0.5), n_galley, Color32::PLACEHOLDER);
                    ui.painter().galley(egui::pos2(rect.right() - c_galley.size().x - 6.0, rect.center().y - c_galley.size().y * 0.5), c_galley, Color32::PLACEHOLDER);
                    if resp.clicked() {
                        clicked = Some(idx);
                    }
                }
            });
        });
        if let Some(idx) = clicked {
            self.selected = Some(idx);
        }
    }

    fn show_catalog_list(&mut self, ui: &mut egui::Ui, catalog: Option<&DoodadCatalog>, dark: bool, muted: Color32, mtx_ink: Color32) {
        let Some(catalog) = catalog.filter(|c| !c.entries().is_empty()) else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Loading decoration catalog...").small().color(muted));
            });
            return;
        };
        ui.add(egui::TextEdit::singleline(&mut self.catalog_filter).hint_text("Search name, category, or tag...").desired_width(f32::INFINITY));
        ui.add_space(4.0);
        // Ownership filter (All / Free / MTX) + Category dropdown.
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.ownership_filter, OwnershipFilter::All, "All");
            ui.selectable_value(&mut self.ownership_filter, OwnershipFilter::Free, "Free");
            ui.selectable_value(&mut self.ownership_filter, OwnershipFilter::Mtx, "MTX");
        });
        let categories = catalog.categories(
            self.ownership_filter == OwnershipFilter::Free,
            self.ownership_filter == OwnershipFilter::Mtx,
        );
        if let Some(sel) = &self.category_filter {
            if !categories.iter().any(|c| c == sel) {
                self.category_filter = None;
            }
        }
        let cat_label = self.category_filter.as_deref().unwrap_or("All categories");
        egui::ComboBox::from_id_salt("hideout_editor_category")
            .selected_text(cat_label)
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.category_filter, None, "All categories");
                for cat in &categories {
                    ui.selectable_value(&mut self.category_filter, Some(cat.clone()), cat);
                }
            });
        ui.add_space(4.0);

        let words: Vec<String> = self.catalog_filter.split_whitespace().map(str::to_ascii_lowercase).collect();
        let entries = catalog.entries();
        let matched: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                match self.ownership_filter {
                    OwnershipFilter::All => {}
                    OwnershipFilter::Free => if e.is_mtx { return false; }
                    OwnershipFilter::Mtx => if !e.is_mtx { return false; }
                }
                if let Some(cat) = &self.category_filter {
                    if &e.category != cat {
                        return false;
                    }
                }
                if words.is_empty() {
                    return true;
                }
                let n = e.name.to_ascii_lowercase();
                let c = e.category.to_ascii_lowercase();
                words.iter().all(|w| n.contains(w.as_str()) || c.contains(w.as_str()) || e.tags.iter().any(|t| t.to_ascii_lowercase().contains(w.as_str())))
            })
            .map(|(i, _)| i)
            .collect();
        if matched.is_empty() {
            ui.label(RichText::new("No matching decorations.").small().color(muted));
            return;
        }
        let mut arm: Option<DoodadAsset> = None;
        let armed_hash = self.placing.as_ref().map(|p| p.hash);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().id_salt("hideout_editor_catalog").auto_shrink([false, false]).show_rows(ui, LIST_ROW_H, matched.len(), |ui, range| {
                for &idx in &matched[range] {
                    let entry = &entries[idx];
                    let active = armed_hash == Some(entry.hash);
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), LIST_ROW_H), egui::Sense::click());
                    if active {
                        ui.painter().rect_filled(rect, 3.0, ui.visuals().selection.bg_fill);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 3.0, if dark { Color32::from_rgb(30, 32, 40) } else { Color32::from_rgb(235, 238, 245) });
                    }
                    let green = if dark { Color32::from_rgb(74, 222, 128) } else { Color32::from_rgb(21, 128, 61) };
                    let (tag, tag_color) = if active {
                        ("Placing".to_string(), green)
                    } else if resp.hovered() {
                        ("+ Place".to_string(), green)
                    } else {
                        let mut t = if entry.variations.len() > 1 {
                            format!("{} · {}v", entry.category, entry.variations.len())
                        } else {
                            entry.category.clone()
                        };
                        if entry.is_mtx {
                            t = format!("MTX · {t}");
                        }
                        (t, if entry.is_mtx { mtx_ink } else { muted })
                    };
                    let t_galley = ui.painter().layout_no_wrap(tag, egui::FontId::proportional(10.0), tag_color);
                    let mut job = egui::text::LayoutJob::simple_singleline(entry.name.clone(), egui::FontId::proportional(12.0), if active { ui.visuals().strong_text_color() } else { ui.visuals().text_color() });
                    job.wrap = egui::text::TextWrapping { max_width: (rect.width() - t_galley.size().x - 16.0).max(40.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
                    let n_galley = ui.painter().layout_job(job);
                    ui.painter().galley(egui::pos2(rect.left() + 6.0, rect.center().y - n_galley.size().y * 0.5), n_galley, Color32::PLACEHOLDER);
                    ui.painter().galley(egui::pos2(rect.right() - t_galley.size().x - 6.0, rect.center().y - t_galley.size().y * 0.5), t_galley, Color32::PLACEHOLDER);
                    if resp.on_hover_text("Click to place on the hideout floor (Q/E rotate, Esc cancel)").clicked() {
                        arm = Some(entry.clone());
                    }
                }
            });
        });
        if let Some(asset) = arm {
            self.arm_placing(asset);
        }
    }

    fn export_dialog(&mut self) {
        let Some(draft) = self.draft.as_ref() else { return };
        let default_name = if draft.hideout_name.is_empty() {
            "custom.hideout".to_string()
        } else {
            let safe: String = draft
                .hideout_name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == ' ' || c == '-' || c == '_' { c } else { '_' })
                .collect();
            format!("{safe}.hideout")
        };
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(default_name)
            .add_filter("Hideout", &["hideout"])
            .save_file()
        {
            let text = crate::parsers::hideout::serialize(draft);
            match std::fs::write(&path, text) {
                Ok(()) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.status = Some(format!("Exported {name} ({} doodads)", draft.doodads.len()));
                }
                Err(e) => self.status = Some(format!("Export failed: {e}")),
            }
        }
    }
}

pub fn grid_to_world(x: i32, y: i32, outer_buffer: i32) -> [f32; 2] {
    let offset = outer_buffer * STEPS as i32;
    [(x - offset) as f32 * TILE / STEPS, (y - offset) as f32 * TILE / STEPS]
}

pub fn world_to_grid(world: [f32; 3], outer_buffer: i32) -> (i32, i32) {
    let offset = outer_buffer * STEPS as i32;
    ((world[0] * STEPS / TILE).round() as i32 + offset, (world[1] * STEPS / TILE).round() as i32 + offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_and_world_coordinates_round_trip() {
        let xy = grid_to_world(215, 340, 0);
        assert_eq!(world_to_grid([xy[0], xy[1], 0.0], 0), (215, 340));
        let xy_buf = grid_to_world(380, 439, 7);
        assert_eq!(world_to_grid([xy_buf[0], xy_buf[1], 0.0], 7), (380, 439));
        assert!((xy_buf[0] - (380 - 161) as f32 * TILE / STEPS).abs() < 1e-3);
    }

    #[test]
    fn editor_undo_redo_and_duplicate_work() {
        let mut editor = HideoutEditor::default();
        let base = HideoutFile {
            version: 1,
            language: "English".to_string(),
            hideout_name: "Test Hideout".to_string(),
            hideout_hash: 123,
            doodads: vec![PlacedDoodad { name: "Stash".to_string(), hash: 99, x: 100, y: 100, r: 0, fv: 0 }],
        };
        editor.open_for("HideoutTest", base);
        editor.selected = Some(0);
        editor.duplicate_selected();
        assert_eq!(editor.draft.as_ref().unwrap().doodads.len(), 2);
        assert_eq!(editor.selected, Some(1));
        editor.undo();
        assert_eq!(editor.draft.as_ref().unwrap().doodads.len(), 1);
        editor.redo();
        assert_eq!(editor.draft.as_ref().unwrap().doodads.len(), 2);
        editor.delete_selected();
        assert_eq!(editor.draft.as_ref().unwrap().doodads.len(), 1);
    }

    #[test]
    fn empty_hideout_editor_opens_catalog_and_paints_placeable_doodads() {
        let catalog = DoodadCatalog::from_entries(vec![
            DoodadAsset {
                name: "Stash".to_string(),
                hash: 1,
                category: "Utility".to_string(),
                tags: vec!["Utility".to_string()],
                is_mtx: false,
                variations: Vec::new(),
                inherits_from: "Metadata/MiscellaneousObjects/Stash.ot".to_string(),
            },
            DoodadAsset {
                name: "Glow Worms".to_string(),
                hash: 2,
                category: "Effects".to_string(),
                tags: vec!["Shop".to_string()],
                is_mtx: true,
                variations: vec!["a.ao".to_string()],
                inherits_from: String::new(),
            },
        ]);
        let mut editor = HideoutEditor::default();
        editor.open_for(
            "HideoutTest",
            HideoutFile {
                version: 1,
                language: "English".to_string(),
                hideout_name: "Test Hideout".to_string(),
                hideout_hash: 123,
                doodads: Vec::new(),
            },
        );
        let editor = std::cell::RefCell::new(editor);
        let text = crate::ui::patch_page::painted_text(|ui| {
            egui::SidePanel::left("test_editor_panel").default_width(290.0).show_inside(ui, |ui| {
                editor.borrow_mut().show_panel(ui, Some(&catalog), [0.0; 3], 7);
            });
        });
        assert!(text.contains("Add (2)"), "expected Add (2) tab: {text}");
        assert!(text.contains("Stash"), "expected free Stash in default Free catalog list: {text}");
        assert!(!text.contains("Glow Worms"), "expected MTX item filtered out in default Free view: {text}");
        editor.borrow_mut().ownership_filter = OwnershipFilter::All;
        let all_text = crate::ui::patch_page::painted_text(|ui| {
            egui::SidePanel::left("test_editor_panel_all").default_width(290.0).show_inside(ui, |ui| {
                editor.borrow_mut().show_panel(ui, Some(&catalog), [0.0; 3], 7);
            });
        });
        assert!(all_text.contains("Glow Worms"), "expected Glow Worms in All catalog list: {all_text}");
        assert!(all_text.contains("MTX"), "expected MTX tag in All catalog list: {all_text}");
    }

    #[test]
    fn placing_preview_rotates_varies_flips_and_stamps_with_preview_settings() {
        let asset = DoodadAsset {
            name: "Fern".to_string(),
            hash: 42,
            category: "Forest".to_string(),
            tags: Vec::new(),
            is_mtx: false,
            variations: vec!["a.ao".to_string(), "b.ao".to_string()],
            inherits_from: String::new(),
        };
        let mut editor = HideoutEditor::default();
        editor.open_for(
            "HideoutTest",
            HideoutFile { version: 1, language: "English".to_string(), hideout_name: "Test".to_string(), hideout_hash: 1, doodads: Vec::new() },
        );
        editor.arm_placing(asset);
        editor.apply_overlay_event(&OverlayEvent { rotate_delta_deg: Some(90.0), ..Default::default() }, None, 7);
        editor.apply_overlay_event(&OverlayEvent { variation_delta: 1, ..Default::default() }, None, 7);
        editor.apply_overlay_event(&OverlayEvent { toggle_flip: true, ..Default::default() }, None, 7);
        let pos = grid_to_world(380, 439, 7);
        editor.apply_overlay_event(&OverlayEvent { clicked_ground: Some([pos[0], pos[1], 0.0]), ..Default::default() }, None, 7);
        let placed = &editor.draft.as_ref().unwrap().doodads[0];
        assert_eq!((placed.x, placed.y), (380, 439));
        assert!((placed.angle_degrees() - 90.0).abs() < 0.5);
        assert_eq!(placed.variation(), 1);
        assert!(placed.flipped());
        editor.apply_overlay_event(&OverlayEvent { cancel_mode: true, ..Default::default() }, None, 7);
        assert!(editor.placing.is_none());
    }

    #[test]
    fn overlay_gizmo_and_hud_events_move_rotate_vary_flip_and_delete() {
        let catalog = DoodadCatalog::from_entries(vec![DoodadAsset {
            name: "Fern".to_string(),
            hash: 42,
            category: "Forest".to_string(),
            tags: Vec::new(),
            is_mtx: false,
            variations: vec!["a.ao".to_string(), "b.ao".to_string(), "c.ao".to_string()],
            inherits_from: String::new(),
        }]);
        let mut editor = HideoutEditor::default();
        editor.open_for(
            "HideoutTest",
            HideoutFile {
                version: 1,
                language: "English".to_string(),
                hideout_name: "Test".to_string(),
                hideout_hash: 1,
                doodads: vec![PlacedDoodad { name: "Fern".to_string(), hash: 42, x: 380, y: 439, r: 0, fv: 0 }],
            },
        );
        editor.apply_overlay_event(&OverlayEvent { clicked_marker: Some(0), ..Default::default() }, Some(&catalog), 7);
        assert_eq!(editor.selected, Some(0));

        let target_world = grid_to_world(400, 460, 7);
        editor.apply_overlay_event(&OverlayEvent { moved_selected: Some([target_world[0], target_world[1], 0.0]), ..Default::default() }, Some(&catalog), 7);
        let d = &editor.draft.as_ref().unwrap().doodads[0];
        assert_eq!((d.x, d.y), (400, 460));

        editor.apply_overlay_event(&OverlayEvent { rotated_selected: Some(std::f32::consts::FRAC_PI_2), ..Default::default() }, Some(&catalog), 7);
        assert!((editor.draft.as_ref().unwrap().doodads[0].angle_degrees() - 90.0).abs() < 0.5);

        editor.apply_overlay_event(&OverlayEvent { variation_delta: 1, ..Default::default() }, Some(&catalog), 7);
        assert_eq!(editor.draft.as_ref().unwrap().doodads[0].variation(), 1);

        editor.apply_overlay_event(&OverlayEvent { toggle_flip: true, ..Default::default() }, Some(&catalog), 7);
        assert!(editor.draft.as_ref().unwrap().doodads[0].flipped());

        editor.apply_overlay_event(&OverlayEvent { duplicate: true, ..Default::default() }, Some(&catalog), 7);
        assert_eq!(editor.draft.as_ref().unwrap().doodads.len(), 2);

        editor.apply_overlay_event(&OverlayEvent { delete: true, ..Default::default() }, Some(&catalog), 7);
        assert_eq!(editor.draft.as_ref().unwrap().doodads.len(), 1);

        editor.apply_overlay_event(&OverlayEvent { deselect: true, ..Default::default() }, Some(&catalog), 7);
        assert_eq!(editor.selected, None);
    }

    #[test]
    fn move_rotate_flip_and_delete_keep_built_base_unchanged_and_update_gpu_overrides() {
        let mut editor = HideoutEditor::default();
        editor.open_for(
            "HideoutTest",
            HideoutFile {
                version: 1,
                language: "English".to_string(),
                hideout_name: "Test".to_string(),
                hideout_hash: 1,
                doodads: vec![
                    PlacedDoodad { name: "Stash".to_string(), hash: 1, x: 380, y: 439, r: 0, fv: 0 },
                    PlacedDoodad { name: "Fern".to_string(), hash: 2, x: 390, y: 440, r: 0, fv: 0 },
                ],
            },
        );
        let initial_base = Arc::clone(editor.built_base.as_ref().unwrap());
        editor.selected = Some(0);
        let target = grid_to_world(410, 450, 7);
        editor.move_selected_to_world([target[0], target[1], 0.0], 7);
        editor.apply_overlay_event(&OverlayEvent { rotate_delta_deg: Some(90.0), ..Default::default() }, None, 7);
        editor.apply_overlay_event(&OverlayEvent { toggle_flip: true, ..Default::default() }, None, 7);
        assert!(Arc::ptr_eq(&initial_base, editor.built_base.as_ref().unwrap()), "transform edits must not trigger scene rebuild");

        let ovr = editor.gpu_overrides(7, &|_| -203.0).unwrap();
        assert_eq!(ovr.len(), 2);
        let t0 = ovr[0].unwrap();
        assert!((t0.at[0] - target[0]).abs() < 1e-2 && (t0.at[2] - -203.0).abs() < 1e-2);
        assert!(t0.flipped);

        // Deleting slot 0 keeps built_base intact and marks slot 0 None for GPU hiding.
        editor.delete_selected();
        assert!(Arc::ptr_eq(&initial_base, editor.built_base.as_ref().unwrap()), "delete must not trigger scene rebuild");
        let ovr_after_del = editor.gpu_overrides(7, &|_| -203.0).unwrap();
        assert!(ovr_after_del[0].is_none());
        assert!(ovr_after_del[1].is_some());

        // Undoing delete restores slot 0 without rebuilding!
        editor.undo();
        assert!(Arc::ptr_eq(&initial_base, editor.built_base.as_ref().unwrap()), "undoing delete must reuse built_base");
        assert!(editor.gpu_overrides(7, &|_| -203.0).unwrap()[0].is_some());
    }
}
