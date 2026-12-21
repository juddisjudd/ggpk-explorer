//! Dedicated Hideouts page: browse, preview, import, edit, and export hideouts in 3D.

use crate::bundles::index::Index;
use crate::bundles::steam::SteamBundleLoader;
use crate::dat::schema::Schema;
use crate::ggpk::reader::GgpkReader;
use crate::level_gen::client::Layout;
use crate::parsers::hideout::HideoutFile;
use crate::ui::components::hint;
use crate::ui::components::modal::shade;
use crate::ui::hideout_editor::HideoutEditor;
use crate::ui::levels_page::{
    beta_tag, forget_other_patches, kept_layout, layout_path, scan_cached_seeds, Area, Group, Many, STARTED,
};
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

const ROW_HEIGHT: f32 = 24.0;
const HIDEOUT_SEED: u32 = 1;

pub struct Sources<'a> {
    pub index: &'a Arc<Index>,
    pub reader: Option<&'a Arc<GgpkReader>>,
    pub steam: Option<&'a SteamBundleLoader>,
    pub schema: Option<&'a Schema>,
    pub is_poe2: bool,
    pub install: Option<std::path::PathBuf>,
    pub keep: std::path::PathBuf,
}

#[derive(Clone)]
pub enum HideoutDecorations {
    None,
    Preset(String),
    Loaded(Arc<HideoutFile>),
}

#[derive(Default)]
pub struct HideoutsActions {
    pub open: Option<String>,
}

pub type Draw<'a> = dyn FnMut(&mut egui::Ui, &Area, Option<&Arc<Layout>>, HideoutDecorations, Option<&mut HideoutEditor>) + 'a;

type Loaded = Result<Arc<Vec<Area>>, String>;
type Key = (String, u8, u32);

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum OwnershipFilter {
    #[default]
    All,
    Free,
    Mtx,
}

enum Event {
    Step(&'static str),
    Done(Result<Layout, String>),
}

struct WorkRequest {
    id: String,
    level: u8,
    seed: u32,
    tx: Sender<Event>,
    ctx: egui::Context,
}

struct Worker {
    install: Option<std::path::PathBuf>,
    keep: std::path::PathBuf,
    tx: Sender<WorkRequest>,
}

struct Job {
    key: Key,
    name: String,
    step: &'static str,
    started: std::time::Instant,
    rx: Receiver<Event>,
}

pub fn is_hideout_row(is_town: bool, is_hideout: bool, is_map_area: bool, id: &str) -> bool {
    if is_town || id.ends_with("_Claimable") || id.starts_with("MapHideout") {
        return false;
    }
    if is_hideout {
        return true;
    }
    if is_map_area {
        return false;
    }
    id.contains("Hideout")
}

pub fn read_hideouts(
    source: &dyn crate::dat::relational::FileSource,
    many: &Many<'_>,
    schema: &Schema,
    is_poe2: bool,
) -> Result<Vec<Area>, String> {
    let tables = crate::dat::relational::RelationalReader::new(source, schema, is_poe2);
    let areas = tables.table("WorldAreas").ok_or("This install has no WorldAreas table.")?;
    if areas.fit.is_broken() {
        return Err("The WorldAreas table does not fit the schema on this patch, so hideouts cannot be listed.".to_string());
    }
    let topologies = areas.require(&["Topologies", "TopologiesKeys"])?;
    let hideout_infos = crate::parsers::hideout::hideouts_by_area(source, schema, is_poe2);
    let mut listed: Vec<Area> = Vec::new();
    for row in areas.rows() {
        if !is_hideout_row(row.bool("IsTown"), row.bool("IsHideout"), row.bool("IsMapArea"), row.id()) {
            continue;
        }
        let Some(graph) = tables
            .deref_list(row, topologies)
            .first()
            .map(|t| t.row().string("DGRFile"))
            .filter(|g| !g.is_empty())
        else {
            continue;
        };
        let name = Some(row.string("Name"))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| row.id().to_string());
        let env = tables
            .deref(row, "Environment")
            .map(|e| e.row().string("Base_ENVFile"))
            .unwrap_or_default();
        let level = row.int("AreaLevel").clamp(1, 255) as u8;
        let info = hideout_infos.get(row.id());
        let hideout_file = info.map(|i| i.file.clone()).filter(|f| !f.is_empty());
        let hideout_hash = info.map_or(0, |i| i.hash);
        let is_mtx = info.is_some_and(|i| i.is_mtx);
        listed.push(Area {
            id: row.id().to_string(),
            name,
            group: Group::Hideout,
            graph,
            env,
            rooms: 0,
            level,
            hideout_file,
            hideout_hash,
            is_mtx,
        });
    }
    let graphs: Vec<String> = listed.iter().map(|a| a.graph.clone()).collect();
    for (area, bytes) in listed.iter_mut().zip(many(&graphs)) {
        let text = bytes
            .map(|b| crate::parsers::utils::decode_text_lossy(&b))
            .unwrap_or_default();
        area.rooms = crate::parsers::level::parse_dgr(&text).map_or(0, |g| g.nodes.len());
    }
    sort_hideouts(&mut listed);
    Ok(listed)
}

fn sort_hideouts(areas: &mut [Area]) {
    areas.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn filtered_indices(areas: &[Area], filter: &str, ownership: OwnershipFilter) -> Vec<usize> {
    let words: Vec<String> = filter.split_whitespace().map(str::to_lowercase).collect();
    areas
        .iter()
        .enumerate()
        .filter(|(_, a)| {
            let ownership_ok = match ownership {
                OwnershipFilter::All => true,
                OwnershipFilter::Free => !a.is_mtx,
                OwnershipFilter::Mtx => a.is_mtx,
            };
            if !ownership_ok {
                return false;
            }
            let name = a.name.to_lowercase();
            let id = a.id.to_lowercase();
            words.iter().all(|w| name.contains(w.as_str()) || id.contains(w.as_str()))
        })
        .map(|(i, _)| i)
        .collect()
}

fn match_imported_hideout(areas: &[Area], parsed: &HideoutFile) -> Option<usize> {
    let by_hash = |only_single: bool| {
        (parsed.hideout_hash != 0).then(|| {
            areas.iter().position(|a| {
                (if only_single { a.rooms == 1 } else { a.rooms > 0 }) && a.hideout_hash == parsed.hideout_hash
            })
        })?
    };
    let by_name = |only_single: bool| {
        (!parsed.hideout_name.is_empty()).then(|| {
            areas.iter().position(|a| {
                (if only_single { a.rooms == 1 } else { a.rooms > 0 }) && a.name.eq_ignore_ascii_case(&parsed.hideout_name)
            })
        })?
    };
    by_hash(true)
        .or_else(|| by_hash(false))
        .or_else(|| by_name(true))
        .or_else(|| by_name(false))
}

#[derive(Default)]
pub struct HideoutsPage {
    open: bool,
    focus: bool,
    filter: String,
    ownership: OwnershipFilter,
    areas: Option<Loaded>,
    loading: Option<Receiver<Loaded>>,
    selected: Option<usize>,
    read_from: usize,
    waiting_for_schema: bool,
    hide_default_decorations: bool,
    custom_by_area: HashMap<String, (String, Arc<HideoutFile>)>,
    import_error: Option<String>,
    editor: HideoutEditor,
    job: Option<Job>,
    worker: Option<Worker>,
    layouts: HashMap<Key, Result<Arc<Layout>, String>>,
    cached_keys: HashSet<Key>,
    cached_from: Option<std::path::PathBuf>,
}

impl HideoutsPage {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        self.open = true;
        self.focus = true;
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn reset(&mut self) {
        self.areas = None;
        self.loading = None;
        self.selected = None;
        self.custom_by_area.clear();
        self.import_error = None;
        self.editor.reset();
        self.job = None;
        self.worker = None;
        self.layouts.clear();
        self.cached_keys.clear();
        self.cached_from = None;
    }

    fn key_for(area: &Area) -> Key {
        (area.id.clone(), area.level, HIDEOUT_SEED)
    }

    fn is_ready(&self, area: &Area) -> bool {
        if area.rooms == 1 {
            return true;
        }
        if area.rooms == 0 {
            return false;
        }
        let key = Self::key_for(area);
        matches!(self.layouts.get(&key), Some(Ok(_))) || self.cached_keys.contains(&key)
    }

    pub fn read(&mut self, ctx: &egui::Context, sources: &Sources) {
        let key = Arc::as_ptr(sources.index) as usize;
        if self.read_from != key {
            self.reset();
            self.read_from = key;
        }
        if self.cached_from.as_deref() != Some(sources.keep.as_path()) {
            self.cached_keys.clear();
            for (area_id, seeds) in scan_cached_seeds(&sources.keep) {
                for s in seeds {
                    if s.seed == HIDEOUT_SEED {
                        self.cached_keys.insert((area_id.clone(), s.level, s.seed));
                    }
                }
            }
            self.cached_from = Some(sources.keep.clone());
        }
        if let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok(loaded) => {
                    self.selected = loaded.as_ref().ok().and_then(|areas| areas.iter().position(Area::drawable));
                    self.areas = Some(loaded);
                    self.loading = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.areas = Some(Err("Reading hideouts stopped with an error.".to_string()));
                    self.loading = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                }
            }
            return;
        }
        if self.areas.is_some() {
            return;
        }
        self.waiting_for_schema = sources.schema.is_none();
        let Some(schema) = sources.schema.cloned() else { return };
        let (tx, rx) = channel();
        self.loading = Some(rx);
        let (index, reader, steam, is_poe2, ctx) = (
            Arc::clone(sources.index),
            sources.reader.cloned(),
            sources.steam.cloned(),
            sources.is_poe2,
            ctx.clone(),
        );
        std::thread::spawn(move || {
            let one = |p: &str| {
                crate::bundles::extract::find_file_info_by_path(&index, p).and_then(|f| {
                    crate::bundles::extract::extract_bundle_file_sync(f, &index, reader.as_deref(), steam.as_ref())
                })
            };
            let many = |paths: &[String]| {
                crate::bundles::extract::extract_many(paths, &index, reader.as_deref(), steam.as_ref())
            };
            let _ = tx.send(read_hideouts(&one, &many, &schema, is_poe2).map(Arc::new));
            ctx.request_repaint();
        });
    }

    pub fn show(&mut self, ui: &mut egui::Ui, sources: Option<&Sources>, draw: &mut Draw<'_>) -> HideoutsActions {
        let loaded = sources.is_some();
        let mut actions = HideoutsActions::default();
        if let Some(sources) = sources {
            self.poll(ui.ctx(), &sources.keep);
        }
        let mut leave = !self.editor.active && crate::ui::components::modal::page_escape(ui.ctx());
        ui.horizontal(|ui| {
            ui.heading("Hideouts");
            beta_tag(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                leave |= crate::ui::components::modal::page_close(ui);
            });
        });
        if leave {
            self.open = false;
        }
        ui.add_space(4.0);
        ui.separator();

        if !loaded {
            ui.label(hint(ui, "Open a GGPK or a Steam folder first."));
            return actions;
        }
        let areas = match &self.areas {
            Some(Ok(areas)) => Arc::clone(areas),
            Some(Err(why)) => {
                ui.label(hint(ui, why));
                return actions;
            }
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(hint(
                        ui,
                        if self.waiting_for_schema {
                            "Waiting for the table schema"
                        } else {
                            "Reading hideouts"
                        },
                    ));
                });
                return actions;
            }
        };

        if !self.editor.active {
            egui::SidePanel::left("hideouts_list")
                .resizable(true)
                .default_width(270.0)
                .width_range(210.0..=440.0)
                .show_inside(ui, |ui| {
                    ui.add_space(6.0);
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut self.filter)
                            .hint_text(hint(ui, "Find a hideout"))
                            .desired_width(f32::INFINITY),
                    );
                    if std::mem::take(&mut self.focus) {
                        field.request_focus();
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let free_count = areas.iter().filter(|a| !a.is_mtx).count();
                        let mtx_count = areas.len() - free_count;
                        ui.selectable_value(&mut self.ownership, OwnershipFilter::All, format!("All ({})", areas.len()));
                        ui.selectable_value(&mut self.ownership, OwnershipFilter::Free, format!("Free ({free_count})"));
                        ui.selectable_value(&mut self.ownership, OwnershipFilter::Mtx, format!("MTX ({mtx_count})"));
                    });
                    ui.add_space(4.0);
                    let indices = filtered_indices(&areas, &self.filter, self.ownership);
                    self.step(ui, &indices, field.has_focus());
                    self.list(ui, &areas, &indices);
                });
        }

        let Some(selected_idx) = self.selected.filter(|&i| i < areas.len()) else {
            ui.add_space(8.0);
            ui.label(hint(ui, "No hideout is selected."));
            return actions;
        };

        let mut active_idx = selected_idx;
        let mut switched_idx: Option<usize> = None;
        let mut import_hideout = false;
        let mut clear_custom = false;
        let mut toggle_edit = false;
        let mut start_layout = false;

        let multi_key = (areas[active_idx].rooms > 1).then(|| Self::key_for(&areas[active_idx]));
        if let (Some(key), Some(sources)) = (&multi_key, sources) {
            if !self.layouts.contains_key(key) {
                if let Some(kept) = kept_layout(&sources.keep, key) {
                    self.cached_keys.insert(key.clone());
                    self.layouts.insert(key.clone(), Ok(Arc::new(kept)));
                }
            }
        }
        let generated_layout = multi_key
            .as_ref()
            .and_then(|k| self.layouts.get(k))
            .and_then(|r| r.as_ref().ok())
            .cloned();
        let generated_err = multi_key
            .as_ref()
            .and_then(|k| self.layouts.get(k))
            .and_then(|r| r.as_ref().err())
            .cloned();

        {
            let area = &areas[active_idx];
            if area.rooms == 0 {
                egui::Frame::none()
                    .inner_margin(egui::Margin { left: 8.0, top: 10.0, ..Default::default() })
                    .show(ui, |ui| {
                        ui.strong(&area.name);
                        ui.add_space(4.0);
                        ui.label(hint(ui, "Its room graph cannot be read, so this hideout cannot be drawn."));
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Room graph").weak());
                            crate::ui::links::labelled_link(
                                ui,
                                &area.graph[area.graph.rfind('/').map_or(0, |i| i + 1)..],
                                &area.graph,
                                &mut actions.open,
                            );
                        });
                    });
                return actions;
            }

            let can_render = area.rooms == 1 || generated_layout.is_some();
            let editing_here = can_render && self.editor.is_editing(&area.id);
            let custom_summary = self
                .custom_by_area
                .get(&area.id)
                .map(|(name, file)| (name.clone(), file.doodads.len()));
            let running_here = self.job.as_ref().is_some_and(|j| Some(&j.key) == multi_key.as_ref());
            let ready_flags: Vec<bool> = if editing_here {
                areas.iter().map(|c| self.is_ready(c)).collect()
            } else {
                Vec::new()
            };

            egui::Frame::none()
                .inner_margin(egui::Margin { left: 8.0, top: 8.0, bottom: 6.0, ..Default::default() })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if editing_here {
                            egui::ComboBox::from_id_salt("hideout_edit_switcher")
                                .selected_text(egui::RichText::new(&area.name).strong())
                                .width(220.0)
                                .show_ui(ui, |ui| {
                                    for (i, candidate) in areas.iter().enumerate() {
                                        if !ready_flags[i] {
                                            continue;
                                        }
                                        if ui.selectable_label(i == active_idx, &candidate.name).clicked() && i != active_idx {
                                            switched_idx = Some(i);
                                        }
                                    }
                                });
                        } else {
                            ui.strong(&area.name);
                        }
                        ui.add_space(8.0);
                        if can_render {
                            let mut edit_on = editing_here;
                            let edit_label = if editing_here { "Done editing" } else { "Edit hideout" };
                            if ui
                                .toggle_value(&mut edit_on, edit_label)
                                .on_hover_text("Place, move, rotate, flip, and export .hideout decorations")
                                .changed()
                            {
                                toggle_edit = true;
                            }
                            if !editing_here && custom_summary.is_none() && area.hideout_file.is_some() {
                                let mut show_default = !self.hide_default_decorations;
                                if ui.checkbox(&mut show_default, "Default decorations").changed() {
                                    self.hide_default_decorations = !show_default;
                                }
                            }
                        } else {
                            let can_start = self.job.is_none() && sources.is_some();
                            if ui
                                .add_enabled(can_start, egui::Button::new("Lay out hideout"))
                                .on_hover_text("Run the game client's generator to place all rooms of this hideout")
                                .clicked()
                            {
                                start_layout = true;
                            }
                        }
                        if ui
                            .button("Import .hideout...")
                            .on_hover_text("Load a player-exported .hideout decoration file")
                            .clicked()
                        {
                            import_hideout = true;
                        }
                        if !editing_here {
                            if let Some((name, count)) = &custom_summary {
                                ui.label(egui::RichText::new(format!("{name} ({count} doodads)")).weak());
                                if ui
                                    .button("Clear")
                                    .on_hover_text("Revert to this hideout's default decorations")
                                    .clicked()
                                {
                                    clear_custom = true;
                                }
                            }
                        }
                        if let Some(job) = &self.job {
                            ui.spinner();
                            let what = if running_here {
                                job.step.to_string()
                            } else {
                                format!("Laying out {}", job.name)
                            };
                            ui.label(hint(ui, &format!("{what}, {} s", job.started.elapsed().as_secs())));
                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
                        }
                    });
                    if let Some(err) = &self.import_error {
                        ui.label(hint(ui, err));
                    }
                    if !can_render {
                        if let Some(err) = &generated_err {
                            ui.label(hint(ui, err));
                        } else if !running_here {
                            let msg = format!(
                                "Built from {} rooms. Click Lay out hideout to run the game client's generator (saved on disk after the first run).",
                                area.rooms
                            );
                            ui.label(hint(ui, &msg));
                        }
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Room graph").weak());
                            crate::ui::links::labelled_link(
                                ui,
                                &area.graph[area.graph.rfind('/').map_or(0, |i| i + 1)..],
                                &area.graph,
                                &mut actions.open,
                            );
                        });
                    }
                });
        }

        if let Some(new_idx) = switched_idx {
            self.save_active_draft();
            self.selected = Some(new_idx);
            active_idx = new_idx;
            let next_area = &areas[new_idx];
            if self.editor.active {
                let base = self.initial_file_for(next_area, sources);
                self.editor.open_for(&next_area.id, base);
            }
        }

        if clear_custom {
            let area_id = areas[active_idx].id.clone();
            self.custom_by_area.remove(&area_id);
            self.import_error = None;
        }

        if import_hideout {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Hideout", &["hideout", "json"])
                .pick_file()
            {
                match std::fs::read(&path) {
                    Ok(bytes) => {
                        let text = crate::parsers::utils::decode_text_lossy(&bytes);
                        match crate::parsers::hideout::parse(&text) {
                            Ok(parsed) => {
                                let label = path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| "Custom".to_string());
                                if let Some(idx) = match_imported_hideout(&areas, &parsed) {
                                    if idx != active_idx {
                                        self.save_active_draft();
                                        self.selected = Some(idx);
                                        active_idx = idx;
                                    }
                                }
                                let target_id = areas[active_idx].id.clone();
                                if self.editor.active && self.is_ready(&areas[active_idx]) {
                                    self.editor.open_for(&target_id, parsed.clone());
                                }
                                self.custom_by_area.insert(target_id, (label, Arc::new(parsed)));
                                self.import_error = None;
                            }
                            Err(err) => self.import_error = Some(err),
                        }
                    }
                    Err(err) => self.import_error = Some(format!("Could not read {}: {err}", path.display())),
                }
            }
        }

        let area = &areas[active_idx];
        if start_layout {
            if let Some(sources) = sources {
                self.start(ui.ctx(), area, Self::key_for(area), sources);
            }
        }

        let active_layout = if area.rooms > 1 {
            let key = Self::key_for(area);
            if !self.layouts.contains_key(&key) {
                if let Some(sources) = sources {
                    if let Some(kept) = kept_layout(&sources.keep, &key) {
                        self.cached_keys.insert(key.clone());
                        self.layouts.insert(key.clone(), Ok(Arc::new(kept)));
                    }
                }
            }
            self.layouts.get(&key).and_then(|r| r.as_ref().ok()).cloned()
        } else {
            None
        };

        if area.rooms > 1 && active_layout.is_none() {
            return actions;
        }

        let editing_here = self.editor.is_editing(&area.id);
        if toggle_edit {
            if editing_here {
                self.save_active_draft();
                self.editor.close();
            } else {
                let base = self.initial_file_for(area, sources);
                self.editor.open_for(&area.id, base);
            }
        }

        let editing_now = self.editor.is_editing(&area.id);
        let decorations = if editing_now {
            // Pass the structural base so realtime moves, rotations, flips, and deletes never rebuild the 3D scene.
            let base = Arc::clone(self.editor.built_base.as_ref().or(self.editor.draft.as_ref()).unwrap());
            HideoutDecorations::Loaded(base)
        } else if let Some((_, file)) = self.custom_by_area.get(&area.id) {
            HideoutDecorations::Loaded(Arc::clone(file))
        } else if !self.hide_default_decorations {
            match &area.hideout_file {
                Some(path) => HideoutDecorations::Preset(path.clone()),
                None => HideoutDecorations::None,
            }
        } else {
            HideoutDecorations::None
        };

        let editor = editing_now.then_some(&mut self.editor);
        draw(ui, area, active_layout.as_ref(), decorations, editor);
        actions
    }

    fn start(&mut self, ctx: &egui::Context, area: &Area, key: Key, sources: &Sources) {
        let reuse = self.worker.as_ref().is_some_and(|w| w.install == sources.install && w.keep == sources.keep);
        if !reuse {
            let (req_tx, req_rx) = channel::<WorkRequest>();
            let (index, reader, steam, install, keep) = (
                Arc::clone(sources.index),
                sources.reader.cloned(),
                sources.steam.cloned(),
                sources.install.clone(),
                sources.keep.clone(),
            );
            std::thread::spawn(move || {
                let files = crate::bundles::extract::FileByFile::new(&index, reader.as_deref(), steam.as_ref());
                let (read, holds, list) = (|p: &str| files.read(p), |p: &str| files.holds(p), |p: &str| files.list(p));
                let source = crate::level_gen::client::Source { read: &read, holds: &holds, list: &list };
                let mut warm: Option<crate::level_gen::client::WarmClient> = None;
                while let Ok(req) = req_rx.recv() {
                    let step = |s: &'static str| {
                        let _ = req.tx.send(Event::Step(s));
                        req.ctx.request_repaint();
                    };
                    let done = (|| {
                        if warm.is_none() {
                            let exe = install
                                .as_deref()
                                .and_then(crate::dat::exe_layout::client_binary)
                                .ok_or("There is no game client beside this install, and multi-room hideouts run the client's own generator.")?;
                            warm = Some(
                                crate::level_gen::client::WarmClient::open(&exe, &keep.join(STARTED), source, &step)
                                    .map_err(|e| format!("The generator stopped: {e}"))?,
                            );
                        }
                        let client = warm.as_ref().unwrap();
                        let layout = client
                            .generate_area(source, &req.id, req.level, req.seed, &step)
                            .map_err(|e| format!("The generator stopped: {e}"))?;
                        let _ = std::fs::create_dir_all(&keep);
                        let _ = std::fs::write(
                            layout_path(&keep, &(req.id.clone(), req.level, req.seed)),
                            serde_json::to_string(&layout).unwrap_or_default(),
                        );
                        Ok(layout)
                    })();
                    let _ = req.tx.send(Event::Done(done));
                    req.ctx.request_repaint();
                }
            });
            self.worker = Some(Worker {
                install: sources.install.clone(),
                keep: sources.keep.clone(),
                tx: req_tx,
            });
        }
        let (tx, rx) = channel();
        let (id, level, seed) = key.clone();
        if let Some(worker) = &self.worker {
            let _ = worker.tx.send(WorkRequest { id, level, seed, tx, ctx: ctx.clone() });
        }
        let initial_step = if reuse { "Laying out hideout" } else { "Reading the game client" };
        self.job = Some(Job {
            key,
            name: area.name.clone(),
            step: initial_step,
            started: std::time::Instant::now(),
            rx,
        });
    }

    fn poll(&mut self, ctx: &egui::Context, keep: &std::path::Path) {
        let Some(job) = &mut self.job else { return };
        loop {
            match job.rx.try_recv() {
                Ok(Event::Step(step)) => job.step = step,
                Ok(Event::Done(done)) => {
                    let key = job.key.clone();
                    if done.is_ok() {
                        self.cached_keys.insert(key.clone());
                    }
                    self.layouts.insert(key, done.map(Arc::new));
                    self.job = None;
                    forget_other_patches(keep);
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(250));
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    let key = job.key.clone();
                    self.layouts.insert(key, Err("The generator stopped with an error.".to_string()));
                    self.job = None;
                    return;
                }
            }
        }
    }

    fn save_active_draft(&mut self) {
        if let Some(draft) = self.editor.draft.clone() {
            let area_id = self.editor.area_id.clone();
            if !area_id.is_empty() {
                let label = self
                    .custom_by_area
                    .get(&area_id)
                    .map(|(l, _)| l.clone())
                    .unwrap_or_else(|| "Edited hideout".to_string());
                self.custom_by_area.insert(area_id, (label, draft));
            }
        }
    }

    fn initial_file_for(&self, area: &Area, sources: Option<&Sources>) -> HideoutFile {
        if let Some((_, file)) = self.custom_by_area.get(&area.id) {
            return (**file).clone();
        }
        if !self.hide_default_decorations {
            if let Some(parsed) = area.hideout_file.as_deref().and_then(|p| {
                let sources = sources?;
                let fi = crate::bundles::extract::find_file_info_by_path(sources.index, p)?;
                let bytes = crate::bundles::extract::extract_bundle_file_sync(
                    fi,
                    sources.index,
                    sources.reader.map(Arc::as_ref),
                    sources.steam,
                )?;
                crate::parsers::hideout::parse(&crate::parsers::utils::decode_text_lossy(&bytes)).ok()
            }) {
                return parsed;
            }
        }
        HideoutFile {
            version: 1,
            language: "English".to_string(),
            hideout_name: area.name.clone(),
            hideout_hash: area.hideout_hash,
            doodads: Vec::new(),
        }
    }

    fn step(&mut self, ui: &egui::Ui, indices: &[usize], in_field: bool) {
        if !in_field && ui.ctx().wants_keyboard_input() {
            return;
        }
        let (down, up) = ui.input(|i| (i.key_pressed(egui::Key::ArrowDown), i.key_pressed(egui::Key::ArrowUp)));
        if !down && !up {
            return;
        }
        let at = self.selected.and_then(|s| indices.iter().position(|&i| i == s));
        let next = match (at, down) {
            (None, _) => indices.first(),
            (Some(at), true) => indices.get(at + 1).or(indices.last()),
            (Some(at), false) => indices.get(at.saturating_sub(1)),
        };
        if let Some(&next) = next {
            self.selected = Some(next);
        }
    }

    fn list(&mut self, ui: &mut egui::Ui, areas: &[Area], indices: &[usize]) {
        let dark_mode = ui.visuals().dark_mode;
        if indices.is_empty() {
            ui.label(hint(ui, "No hideout matches."));
            return;
        }
        // Zero item spacing before show_rows so egui's visible row count matches our ROW_HEIGHT rows.
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(
                ui,
                ROW_HEIGHT,
                indices.len(),
                |ui, range| {
                    for &i in &indices[range] {
                        let area = &areas[i];
                        let (rect, response) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), ROW_HEIGHT),
                            egui::Sense::click(),
                        );
                        let selected = self.selected == Some(i);
                        let ready = self.is_ready(area);
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, &area.name)
                        });
                        if selected {
                            ui.painter().rect_filled(rect, 4.0, ui.visuals().selection.bg_fill);
                        } else if response.hovered() {
                            ui.painter().rect_filled(
                                rect,
                                4.0,
                                shade(dark_mode, [28, 28, 33], [236, 238, 244]),
                            );
                        }
                        if response.has_focus() {
                            ui.painter().rect_stroke(rect, 4.0, ui.visuals().selection.stroke);
                        }
                        let ink = match (selected, ready) {
                            (true, _) => ui.visuals().strong_text_color(),
                            (false, true) => shade(dark_mode, [228, 228, 234], [28, 28, 34]),
                            (false, false) => shade(dark_mode, [156, 156, 168], [108, 108, 120]),
                        };
                        let is_custom = self.custom_by_area.contains_key(&area.id);
                        let badge = match (is_custom, area.is_mtx, ready) {
                            (true, _, _) => "Custom".to_string(),
                            (false, true, true) => "MTX".to_string(),
                            (false, true, false) => match area.rooms {
                                0 => "MTX · no graph".to_string(),
                                n => format!("MTX · {n} rooms"),
                            },
                            (false, false, false) => match area.rooms {
                                0 => "No graph".to_string(),
                                n => format!("{n} rooms"),
                            },
                            (false, false, true) => String::new(),
                        };
                        let badge_color = if is_custom {
                            shade(dark_mode, [96, 165, 250], [37, 99, 235])
                        } else if area.is_mtx && ready {
                            if dark_mode {
                                egui::Color32::from_rgb(234, 179, 8)
                            } else {
                                egui::Color32::from_rgb(161, 98, 7)
                            }
                        } else {
                            shade(dark_mode, [104, 104, 112], [150, 150, 160])
                        };
                        let badge_galley = ui.painter().layout_no_wrap(
                            badge.clone(),
                            egui::FontId::proportional(11.0),
                            badge_color,
                        );
                        let badge_w = if badge.is_empty() { 0.0 } else { badge_galley.size().x + 8.0 };
                        let mut job = egui::text::LayoutJob::simple_singleline(
                            area.name.clone(),
                            egui::FontId::proportional(12.5),
                            ink,
                        );
                        job.wrap = egui::text::TextWrapping {
                            max_width: (rect.width() - badge_w - 20.0).max(20.0),
                            max_rows: 1,
                            break_anywhere: true,
                            overflow_character: Some('…'),
                        };
                        let name = ui.painter().layout_job(job);
                        ui.painter().galley(
                            egui::pos2(rect.left() + 10.0, rect.center().y - name.size().y / 2.0),
                            name,
                            egui::Color32::PLACEHOLDER,
                        );
                        if !badge.is_empty() {
                            ui.painter().galley(
                                egui::pos2(
                                    rect.right() - badge_galley.size().x - 8.0,
                                    rect.center().y - badge_galley.size().y / 2.0,
                                ),
                                badge_galley,
                                egui::Color32::PLACEHOLDER,
                            );
                        }
                        if response.on_hover_text(area.id.as_str()).clicked() {
                            self.selected = Some(i);
                        }
                    }
                },
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hideout(id: &str, name: &str, rooms: usize, hash: u32, is_mtx: bool) -> Area {
        Area {
            id: id.to_string(),
            name: name.to_string(),
            group: Group::Hideout,
            graph: format!("{id}.dgr"),
            env: String::new(),
            rooms,
            level: 1,
            hideout_file: None,
            hideout_hash: hash,
            is_mtx,
        }
    }

    #[test]
    fn classifies_hideout_rows_without_claiming_map_variants_or_towns() {
        assert!(is_hideout_row(false, true, false, "HideoutLimestone"));
        assert!(is_hideout_row(false, true, true, "HideoutDualFlag"));
        assert!(!is_hideout_row(false, false, true, "MapHideoutLimestone_Claimable"));
        assert!(!is_hideout_row(false, true, false, "MapHideoutShoreline_Claimable"));
        assert!(!is_hideout_row(true, false, false, "TownHideout"));
        assert!(is_hideout_row(false, false, false, "LegacyHideout"));
    }

    #[test]
    fn sorts_hideouts_alphabetically_case_insensitively() {
        let mut areas = vec![
            hideout("HideoutShrine", "Shrine Hideout", 1, 1, false),
            hideout("HideoutApex", "apex of Divinity Hideout", 1, 2, true),
            hideout("HideoutCanal", "Canal Hideout", 1, 3, false),
        ];
        sort_hideouts(&mut areas);
        let names: Vec<&str> = areas.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["apex of Divinity Hideout", "Canal Hideout", "Shrine Hideout"]);
    }

    #[test]
    fn filters_hideouts_by_words_and_ownership() {
        let areas = [
            hideout("HideoutLimestone", "Limestone Hideout", 1, 12394, false),
            hideout("HideoutCanal", "Canal Hideout", 1, 100, false),
            hideout("HideoutDreadnought", "The Dreadnought Hideout", 7, 200, true),
        ];
        assert_eq!(filtered_indices(&areas, "", OwnershipFilter::All), vec![0, 1, 2]);
        assert_eq!(filtered_indices(&areas, "", OwnershipFilter::Free), vec![0, 1]);
        assert_eq!(filtered_indices(&areas, "", OwnershipFilter::Mtx), vec![2]);
        assert_eq!(filtered_indices(&areas, "lime", OwnershipFilter::Free), vec![0]);
        assert!(filtered_indices(&areas, "lime", OwnershipFilter::Mtx).is_empty());
        assert_eq!(filtered_indices(&areas, "dread", OwnershipFilter::Mtx), vec![2]);
    }

    #[test]
    fn matches_imported_hideout_by_hash_then_name_including_multi_room() {
        let areas = [
            hideout("HideoutBroken", "Limestone Hideout", 0, 12394, false),
            hideout("HideoutLimestone", "Limestone Hideout", 1, 12394, false),
            hideout("HideoutDreadnought", "The Dreadnought Hideout", 7, 777, true),
            hideout("HideoutCanal", "Canal Hideout", 1, 555, false),
        ];
        let by_hash = HideoutFile {
            version: 1,
            language: "English".to_string(),
            hideout_name: "Different Name".to_string(),
            hideout_hash: 12394,
            doodads: Vec::new(),
        };
        assert_eq!(match_imported_hideout(&areas, &by_hash), Some(1));

        let multi_by_hash = HideoutFile {
            version: 1,
            language: "English".to_string(),
            hideout_name: "The Dreadnought Hideout".to_string(),
            hideout_hash: 777,
            doodads: Vec::new(),
        };
        assert_eq!(match_imported_hideout(&areas, &multi_by_hash), Some(2));

        let by_name = HideoutFile {
            version: 1,
            language: "English".to_string(),
            hideout_name: "canal hideout".to_string(),
            hideout_hash: 0,
            doodads: Vec::new(),
        };
        assert_eq!(match_imported_hideout(&areas, &by_name), Some(3));
    }
}
