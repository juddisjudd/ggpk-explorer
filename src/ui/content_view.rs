use eframe::egui;
use crate::bundles::extract::{decompress_bundle, dds_path_candidates, extract_bundle_file_sync, find_file_info_by_path, resolve_texture_path};
use crate::skill_tree::{build_atlas_skill_graph_db, build_skill_graph_db, collect_needed_texture_paths};
use crate::ggpk::reader::GgpkReader;
use std::collections::HashMap;

use crate::ui::dat_viewer::DatViewer;
use crate::dat::csd::{self};
use crate::dat::psg::{self};
use crate::ui::graphics_viewer::GraphicsViewer;
use crate::ui::json_viewer::JsonTreeViewer;
use crate::ui::skeletal_viewer::SkeletalViewer;
use crate::ui::text_config_viewer::TextConfigViewer;
use egui_extras::{Column, TableBuilder};
use std::collections::BTreeMap;

// Caps to keep memory bounded as the user browses many files.
// Textures live in VRAM (PoE DDS textures are frequently 2K-4K = tens of MB
// each); without eviction the GPU driver eventually spills to system memory and
// every repaint — including window drags — stalls. Dropping a TextureHandle
// frees the VRAM, so we keep a small most-recently-used set.
const MAX_CACHED_TEXTURES: usize = 16;
const MAX_RAW_CACHE_BYTES: usize = 96 * 1024 * 1024; // raw file bytes in system RAM

struct ImageViewState {
    zoom: f32,
    pan: egui::Vec2,
    needs_fit: bool,
}

impl ImageViewState {
    fn new() -> Self {
        Self { zoom: 1.0, pan: egui::Vec2::ZERO, needs_fit: true }
    }
}

pub struct ContentView {
    texture_cache: HashMap<u64, egui::TextureHandle>,
    texture_lru: Vec<u64>,
    raw_data_cache: HashMap<u64, Vec<u8>>,
    raw_cache_order: Vec<u64>,
    raw_cache_bytes: usize,
    pub csd_cache: HashMap<u64, csd::CsdFile>,
    csd_viewer_state: HashMap<u64, crate::ui::csd_viewer::CsdViewerState>,
    pub json_cache: HashMap<u64, serde_json::Value>,
    /// Decoded text of loaded text files, so viewers don't re-decode every frame.
    text_cache: HashMap<u64, std::sync::Arc<String>>,
    text_filters: HashMap<u64, String>,
    /// Lines to open text files on, as when a search match is opened.
    text_focus: HashMap<u64, crate::ui::linked_text_viewer::LineFocus>,
    /// Files the user switched to the plain editor view.
    raw_text_view: std::collections::HashSet<u64>,
    object_cache: HashMap<u64, std::sync::Arc<crate::parsers::object_dsl::ObjectFile>>,
    object_viewer_state: HashMap<u64, crate::ui::object_viewer::ObjectViewerState>,
    curve_cache: HashMap<u64, std::sync::Arc<crate::parsers::curves::CurveFile>>,
    curve_viewer_state: HashMap<u64, crate::ui::curve_viewer::CurveViewerState>,
    level_cache: HashMap<u64, Result<std::sync::Arc<crate::parsers::level::DgrGraph>, String>>,
    level_viewer_state: HashMap<u64, crate::ui::level_viewer::LevelViewerState>,
    room_cache: HashMap<u64, Result<std::sync::Arc<crate::parsers::arm::ArmFile>, String>>,
    room_viewer_state: HashMap<u64, crate::ui::room_viewer::RoomViewerState>,
    /// JSON body (after any `version` header) of `.mat/.env/.atl/.pet` files; `None` when not JSON.
    structured_json: HashMap<u64, Option<(String, std::sync::Arc<serde_json::Value>)>>,
    /// Downscaled texture previews by path.
    thumbs: Background<egui::ColorImage, egui::TextureHandle>,
    /// What each material gives the 3D preview, by material path.
    mesh_textures: Background<crate::ui::mesh_preview::Material, std::sync::Arc<crate::ui::mesh_preview::Material>>,
    /// Drawable geometry per model file; `None` when the file has no vertices.
    mesh_cache: HashMap<u64, Option<std::sync::Arc<crate::ui::mesh_preview::MeshData>>>,
    mesh_view_state: HashMap<u64, crate::ui::mesh_preview::MeshPreviewState>,
    skinned_mesh_cache: HashMap<u64, Result<std::sync::Arc<crate::ui::skinned_mesh_viewer::SkinnedMesh>, String>>,
    /// Objects assembled from their skeleton and meshes, by path hash, newest last.
    animated_objects: Vec<(u64, AnimatedSlot)>,
    /// Hideouts and tiles built in 3D, by (build hash, stable camera view_id), newest last.
    hideouts: Vec<(u64, u64, HideoutSlot)>,
    /// Hideout files the user switched from the 3D view to their JSON.
    hideout_json_view: std::collections::HashSet<u64>,
    room_3d_view: std::collections::HashSet<u64>,
    /// What monsters carry, read from the tables once for an index and game.
    carried: std::sync::Arc<std::sync::Mutex<Option<CarriedItems>>>,
    /// Hideout doodad hash -> `.ao`/`.ot` lookup, read from HideoutDoodads once per index and game.
    doodad_catalog: std::sync::Arc<std::sync::Mutex<Option<DoodadCatalogCache>>>,
    doodad_catalog_loading: Option<(usize, bool)>,
    /// Music ID -> sound/bank lookup, read from Music.datc64 once per index and game.
    music_catalog: std::sync::Arc<std::sync::Mutex<Option<MusicCatalogCache>>>,
    /// Level ambient/music audio playback state.
    level_audio_playing: Option<crate::ui::hideout_viewer::AudioSource>,
    level_audio_decoding: Option<crate::ui::hideout_viewer::AudioSource>,
    level_audio_rx: Option<std::sync::mpsc::Receiver<(crate::ui::hideout_viewer::AudioSource, Result<Vec<u8>, String>)>>,
    level_audio_loop: bool,
    animation_state: HashMap<u64, crate::ui::animated_object_viewer::AnimationState>,
    /// Objects with a model that the user switched to the inspector.
    object_inspector: std::collections::HashSet<u64>,
    /// Models the user switched from the 3D preview to the structure summary.
    model_summary_view: std::collections::HashSet<u64>,
    pub dat_viewer: DatViewer,
    /// The output device owns the mixer a player connects to.
    audio_device: Option<rodio::MixerDeviceSink>,
    audio_sink: Option<rodio::Player>,
    pub last_error: Option<String>,
    pub failed_loads: std::collections::HashSet<u64>,
    /// Files that end like a DAT table but are not one, with what is known of each.
    not_tables: HashMap<u64, Vec<String>>,
    /// Files with no viewer whose bytes were asked for.
    bytes_shown: std::collections::HashSet<u64>,
    /// The file being read and decoded off the UI thread, by path hash.
    loading: Option<(u64, std::sync::mpsc::Receiver<LoadedFile>)>,
    image_view_states: HashMap<u64, ImageViewState>,

    pub cdn_loader: Option<crate::bundles::cdn::CdnBundleLoader>,
    pub steam_loader: Option<crate::bundles::steam::SteamBundleLoader>,
    pub audio_volume: f32,

    pub export_requested: Option<(Vec<u64>, String, Option<crate::export::ExportSettings>)>,
    pub selection_requested: Option<crate::ui::app::FileSelection>,

    // Remembers the search-results view a file was opened from (keyed by
    // that file's hash) so a "Back to results" link can return to it
    // without keeping a full navigation history.
    back_target: Option<(u64, crate::ui::app::FileSelection)>,

    // Extension filter for the search-results view. Keyed to the search
    // term so a brand-new search starts unfiltered, but persists across a
    // "back to results" round trip for the same search.
    search_filter_term: String,
    search_filter_exts: std::collections::HashSet<String>,

    pub psg_cache: HashMap<u64, crate::dat::psg::PsgFile>,
    pub psg_viewer_state: HashMap<u64, crate::ui::psg_viewer::PsgViewerState>,
    pub fxgraph_cache: HashMap<u64, crate::parsers::fxgraph::FxGraph>,
    pub fxgraph_viewer_state: HashMap<u64, crate::ui::fxgraph_viewer::FxGraphViewerState>,
    folder_children_cache: HashMap<String, Vec<(String, String, Vec<u64>)>>,
    folder_cache_index_size: usize,

    pub parsed_content_cache: HashMap<u64, crate::parsers::ParsedContent>,
    /// Parsed `.ast/.fmt/.tgm/.smd` files plus their display summary.
    pub model_cache: HashMap<u64, (std::sync::Arc<crate::parsers::model::ModelFile>, serde_json::Value)>,

    // FMOD .bank viewer state: parsed stream listings, decoded streams
    // (keyed by (file hash, stream index)), and the in-flight background
    // decode / export-all jobs.
    pub bank_info_cache: HashMap<u64, crate::parsers::fmod_bank::FmodBankInfo>,
    bank_stream_cache: HashMap<(u64, usize), Vec<u8>>,
    bank_decode_rx: Option<std::sync::mpsc::Receiver<(u64, usize, Result<Vec<u8>, String>)>>,
    bank_decoding: Option<(u64, usize)>,
    bank_decode_intent: BankStreamIntent,
    bank_playing: Option<(u64, usize)>,
    bank_export_rx: Option<std::sync::mpsc::Receiver<String>>,
    bank_export_status: Option<String>,

    // Atlas skill graph node database (PassiveSkillGraphId -> name/stats),
    // resolved once in the background from PassiveSkills/Stats DAT tables +
    // the atlas stat-description CSD files, shared by every open atlas .psg.
    pub skill_graph_db: Option<std::sync::Arc<crate::skill_tree::atlas_node_db::SkillGraphDatabase>>,
    skill_graph_db_rx: Option<std::sync::mpsc::Receiver<Result<crate::skill_tree::atlas_node_db::SkillGraphDatabase, String>>>,
    pub atlas_skill_graph_db: Option<std::sync::Arc<crate::skill_tree::atlas_node_db::SkillGraphDatabase>>,
    atlas_skill_graph_db_rx: Option<std::sync::mpsc::Receiver<Result<crate::skill_tree::atlas_node_db::SkillGraphDatabase, String>>>,
    table_stats_rx: Option<std::sync::mpsc::Receiver<Vec<crate::dat::analysis::TableStats>>>,
    /// Identity of the index the DAT viewer's table stats were computed for.
    table_stats_for: usize,
    skill_graph_db_loading: bool,
    atlas_skill_graph_db_loading: bool,

    // DDS textures referenced by skill graph art (node icons, frames,
    // connectors, group backgrounds) — path-keyed, shared across every open
    // .psg viewer. Fetched/decoded lazily in small batches as `psg_viewer`
    // discovers which paths the currently-open tree actually needs.
    pub psg_texture_cache: HashMap<String, egui::TextureHandle>,
    /// Original full-resolution pixel dimensions of each cached PSG texture before mip downscaling.
    pub psg_texture_sizes: HashMap<String, [u32; 2]>,
    /// In-flight skill tree export: file hash it was started from + status channel.
    tree_export_rx: Option<(u64, std::sync::mpsc::Receiver<crate::export::ExportStatus>)>,
    /// In-flight Blender model export: file hash + result channel.
    model_export_rx: Option<(u64, std::sync::mpsc::Receiver<Result<crate::model_export::ModelExportReport, String>>)>,
    psg_texture_pending: std::collections::HashSet<String>,
    /// Paths that could not be resolved/decoded — never re-requested.
    psg_texture_failed: std::collections::HashSet<String>,
    psg_texture_rx: Option<std::sync::mpsc::Receiver<Vec<(String, Option<(egui::ColorImage, [u32; 2])>)>>>,
}

#[derive(Clone, Copy, PartialEq)]
enum BankStreamIntent {
    Play,
    Export,
}

enum ModelExportTarget {
    Mesh(std::sync::Arc<crate::ui::mesh_preview::MeshData>),
    Skinned(std::sync::Arc<crate::ui::skinned_mesh_viewer::SkinnedMesh>),
    Animated(std::sync::Arc<crate::ui::animated_object_viewer::AnimatedObject>),
}

impl Default for ContentView {
    fn default() -> Self {
        Self {
            texture_cache: HashMap::new(),
            texture_lru: Vec::new(),
            raw_data_cache: HashMap::new(),
            raw_cache_order: Vec::new(),
            raw_cache_bytes: 0,
            csd_cache: HashMap::new(),
            csd_viewer_state: HashMap::new(),
            json_cache: HashMap::new(),
            text_cache: HashMap::new(),
            text_filters: HashMap::new(),
            text_focus: HashMap::new(),
            raw_text_view: std::collections::HashSet::new(),
            object_cache: HashMap::new(),
            object_viewer_state: HashMap::new(),
            curve_cache: HashMap::new(),
            curve_viewer_state: HashMap::new(),
            level_cache: HashMap::new(),
            level_viewer_state: HashMap::new(),
            room_cache: HashMap::new(),
            room_viewer_state: HashMap::new(),
            structured_json: HashMap::new(),
            thumbs: Background::new(96),
            mesh_textures: Background::new(256),
            mesh_cache: HashMap::new(),
            mesh_view_state: HashMap::new(),
            skinned_mesh_cache: HashMap::new(),
            animated_objects: Vec::new(),
            hideouts: Vec::new(),
            hideout_json_view: std::collections::HashSet::new(),
            room_3d_view: std::collections::HashSet::new(),
            carried: Default::default(),
            doodad_catalog: Default::default(),
            doodad_catalog_loading: None,
            music_catalog: Default::default(),
            level_audio_playing: None,
            level_audio_decoding: None,
            level_audio_rx: None,
            level_audio_loop: true,
            animation_state: HashMap::new(),
            object_inspector: std::collections::HashSet::new(),
            model_summary_view: std::collections::HashSet::new(),
            dat_viewer: DatViewer::default(),
            audio_device: None,
            audio_sink: None,
            last_error: None,
            failed_loads: std::collections::HashSet::new(),
            not_tables: HashMap::new(),
            bytes_shown: std::collections::HashSet::new(),
            loading: None,
            image_view_states: HashMap::new(),

            cdn_loader: None,
            steam_loader: None,
            audio_volume: 0.5,
            export_requested: None,
            selection_requested: None,
            back_target: None,
            search_filter_term: String::new(),
            search_filter_exts: std::collections::HashSet::new(),

            psg_cache: HashMap::new(),
            psg_viewer_state: HashMap::new(),
            fxgraph_cache: HashMap::new(),
            fxgraph_viewer_state: HashMap::new(),
            folder_children_cache: HashMap::new(),
            folder_cache_index_size: 0,
            parsed_content_cache: HashMap::new(),
            model_cache: HashMap::new(),

            bank_info_cache: HashMap::new(),
            bank_stream_cache: HashMap::new(),
            bank_decode_rx: None,
            bank_decoding: None,
            bank_decode_intent: BankStreamIntent::Play,
            bank_playing: None,
            bank_export_rx: None,
            bank_export_status: None,

            skill_graph_db: None,
            skill_graph_db_rx: None,
            atlas_skill_graph_db: None,
            atlas_skill_graph_db_rx: None,
            table_stats_rx: None,
            table_stats_for: 0,
            skill_graph_db_loading: false,
            atlas_skill_graph_db_loading: false,

            psg_texture_cache: HashMap::new(),
            psg_texture_sizes: HashMap::new(),
            tree_export_rx: None,
            model_export_rx: None,
            psg_texture_pending: std::collections::HashSet::new(),
            psg_texture_failed: std::collections::HashSet::new(),
            psg_texture_rx: None,
        }
    }
}

use crate::ui::app::FileSelection;


impl ContentView {
    /// Drops everything read from the install being replaced: another GGPK
    /// holds other files under the same path hashes, and its passive trees are
    /// described by their own tables and art. The schema, the CDN loader and
    /// the volume outlive the source.
    pub fn reset_for_new_source(&mut self) {
        let mut dat_viewer = std::mem::take(&mut self.dat_viewer);
        dat_viewer.reset_for_new_source();
        let cdn_loader = self.cdn_loader.take();
        let audio_volume = self.audio_volume;
        *self = Self { dat_viewer, cdn_loader, audio_volume, ..Self::default() };
    }

    pub fn set_cdn_loader(&mut self, loader: crate::bundles::cdn::CdnBundleLoader) {
        self.cdn_loader = Some(loader);
    }

    pub fn set_steam_loader(&mut self, loader: crate::bundles::steam::SteamBundleLoader) {
        self.steam_loader = Some(loader);
    }

    pub fn update_cdn_version(&mut self, ver: &str) {
        if let Some(loader) = &mut self.cdn_loader {
            loader.set_patch_version(ver);
        }
    }
    
    pub fn set_dat_schema(&mut self, schema: crate::dat::schema::Schema, created_at: String) {
        self.dat_viewer.set_schema(schema, created_at);
    }

    /// Insert a decoded texture, evicting the least-recently-used one(s) so the
    /// GPU texture set stays bounded (see `MAX_CACHED_TEXTURES`).
    fn insert_texture(&mut self, hash: u64, texture: egui::TextureHandle) {
        self.texture_cache.insert(hash, texture);
        self.touch_texture(hash);
        while self.texture_lru.len() > MAX_CACHED_TEXTURES {
            let evicted = self.texture_lru.remove(0);
            // Dropping the TextureHandle releases the VRAM on the next frame.
            self.texture_cache.remove(&evicted);
            self.image_view_states.remove(&evicted);
        }
    }

    /// Mark a texture as most-recently-used so it survives eviction.
    fn touch_texture(&mut self, hash: u64) {
        if let Some(pos) = self.texture_lru.iter().position(|&h| h == hash) {
            self.texture_lru.remove(pos);
        }
        self.texture_lru.push(hash);
    }

    /// Insert raw file bytes, evicting oldest entries to stay under the RAM cap.
    fn insert_raw(&mut self, hash: u64, data: Vec<u8>) {
        if let Some(old) = self.raw_data_cache.remove(&hash) {
            self.raw_cache_bytes = self.raw_cache_bytes.saturating_sub(old.len());
            if let Some(pos) = self.raw_cache_order.iter().position(|&h| h == hash) {
                self.raw_cache_order.remove(pos);
            }
        }
        self.raw_cache_bytes += data.len();
        self.raw_data_cache.insert(hash, data);
        self.raw_cache_order.push(hash);
        // Keep the just-inserted (currently viewed) entry; evict older ones.
        while self.raw_cache_bytes > MAX_RAW_CACHE_BYTES && self.raw_cache_order.len() > 1 {
            let evicted = self.raw_cache_order.remove(0);
            if let Some(d) = self.raw_data_cache.remove(&evicted) {
                self.raw_cache_bytes = self.raw_cache_bytes.saturating_sub(d.len());
            }
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, reader: Option<std::sync::Arc<crate::ggpk::reader::GgpkReader>>, selection: Option<FileSelection>, is_poe2: bool, bundle_index: &Option<std::sync::Arc<crate::bundles::index::Index>>) {
        if let Some(rx) = &self.skill_graph_db_rx {
            match rx.try_recv() {
                Ok(result) => {
                    self.skill_graph_db_rx = None;
                    self.skill_graph_db_loading = false;
                    match result {
                        Ok(db) => self.skill_graph_db = Some(std::sync::Arc::new(db)),
                        Err(e) => println!("Skill graph DB build failed: {}", e),
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.skill_graph_db_rx = None;
                    self.skill_graph_db_loading = false;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.atlas_skill_graph_db_rx {
            match rx.try_recv() {
                Ok(result) => {
                    self.atlas_skill_graph_db_rx = None;
                    self.atlas_skill_graph_db_loading = false;
                    match result {
                        Ok(db) => self.atlas_skill_graph_db = Some(std::sync::Arc::new(db)),
                        Err(e) => println!("Atlas skill DB build failed: {}", e),
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.atlas_skill_graph_db_rx = None;
                    self.atlas_skill_graph_db_loading = false;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        self.poll_load(ui.ctx());
        self.thumbs.poll(ui.ctx(), |path, image| ui.ctx().load_texture(format!("thumb:{}", path), image, egui::TextureOptions::LINEAR));
        self.mesh_textures.poll(ui.ctx(), |_, material| std::sync::Arc::new(material));
        self.poll_tree_export();
        self.poll_model_export(ui.ctx());
        if let Some(rx) = &self.psg_texture_rx {
            match rx.try_recv() {
                Ok(batch) => {
                    self.psg_texture_rx = None;
                    for (path, decoded) in batch {
                        self.psg_texture_pending.remove(&path);
                        if decoded.is_none() {
                            self.psg_texture_failed.insert(path.clone());
                        }
                        if let Some((color_image, orig_size)) = decoded {
                            let options = if crate::skill_tree::art::is_connector_sheet(&path)
                                || path.eq_ignore_ascii_case(crate::skill_tree::art::BACKGROUND_TILE)
                                || path.eq_ignore_ascii_case(crate::skill_tree::art::POE2_ATLAS_BG_TILE)
                            {
                                egui::TextureOptions { wrap_mode: egui::TextureWrapMode::Repeat, ..Default::default() }
                            } else {
                                egui::TextureOptions::default()
                            };
                            let handle = ui.ctx().load_texture(&path, color_image, options);
                            self.psg_texture_sizes.insert(path.clone(), orig_size);
                            self.psg_texture_cache.insert(path, handle);
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.psg_texture_rx = None;
                    self.psg_texture_pending.clear();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(selection) = selection {
            match selection {
                FileSelection::GgpkOffset(offset) => {
                    if let Some(reader) = &reader {
                        self.show_ggpk_file(ui, reader, offset, is_poe2);
                    }
                },
                 FileSelection::Folder { hashes, name, path } => {
                     self.show_folder_list(ui, bundle_index, hashes, name, path);
                },
                FileSelection::SearchResults { term, hashes } => {
                    self.show_search_results(ui, bundle_index, term, hashes);
                },
                FileSelection::BundleFile(hash) => {
                    if let Some(index) = bundle_index {
                        if let Some(file_info) = index.files.get(&hash) {


                             // Auto-load logic
                             let mut perform_load = false;
                             
                             if is_image_path(&file_info.path) {
                                 if !self.texture_cache.contains_key(&hash) {
                                     perform_load = true;
                                 }
                             } else if file_info.path.ends_with(".dat") || file_info.path.ends_with(".dat64") || file_info.path.ends_with(".datc64") || file_info.path.ends_with(".datl") || file_info.path.ends_with(".datl64") {
                                 if self.dat_viewer.loaded_filename() != Some(file_info.path.as_str()) {
                                     perform_load = true;
                                 }
                             } else if file_info.path.ends_with(".csd") {
                                 if !self.csd_cache.contains_key(&hash) && !self.raw_data_cache.contains_key(&hash) {
                                     perform_load = true;
                                 }
                             } else if file_info.path.ends_with(".psg") {
                                 if !self.psg_cache.contains_key(&hash) {
                                     perform_load = true;
                                 }
                             } else if file_info.path.ends_with(".fxgraph") {
                                 if !self.fxgraph_cache.contains_key(&hash) {
                                     perform_load = true;
                                 }
                             } else if is_json_path(&file_info.path) {
                                 if !self.json_cache.contains_key(&hash) && !self.raw_data_cache.contains_key(&hash) {
                                     perform_load = true;
                                 }
                             } else if crate::parsers::model::is_model_path(&file_info.path) {
                                 if !self.model_cache.contains_key(&hash) && !self.raw_data_cache.contains_key(&hash) {
                                     perform_load = true;
                                 }
                             } else if file_info.path.ends_with(".ogg") || file_info.path.ends_with(".wav") || file_info.path.ends_with(".mp3") {
                                 // Audio: play on demand, no auto-load needed
                             } else if file_info.path.ends_with(".bank") {
                                 // FMOD bank: load bytes + parse stream listing (no decode)
                                 if !self.bank_info_cache.contains_key(&hash) && !self.raw_data_cache.contains_key(&hash) {
                                     perform_load = true;
                                 }
                             } else if is_non_playable_media(&file_info.path) {
                                 // Non-playable media (bk2/wem/bank/mp4): never auto-load
                             } else if is_text_file(&file_info.path) {
                                 if !self.raw_data_cache.contains_key(&hash) && file_info.file_size < 2 * 1024 * 1024 { // Auto load text < 2MB
                                     perform_load = true;
                                 }
                             } else {
                                 // A file with no viewer is read only once its bytes are asked for.
                                 if self.bytes_shown.contains(&hash) && !self.raw_data_cache.contains_key(&hash) {
                                     perform_load = true;
                                 }
                             }
                             
                             if self.failed_loads.contains(&hash) || self.is_loading(hash) {
                                 perform_load = false;
                             }

                             if let Some((back_hash, _)) = &self.back_target {
                                 if *back_hash == hash {
                                     let response = ui.selectable_label(
                                         false,
                                         egui::RichText::new("← Back to search results").size(11.5),
                                     );
                                     if response.clicked() {
                                         self.selection_requested = self.back_target.take().map(|(_, sel)| sel);
                                     }
                                     ui.add_space(4.0);
                                 }
                             }

                             let label = egui::RichText::new(&file_info.path).heading();
                             let response = ui.label(label);
                             response.context_menu(|ui| {
                                 if ui.button("Export...").clicked() {
                                     self.export_requested = Some((vec![hash], file_info.path.clone(), None));
                                     ui.close_menu();
                                 }
                             });
                             ui.add_space(4.0);
                             ui.horizontal_wrapped(|ui| {
                                 crate::ui::components::badge(ui, file_kind_label(&file_info.path));
                                 crate::ui::components::badge(ui, &format_file_size(file_info.file_size as u64));
                                 crate::ui::components::badge(ui, &format!("{:016x}", hash));
                                 if ui.button("Export...").clicked() {
                                     self.export_requested = Some((vec![hash], file_info.path.clone(), None));
                                 }
                             });
                             ui.separator();

                             if perform_load {
                                 self.load_bundled_content(ui.ctx(), reader.clone(), index, file_info, hash);
                             }
                             
                              if file_info.path.ends_with(".dat") || file_info.path.ends_with(".dat64") || file_info.path.ends_with(".datc64") || file_info.path.ends_with(".datl") || file_info.path.ends_with(".datl64") {
                                   // DatViewer handles its own scrolling via TableBuilder
                                   // If dat viewer has error, show generic hex views?
                                   if let Some(lines) = self.not_tables.get(&hash).cloned() {
                                       self.show_unreadable(ui, hash, &lines, false);
                                   } else if self.is_loading(hash) {
                                       ui.spinner();
                                   } else if self.dat_viewer.error_msg.is_some() || self.dat_viewer.reader.is_none() {
                                       match self.last_error.clone() {
                                           Some(why) => self.show_unreadable(ui, hash, &["This table cannot be read.".to_string(), why], false),
                                           None => {
                                               egui::ScrollArea::vertical().show(ui, |ui| self.dat_viewer.show(ui, is_poe2, None));
                                           }
                                       }
                                   } else {
                                       let index_arc = index.clone();
                                       let reader_arc = reader.clone();
                                       let steam = self.steam_loader.clone();
                                       let mut loader = |p: &str| -> Option<Vec<u8>> {
                                           let fi = find_file_info_by_path(&index_arc, p)?;
                                           extract_bundle_file_sync(fi, &index_arc, reader_arc.as_deref(), steam.as_ref())
                                       };
                                       self.dat_viewer.show(ui, is_poe2, Some(&mut loader));
                                       self.handle_dat_nav(index);
                                       self.service_table_stats(ui.ctx(), reader.clone(), index);
                                   }
                              } else if file_info.path.ends_with(".csd") {
                                 let mut opened = None;
                                 if let Some(csd) = self.csd_cache.get(&hash) {
                                     let state = self.csd_viewer_state.entry(hash).or_default();
                                     opened = crate::ui::csd_viewer::CsdViewer::show(ui, hash, csd, state);
                                 } else if self.failed_loads.contains(&hash) {
                                     ui.colored_label(egui::Color32::RED, self.last_error.as_deref().unwrap_or("Failed to parse CSD."));
                                 } else {
                                     ui.spinner();
                                 }
                                 if let Some(p) = opened {
                                     self.open_path(index, &p);
                                 }
                            } else if file_info.path.ends_with(".psg") {
                                 let is_poe1_atlas = self.psg_cache.get(&hash).is_some_and(|p| p.is_poe1() && p.graph_type == 1);
                                 if self.psg_cache.contains_key(&hash) {
                                     if is_poe1_atlas {
                                         self.ensure_atlas_skill_graph_db_loading(reader.clone(), index);
                                     } else {
                                         self.ensure_skill_graph_db_loading(reader.clone(), index);
                                     }
                                     let active_db = if is_poe1_atlas {
                                         self.atlas_skill_graph_db.clone()
                                     } else {
                                         self.skill_graph_db.clone()
                                     };
                                     if let Some(db) = active_db {
                                         let needed = self.psg_cache.get(&hash).map(|psg| collect_needed_texture_paths(psg, &db));
                                         if let Some(needed) = needed {
                                             self.ensure_psg_textures_loading(reader.clone(), index, needed, &db);
                                         }
                                     }
                                 }
                                 let is_loading_art = self.is_psg_art_loading();
                                 let active_db = if is_poe1_atlas {
                                     self.atlas_skill_graph_db.clone()
                                 } else {
                                     self.skill_graph_db.clone()
                                 };
                                 if let Some(psg_file) = self.psg_cache.get(&hash) {
                                     let state = self.psg_viewer_state.entry(hash).or_default();
                                     state.skill_db = active_db;
                                     let show_graph = state.show_graph;
                                     let mut viewer = crate::ui::psg_viewer::PsgViewer::new(
                                         state,
                                         psg_file,
                                         &self.psg_texture_cache,
                                         &self.psg_texture_sizes,
                                         is_loading_art,
                                     );
                                     viewer.art_pending = self.psg_texture_pending.len();

                                     if show_graph {
                                         viewer.show(ui);
                                     } else {
                                         // Still show the toggle button from the viewer
                                         viewer.show(ui); 
                                         // And show JSON below
                                         if let Some(json) = self.json_cache.get(&hash) {
                                             crate::ui::json_viewer::JsonTreeViewer::show(ui, json);
                                         } else {
                                             ui.label("JSON representation not available.");
                                         }
                                     }
                                     if state.export_requested {
                                         state.export_requested = false;
                                         let psg_file = psg_file.clone();
                                         let path = file_info.path.clone();
                                         self.start_tree_export(hash, path, psg_file, reader.clone(), index);
                                     }
                                } else if let Some(json) = self.json_cache.get(&hash) {
                                    // Fallback if PSG struct missing but JSON exists
                                    crate::ui::json_viewer::JsonTreeViewer::show(ui, json);
                                } else {
                                    if let Some(err) = &self.last_error {
                                        ui.colored_label(egui::Color32::RED, err);
                                    }
                                    if self.failed_loads.contains(&hash) {
                                        ui.colored_label(egui::Color32::RED, "Failed to load PSG.");
                                    } else {
                                         ui.spinner();
                                         ui.label("Loading PSG...");
                                    }
                                }
                            } else if file_info.path.ends_with(".fxgraph") {
                                if let Some(graph) = self.fxgraph_cache.get(&hash) {
                                    let state = self.fxgraph_viewer_state.entry(hash).or_default();
                                    let show_graph = state.show_graph;
                                    let mut viewer = crate::ui::fxgraph_viewer::FxGraphViewer::new(state, graph);
                                    let opened_texture = if show_graph {
                                        viewer.show(ui)
                                    } else {
                                        let opened = viewer.show(ui);
                                        if let Some(json) = self.json_cache.get(&hash) {
                                            crate::ui::json_viewer::JsonTreeViewer::show(ui, json);
                                        } else {
                                            ui.label("JSON representation not available.");
                                        }
                                        opened
                                    };
                                    if let Some(path) = opened_texture {
                                        if let Some(target_hash) = index.files.iter()
                                            .find(|(_, f)| f.path.eq_ignore_ascii_case(&path))
                                            .map(|(h, _)| *h)
                                        {
                                            self.selection_requested = Some(crate::ui::app::FileSelection::BundleFile(target_hash));
                                        } else {
                                            self.last_error = Some(format!("Texture not found in index: {}", path));
                                        }
                                    }
                                } else if let Some(json) = self.json_cache.get(&hash) {
                                    crate::ui::json_viewer::JsonTreeViewer::show(ui, json);
                                } else {
                                    if let Some(err) = &self.last_error {
                                        ui.colored_label(egui::Color32::RED, err);
                                    }
                                    if self.failed_loads.contains(&hash) {
                                        ui.colored_label(egui::Color32::RED, "Failed to load FX graph.");
                                    } else {
                                         ui.spinner();
                                         ui.label("Loading FX graph...");
                                    }
                                }
                            } else if crate::parsers::model::is_model_path(&file_info.path) {
                                 if let Some((model, summary)) = self.model_cache.get(&hash).cloned() {
                                     let mesh = self.mesh_cache.entry(hash).or_insert_with(|| crate::ui::mesh_preview::extract(&model).map(std::sync::Arc::new)).clone();
                                     let mut summary_view = self.model_summary_view.contains(&hash) || mesh.is_none();
                                     if mesh.is_some() {
                                         ui.horizontal(|ui| {
                                             if ui.toggle_value(&mut summary_view, "Summary").on_hover_text("Structure and stats instead of the 3D preview").changed() {
                                                 if summary_view { self.model_summary_view.insert(hash); } else { self.model_summary_view.remove(&hash); }
                                             }
                                         });
                                     }
                                     match (&mesh, summary_view) {
                                         (Some(mesh), false) => {
                                             let mut wanted = Vec::new();
                                             let mut export_model: Option<ModelExportTarget> = None;
                                             if let crate::parsers::model::ModelFile::Ast(ast) = &*model {
                                                 if !self.animated_objects.iter().any(|(h, _)| *h == hash) {
                                                     let object = crate::ui::animated_object_viewer::AnimatedObject::from_skeleton(&file_info.path, ast);
                                                     self.keep_animated_object(hash, AnimatedSlot::Ready(Some(std::sync::Arc::new(object))));
                                                 }
                                                 if let (_, Some(object)) = self.animated_object(ui.ctx(), hash) {
                                                     let anim = self.animation_state.entry(hash).or_default();
                                                     let state = self.mesh_view_state.entry(hash).or_default();
                                                     state.export_enabled = true;
                                                     let opened = crate::ui::animated_object_viewer::AnimatedObjectViewer::show(ui, hash, &object, anim, state, &self.mesh_textures.cache, &mut wanted);
                                                     if state.export_requested {
                                                         state.export_requested = false;
                                                         export_model = Some(ModelExportTarget::Animated(object));
                                                     }
                                                     if let Some(p) = opened {
                                                         self.open_path(index, &p);
                                                     }
                                                 }
                                             } else {
                                                 let state = self.mesh_view_state.entry(hash).or_default();
                                                 state.export_enabled = true;
                                                 crate::ui::mesh_preview::MeshPreview::show(ui, hash, mesh, state, &self.mesh_textures.cache, &mut wanted);
                                                 if state.export_requested {
                                                     state.export_requested = false;
                                                     export_model = Some(ModelExportTarget::Mesh(mesh.clone()));
                                                 }
                                             }
                                             if let Some(target) = export_model {
                                                 self.start_model_export(hash, &file_info.path, target, reader.clone(), index);
                                             }
                                             self.ensure_mesh_textures(reader.clone(), index, wanted);
                                         }
                                         _ => crate::ui::model_viewer::ModelViewer::show(ui, &file_info.path, &model, &summary),
                                     }
                                 } else if self.raw_data_cache.contains_key(&hash) {
                                     let why = self.last_error.clone().unwrap_or_else(|| "The app has no reader for the way this model is laid out.".to_string());
                                     self.show_unreadable(ui, hash, &["This model cannot be shown.".to_string(), why], false);
                                 } else if self.failed_loads.contains(&hash) {
                                     ui.colored_label(egui::Color32::RED, self.last_error.as_deref().unwrap_or("Failed to load."));
                                 } else {
                                     ui.spinner();
                                 }
                            } else if file_info.path.to_ascii_lowercase().ends_with(".tdt") {
                                 self.show_hideout(ui, hash, &file_info.path, is_poe2, reader.clone(), index);
                            } else if file_info.path.to_ascii_lowercase().ends_with(".hideout") && !self.hideout_json_view.contains(&hash) {
                                 let mut json = false;
                                 ui.horizontal(|ui| {
                                     ui.selectable_label(true, "Hideout").on_hover_text("The hideout's room and tiles in 3D");
                                     json = ui.selectable_label(false, "JSON").on_hover_text("The file as written").clicked();
                                 });
                                 if json {
                                     self.hideout_json_view.insert(hash);
                                 }
                                 self.show_hideout(ui, hash, &file_info.path, is_poe2, reader.clone(), index);
                            } else if is_json_path(&file_info.path) {
                                 if file_info.path.to_ascii_lowercase().ends_with(".hideout") {
                                     ui.horizontal(|ui| {
                                         if ui.selectable_label(false, "Hideout").on_hover_text("The hideout's room and tiles in 3D").clicked() {
                                             self.hideout_json_view.remove(&hash);
                                         }
                                         let _ = ui.selectable_label(true, "JSON").on_hover_text("The file as written");
                                     });
                                 }
                                 let mut opened = None;
                                 if let Some(job) = self.json_cache.get(&hash) {
                                     egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                                         JsonTreeViewer::show_linked(ui, job, &mut opened);
                                     });
                                 } else if self.failed_loads.contains(&hash) {
                                      ui.label(format!("Failed to load JSON. Error: {}", self.last_error.as_deref().unwrap_or("Unknown")));
                                 } else {
                                      ui.label("Loading JSON...");
                                 }
                                 if let Some(p) = opened {
                                     self.open_path(index, &p);
                                 }
                            } else {
                                 // For other content, use ScrollArea
                                      if is_image_path(&file_info.path) {
                                          let texture_info = self.texture_cache.get(&hash)
                                              .map(|t| (t.id(), t.size_vec2()));
                                          if let Some((texture_id, texture_size)) = texture_info {
                                              self.touch_texture(hash);
                                              let state = self.image_view_states
                                                  .entry(hash)
                                                  .or_insert_with(ImageViewState::new);

                                              // Controls bar
                                              ui.horizontal(|ui| {
                                                  if ui.small_button("−").clicked() {
                                                      state.zoom = (state.zoom / 1.25).max(0.05);
                                                  }
                                                  ui.add_space(4.0);
                                                  ui.label(
                                                      egui::RichText::new(format!("{:.0}%", state.zoom * 100.0))
                                                          .size(11.5)
                                                          .monospace()
                                                          .color(if ui.visuals().dark_mode {
                                                              egui::Color32::from_rgb(161, 161, 170)
                                                          } else {
                                                              egui::Color32::from_rgb(70, 70, 80)
                                                          }),
                                                  );
                                                  ui.add_space(4.0);
                                                  if ui.small_button("+").clicked() {
                                                      state.zoom = (state.zoom * 1.25).min(10.0);
                                                  }
                                                  ui.add_space(8.0);
                                                  if ui.small_button("Fit").clicked() {
                                                      state.needs_fit = true;
                                                  }
                                                  if ui.small_button("1:1").clicked() {
                                                      state.zoom = 1.0;
                                                      state.pan = egui::Vec2::ZERO;
                                                  }
                                                  ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                      ui.label(
                                                          egui::RichText::new(format!(
                                                              "{}×{}",
                                                              texture_size.x as u32,
                                                              texture_size.y as u32
                                                          ))
                                                          .size(11.0)
                                                          .color(if ui.visuals().dark_mode {
                                                              egui::Color32::from_rgb(113, 113, 122)
                                                          } else {
                                                              egui::Color32::from_rgb(100, 100, 110)
                                                          }),
                                                      );
                                                  });
                                              });
                                              ui.separator();

                                              // Canvas — full remaining area
                                              let canvas_size = ui.available_size();
                                              let (canvas_rect, response) = ui.allocate_exact_size(
                                                  canvas_size,
                                                  egui::Sense::click_and_drag(),
                                              );

                                              // Auto-fit on first show
                                              if state.needs_fit && canvas_size.x > 1.0 && canvas_size.y > 1.0 {
                                                  state.zoom = (canvas_size.x / texture_size.x)
                                                      .min(canvas_size.y / texture_size.y)
                                                      .min(1.0)
                                                      .max(0.05);
                                                  state.pan = egui::Vec2::ZERO;
                                                  state.needs_fit = false;
                                              }

                                              // Scroll-wheel zoom toward cursor
                                              if response.hovered() {
                                                  let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                                                  if scroll != 0.0 {
                                                      let old_zoom = state.zoom;
                                                      let factor = if scroll > 0.0 { 1.12 } else { 1.0 / 1.12 };
                                                      let new_zoom = (old_zoom * factor).clamp(0.05, 10.0);
                                                      if let Some(cursor) = ui.input(|i| i.pointer.latest_pos()) {
                                                          let c = egui::vec2(
                                                              cursor.x - canvas_rect.center().x,
                                                              cursor.y - canvas_rect.center().y,
                                                          );
                                                          state.pan = c - (c - state.pan) * (new_zoom / old_zoom);
                                                      }
                                                      state.zoom = new_zoom;
                                                  }
                                              }

                                              // Drag to pan
                                              if response.dragged_by(egui::PointerButton::Primary) {
                                                  state.pan += response.drag_delta();
                                              }

                                              // Cursor feedback
                                              if response.hovered() {
                                                  if response.dragged() {
                                                      ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                                                  } else {
                                                      ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                                                  }
                                              }

                                              // Clamp pan so image can't be dragged fully offscreen
                                              let scaled = texture_size * state.zoom;
                                              let half_excess = ((scaled - canvas_size) * 0.5).max(egui::Vec2::ZERO);
                                              let max_pan = half_excess + canvas_size * 0.4;
                                              state.pan = state.pan.clamp(-max_pan, max_pan);

                                              // Draw clipped to canvas
                                              let painter = ui.painter().with_clip_rect(canvas_rect);
                                              painter.image(
                                                  texture_id,
                                                  egui::Rect::from_center_size(canvas_rect.center() + state.pan, scaled),
                                                  egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                                  egui::Color32::WHITE,
                                              );
                                          } else if self.failed_loads.contains(&hash) {
                                              ui.centered_and_justified(|ui| {
                                                  ui.label(
                                                      egui::RichText::new(format!(
                                                          "Failed to load image: {}",
                                                          self.last_error.as_deref().unwrap_or("Unknown error")
                                                      ))
                                                      .color(egui::Color32::from_rgb(239, 68, 68)),
                                                  );
                                              });
                                          } else {
                                              ui.centered_and_justified(|ui| { ui.spinner(); });
                                          }
                                      } else if file_info.path.ends_with(".psg") {
                let is_loading_art = self.is_psg_art_loading();
                let is_poe1_atlas = self.psg_cache.get(&hash).is_some_and(|p| p.is_poe1() && p.graph_type == 1);
                let active_db = if is_poe1_atlas {
                    self.atlas_skill_graph_db.clone().or_else(|| self.skill_graph_db.clone())
                } else {
                    self.skill_graph_db.clone()
                };
                if let Some(psg_file) = self.psg_cache.get(&hash) {
                     let state = self.psg_viewer_state.entry(hash).or_default();
                     state.skill_db = active_db;
                     let show_graph = state.show_graph;
                     let mut viewer = crate::ui::psg_viewer::PsgViewer::new(
                         state,
                         psg_file,
                         &self.psg_texture_cache,
                         &self.psg_texture_sizes,
                         is_loading_art,
                     );
                     viewer.art_pending = self.psg_texture_pending.len();
                     
                     if show_graph {
                         viewer.show(ui);
                     } else {
                         // Still show the toggle button from the viewer
                         viewer.show(ui); // It handles the "Switch Back" button internally via state check
                         
                         // And show JSON below
                         if let Some(json) = self.json_cache.get(&hash) {
                             crate::ui::json_viewer::JsonTreeViewer::show(ui, json);
                         } else {
                             ui.label("JSON representation not available.");
                         }
                     }
                } else if let Some(json) = self.json_cache.get(&hash) {
                    crate::ui::json_viewer::JsonTreeViewer::show(ui, json);
                } else {
                    if let Some(err) = &self.last_error {
                        ui.colored_label(egui::Color32::RED, err);
                    }
                    if self.failed_loads.contains(&hash) {
                        ui.colored_label(egui::Color32::RED, "Failed to load PSG.");
                    } else {
                         ui.spinner();
                         ui.label("Loading PSG...");
                    }
                }
            } else if file_info.path.ends_with(".ogg") || file_info.path.ends_with(".wav") || file_info.path.ends_with(".mp3") {
                                           self.show_audio_player(ui, reader.clone(), index, file_info, hash);
                                      } else if file_info.path.ends_with(".bank") {
                                           if self.bank_info_cache.contains_key(&hash) {
                                               self.show_bank_viewer(ui, file_info, hash);
                                           } else {
                                               self.show_media_stub(ui, file_info, hash, reader.as_deref(), bundle_index.as_ref().map(|i| i.as_ref()));
                                           }
                                      } else if is_non_playable_media(&file_info.path) {
                                           self.show_media_stub(ui, file_info, hash, reader.as_deref(), bundle_index.as_ref().map(|i| i.as_ref()));
                                      } else if is_structured_text(&file_info.path) {
                                           match self.decoded_text(hash) {
                                                Some(text) => {
                                                    let ext = file_info.path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
                                                    let mut raw = self.raw_text_view.contains(&hash);
                                                    let mut in_3d = self.room_3d_view.contains(&hash);
                                                    ui.horizontal(|ui| {
                                                        if ui.toggle_value(&mut raw, "Raw").on_hover_text("Show the file text instead of the dedicated view").changed() {
                                                            if raw { self.raw_text_view.insert(hash); } else { self.raw_text_view.remove(&hash); }
                                                        }
                                                        if ext == "arm" && !raw && ui.toggle_value(&mut in_3d, "3D").on_hover_text("The room's tiles in 3D, from the master.tsi beside it or one folder up").changed() {
                                                            if in_3d { self.room_3d_view.insert(hash); } else { self.room_3d_view.remove(&hash); }
                                                        }
                                                    });
                                                    let mut wanted_thumbs: Vec<String> = Vec::new();
                                                    let mut wanted_mesh_textures: Vec<String> = Vec::new();
                                                    let opened = if raw {
                                                        self.show_linked_text(ui, hash, &text)
                                                    } else {
                                                        match ext.as_str() {
                                                            "dgr" => {
                                                                let parsed = self.level_cache.entry(hash).or_insert_with(|| crate::parsers::level::parse_dgr(&text).map(std::sync::Arc::new)).clone();
                                                                match parsed {
                                                                    Ok(graph) => {
                                                                        let state = self.level_viewer_state.entry(hash).or_default();
                                                                        crate::ui::level_viewer::LevelViewer::show(ui, hash, &graph, state)
                                                                    }
                                                                    Err(e) => {
                                                                        ui.colored_label(egui::Color32::from_rgb(245, 158, 11), format!("⚠ Could not read the graph: {}", e));
                                                                        self.show_linked_text(ui, hash, &text)
                                                                    }
                                                                }
                                                            }
                                                            "arm" if in_3d => {
                                                                self.show_hideout(ui, hash, &file_info.path, is_poe2, reader.clone(), index);
                                                                None
                                                            }
                                                            "arm" => {
                                                                let parsed = self.room_cache.entry(hash).or_insert_with(|| crate::parsers::arm::parse(&text).map(std::sync::Arc::new)).clone();
                                                                match parsed {
                                                                    Ok(room) => {
                                                                        let state = self.room_viewer_state.entry(hash).or_default();
                                                                        crate::ui::room_viewer::RoomViewer::show(ui, hash, &room, state)
                                                                    }
                                                                    Err(e) => {
                                                                        ui.colored_label(egui::Color32::from_rgb(245, 158, 11), format!("Could not read the room: {}", e));
                                                                        self.show_linked_text(ui, hash, &text)
                                                                    }
                                                                }
                                                            }
                                                            "trl" => self.show_curves(ui, hash, &text),
                                                            "sm" => {
                                                                if !self.skinned_mesh_cache.contains_key(&hash) {
                                                                    let steam = self.steam_loader.as_ref();
                                                                    let mut loader = |p: &str| -> Option<Vec<u8>> {
                                                                        let fi = find_file_info_by_path(index, p)?;
                                                                        extract_bundle_file_sync(fi, index, reader.as_deref(), steam)
                                                                    };
                                                                    let loaded = crate::ui::skinned_mesh_viewer::SkinnedMesh::load(&text, &mut loader).map(std::sync::Arc::new);
                                                                    self.skinned_mesh_cache.insert(hash, loaded);
                                                                }
                                                                match self.skinned_mesh_cache[&hash].clone() {
                                                                    Ok(sm) => {
                                                                        let state = self.mesh_view_state.entry(hash).or_default();
                                                                        state.export_enabled = sm.mesh.is_ok();
                                                                        let opened = crate::ui::skinned_mesh_viewer::SkinnedMeshViewer::show(ui, hash, &sm, state, &self.mesh_textures.cache, &mut wanted_mesh_textures);
                                                                        let do_export = state.export_requested;
                                                                        state.export_requested = false;
                                                                        if do_export {
                                                                            self.start_model_export(hash, &file_info.path, ModelExportTarget::Skinned(sm), reader.clone(), index);
                                                                        }
                                                                        opened
                                                                    }
                                                                    Err(e) => {
                                                                        ui.colored_label(egui::Color32::from_rgb(245, 158, 11), format!("Could not read the skinned mesh: {}", e));
                                                                        self.show_linked_text(ui, hash, &text)
                                                                    }
                                                                }
                                                            }
                                                            "mat" => match self.structured_json(hash, &text) {
                                                                Some((_, doc)) => crate::ui::material_viewer::MaterialViewer::show(ui, hash, &doc, &self.thumbs.cache, &mut wanted_thumbs),
                                                                None => self.show_linked_text(ui, hash, &text),
                                                            },
                                                            "atl" => match self.structured_json(hash, &text) {
                                                                Some((_, doc)) => crate::ui::timeline_viewer::TimelineViewer::show(ui, hash, &doc),
                                                                None => self.show_linked_text(ui, hash, &text),
                                                            },
                                                            _ => match self.structured_json(hash, &text) {
                                                                Some((header, doc)) => {
                                                                    let mut o = None;
                                                                    if !header.is_empty() {
                                                                        ui.label(egui::RichText::new(header).weak().monospace());
                                                                    }
                                                                    egui::ScrollArea::both().id_salt(("structured_json", hash)).auto_shrink([false, false]).show(ui, |ui| {
                                                                        JsonTreeViewer::show_linked(ui, &doc, &mut o);
                                                                    });
                                                                    o
                                                                }
                                                                None if ext == "pet" => self.show_curves(ui, hash, &text),
                                                                None => self.show_linked_text(ui, hash, &text),
                                                            },
                                                        }
                                                    };
                                                    self.ensure_thumbnails(reader.clone(), index, wanted_thumbs);
                                                    self.ensure_mesh_textures(reader.clone(), index, wanted_mesh_textures);
                                                    if let Some(p) = opened {
                                                        self.open_path(index, &p);
                                                    }
                                                }
                                                None => {
                                                    ui.label("Loading...");
                                                }
                                           }
                                      } else if crate::parsers::object_dsl::is_object_path(&file_info.path) {
                                           match self.decoded_text(hash) {
                                                Some(text) => {
                                                    let lower = file_info.path.to_ascii_lowercase();
                                                    if lower.ends_with(".ao") || lower.ends_with(".aoc") {
                                                        self.ensure_animated_object(hash, &file_info.path, reader.clone(), index, is_poe2);
                                                    }
                                                    let (looking, model) = self.animated_object(ui.ctx(), hash);
                                                    let mut raw = self.raw_text_view.contains(&hash);
                                                    let mut inspect = model.is_none() || self.object_inspector.contains(&hash);
                                                    ui.horizontal(|ui| {
                                                        if model.is_some() {
                                                            if ui.selectable_label(!raw && !inspect, "Model").on_hover_text("The object's skeleton, meshes and animations").clicked() {
                                                                (raw, inspect) = (false, false);
                                                            }
                                                            if ui.selectable_label(!raw && inspect, "Inspector").on_hover_text("The object's components").clicked() {
                                                                (raw, inspect) = (false, true);
                                                            }
                                                            if ui.selectable_label(raw, "Raw").on_hover_text("The file text").clicked() {
                                                                raw = true;
                                                            }
                                                        } else {
                                                            ui.toggle_value(&mut raw, "Raw").on_hover_text("Show the file text instead of the inspector");
                                                        }
                                                        if looking {
                                                            ui.spinner();
                                                            ui.label(egui::RichText::new("Looking for a model").weak());
                                                        }
                                                    });
                                                    if raw { self.raw_text_view.insert(hash); } else { self.raw_text_view.remove(&hash); }
                                                    if model.is_some() {
                                                        if inspect { self.object_inspector.insert(hash); } else { self.object_inspector.remove(&hash); }
                                                    }
                                                    let opened = if raw {
                                                        self.show_linked_text(ui, hash, &text)
                                                    } else if let (Some(model), false) = (&model, inspect) {
                                                        let anim = self.animation_state.entry(hash).or_default();
                                                        let state = self.mesh_view_state.entry(hash).or_default();
                                                        state.export_enabled = true;
                                                        let mut wanted = Vec::new();
                                                        let opened = crate::ui::animated_object_viewer::AnimatedObjectViewer::show(ui, hash, model, anim, state, &self.mesh_textures.cache, &mut wanted);
                                                        let do_export = state.export_requested;
                                                        state.export_requested = false;
                                                        if do_export {
                                                            self.start_model_export(hash, &file_info.path, ModelExportTarget::Animated(model.clone()), reader.clone(), index);
                                                        }
                                                        self.ensure_mesh_textures(reader.clone(), index, wanted);
                                                        opened
                                                    } else {
                                                        let doc = self.object_cache.entry(hash).or_insert_with(|| std::sync::Arc::new(crate::parsers::object_dsl::parse(&text))).clone();
                                                        let index_arc = index.clone();
                                                        let reader_arc = reader.clone();
                                                        let steam = self.steam_loader.clone();
                                                        let mut loader = |p: &str| -> Option<Vec<u8>> {
                                                            let fi = find_file_info_by_path(&index_arc, p)?;
                                                            extract_bundle_file_sync(fi, &index_arc, reader_arc.as_deref(), steam.as_ref())
                                                        };
                                                        let state = self.object_viewer_state.entry(hash).or_default();
                                                        crate::ui::object_viewer::ObjectViewer::show(ui, hash, &file_info.path, &doc, state, Some(&mut loader))
                                                    };
                                                    if let Some(p) = opened {
                                                        self.open_path(index, &p);
                                                    }
                                                }
                                                None => {
                                                    ui.label("Loading...");
                                                }
                                           }
                                      } else if is_text_file(&file_info.path) {
                                           match self.decoded_text(hash) {
                                                Some(text) => {
                                                    let shader = is_shader_source(&file_info.path);
                                                    let mut raw = shader || self.raw_text_view.contains(&hash);
                                                    if !shader {
                                                        ui.horizontal(|ui| {
                                                            if ui.toggle_value(&mut raw, "Raw").on_hover_text("Plain editor view with text selection").changed() {
                                                                if raw { self.raw_text_view.insert(hash); } else { self.raw_text_view.remove(&hash); }
                                                            }
                                                        });
                                                    }
                                                    if raw {
                                                        let language = if shader { "hlsl" } else { "text" };
                                                        let theme = if ui.visuals().dark_mode {
                                                            crate::ui::syntax::Theme::dark()
                                                        } else {
                                                            crate::ui::syntax::Theme::light()
                                                        };
                                                        let mut layouter = |ui: &egui::Ui, string: &str, _wrap_width: f32| {
                                                            let mut layout_job = crate::ui::syntax::highlight(ui.ctx(), &theme, string, language);
                                                            layout_job.wrap.max_width = f32::INFINITY;
                                                            ui.fonts(|f| f.layout_job(layout_job))
                                                        };
                                                        egui::ScrollArea::both().show(ui, |ui| {
                                                            ui.add(egui::TextEdit::multiline(&mut text.as_str())
                                                                .code_editor()
                                                                .lock_focus(false)
                                                                .desired_width(f32::INFINITY)
                                                                .layouter(&mut layouter)
                                                            );
                                                        });
                                                    } else {
                                                        let opened = self.show_linked_text(ui, hash, &text);
                                                        if let Some(p) = opened {
                                                            self.open_path(index, &p);
                                                        }
                                                    }
                                                }
                                                None => {
                                                    ui.label("Loading text...");
                                                }
                                           }
                                      } else {
                                          self.show_unreadable(ui, hash, &no_viewer_note(&file_info.path), true);
                                      }
                             }

                        } else {
                            ui.label("File info not found in index");
                        }
                    } else {
                        ui.label("No bundle index loaded");
                    }
                }
            }
        } else {
            ui.centered_and_justified(|ui| {
                crate::ui::components::card(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.heading("Select a file to view content");
                        ui.add_space(6.0);
                        ui.label("Use the tree, command palette, or folder browser to inspect assets, data tables, textures, audio, and parsed formats.");
                    });
                });
            });
        }
    }

    fn show_folder_list(&mut self, ui: &mut egui::Ui, bundle_index: &Option<std::sync::Arc<crate::bundles::index::Index>>, hashes: Vec<u64>, name: String, path: String) {
        ui.label(
            egui::RichText::new(&path)
                .heading()
                .color(if ui.visuals().dark_mode {
                    egui::Color32::from_rgb(236, 236, 240)
                } else {
                    egui::Color32::from_rgb(24, 24, 28)
                }),
        );
        ui.add_space(4.0);
        if let Some(index) = bundle_index {
            if self.folder_cache_index_size != index.files.len() {
                self.folder_children_cache.clear();
                self.folder_cache_index_size = index.files.len();
            }
        }

        let subfolders = bundle_index
            .as_ref()
            .map(|index| self.cached_immediate_subfolders(index, &path))
            .unwrap_or_default();
        let total_entries = subfolders.len() + hashes.len();
        ui.label(
            egui::RichText::new(format!("ENTRIES · {}", total_entries))
                .monospace()
                .size(10.5)
                .color(if ui.visuals().dark_mode {
                    egui::Color32::from_rgb(113, 113, 122)
                } else {
                    egui::Color32::from_rgb(80, 80, 90)
                }),
        );
        ui.separator();

        if subfolders.is_empty() && hashes.is_empty() {
            ui.add_space(16.0);
            ui.centered_and_justified(|ui| {
                ui.label(
                    egui::RichText::new(format!("{} has no direct file entries.", name))
                        .color(if ui.visuals().dark_mode {
                            egui::Color32::from_rgb(126, 126, 134)
                        } else {
                            egui::Color32::from_rgb(80, 80, 90)
                        }),
                );
            });
            return;
        }

        let mut files = Vec::new();
        if let Some(index) = bundle_index {
            for hash in hashes {
                if let Some(file) = index.files.get(&hash) {
                    files.push((hash, file));
                }
            }
        }
        files.sort_by(|a, b| a.1.path.cmp(&b.1.path));

        TableBuilder::new(ui)
            .striped(false)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::exact(28.0))
            .column(Column::remainder().at_least(240.0))
            .column(Column::exact(84.0))
            .column(Column::exact(88.0))
            .column(Column::exact(132.0))
            .header(24.0, |mut header| {
                header.col(|ui| {
                    ui.label(egui::RichText::new("").size(10.5));
                });
                header.col(|ui| {
                    ui.label(egui::RichText::new("NAME").monospace().size(10.5).color(egui::Color32::from_rgb(113, 113, 122)));
                });
                header.col(|ui| {
                    ui.label(egui::RichText::new("TYPE").monospace().size(10.5).color(egui::Color32::from_rgb(113, 113, 122)));
                });
                header.col(|ui| {
                    ui.label(egui::RichText::new("SIZE").monospace().size(10.5).color(egui::Color32::from_rgb(113, 113, 122)));
                });
                header.col(|ui| {
                    ui.label(egui::RichText::new("HASH").monospace().size(10.5).color(egui::Color32::from_rgb(113, 113, 122)));
                });
            })
            .body(|body| {
                let total_rows = subfolders.len() + files.len();
                body.rows(22.0, total_rows, |mut row| {
                    let row_index = row.index();

                    if row_index < subfolders.len() {
                        let (folder_name, folder_path, child_hashes) = &subfolders[row_index];

                        row.col(|ui| {
                            ui.label(
                                egui::RichText::new("▸")
                                    .monospace()
                                    .size(10.0)
                                    .color(egui::Color32::from_rgb(113, 113, 122)),
                            );
                        });

                        row.col(|ui| {
                            let response = ui.selectable_label(
                                false,
                                egui::RichText::new(folder_name).monospace().size(11.5),
                            );
                            if response.clicked() {
                                self.selection_requested = Some(crate::ui::app::FileSelection::Folder {
                                    hashes: child_hashes.clone(),
                                    name: folder_name.clone(),
                                    path: folder_path.clone(),
                                });
                            }
                            response.on_hover_text(folder_path);
                        });

                        row.col(|ui| {
                            ui.label(
                                egui::RichText::new("FOLDER")
                                    .monospace()
                                    .size(10.0)
                                    .color(egui::Color32::from_rgb(161, 161, 170)),
                            );
                        });

                        row.col(|ui| {
                            ui.label(
                                egui::RichText::new(format!("{} files", child_hashes.len()))
                                    .size(10.8)
                                    .color(egui::Color32::from_rgb(161, 161, 170)),
                            );
                        });

                        row.col(|ui| {
                            ui.label(
                                egui::RichText::new("—")
                                    .monospace()
                                    .size(10.5)
                                    .color(egui::Color32::from_rgb(113, 113, 122)),
                            );
                        });
                    } else {
                        let file_index = row_index - subfolders.len();
                        let (hash, file_info) = files[file_index];

                        row.col(|ui| {
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                            crate::ui::file_kind::dot(ui.painter(), rect.center(), crate::ui::file_kind::FileKind::of(&file_info.path), ui.visuals().dark_mode);
                        });

                        row.col(|ui| {
                            let name_text = display_name_from_path(&file_info.path);
                            let response = ui.selectable_label(
                                false,
                                egui::RichText::new(name_text).monospace().size(11.5),
                            );
                            if response.clicked() {
                                self.selection_requested = Some(crate::ui::app::FileSelection::BundleFile(hash));
                            }
                            response.on_hover_text(&file_info.path).context_menu(|ui| {
                                if ui.button("Export...").clicked() {
                                    self.export_requested = Some((vec![hash], file_info.path.clone(), None));
                                    ui.close_menu();
                                }
                            });
                        });

                        row.col(|ui| {
                            ui.label(
                                egui::RichText::new(file_kind_label(&file_info.path).to_uppercase())
                                    .monospace()
                                    .size(10.0)
                                    .color(crate::ui::file_kind::FileKind::of(&file_info.path).colour(ui.visuals().dark_mode)),
                            );
                        });

                        row.col(|ui| {
                            ui.label(
                                egui::RichText::new(format_file_size(file_info.file_size as u64))
                                    .size(10.8)
                                    .color(egui::Color32::from_rgb(161, 161, 170)),
                            );
                        });

                        row.col(|ui| {
                            ui.label(
                                egui::RichText::new(format!("{:08x}", hash as u32))
                                    .monospace()
                                    .size(10.5)
                                    .color(egui::Color32::from_rgb(161, 161, 170)),
                            );
                        });
                    }
                });
            });
    }

    fn show_search_results(&mut self, ui: &mut egui::Ui, bundle_index: &Option<std::sync::Arc<crate::bundles::index::Index>>, term: String, hashes: Vec<u64>) {
        ui.label(
            egui::RichText::new(format!("Search: \"{}\"", term))
                .heading()
                .color(if ui.visuals().dark_mode {
                    egui::Color32::from_rgb(236, 236, 240)
                } else {
                    egui::Color32::from_rgb(24, 24, 28)
                }),
        );
        ui.add_space(4.0);

        // A brand-new search starts with no filter; returning to the same
        // search (e.g. via "Back to search results") keeps whatever the
        // user had selected.
        if self.search_filter_term != term {
            self.search_filter_term = term.clone();
            self.search_filter_exts.clear();
        }

        let mut files = Vec::new();
        if let Some(index) = bundle_index {
            for hash in &hashes {
                if let Some(file) = index.files.get(hash) {
                    files.push((*hash, file));
                }
            }
        }
        files.sort_by(|a, b| a.1.path.cmp(&b.1.path));

        fn extension_of(path: &str) -> String {
            let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
            name.rsplit_once('.').map(|(_, ext)| ext.to_lowercase()).unwrap_or_default()
        }

        let mut ext_counts: BTreeMap<String, usize> = BTreeMap::new();
        for (_, file) in &files {
            *ext_counts.entry(extension_of(&file.path)).or_insert(0) += 1;
        }
        // Drop filter selections for extensions no longer present (e.g. after
        // returning to a search whose result set can't change, this is a no-op,
        // but keeps things correct if this is ever fed a live-updating list).
        self.search_filter_exts.retain(|e| ext_counts.contains_key(e));

        if ext_counts.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                let mut sorted_exts: Vec<(&String, &usize)> = ext_counts.iter().collect();
                sorted_exts.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));

                let all_selected = self.search_filter_exts.is_empty();
                if ui.selectable_label(all_selected, format!("All ({})", files.len())).clicked() {
                    self.search_filter_exts.clear();
                }
                for (ext, count) in sorted_exts {
                    let selected = self.search_filter_exts.contains(ext);
                    let label = if ext.is_empty() { format!("(none) ({})", count) } else { format!(".{} ({})", ext, count) };
                    if ui.selectable_label(selected, label).clicked() {
                        if selected {
                            self.search_filter_exts.remove(ext);
                        } else {
                            self.search_filter_exts.insert(ext.clone());
                        }
                    }
                }
            });
            ui.add_space(4.0);
        }

        let filtered: Vec<(u64, &crate::bundles::index::FileInfo)> = if self.search_filter_exts.is_empty() {
            files
        } else {
            files.into_iter().filter(|(_, f)| self.search_filter_exts.contains(&extension_of(&f.path))).collect()
        };

        ui.label(
            egui::RichText::new(if filtered.len() == ext_counts.values().sum::<usize>() {
                format!("MATCHES · {}", filtered.len())
            } else {
                format!("MATCHES · {} of {}", filtered.len(), ext_counts.values().sum::<usize>())
            })
                .monospace()
                .size(10.5)
                .color(if ui.visuals().dark_mode {
                    egui::Color32::from_rgb(113, 113, 122)
                } else {
                    egui::Color32::from_rgb(80, 80, 90)
                }),
        );
        ui.separator();

        if filtered.is_empty() {
            ui.add_space(16.0);
            ui.centered_and_justified(|ui| {
                ui.label(
                    egui::RichText::new(format!("No files match \"{}\".", term))
                        .color(if ui.visuals().dark_mode {
                            egui::Color32::from_rgb(126, 126, 134)
                        } else {
                            egui::Color32::from_rgb(80, 80, 90)
                        }),
                );
            });
            return;
        }

        let files = filtered;

        TableBuilder::new(ui)
            .striped(false)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(240.0))
            .column(Column::exact(84.0))
            .column(Column::exact(88.0))
            .column(Column::exact(132.0))
            .header(24.0, |mut header| {
                header.col(|ui| {
                    ui.label(egui::RichText::new("PATH").monospace().size(10.5).color(egui::Color32::from_rgb(113, 113, 122)));
                });
                header.col(|ui| {
                    ui.label(egui::RichText::new("TYPE").monospace().size(10.5).color(egui::Color32::from_rgb(113, 113, 122)));
                });
                header.col(|ui| {
                    ui.label(egui::RichText::new("SIZE").monospace().size(10.5).color(egui::Color32::from_rgb(113, 113, 122)));
                });
                header.col(|ui| {
                    ui.label(egui::RichText::new("HASH").monospace().size(10.5).color(egui::Color32::from_rgb(113, 113, 122)));
                });
            })
            .body(|body| {
                body.rows(22.0, files.len(), |mut row| {
                    let row_index = row.index();
                    let (hash, file_info) = files[row_index];

                    row.col(|ui| {
                        let response = ui.selectable_label(
                            false,
                            egui::RichText::new(&file_info.path).monospace().size(11.5),
                        );
                        if response.clicked() {
                            self.back_target = Some((hash, crate::ui::app::FileSelection::SearchResults {
                                term: term.clone(),
                                hashes: hashes.clone(),
                            }));
                            self.selection_requested = Some(crate::ui::app::FileSelection::BundleFile(hash));
                        }
                        response.context_menu(|ui| {
                            if ui.button("Export...").clicked() {
                                self.export_requested = Some((vec![hash], file_info.path.clone(), None));
                                ui.close_menu();
                            }
                        });
                    });

                    row.col(|ui| {
                        ui.label(
                            egui::RichText::new(file_kind_label(&file_info.path).to_uppercase())
                                .monospace()
                                .size(10.0)
                                .color(crate::ui::file_kind::FileKind::of(&file_info.path).colour(ui.visuals().dark_mode)),
                        );
                    });

                    row.col(|ui| {
                        ui.label(
                            egui::RichText::new(format_file_size(file_info.file_size as u64))
                                .size(10.8)
                                .color(egui::Color32::from_rgb(161, 161, 170)),
                        );
                    });

                    row.col(|ui| {
                        ui.label(
                            egui::RichText::new(format!("{:016x}", hash))
                                .monospace()
                                .size(10.5)
                                .color(egui::Color32::from_rgb(161, 161, 170)),
                        );
                    });
                });
            });
    }

    fn cached_immediate_subfolders(&mut self, index: &crate::bundles::index::Index, path: &str) -> Vec<(String, String, Vec<u64>)> {
        if let Some(cached) = self.folder_children_cache.get(path) {
            return cached.clone();
        }

        let computed = Self::build_immediate_subfolders(index, path);
        self.folder_children_cache.insert(path.to_string(), computed.clone());
        computed
    }

    fn build_immediate_subfolders(index: &crate::bundles::index::Index, path: &str) -> Vec<(String, String, Vec<u64>)> {
        let prefix = if path.is_empty() {
            String::new()
        } else {
            format!("{}/", path)
        };

        let mut by_folder: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        for (hash, file) in &index.files {
            if !file.path.starts_with(&prefix) {
                continue;
            }

            let remainder = &file.path[prefix.len()..];
            if let Some((segment, tail)) = remainder.split_once('/') {
                if segment.is_empty() {
                    continue;
                }

                let folder_path = format!("{}{}", prefix, segment);
                let entry = by_folder.entry(folder_path).or_default();

                if !tail.contains('/') {
                    entry.push(*hash);
                }
            }
        }

        let mut rows = Vec::with_capacity(by_folder.len());
        for (folder_path, mut direct_hashes) in by_folder {
            direct_hashes.sort_by(|a, b| {
                let path_a = index.files.get(a).map(|file| file.path.as_str()).unwrap_or("");
                let path_b = index.files.get(b).map(|file| file.path.as_str()).unwrap_or("");
                path_a.cmp(path_b)
            });

            let folder_name = folder_path.rsplit('/').next().unwrap_or(&folder_path).to_string();
            rows.push((folder_name, folder_path, direct_hashes));
        }

        rows
    }

    fn show_audio_player(&mut self, ui: &mut egui::Ui, reader: Option<std::sync::Arc<GgpkReader>>, index: &std::sync::Arc<crate::bundles::index::Index>, file_info: &crate::bundles::index::FileInfo, hash: u64) {
        ui.spacing_mut().item_spacing.y = 6.0;

        let file_name = std::path::Path::new(&file_info.path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&file_info.path);
        let ext = std::path::Path::new(&file_info.path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("audio")
            .to_uppercase();

        ui.label(
            egui::RichText::new(file_name)
                .size(13.0)
                .monospace()
                .color(egui::Color32::from_rgb(228, 228, 231)),
        );
        ui.label(
            egui::RichText::new(ext)
                .size(10.5)
                .monospace()
                .color(egui::Color32::from_rgb(113, 113, 122)),
        );

        ui.add_space(8.0);

        let is_playing = self.audio_sink.as_ref().map(|s| !s.empty()).unwrap_or(false);

        ui.horizontal(|ui| {
            if is_playing {
                if ui.button("■  Stop").clicked() {
                    if let Some(sink) = &self.audio_sink {
                        sink.stop();
                    }
                    self.audio_sink = None;
                }
            } else {
                if ui.button("▶  Play").clicked() {
                    self.load_bundled_content(ui.ctx(), reader.clone(), index, file_info, hash);
                }
            }
        });

        ui.add_space(6.0);

        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("VOLUME")
                    .size(10.5)
                    .monospace()
                    .color(egui::Color32::from_rgb(113, 113, 122)),
            );
            ui.add_space(6.0);
            if ui.add_sized(
                [140.0, 18.0],
                egui::Slider::new(&mut self.audio_volume, 0.0..=1.0).show_value(false),
            ).changed() {
                if let Some(sink) = &self.audio_sink {
                    sink.set_volume(self.audio_volume);
                }
            }
            ui.label(
                egui::RichText::new(format!("{:.0}%", self.audio_volume * 100.0))
                    .size(11.5)
                    .color(egui::Color32::from_rgb(161, 161, 170)),
            );
        });

        ui.add_space(8.0);

        // Status dot + label
        let (dot_color, status_text) = if is_playing {
            (egui::Color32::from_rgb(74, 222, 128), "Playing")
        } else if self.is_loading(hash) {
            (egui::Color32::from_rgb(82, 82, 91), "Loading…")
        } else {
            (egui::Color32::from_rgb(82, 82, 91), "Stopped")
        };
        ui.horizontal(|ui| {
            let top_left = ui.cursor().min;
            let dot_pos = egui::pos2(top_left.x + 5.0, top_left.y + 8.0);
            ui.painter().circle_filled(dot_pos, 4.0, dot_color);
            ui.add_space(14.0);
            ui.label(
                egui::RichText::new(status_text)
                    .size(12.0)
                    .color(egui::Color32::from_rgb(161, 161, 170)),
            );
        });

        if let Some(err) = &self.last_error.clone() {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(err)
                    .size(11.5)
                    .color(egui::Color32::from_rgb(239, 68, 68)),
            );
        }

        if is_playing {
            ui.ctx().request_repaint();
        }
    }

    fn show_media_stub(&mut self, ui: &mut egui::Ui, file_info: &crate::bundles::index::FileInfo, hash: u64, reader: Option<&GgpkReader>, index: Option<&crate::bundles::index::Index>) {
        ui.spacing_mut().item_spacing.y = 6.0;

        let path = &file_info.path;
        let file_name = std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(path);
        let ext = std::path::Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();

        ui.label(
            egui::RichText::new(file_name)
                .size(13.0)
                .monospace()
                .color(egui::Color32::from_rgb(228, 228, 231)),
        );

        let (format_label, description) = match ext.as_str() {
            "bk2" => ("BINK 2 VIDEO", "Bink 2 encoded video. Played via RAD Video Tools (binkplay.exe), ffplay, or your system default."),
            "wem" => ("WWISE AUDIO",  "Wwise Encoded Media. Export and convert with vgmstream or ww2ogg to play as standard audio."),
            "bank" => ("FMOD BANK",   "FMOD Sound Bank. Export and unpack with FMOD Bank Tools or fsbext to extract individual audio tracks."),
            "mp4" => ("MP4 VIDEO",    "MPEG-4 video. Export to play in any standard media player."),
            _     => ("MEDIA FILE",   "Export to play or inspect this file with an external tool."),
        };

        ui.label(
            egui::RichText::new(format_label)
                .size(10.5)
                .monospace()
                .color(egui::Color32::from_rgb(113, 113, 122)),
        );

        ui.add_space(8.0);

        // Bink header metadata if data is cached
        if ext == "bk2" {
            if let Some(data) = self.raw_data_cache.get(&hash) {
                if let Some(meta) = parse_bink_meta(data) {
                    egui::Grid::new("bink_meta")
                        .num_columns(2)
                        .spacing([12.0, 4.0])
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new("Codec").size(11.5).color(egui::Color32::from_rgb(113, 113, 122)));
                            ui.label(egui::RichText::new(&meta.codec).size(11.5).monospace());
                            ui.end_row();
                            if let (Some(w), Some(h)) = (meta.width, meta.height) {
                                ui.label(egui::RichText::new("Resolution").size(11.5).color(egui::Color32::from_rgb(113, 113, 122)));
                                ui.label(egui::RichText::new(format!("{}×{}", w, h)).size(11.5).monospace());
                                ui.end_row();
                            }
                            if let Some(frames) = meta.frame_count {
                                ui.label(egui::RichText::new("Frames").size(11.5).color(egui::Color32::from_rgb(113, 113, 122)));
                                ui.label(egui::RichText::new(frames.to_string()).size(11.5).monospace());
                                ui.end_row();
                            }
                            if let Some(fps) = meta.fps {
                                ui.label(egui::RichText::new("FPS").size(11.5).color(egui::Color32::from_rgb(113, 113, 122)));
                                ui.label(egui::RichText::new(format!("{:.2}", fps)).size(11.5).monospace());
                                ui.end_row();
                            }
                            if let (Some(frames), Some(fps)) = (meta.frame_count, meta.fps) {
                                if fps > 0.0 {
                                    let dur = frames as f32 / fps;
                                    ui.label(egui::RichText::new("Duration").size(11.5).color(egui::Color32::from_rgb(113, 113, 122)));
                                    ui.label(egui::RichText::new(format!("{:.1}s", dur)).size(11.5).monospace());
                                    ui.end_row();
                                }
                            }
                            if let Some(tracks) = meta.audio_tracks {
                                ui.label(egui::RichText::new("Audio Tracks").size(11.5).color(egui::Color32::from_rgb(113, 113, 122)));
                                ui.label(egui::RichText::new(tracks.to_string()).size(11.5).monospace());
                                ui.end_row();
                            }
                        });
                    ui.add_space(8.0);
                }
            }
        }

        ui.horizontal(|ui| {
            if ui.button("Export File").clicked() {
                self.export_requested = Some((vec![hash], file_info.path.clone(), None));
            }

            if ext == "bk2" && ui.button("▶  Play").clicked() {
                let game_root = self.steam_loader.as_ref().map(|s| s.game_root());
                // 1. Try loose file on disk (Steam install)
                let loose = self.steam_loader.as_ref()
                    .and_then(|s| s.loose_file_path(&file_info.path));
                if let Some(loose_path) = loose {
                    if let Err(e) = launch_bink_player(&loose_path, game_root.as_deref()) {
                        self.last_error = Some(format!("Play failed: {}", e));
                    }
                } else {
                    // 2. Extract from bundle to temp then play
                    let file_name = std::path::Path::new(&file_info.path)
                        .file_name()
                        .map(|n| n.to_os_string())
                        .unwrap_or_else(|| std::ffi::OsString::from("video.bk2"));
                    let temp_path = std::env::temp_dir().join(file_name);

                    // Load bytes synchronously from cache or bundle
                    let bytes = self.raw_data_cache.get(&hash).cloned()
                        .or_else(|| extract_bundle_file_sync(file_info, index?, reader, self.steam_loader.as_ref()));

                    match bytes {
                        Some(data) => {
                            match std::fs::write(&temp_path, &data) {
                                Ok(_) => {
                                    if let Err(e) = launch_bink_player(&temp_path, game_root.as_deref()) {
                                        self.last_error = Some(format!("Play failed: {}", e));
                                    }
                                }
                                Err(e) => self.last_error = Some(format!("Temp write failed: {}", e)),
                            }
                        }
                        None => self.last_error = Some("Could not read file data from bundle".to_string()),
                    }
                }
            }
        });

        ui.add_space(10.0);
        ui.label(
            egui::RichText::new(description)
                .size(11.5)
                .color(egui::Color32::from_rgb(113, 113, 122))
                .italics(),
        );
    }

    /// Starts a background decode of one bank stream (Vorbis transcode is too
    /// slow for the UI thread). Result arrives via `bank_decode_rx`.
    fn start_bank_stream_decode(&mut self, hash: u64, index: usize, intent: BankStreamIntent) {
        if self.bank_decoding.is_some() {
            return; // one decode at a time
        }
        let raw = match self.raw_data_cache.get(&hash) {
            Some(r) => r.clone(),
            None => {
                self.last_error = Some("Bank data no longer cached — re-select the file".to_string());
                return;
            }
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.bank_decode_rx = Some(rx);
        self.bank_decoding = Some((hash, index));
        self.bank_decode_intent = intent;
        std::thread::spawn(move || {
            let result = crate::parsers::fmod_bank::decode_stream(&raw, index);
            let _ = tx.send((hash, index, result));
        });
    }

    fn play_audio_bytes(&mut self, bytes: Vec<u8>) {
        self.play_audio_bytes_opt(bytes, false);
    }

    fn play_audio_bytes_opt(&mut self, bytes: Vec<u8>, looped: bool) {
        use rodio::Source;
        if self.audio_device.is_none() {
            if let Ok(device) = rodio::DeviceSinkBuilder::open_default_sink() {
                self.audio_device = Some(device);
            }
        }
        if let Some(device) = &self.audio_device {
            match rodio::Decoder::new(std::io::Cursor::new(bytes)) {
                Ok(decoder) => {
                    let sink = rodio::Player::connect_new(device.mixer());
                    sink.set_volume(self.audio_volume);
                    if looped {
                        sink.append(decoder.repeat_infinite());
                    } else {
                        sink.append(decoder);
                    }
                    sink.play();
                    self.audio_sink = Some(sink);
                }
                Err(e) => self.last_error = Some(format!("Failed to decode audio stream: {}", e)),
            }
        } else {
            self.last_error = Some("No audio output device available".to_string());
        }
    }

    fn poll_level_audio(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.level_audio_rx {
            match rx.try_recv() {
                Ok((source, Ok(bytes))) => {
                    self.level_audio_rx = None;
                    self.level_audio_decoding = None;
                    let looped = self.level_audio_loop;
                    self.play_audio_bytes_opt(bytes, looped);
                    self.level_audio_playing = Some(source);
                }
                Ok((_, Err(err))) => {
                    self.level_audio_rx = None;
                    self.level_audio_decoding = None;
                    self.last_error = Some(err);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.level_audio_rx = None;
                    self.level_audio_decoding = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                }
            }
        }
        if self.level_audio_playing.is_some() {
            let still_playing = self.audio_sink.as_ref().is_some_and(|s| !s.empty());
            if !still_playing {
                self.level_audio_playing = None;
            }
        }
    }

    fn start_level_audio(
        &mut self,
        source: crate::ui::hideout_viewer::AudioSource,
        reader: Option<std::sync::Arc<GgpkReader>>,
        index: &std::sync::Arc<crate::bundles::index::Index>,
    ) {
        if let Some(sink) = self.audio_sink.take() {
            sink.stop();
        }
        self.level_audio_playing = None;
        self.level_audio_decoding = Some(source.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        self.level_audio_rx = Some(rx);
        let (index, steam) = (index.clone(), self.steam_loader.clone());
        std::thread::spawn(move || {
            let read = |p: &str| -> Option<Vec<u8>> {
                let fi = find_file_info_by_path(&index, p)?;
                extract_bundle_file_sync(fi, &index, reader.as_deref(), steam.as_ref())
            };
            let result = match &source {
                crate::ui::hideout_viewer::AudioSource::File(path) => {
                    read(path).ok_or_else(|| format!("Could not read audio file {path}"))
                }
                crate::ui::hideout_viewer::AudioSource::BankStream { bank, stream_index, .. } => {
                    match read(bank) {
                        Some(raw) => crate::parsers::fmod_bank::decode_stream(&raw, *stream_index),
                        None => Err(format!("Could not read audio bank {bank}")),
                    }
                }
            };
            let _ = tx.send((source, result));
        });
    }

    fn save_bank_stream(&mut self, hash: u64, index: usize, bytes: &[u8]) {
        let (name, ext) = self
            .bank_info_cache
            .get(&hash)
            .and_then(|info| info.streams.get(index).map(|s| (s.name.clone(), info.extension)))
            .unwrap_or_else(|| (format!("stream_{:03}", index), "ogg"));
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(format!("{}.{}", sanitize_filename(&name), ext))
            .save_file()
        {
            if let Err(e) = std::fs::write(&path, bytes) {
                self.last_error = Some(format!("Save failed: {}", e));
            }
        }
    }

    fn show_bank_viewer(&mut self, ui: &mut egui::Ui, _file_info: &crate::bundles::index::FileInfo, hash: u64) {
        // Poll the in-flight stream decode
        if let Some(rx) = &self.bank_decode_rx {
            match rx.try_recv() {
                Ok((h, idx, result)) => {
                    self.bank_decode_rx = None;
                    self.bank_decoding = None;
                    match result {
                        Ok(bytes) => {
                            // Decoded WAVs are large (a music track is ~50MB) —
                            // only keep streams of the bank currently in view.
                            self.bank_stream_cache.retain(|(h2, _), _| *h2 == h);
                            self.bank_stream_cache.insert((h, idx), bytes.clone());
                            match self.bank_decode_intent {
                                BankStreamIntent::Play => {
                                    self.play_audio_bytes(bytes);
                                    self.bank_playing = Some((h, idx));
                                }
                                BankStreamIntent::Export => self.save_bank_stream(h, idx, &bytes),
                            }
                        }
                        Err(e) => self.last_error = Some(e),
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.bank_decode_rx = None;
                    self.bank_decoding = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        // Poll the export-all job
        if let Some(rx) = &self.bank_export_rx {
            loop {
                match rx.try_recv() {
                    Ok(msg) => self.bank_export_status = Some(msg),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.bank_export_rx = None;
                        break;
                    }
                }
            }
        }

        let info = match self.bank_info_cache.get(&hash) {
            Some(i) => i.clone(),
            None => return,
        };

        ui.spacing_mut().item_spacing.y = 6.0;
        ui.horizontal_wrapped(|ui| {
            crate::ui::components::badge(ui, "FMOD BANK");
            crate::ui::components::badge(ui, &info.format.to_uppercase());
            crate::ui::components::badge(ui, &format!("{} STREAMS", info.streams.len()));
        });

        if info.streams.is_empty() {
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(
                    "This bank contains no audio streams — it holds FMOD event/mixer metadata \
                     (or GUID strings for a .strings.bank).",
                )
                .size(11.5)
                .color(egui::Color32::from_rgb(113, 113, 122))
                .italics(),
            );
            return;
        }

        let is_playing = self.audio_sink.as_ref().map(|s| !s.empty()).unwrap_or(false);
        if !is_playing {
            self.bank_playing = None;
        }

        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("VOLUME")
                    .size(10.5)
                    .monospace()
                    .color(egui::Color32::from_rgb(113, 113, 122)),
            );
            ui.add_space(6.0);
            if ui
                .add_sized(
                    [140.0, 18.0],
                    egui::Slider::new(&mut self.audio_volume, 0.0..=1.0).show_value(false),
                )
                .changed()
            {
                if let Some(sink) = &self.audio_sink {
                    sink.set_volume(self.audio_volume);
                }
            }
            ui.add_space(12.0);
            if self.bank_export_rx.is_none() {
                if ui.button("Export All Streams...").clicked() {
                    self.export_all_bank_streams(hash, &info);
                }
            }
            if let Some(status) = &self.bank_export_status {
                if self.bank_export_rx.is_some() {
                    ui.spinner();
                }
                ui.label(
                    egui::RichText::new(status)
                        .size(11.0)
                        .color(egui::Color32::from_rgb(161, 161, 170)),
                );
            }
        });

        if let Some(err) = &self.last_error {
            ui.label(
                egui::RichText::new(err)
                    .size(11.5)
                    .color(egui::Color32::from_rgb(239, 68, 68)),
            );
        }

        ui.add_space(4.0);
        ui.separator();

        egui::ScrollArea::vertical().show(ui, |ui| {
            for (i, stream) in info.streams.iter().enumerate() {
                let row_playing = is_playing && self.bank_playing == Some((hash, i));
                let row_decoding = self.bank_decoding == Some((hash, i));

                ui.horizontal(|ui| {
                    if row_decoding {
                        ui.add_sized([26.0, 18.0], egui::Spinner::new());
                    } else if row_playing {
                        if ui.add_sized([26.0, 18.0], egui::Button::new("■")).clicked() {
                            if let Some(sink) = &self.audio_sink {
                                sink.stop();
                            }
                            self.audio_sink = None;
                            self.bank_playing = None;
                        }
                    } else if ui.add_sized([26.0, 18.0], egui::Button::new("▶")).clicked() {
                        if let Some(sink) = &self.audio_sink {
                            sink.stop();
                        }
                        self.audio_sink = None;
                        if let Some(bytes) = self.bank_stream_cache.get(&(hash, i)).cloned() {
                            self.play_audio_bytes(bytes);
                            self.bank_playing = Some((hash, i));
                        } else {
                            self.start_bank_stream_decode(hash, i, BankStreamIntent::Play);
                        }
                    }

                    if ui
                        .add_sized([26.0, 18.0], egui::Button::new("💾"))
                        .on_hover_text(format!("Save as .{}", info.extension))
                        .clicked()
                    {
                        if let Some(bytes) = self.bank_stream_cache.get(&(hash, i)).cloned() {
                            self.save_bank_stream(hash, i, &bytes);
                        } else {
                            self.start_bank_stream_decode(hash, i, BankStreamIntent::Export);
                        }
                    }

                    ui.label(egui::RichText::new(&stream.name).monospace().size(12.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let secs = stream.duration_secs();
                        ui.label(
                            egui::RichText::new(format!(
                                "{}:{:05.2}  {}ch  {:.1}kHz  {}",
                                (secs / 60.0) as u32,
                                secs % 60.0,
                                stream.channels,
                                stream.sample_rate as f32 / 1000.0,
                                format_file_size(stream.size as u64),
                            ))
                            .size(10.5)
                            .monospace()
                            .color(egui::Color32::from_rgb(113, 113, 122)),
                        );
                    });
                });
            }
        });

        if is_playing || self.bank_decoding.is_some() || self.bank_export_rx.is_some() {
            ui.ctx().request_repaint();
        }
    }

    fn export_all_bank_streams(&mut self, hash: u64, info: &crate::parsers::fmod_bank::FmodBankInfo) {
        let raw = match self.raw_data_cache.get(&hash) {
            Some(r) => r.clone(),
            None => {
                self.last_error = Some("Bank data no longer cached — re-select the file".to_string());
                return;
            }
        };
        let Some(dir) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        let info = info.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.bank_export_rx = Some(rx);
        self.bank_export_status = Some("Exporting...".to_string());
        std::thread::spawn(move || {
            let total = info.streams.len();
            let mut ok = 0;
            let mut failed = 0;
            for (i, stream) in info.streams.iter().enumerate() {
                let _ = tx.send(format!("Exporting {}/{}: {}", i + 1, total, stream.name));
                match crate::parsers::fmod_bank::decode_stream(&raw, i) {
                    Ok(bytes) => {
                        let path = dir.join(format!(
                            "{}.{}",
                            sanitize_filename(&stream.name),
                            info.extension
                        ));
                        if std::fs::write(&path, bytes).is_ok() {
                            ok += 1;
                        } else {
                            failed += 1;
                        }
                    }
                    Err(_) => failed += 1,
                }
            }
            let _ = tx.send(if failed == 0 {
                format!("Exported {} streams.", ok)
            } else {
                format!("Exported {} streams ({} failed).", ok, failed)
            });
        });
    }

    fn show_ggpk_file(&mut self, ui: &mut egui::Ui, reader: &GgpkReader, offset: u64, is_poe2: bool) {
            match reader.read_file_record(offset) {
                Ok(file) => {
                    ui.heading(&file.name);
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        crate::ui::components::badge(ui, file_kind_label(&file.name));
                        crate::ui::components::badge(ui, &format_file_size(file.data_length));
                        crate::ui::components::badge(ui, &format!("Offset {}", file.offset));
                        if ui.button("Export...").clicked() {
                            self.export_requested = Some((vec![offset], file.name.clone(), None));
                        }
                    });
                    ui.separator();
                    
                    if file.name.ends_with(".dds") {
                        if self.texture_cache.contains_key(&offset) {
                             self.touch_texture(offset);
                             if let Some(texture) = self.texture_cache.get(&offset) {
                                 ui.image(texture);
                             }
                        } else {
                             match reader.get_data_slice(file.data_offset, file.data_length) {
                                  Ok(data) => {
                                      match image::load_from_memory(data) {
                                          Ok(img) => {
                                              let size = [img.width() as usize, img.height() as usize];
                                              let image_buffer = img.to_rgba8();
                                              let pixels = image_buffer.as_flat_samples();
                                              let color_image = egui::ColorImage::from_rgba_unmultiplied(
                                                  size,
                                                  pixels.as_slice(),
                                              );
                                              
                                              let texture = ui.ctx().load_texture(
                                                  &file.name,
                                                  color_image,
                                                  egui::TextureOptions::default()
                                              );
                                              ui.image(&texture);
                                              self.insert_texture(offset, texture);
                                          },
                                          Err(e) => { ui.label(format!("Failed to load DDS: {}", e)); }
                                      }
                                  },
                                  Err(e) => { ui.label(format!("Read error: {}", e)); }
                             }
                        }
                    } else if file.name.ends_with(".dat") || file.name.ends_with(".dat64") {
                         if self.dat_viewer.loaded_filename() != Some(file.name.as_str()) {
                             self.dat_viewer.load(reader, offset);
                         }
                         self.dat_viewer.show(ui, is_poe2, None);
                    } else {
                        // Try new format parsers
                        match reader.get_data_slice(file.data_offset, file.data_length) {
                            Ok(data) => {
                                if let Some(parsed) = parse_with_new_formats(&file.name, data) {
                                    // Store in cache for potential later use
                                    self.parsed_content_cache.insert(offset, parsed.clone());

                                    render_parsed_content(ui, &file.name, &parsed);
                                } else {
                                    // Fallback to hex view
                                    ui.label("Hex View (TODO)");
                                }
                            },
                            Err(e) => {
                                ui.label(format!("Read error: {}", e));
                            }
                        }
                    }
                },
                Err(e) => {
                    ui.label(format!("Error reading file: {}", e));
                }
            }
    }

    /// Runs the background row-count scan the DAT viewer uses to suggest foreign-key
    /// targets — once per index, and only after the viewer asks for it.
    fn service_table_stats(&mut self, ctx: &egui::Context, reader: Option<std::sync::Arc<GgpkReader>>, index: &std::sync::Arc<crate::bundles::index::Index>) {
        let key = std::sync::Arc::as_ptr(index) as usize;
        if self.table_stats_for != key {
            self.table_stats_for = key;
            self.table_stats_rx = None;
            self.dat_viewer.table_stats = None;
            self.dat_viewer.table_stats_loading = false;
        }
        if let Some(rx) = &self.table_stats_rx {
            match rx.try_recv() {
                Ok(stats) => {
                    self.dat_viewer.set_table_stats(stats);
                    self.table_stats_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.table_stats_rx = None;
                    self.dat_viewer.table_stats_loading = false;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if !self.dat_viewer.request_table_stats {
            return;
        }
        self.dat_viewer.request_table_stats = false;
        if self.table_stats_rx.is_some() || self.dat_viewer.table_stats.is_some() {
            return;
        }
        self.dat_viewer.table_stats_loading = true;
        let (tx, rx) = std::sync::mpsc::channel();
        self.table_stats_rx = Some(rx);
        let index = index.clone();
        let steam = self.steam_loader.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let stats = scan_table_stats(&index, reader.as_deref(), steam.as_ref());
            let _ = tx.send(stats);
            ctx.request_repaint();
        });
    }

    /// Decoded text for a loaded text file, cached per hash.
    fn decoded_text(&mut self, hash: u64) -> Option<std::sync::Arc<String>> {
        if let Some(t) = self.text_cache.get(&hash) {
            return Some(t.clone());
        }
        let data = self.raw_data_cache.get(&hash)?;
        let text = std::sync::Arc::new(decode_text_with_detection(data));
        if self.text_cache.len() > 32 {
            self.text_cache.clear();
        }
        self.text_cache.insert(hash, text.clone());
        Some(text)
    }

    fn show_linked_text(&mut self, ui: &mut egui::Ui, hash: u64, text: &str) -> Option<String> {
        let mut filter = self.text_filters.remove(&hash).unwrap_or_default();
        let opened = crate::ui::linked_text_viewer::LinkedTextViewer::show(ui, hash, text, &mut filter, self.text_focus.get_mut(&hash));
        self.text_filters.insert(hash, filter);
        opened
    }

    /// What a file that cannot be shown gets: a short note saying so. Its bytes are drawn only when asked for, and read then if `can_load`.
    fn show_unreadable(&mut self, ui: &mut egui::Ui, hash: u64, lines: &[String], can_load: bool) {
        crate::ui::components::card(ui, |ui| {
            ui.set_width(ui.available_width());
            for (i, line) in lines.iter().enumerate() {
                match i {
                    0 => ui.label(egui::RichText::new(line).strong()),
                    _ => ui.label(egui::RichText::new(line).weak()),
                };
            }
        });
        if !can_load && !self.raw_data_cache.contains_key(&hash) {
            return;
        }
        ui.add_space(6.0);
        let mut shown = self.bytes_shown.contains(&hash);
        if ui.toggle_value(&mut shown, "Show bytes").on_hover_text("The file as hexadecimal").changed() {
            match shown {
                true => self.bytes_shown.insert(hash),
                false => self.bytes_shown.remove(&hash),
            };
        }
        if !shown {
            return;
        }
        ui.add_space(4.0);
        match self.raw_data_cache.get(&hash) {
            Some(data) => {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| crate::ui::hex_viewer::HexViewer::show(ui, data));
            }
            None if self.failed_loads.contains(&hash) => {
                ui.label(egui::RichText::new(self.last_error.as_deref().unwrap_or("The file could not be read.")).weak());
            }
            None => {
                ui.spinner();
            }
        }
    }

    /// Opens a file where a search found `text`: a text file on its line, a table or stat file filtered to the text.
    pub fn focus_match(&mut self, hash: u64, path: &str, line: u32, text: &str) {
        let lower = path.to_ascii_lowercase();
        if line == 0 {
            self.dat_viewer.filter_table(path, text);
        } else if lower.ends_with(".csd") {
            self.csd_viewer_state.entry(hash).or_default().filter = text.to_string();
        } else {
            // Files with a dedicated view show their text only in raw mode; plain text files show it unless raw.
            match is_structured_text(path) || crate::parsers::object_dsl::is_object_path(path) {
                true => self.raw_text_view.insert(hash),
                false => self.raw_text_view.remove(&hash),
            };
            self.text_filters.remove(&hash);
            self.text_focus.insert(hash, crate::ui::linked_text_viewer::LineFocus { line: line as usize, pending: true });
        }
    }

    fn show_curves(&mut self, ui: &mut egui::Ui, hash: u64, text: &str) -> Option<String> {
        let file = self.curve_cache.entry(hash).or_insert_with(|| std::sync::Arc::new(crate::parsers::curves::parse(text))).clone();
        let state = self.curve_viewer_state.entry(hash).or_default();
        crate::ui::curve_viewer::CurveViewer::show(ui, hash, &file, state)
    }

    fn structured_json(&mut self, hash: u64, text: &str) -> Option<(String, std::sync::Arc<serde_json::Value>)> {
        self.structured_json.entry(hash).or_insert_with(|| json_body(text).map(|(h, v)| (h, std::sync::Arc::new(v)))).clone()
    }

    /// Starts decoding texture previews in the background (one batch at a time).
    fn ensure_thumbnails(&mut self, reader: Option<std::sync::Arc<GgpkReader>>, index: &std::sync::Arc<crate::bundles::index::Index>, paths: Vec<String>) {
        let Some((missing, tx)) = self.thumbs.start(paths) else { return };
        let index = index.clone();
        let steam = self.steam_loader.clone();
        std::thread::spawn(move || {
            let _ = tx.send(fetch_thumbnails(reader.as_deref(), &index, steam.as_ref(), missing, 192));
        });
    }

    /// Starts reading materials and decoding the textures each names, for the 3D preview.
    fn ensure_mesh_textures(&mut self, reader: Option<std::sync::Arc<GgpkReader>>, index: &std::sync::Arc<crate::bundles::index::Index>, materials: Vec<String>) {
        let Some((missing, tx)) = self.mesh_textures.start(materials) else { return };
        let index = index.clone();
        let steam = self.steam_loader.clone();
        std::thread::spawn(move || {
            let _ = tx.send(fetch_mesh_textures(reader.as_deref(), &index, steam.as_ref(), missing));
        });
    }

    /// Starts assembling the object at `path` from its skeleton and meshes off the UI thread, once.
    fn ensure_animated_object(&mut self, hash: u64, path: &str, reader: Option<std::sync::Arc<GgpkReader>>, index: &std::sync::Arc<crate::bundles::index::Index>, is_poe2: bool) {
        if self.animated_objects.iter().any(|(h, _)| *h == hash) {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (index, steam, path) = (index.clone(), self.steam_loader.clone(), path.to_string());
        let (schema, carried) = (self.dat_viewer.schema.clone(), self.carried.clone());
        std::thread::spawn(move || {
            let fetch = |p: &str| -> Option<Vec<u8>> {
                let fi = find_file_info_by_path(&index, p)?;
                extract_bundle_file_sync(fi, &index, reader.as_deref(), steam.as_ref())
            };
            let items = schema.as_ref().and_then(|schema| {
                let key = (std::sync::Arc::as_ptr(&index) as usize, is_poe2);
                let mut known = carried.lock().ok()?;
                if known.as_ref().is_none_or(|(k, _)| *k != key) {
                    *known = Some((key, std::sync::Arc::new(crate::ui::animated_object_viewer::carried_items(&fetch, schema, is_poe2))));
                }
                known.as_ref().map(|(_, items)| items.clone())
            });
            let mine = items.as_ref().and_then(|items| items.get(&path.to_ascii_lowercase()));
            let mut loader = |p: &str| fetch(p);
            let _ = tx.send(crate::ui::animated_object_viewer::AnimatedObject::load_carrying(&path, mine, &mut loader).map(std::sync::Arc::new));
        });
        self.keep_animated_object(hash, AnimatedSlot::Loading(rx));
    }

    /// Starts building the hideout or tile at `path` off the UI thread, once.
    fn ensure_hideout(&mut self, hash: u64, view_id: u64, build: Build, is_poe2: bool, reader: Option<std::sync::Arc<GgpkReader>>, index: &std::sync::Arc<crate::bundles::index::Index>) {
        if self.hideouts.iter().any(|(h, _, _)| *h == hash) {
            return;
        }
        // Keep the previous ready build for the same hideout view visible while an edit rebuilds in the background.
        let previous = self
            .hideouts
            .iter()
            .rev()
            .find(|(_, vid, _)| *vid == view_id)
            .and_then(|(_, _, slot)| match slot {
                HideoutSlot::Ready(h) => Some(h.clone()),
                HideoutSlot::Loading(_, _, prev) => prev.clone(),
            });
        let (tx, rx) = std::sync::mpsc::channel();
        let progress = std::sync::Arc::new(crate::ui::hideout_viewer::BuildProgress::new());
        let worker_progress = progress.clone();
        let (index, steam, schema, catalog_cache, music_cache) = (
            index.clone(),
            self.steam_loader.clone(),
            self.dat_viewer.schema.clone(),
            self.doodad_catalog.clone(),
            self.music_catalog.clone(),
        );
        std::thread::spawn(move || {
            let by_file = crate::bundles::extract::FileByFile::new(&index, reader.as_deref(), steam.as_ref());
            let one = |p: &str| by_file.read(p);
            let many = |paths: &[String]| crate::bundles::extract::extract_many(paths, &index, reader.as_deref(), steam.as_ref());
            let files = crate::ui::hideout_viewer::Files { one: &one, many: &many, progress: Some(&worker_progress) };
            let load_catalog = || -> Option<std::sync::Arc<crate::parsers::hideout::DoodadCatalog>> {
                let schema = schema.as_ref()?;
                let key = (std::sync::Arc::as_ptr(&index) as usize, is_poe2);
                if let Ok(known) = catalog_cache.lock() {
                    if let Some((k, c)) = known.as_ref() {
                        if *k == key {
                            return Some(c.clone());
                        }
                    }
                }
                let built = std::sync::Arc::new(crate::parsers::hideout::DoodadCatalog::load(&one, schema, is_poe2));
                if let Ok(mut known) = catalog_cache.lock() {
                    *known = Some((key, built.clone()));
                }
                Some(built)
            };
            let load_music = || -> Option<std::sync::Arc<HashMap<String, crate::ui::hideout_viewer::MusicEntry>>> {
                let schema = schema.as_ref()?;
                let key = (std::sync::Arc::as_ptr(&index) as usize, is_poe2);
                let mut known = music_cache.lock().ok()?;
                if known.as_ref().is_none_or(|(k, _)| *k != key) {
                    *known = Some((key, std::sync::Arc::new(crate::ui::hideout_viewer::load_music_map(&one, schema, is_poe2))));
                }
                known.as_ref().map(|(_, c)| c.clone())
            };
            let (mut built, client) = match build {
                Build::Area(area, held, decorations) => {
                    let parsed_preset = match &decorations {
                        crate::ui::hideouts_page::HideoutDecorations::Preset(path) => one(path)
                            .map(|b| crate::parsers::utils::decode_text_lossy(&b))
                            .and_then(|t| crate::parsers::hideout::parse(&t).ok()),
                        _ => None,
                    };
                    let custom = match &decorations {
                        crate::ui::hideouts_page::HideoutDecorations::Loaded(file) => Some(file.as_ref()),
                        _ => None,
                    };
                    let active = custom.or(parsed_preset.as_ref());
                    let catalog = active.is_some().then(load_catalog).flatten();
                    (crate::ui::hideout_viewer::Hideout::area_with_hideout(&area.name, &area.graph, &area.env, area.seeded(), &held, active, catalog.as_deref(), &files), None)
                }
                Build::Generated(area, layout, held, client, decorations) => {
                    let parsed_preset = match &decorations {
                        crate::ui::hideouts_page::HideoutDecorations::Preset(path) => one(path)
                            .map(|b| crate::parsers::utils::decode_text_lossy(&b))
                            .and_then(|t| crate::parsers::hideout::parse(&t).ok()),
                        _ => None,
                    };
                    let custom = match &decorations {
                        crate::ui::hideouts_page::HideoutDecorations::Loaded(file) => Some(file.as_ref()),
                        _ => None,
                    };
                    let active = custom.or(parsed_preset.as_ref());
                    let catalog = active.is_some().then(load_catalog).flatten();
                    (crate::ui::hideout_viewer::Hideout::generated_with_hideout(&area.name, &layout, &area.graph, &area.env, &held, active, catalog.as_deref(), &files), client)
                }
                Build::File(path) if path.to_ascii_lowercase().ends_with(".tdt") => (crate::ui::hideout_viewer::Hideout::tile(&path, &files), None),
                Build::File(path) if path.to_ascii_lowercase().ends_with(".arm") => (crate::ui::hideout_viewer::Hideout::room(&path, &files), None),
                Build::File(path) => {
                    let catalog = load_catalog();
                    (crate::ui::hideout_viewer::Hideout::load_with_catalog(&path, catalog.as_deref(), &files), None)
                }
            };
            if let Some(lighting) = built.lighting.as_ref() {
                if lighting.env.audio.music.is_some() || lighting.env.audio.ambient_sound.is_some() {
                    let music = load_music();
                    built.audio = crate::ui::hideout_viewer::resolve_level_audio(&lighting.env, music.as_deref(), &index, &one);
                }
            }
            let built = std::sync::Arc::new(built);
            let _ = tx.send(built.clone());
            // The client names the area's shaders once the area is shown, since the first time on a patch takes it most of a minute.
            if let (Some((install, keep)), Some(lighting)) = (client, built.lighting.as_ref()) {
                let shading = (|| {
                    let exe = crate::dat::exe_layout::client_binary(&install).ok_or("there is no game client beside this install")?;
                    let bytes = std::fs::read(&exe).map_err(|e| format!("{}: {e}", exe.display()))?;
                    let by_file = crate::bundles::extract::FileByFile::new(&index, reader.as_deref(), steam.as_ref());
                    let (read, holds, list) = (|p: &str| by_file.read(p), |p: &str| by_file.holds(p), |p: &str| by_file.list(p));
                    crate::ui::hideout_viewer::shade(&built, &bytes, crate::level_gen::client::Source { read: &read, holds: &holds, list: &list }, &keep, &files)
                })();
                let _ = lighting.game.set(std::sync::Arc::new(shading.unwrap_or_else(crate::ui::mesh_preview::GameShading::left_out)));
            }
        });
        self.hideouts.push((hash, view_id, HideoutSlot::Loading(rx, progress, previous)));
        // A hideout's ground runs to millions of triangles, so only the last two opened are kept.
        while self.hideouts.len() > 2 {
            self.hideouts.remove(0);
        }
    }

    /// Returns the ready hideout (and any in-flight rebuild progress), or live loading progress when no previous scene exists.
    fn hideout(
        &mut self,
        ctx: &egui::Context,
        hash: u64,
    ) -> Result<(std::sync::Arc<crate::ui::hideout_viewer::Hideout>, Option<std::sync::Arc<crate::ui::hideout_viewer::BuildProgress>>), Option<std::sync::Arc<crate::ui::hideout_viewer::BuildProgress>>> {
        let Some((_, _, slot)) = self.hideouts.iter_mut().find(|(h, _, _)| *h == hash) else {
            return Err(None);
        };
        if let HideoutSlot::Loading(rx, progress, previous) = slot {
            match rx.try_recv() {
                Ok(built) => *slot = HideoutSlot::Ready(built),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    let mut failed = crate::ui::hideout_viewer::Hideout::empty();
                    failed.left_out.push("Building it stopped with an error.".to_string());
                    *slot = HideoutSlot::Ready(std::sync::Arc::new(failed));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    if let Some(prev) = previous.clone() {
                        return Ok((prev, Some(progress.clone())));
                    }
                    return Err(Some(progress.clone()));
                }
            }
        }
        match slot {
            HideoutSlot::Ready(built) => Ok((built.clone(), None)),
            HideoutSlot::Loading(_, progress, prev) => match prev {
                Some(h) => Ok((h.clone(), Some(progress.clone()))),
                None => Err(Some(progress.clone())),
            },
        }
    }

    /// Loads `HideoutDoodads` off the UI thread once per install so the editor catalog is ready immediately.
    fn ensure_doodad_catalog(
        &mut self,
        ctx: &egui::Context,
        is_poe2: bool,
        reader: Option<std::sync::Arc<GgpkReader>>,
        index: &std::sync::Arc<crate::bundles::index::Index>,
    ) {
        let key = (std::sync::Arc::as_ptr(index) as usize, is_poe2);
        if self.cached_doodad_catalog(index, is_poe2).is_some() {
            if self.doodad_catalog_loading == Some(key) {
                self.doodad_catalog_loading = None;
            }
            return;
        }
        let Some(schema) = self.dat_viewer.schema.clone() else { return };
        if self.doodad_catalog_loading == Some(key) {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        self.doodad_catalog_loading = Some(key);
        let (index, steam, catalog_cache, ctx) = (
            index.clone(),
            self.steam_loader.clone(),
            self.doodad_catalog.clone(),
            ctx.clone(),
        );
        std::thread::spawn(move || {
            let by_file = crate::bundles::extract::FileByFile::new(&index, reader.as_deref(), steam.as_ref());
            let one = |p: &str| by_file.read(p);
            let built = std::sync::Arc::new(crate::parsers::hideout::DoodadCatalog::load(&one, &schema, is_poe2));
            if let Ok(mut known) = catalog_cache.lock() {
                *known = Some((key, built));
            }
            ctx.request_repaint();
        });
    }

    /// Returns the cached HideoutDoodads catalog if already loaded for this install.
    fn cached_doodad_catalog(&self, index: &std::sync::Arc<crate::bundles::index::Index>, is_poe2: bool) -> Option<std::sync::Arc<crate::parsers::hideout::DoodadCatalog>> {
        let key = (std::sync::Arc::as_ptr(index) as usize, is_poe2);
        let guard = self.doodad_catalog.try_lock().ok()?;
        guard.as_ref().filter(|(k, _)| *k == key).map(|(_, c)| c.clone())
    }

    /// A hideout or tile in 3D, or a note while it is built.
    /// The Levels page's area laid out like a hideout, under a key of its own for each set of quest flags held; the flags that change it once it is built.
    #[allow(clippy::too_many_arguments)]
    pub fn show_level(
        &mut self,
        ui: &mut egui::Ui,
        area: &crate::ui::levels_page::Area,
        held: &[String],
        decorations: crate::ui::hideouts_page::HideoutDecorations,
        editor: Option<&mut crate::ui::hideout_editor::HideoutEditor>,
        is_poe2: bool,
        reader: Option<std::sync::Arc<GgpkReader>>,
        index: &std::sync::Arc<crate::bundles::index::Index>,
    ) -> Option<Vec<String>> {
        use std::hash::{Hash, Hasher};
        if area.group == crate::ui::levels_page::Group::Hideout || editor.is_some() {
            self.ensure_doodad_catalog(ui.ctx(), is_poe2, reader.clone(), index);
        }
        let mut cam_hasher = std::hash::DefaultHasher::new();
        ("level", &area.graph, &area.name).hash(&mut cam_hasher);
        let view_id = cam_hasher.finish();

        let mut hasher = std::hash::DefaultHasher::new();
        ("level", &area.graph, &area.name, held).hash(&mut hasher);
        match &decorations {
            crate::ui::hideouts_page::HideoutDecorations::None => 0u8.hash(&mut hasher),
            crate::ui::hideouts_page::HideoutDecorations::Preset(p) => (1u8, p).hash(&mut hasher),
            crate::ui::hideouts_page::HideoutDecorations::Loaded(f) => (2u8, f.as_ref()).hash(&mut hasher),
        }
        // The Levels page stands in for `show`, which is where textures are otherwise taken in.
        self.mesh_textures.poll(ui.ctx(), |_, material| std::sync::Arc::new(material));
        self.show_built(ui, hasher.finish(), view_id, Build::Area(area.clone(), held.to_vec(), decorations), editor, is_poe2, false, reader, index)
    }

    /// An area as the client's generator laid it out, under a key of its own for each seed and set of quest flags held; the flags that change it once it is built.
    /// Shows a level the client laid out; `client` is the install the client sits in and the folder this patch's client runs are kept in, for the game's own shaders.
    #[allow(clippy::too_many_arguments)]
    pub fn show_generated(&mut self, ui: &mut egui::Ui, area: &crate::ui::levels_page::Area, layout: &std::sync::Arc<crate::level_gen::client::Layout>, held: &[String], client: Option<(std::path::PathBuf, std::path::PathBuf)>, is_poe2: bool, reader: Option<std::sync::Arc<GgpkReader>>, index: &std::sync::Arc<crate::bundles::index::Index>) -> Option<Vec<String>> {
        self.show_generated_hideout(ui, area, layout, held, crate::ui::hideouts_page::HideoutDecorations::None, None, client, is_poe2, reader, index)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_generated_hideout(
        &mut self,
        ui: &mut egui::Ui,
        area: &crate::ui::levels_page::Area,
        layout: &std::sync::Arc<crate::level_gen::client::Layout>,
        held: &[String],
        decorations: crate::ui::hideouts_page::HideoutDecorations,
        editor: Option<&mut crate::ui::hideout_editor::HideoutEditor>,
        client: Option<(std::path::PathBuf, std::path::PathBuf)>,
        is_poe2: bool,
        reader: Option<std::sync::Arc<GgpkReader>>,
        index: &std::sync::Arc<crate::bundles::index::Index>,
    ) -> Option<Vec<String>> {
        use std::hash::{Hash, Hasher};
        if area.group == crate::ui::levels_page::Group::Hideout || editor.is_some() {
            self.ensure_doodad_catalog(ui.ctx(), is_poe2, reader.clone(), index);
        }
        let mut cam_hasher = std::hash::DefaultHasher::new();
        ("generated", &area.id, layout.level, layout.seed).hash(&mut cam_hasher);
        let view_id = cam_hasher.finish();

        let mut hasher = std::hash::DefaultHasher::new();
        ("generated", &area.id, layout.level, layout.seed, held).hash(&mut hasher);
        match &decorations {
            crate::ui::hideouts_page::HideoutDecorations::None => 0u8.hash(&mut hasher),
            crate::ui::hideouts_page::HideoutDecorations::Preset(p) => (1u8, p).hash(&mut hasher),
            crate::ui::hideouts_page::HideoutDecorations::Loaded(f) => (2u8, f.as_ref()).hash(&mut hasher),
        }
        self.mesh_textures.poll(ui.ctx(), |_, material| std::sync::Arc::new(material));
        self.show_built(ui, hasher.finish(), view_id, Build::Generated(area.clone(), layout.clone(), held.to_vec(), client, decorations), editor, is_poe2, false, reader, index)
    }

    fn show_hideout(&mut self, ui: &mut egui::Ui, hash: u64, path: &str, is_poe2: bool, reader: Option<std::sync::Arc<GgpkReader>>, index: &std::sync::Arc<crate::bundles::index::Index>) {
        self.show_built(ui, hash, hash, Build::File(path.to_string()), None, is_poe2, true, reader, index);
    }

    #[allow(clippy::too_many_arguments)]
    fn show_built(
        &mut self,
        ui: &mut egui::Ui,
        hash: u64,
        view_id: u64,
        build: Build,
        editor: Option<&mut crate::ui::hideout_editor::HideoutEditor>,
        is_poe2: bool,
        show_title: bool,
        reader: Option<std::sync::Arc<GgpkReader>>,
        index: &std::sync::Arc<crate::bundles::index::Index>,
    ) -> Option<Vec<String>> {
        self.poll_level_audio(ui.ctx());
        self.ensure_hideout(hash, view_id, build, is_poe2, reader.clone(), index);
        let (hideout, updating_progress) = match self.hideout(ui.ctx(), hash) {
            Ok(ready) => ready,
            Err(progress) => {
                let dark = ui.visuals().dark_mode;
                let avail = ui.available_size();
                let card_w = 340.0_f32.min((avail.x - 32.0).max(200.0));
                let card_h = 92.0_f32;
                let top_pad = ((avail.y - card_h) * 0.42).max(16.0);
                ui.add_space(top_pad);
                ui.horizontal(|ui| {
                    let left_pad = ((ui.available_width() - card_w) * 0.5).max(8.0);
                    ui.add_space(left_pad);
                    egui::Frame::none()
                        .fill(if dark { egui::Color32::from_rgb(24, 24, 30) } else { egui::Color32::from_rgb(244, 245, 249) })
                        .stroke(egui::Stroke::new(1.0_f32, if dark { egui::Color32::from_rgb(46, 46, 56) } else { egui::Color32::from_rgb(218, 221, 230) }))
                        .rounding(egui::Rounding::same(8.0))
                        .inner_margin(egui::Margin::symmetric(16.0, 14.0))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                let inner_w = card_w - 32.0;
                                ui.set_width(inner_w);
                                if let Some(p) = progress {
                                    let (stage, done, total, frac, elapsed) = p.snapshot();
                                    ui.horizontal(|ui| {
                                        let heading = if total > 0 { format!("{stage} ({done} / {total})") } else { stage.to_string() };
                                        ui.strong(heading);
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            ui.label(egui::RichText::new(format!("{:.1} s", elapsed)).small().weak());
                                        });
                                    });
                                    ui.add_space(8.0);
                                    ui.add(egui::ProgressBar::new(frac).desired_width(inner_w).show_percentage());
                                } else {
                                    ui.label(egui::RichText::new("Placing tiles").weak());
                                }
                            });
                        });
                });
                return None;
            }
        };
        let catalog = editor.is_some().then(|| self.cached_doodad_catalog(index, is_poe2)).flatten();
        let state = self.mesh_view_state.entry(view_id).or_insert_with(crate::ui::mesh_preview::MeshPreviewState::looking_down);
        let mut wanted = Vec::new();
        let audio_state = crate::ui::hideout_viewer::AudioViewState {
            playing: self.level_audio_playing.as_ref(),
            decoding: self.level_audio_decoding.as_ref(),
            looping: self.level_audio_loop,
            show_title,
        };
        let editor_arg = editor.map(|ed| (ed, catalog.as_deref()));
        let action = crate::ui::hideout_viewer::HideoutViewer::show(ui, view_id, &hideout, state, &self.mesh_textures.cache, &mut wanted, &audio_state, updating_progress.as_deref(), editor_arg);
        self.ensure_mesh_textures(reader.clone(), index, wanted);
        if action.toggle_loop {
            self.level_audio_loop = !self.level_audio_loop;
        }
        if action.stop_audio {
            if let Some(sink) = self.audio_sink.take() {
                sink.stop();
            }
            self.level_audio_playing = None;
            self.level_audio_decoding = None;
            self.level_audio_rx = None;
        }
        if let Some(source) = action.play_audio {
            self.start_level_audio(source, reader, index);
        }
        if let Some(p) = action.opened {
            self.open_path(index, &p);
        }
        Some(hideout.story_flags.clone())
    }

    fn keep_animated_object(&mut self, hash: u64, slot: AnimatedSlot) {
        self.animated_objects.push((hash, slot));
        // A model holds its whole mesh in memory, so only the last few opened are kept.
        while self.animated_objects.len() > 6 {
            let (old, _) = self.animated_objects.remove(0);
            self.animation_state.remove(&old);
        }
    }

    /// Whether the object is still being assembled, and the model once it is; `None` for an object that names no model.
    fn animated_object(&mut self, ctx: &egui::Context, hash: u64) -> (bool, Option<std::sync::Arc<crate::ui::animated_object_viewer::AnimatedObject>>) {
        let Some((_, slot)) = self.animated_objects.iter_mut().find(|(h, _)| *h == hash) else { return (false, None) };
        if let AnimatedSlot::Loading(rx) = slot {
            match rx.try_recv() {
                Ok(object) => *slot = AnimatedSlot::Ready(object),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => *slot = AnimatedSlot::Ready(None),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    return (true, None);
                }
            }
        }
        match slot {
            AnimatedSlot::Ready(object) => (false, object.clone()),
            AnimatedSlot::Loading(_) => (true, None),
        }
    }

    /// Opens a game file named inside another file (a link click in any viewer).
    /// `.dds` names get the same fallbacks the texture loader uses.
    pub(crate) fn open_path(&mut self, index: &crate::bundles::index::Index, path: &str) {
        let path = crate::ui::links::normalize(path);
        let mut candidates = vec![path.clone()];
        if path.to_ascii_lowercase().ends_with(".dds") {
            candidates.extend(dds_path_candidates(&path));
        }
        for c in &candidates {
            if let Some(fi) = find_file_info_by_path(index, c) {
                self.selection_requested = Some(crate::ui::app::FileSelection::BundleFile(fi.path_hash));
                self.last_error = None;
                return;
            }
        }
        self.last_error = Some(format!("Not found in index: {}", path));
    }

    /// Turns a foreign-key / file-path click in the DAT viewer into a file selection.
    fn handle_dat_nav(&mut self, index: &crate::bundles::index::Index) {
        let Some(req) = self.dat_viewer.nav_request.take() else { return };
        let (path, row) = match req {
            crate::ui::dat_viewer::DatNavRequest::Table { path, row } => (path, row),
            crate::ui::dat_viewer::DatNavRequest::File(p) => (p, None),
        };
        match find_file_info_by_path(index, &path) {
            Some(fi) => {
                self.dat_viewer.pending_scroll_row = row;
                self.selection_requested = Some(crate::ui::app::FileSelection::BundleFile(fi.path_hash));
            }
            None => self.last_error = Some(format!("Not found in index: {}", path)),
        }
    }

    /// Reads and decodes the file on a worker thread; `poll_load` stores the
    /// result. The read can reach the patch CDN, so it must not block a frame.
    pub fn load_bundled_content(&mut self, ctx: &egui::Context, reader: Option<std::sync::Arc<GgpkReader>>, index: &std::sync::Arc<crate::bundles::index::Index>, file_info: &crate::bundles::index::FileInfo, hash: u64) {
        self.dat_viewer.reader = None;
        self.dat_viewer.error_msg = None;
        self.last_error = None;

        let (tx, rx) = std::sync::mpsc::channel();
        self.loading = Some((hash, rx));
        let index = index.clone();
        let file_info = file_info.clone();
        let steam_loader = self.steam_loader.clone();
        let cdn_loader = self.cdn_loader.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let content = crate::bundles::extract::read_file(&file_info, &index, reader.as_deref(), steam_loader.as_ref(), cdn_loader.as_ref())
                .map(|data| decode_file(&file_info.path, data));
            let _ = tx.send(LoadedFile { hash, path: file_info.path, content });
            ctx.request_repaint();
        });
    }

    fn is_loading(&self, hash: u64) -> bool {
        self.loading.as_ref().is_some_and(|(h, _)| *h == hash)
    }

    fn poll_load(&mut self, ctx: &egui::Context) {
        let Some((hash, rx)) = &self.loading else { return };
        let hash = *hash;
        let loaded = match rx.try_recv() {
            Ok(loaded) => loaded,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.loading = None;
                self.last_error = Some("Reading the file failed; see crash.log".to_string());
                self.failed_loads.insert(hash);
                return;
            }
        };
        self.loading = None;
        match loaded.content {
            Ok(decoded) => {
                self.failed_loads.remove(&loaded.hash);
                self.store_decoded(ctx, &loaded.path, loaded.hash, decoded);
            }
            Err(msg) => {
                println!("{}", msg);
                self.last_error = Some(msg);
                self.failed_loads.insert(loaded.hash);
            }
        }
    }

    /// Kicks off a background build of the atlas skill node database (name +
    /// stat text per `PassiveSkillGraphId`), the first time an atlas `.psg`
    /// is opened. No-op if already loaded/loading or the DAT schema isn't
    /// ready yet (retried next frame in that case).
    fn ensure_skill_graph_db_loading(&mut self, reader: Option<std::sync::Arc<GgpkReader>>, index: &std::sync::Arc<crate::bundles::index::Index>) {
        if self.skill_graph_db.is_some() || self.skill_graph_db_loading {
            return;
        }
        let schema = match self.dat_viewer.schema.clone() {
            Some(s) => s,
            None => return,
        };

        self.skill_graph_db_loading = true;
        let index = index.clone();
        let steam_loader = self.steam_loader.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.skill_graph_db_rx = Some(rx);
        std::thread::spawn(move || {
            let result = build_skill_graph_db(reader.as_deref(), &index, steam_loader.as_ref(), &schema);
            let _ = tx.send(result);
        });
    }

    fn ensure_atlas_skill_graph_db_loading(&mut self, reader: Option<std::sync::Arc<GgpkReader>>, index: &std::sync::Arc<crate::bundles::index::Index>) {
        if self.atlas_skill_graph_db.is_some() || self.atlas_skill_graph_db_loading {
            return;
        }
        let schema = match self.dat_viewer.schema.clone() {
            Some(s) => s,
            None => return,
        };

        self.atlas_skill_graph_db_loading = true;
        let index = index.clone();
        let steam_loader = self.steam_loader.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.atlas_skill_graph_db_rx = Some(rx);
        std::thread::spawn(move || {
            let result = build_atlas_skill_graph_db(reader.as_deref(), &index, steam_loader.as_ref(), &schema);
            let _ = tx.send(result);
        });
    }

    /// Asks for a destination folder and runs the official-format skill tree
    /// export for `psg` on a background thread.
    fn start_tree_export(
        &mut self,
        hash: u64,
        psg_path: String,
        psg: crate::dat::psg::PsgFile,
        reader: Option<std::sync::Arc<GgpkReader>>,
        index: &std::sync::Arc<crate::bundles::index::Index>,
    ) {
        if self.tree_export_rx.is_some() {
            return;
        }
        let Some(schema) = self.dat_viewer.schema.clone() else {
            if let Some(state) = self.psg_viewer_state.get_mut(&hash) {
                state.export_status = Some("Schema not loaded yet".to_string());
            }
            return;
        };
        let title = if psg.is_poe1() && psg.graph_type == 1 {
            "Export PoE 1 atlas tree to folder"
        } else {
            "Export skill tree to folder"
        };
        let Some(out_dir) = rfd::FileDialog::new().set_title(title).pick_folder() else { return };
        let source = crate::skill_tree_export::TreeExportSource::with_cdn(
            reader,
            index.clone(),
            self.steam_loader.clone(),
            self.cdn_loader.clone(),
            schema,
        );
        let db = self.skill_graph_db.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.tree_export_rx = Some((hash, rx));
        if let Some(state) = self.psg_viewer_state.get_mut(&hash) {
            state.export_status = Some("Exporting…".to_string());
        }
        std::thread::spawn(move || {
            crate::skill_tree_export::run_tree_export(source, psg_path, psg, db, crate::skill_tree_export::TreeExportOptions::default(), out_dir, tx);
        });
    }

    fn poll_tree_export(&mut self) {
        let Some((hash, rx)) = &self.tree_export_rx else { return };
        let hash = *hash;
        let mut finished = false;
        let mut status = None;
        while let Ok(msg) = rx.try_recv() {
            status = Some(match msg {
                crate::export::ExportStatus::Progress { current, total, filename } => format!("Exporting [{}/{}] {}", current, total, filename),
                crate::export::ExportStatus::Complete { message, .. } => {
                    finished = true;
                    message
                }
                crate::export::ExportStatus::Error(e) => {
                    finished = true;
                    format!("Export failed: {}", e)
                }
            });
        }
        if let (Some(status), Some(state)) = (status, self.psg_viewer_state.get_mut(&hash)) {
            state.export_status = Some(status);
        }
        if finished {
            self.tree_export_rx = None;
        }
    }

    fn start_model_export(
        &mut self,
        hash: u64,
        asset_path: &str,
        target: ModelExportTarget,
        reader: Option<std::sync::Arc<GgpkReader>>,
        index: &std::sync::Arc<crate::bundles::index::Index>,
    ) {
        if self.model_export_rx.is_some() {
            return;
        }
        let stem = crate::model_export::materials::sanitize_stem(asset_path);
        let Some(out_path) = rfd::FileDialog::new()
            .set_title("Export model for Blender")
            .set_file_name(format!("{stem}.glb"))
            .add_filter("glTF Binary — single file (*.glb)", &["glb"])
            .add_filter("glTF + separate PNG textures (*.gltf)", &["gltf"])
            .save_file()
        else {
            return;
        };

        let blender_nodes = self
            .mesh_view_state
            .get(&hash)
            .is_some_and(|s| s.export_blender_nodes);
        let options = crate::model_export::ModelExportOptions {
            format: crate::model_export::ExportFormat::from_path(&out_path),
            blender_nodes,
            ..Default::default()
        };
        let model_name = asset_path.rsplit('/').next().unwrap_or(asset_path).to_string();
        let index = index.clone();
        let steam = self.steam_loader.clone();
        let cdn = self.cdn_loader.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.model_export_rx = Some((hash, rx));
        if let Some(state) = self.mesh_view_state.get_mut(&hash) {
            state.exporting = true;
            state.export_status = None;
        }

        std::thread::spawn(move || {
            let result = match &target {
                ModelExportTarget::Mesh(mesh) => crate::model_export::export_loaded_model(
                    &model_name,
                    Some(mesh),
                    None,
                    &index,
                    reader.as_deref(),
                    steam.as_ref(),
                    cdn.as_ref(),
                    &out_path,
                    &options,
                ),
                ModelExportTarget::Skinned(sm) => match &sm.mesh {
                    Ok(mesh) => crate::model_export::export_loaded_model(
                        &model_name,
                        Some(mesh),
                        None,
                        &index,
                        reader.as_deref(),
                        steam.as_ref(),
                        cdn.as_ref(),
                        &out_path,
                        &options,
                    ),
                    Err(e) => Err(e.clone()),
                },
                ModelExportTarget::Animated(ao) => crate::model_export::export_loaded_model(
                    &model_name,
                    ao.mesh.as_ref(),
                    ao.skeleton.as_ref(),
                    &index,
                    reader.as_deref(),
                    steam.as_ref(),
                    cdn.as_ref(),
                    &out_path,
                    &options,
                ),
            };
            let _ = tx.send(result);
        });
    }

    fn poll_model_export(&mut self, ctx: &egui::Context) {
        let Some((hash, rx)) = &self.model_export_rx else { return };
        let hash = *hash;
        match rx.try_recv() {
            Ok(result) => {
                self.model_export_rx = None;
                if let Some(state) = self.mesh_view_state.get_mut(&hash) {
                    state.exporting = false;
                    state.export_status = Some(match result {
                        Ok(report) => (false, report.summary()),
                        Err(e) => (true, format!("Export failed: {e}")),
                    });
                }
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.model_export_rx = None;
                if let Some(state) = self.mesh_view_state.get_mut(&hash) {
                    state.exporting = false;
                    state.export_status = Some((true, "Export interrupted".to_string()));
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint();
            }
        }
    }

    /// True while the shared skill graph database and/or any of its art
    /// textures are still being fetched/decoded in the background.
    pub fn is_psg_art_loading(&self) -> bool {
        self.skill_graph_db_loading || self.atlas_skill_graph_db_loading || self.psg_texture_rx.is_some() || !self.psg_texture_pending.is_empty()
    }

    /// Requests background fetch+decode of any of `paths` not already cached
    /// or in flight. Only one batch is ever in flight at a time — a caller
    /// asking again next frame with a still-missing path just gets it picked
    /// up once the current batch completes (textures are cached forever
    /// once loaded, so this converges within a couple of frames).
    pub fn ensure_psg_textures_loading(
        &mut self,
        reader: Option<std::sync::Arc<GgpkReader>>,
        index: &std::sync::Arc<crate::bundles::index::Index>,
        paths: Vec<String>,
        db: &crate::skill_tree::atlas_node_db::SkillGraphDatabase,
    ) {
        if self.psg_texture_rx.is_some() {
            return;
        }
        let missing: Vec<String> = paths
            .into_iter()
            .filter(|p| {
                !p.is_empty()
                    && !self.psg_texture_cache.contains_key(p)
                    && !self.psg_texture_pending.contains(p)
                    && !self.psg_texture_failed.contains(p)
            })
            .collect();
        if missing.is_empty() {
            return;
        }
        for p in &missing {
            self.psg_texture_pending.insert(p.clone());
        }

        let index = index.clone();
        let steam_loader = self.steam_loader.clone();
        let atlas = db.ui_atlas.clone();
        let game = crate::settings::Game::from_is_poe2(db.is_poe2);
        let (tx, rx) = std::sync::mpsc::channel();
        self.psg_texture_rx = Some(rx);
        std::thread::spawn(move || {
            let batch = fetch_and_decode_dds_batch(reader.as_deref(), &index, steam_loader.as_ref(), atlas.as_deref(), game, missing);
            let _ = tx.send(batch);
        });
    }

    /// Puts a decoded file into the cache its viewer reads.
    fn store_decoded(&mut self, ctx: &egui::Context, path: &str, hash: u64, decoded: Decoded) {
        println!("Loaded content for: {}", path);
        match decoded {
            Decoded::Dat(data) if memchr::memmem::find(&data, &[0xBB; 8]).is_none() => {
                // Every DAT table has the row marker, so a file without it only shares the ending.
                self.not_tables.insert(hash, describe_not_a_table(&data));
                self.failed_loads.insert(hash);
                self.last_error = None;
                self.insert_raw(hash, data);
            }
            Decoded::Dat(data) => {
                println!("Loading DAT: {} ({} bytes)", path, data.len());
                self.dat_viewer.load_from_bytes(data, path);
                if self.dat_viewer.reader.is_none() {
                    self.last_error = Some(format!("Failed to parse DAT file: {}", self.dat_viewer.error_msg.as_deref().unwrap_or("Unknown error")));
                    // Prevent retry loop
                    self.failed_loads.insert(hash);
                } else {
                    self.last_error = None;
                }
            }
            Decoded::Image(Ok(image)) => {
                let texture = ctx.load_texture(path, image, egui::TextureOptions::default());
                self.insert_texture(hash, texture);
                self.last_error = None;
            }
            Decoded::Image(Err(msg)) => {
                self.last_error = Some(msg);
                self.failed_loads.insert(hash);
            }
            Decoded::Audio(data) => {
                if self.audio_device.is_none() {
                    match rodio::DeviceSinkBuilder::open_default_sink() {
                        Ok(device) => self.audio_device = Some(device),
                        Err(_) => println!("Failed to get default audio output device"),
                    }
                }
                if let Some(device) = &self.audio_device {
                    match rodio::Decoder::new(std::io::Cursor::new(data)) {
                        Ok(decoder) => {
                            // Recreate sink for each playback to avoid state issues
                            let sink = rodio::Player::connect_new(device.mixer());
                            sink.set_volume(self.audio_volume);
                            sink.append(decoder);
                            sink.play();
                            self.audio_sink = Some(sink);
                        }
                        Err(_) => self.last_error = Some("Failed to decode Audio (Might be Wwise WEM)".to_string()),
                    }
                }
            }
            Decoded::Csd(Ok(csd_file)) => {
                self.csd_cache.insert(hash, csd_file);
                self.last_error = None;
            }
            Decoded::Csd(Err(e)) => {
                self.last_error = Some(format!("CSD Parse Error: {}", e));
                self.failed_loads.insert(hash);
            }
            Decoded::Model(model, data) => {
                match model {
                    Ok((model, summary)) => {
                        self.model_cache.insert(hash, (model, summary));
                        self.last_error = None;
                    }
                    Err(e) => self.last_error = Some(format!("Model parse error: {}", e)),
                }
                self.insert_raw(hash, data);
            }
            Decoded::Json(Ok(value)) => {
                self.json_cache.insert(hash, value);
                self.last_error = None;
            }
            Decoded::Json(Err(e)) => {
                self.last_error = Some(format!("JSON Parse Error: {}", e));
                self.failed_loads.insert(hash);
            }
            Decoded::Psg(Ok((psg_file, json))) => {
                self.psg_cache.insert(hash, psg_file);
                match json {
                    Some(v) => {
                        self.json_cache.insert(hash, v);
                        self.last_error = None;
                    }
                    None => self.last_error = Some("Failed to serialize PSG to JSON".to_string()),
                }
            }
            Decoded::Psg(Err((e, data))) => {
                self.last_error = Some(format!("PSG Parse Error: {}", e));
                self.insert_raw(hash, data);
                self.failed_loads.insert(hash);
            }
            Decoded::FxGraph(Ok((graph, json))) => {
                self.fxgraph_cache.insert(hash, graph);
                match json {
                    Some(v) => {
                        self.json_cache.insert(hash, v);
                        self.last_error = None;
                    }
                    None => self.last_error = Some("Failed to serialize FX graph to JSON".to_string()),
                }
            }
            Decoded::FxGraph(Err((e, data))) => {
                self.last_error = Some(format!("FX Graph Parse Error: {}", e));
                self.insert_raw(hash, data);
                self.failed_loads.insert(hash);
            }
            Decoded::Bank(info, data) => {
                match info {
                    Ok(info) => {
                        self.bank_info_cache.insert(hash, info);
                        self.last_error = None;
                    }
                    Err(e) => self.last_error = Some(format!("Bank parse failed: {}", e)),
                }
                // Keep raw bytes for on-demand stream decode (and to stop re-loading)
                self.insert_raw(hash, data);
            }
            Decoded::Raw(data) => {
                self.insert_raw(hash, data);
                self.last_error = None;
            }
        }
    }
}

/// A file read and decoded on a worker thread, ready to store.
struct LoadedFile {
    hash: u64,
    path: String,
    content: Result<Decoded, String>,
}

/// A file parsed for the viewer its extension picks. A parse that fails but
/// still leaves something to show keeps the raw bytes.
enum Decoded {
    Dat(Vec<u8>),
    Image(Result<egui::ColorImage, String>),
    Audio(Vec<u8>),
    Csd(Result<csd::CsdFile, String>),
    Model(Result<(std::sync::Arc<crate::parsers::model::ModelFile>, serde_json::Value), String>, Vec<u8>),
    Json(Result<serde_json::Value, String>),
    Psg(Result<(psg::PsgFile, Option<serde_json::Value>), (String, Vec<u8>)>),
    FxGraph(Result<(crate::parsers::fxgraph::FxGraph, Option<serde_json::Value>), (String, Vec<u8>)>),
    Bank(Result<crate::parsers::fmod_bank::FmodBankInfo, String>, Vec<u8>),
    Raw(Vec<u8>),
}

fn decode_file(path: &str, data: Vec<u8>) -> Decoded {
    if path.ends_with(".dat") || path.ends_with(".dat64") || path.ends_with(".datc64") || path.ends_with(".datl") || path.ends_with(".datl64") {
        Decoded::Dat(data)
    } else if is_image_path(path) {
        Decoded::Image(decode_image(path, &data))
    } else if path.ends_with(".ogg") || path.ends_with(".wav") || path.ends_with(".mp3") {
        Decoded::Audio(data)
    } else if path.ends_with(".csd") {
        Decoded::Csd(csd::parse_csd(&data, path))
    } else if crate::parsers::model::is_model_path(path) {
        let model = crate::parsers::model::parse_model(path, &data).map(|model| {
            let summary = model.summary();
            (std::sync::Arc::new(model), summary)
        });
        Decoded::Model(model, data)
    } else if is_json_path(path) {
        Decoded::Json(serde_json::from_str(&decode_text_with_detection(&data)).map_err(|e| e.to_string()))
    } else if path.ends_with(".psg") {
        Decoded::Psg(match psg::parse_psg(&data) {
            Ok(file) => {
                let json = serde_json::to_value(&file).ok();
                Ok((file, json))
            }
            Err(e) => Err((e, data)),
        })
    } else if path.ends_with(".fxgraph") {
        Decoded::FxGraph(match crate::parsers::fxgraph::parse_fxgraph(&data) {
            Ok(graph) => {
                let json = serde_json::to_value(&graph).ok();
                Ok((graph, json))
            }
            Err(e) => Err((e, data)),
        })
    } else if path.ends_with(".bank") {
        let info = crate::parsers::fmod_bank::parse_bank_info(&data);
        Decoded::Bank(info, data)
    } else {
        Decoded::Raw(data)
    }
}

/// DDS through image_dds first (it covers more BC formats), then the image crate.
fn decode_image(path: &str, data: &[u8]) -> Result<egui::ColorImage, String> {
    if path.ends_with(".dds") || path.ends_with(".dds.header") {
        match ddsfile::Dds::read(&mut std::io::Cursor::new(dds_payload(data))) {
            Ok(dds) => match image_dds::image_from_dds(&dds, 0) {
                Ok(image) => return Ok(rgba_to_color_image(&image)),
                Err(e) => println!("image_dds failed to convert: {:?}", e),
            },
            Err(e) => println!("DDS Header Read Failed: {:?}", e),
        }
    }
    image::load_from_memory(data)
        .map(|img| rgba_to_color_image(&img.to_rgba8()))
        .map_err(|_| format!("Failed to decode image. File size: {}", data.len()))
}

fn is_text_file(path: &str) -> bool {
    let p = path.to_lowercase();
    p.ends_with(".txt") || p.ends_with(".xml") || p.ends_with(".ini") ||
    p.ends_with(".sh") || p.ends_with(".hlsl") || p.ends_with(".vshader") ||
    p.ends_with(".pshader") || p.ends_with(".fx") || p.ends_with(".mat") || p.ends_with(".csv") ||
    p.ends_with(".ao") || p.ends_with(".arm") || p.ends_with(".ddt") || p.ends_with(".ecf") ||
    p.ends_with(".et") || p.ends_with(".gft") || p.ends_with(".gt") || p.ends_with(".rs") || p.ends_with(".tsi") ||
    p.ends_with(".amd") || p.ends_with(".pet") || p.ends_with(".trl") || p.ends_with(".tmf") ||
    // Additional UCS-2 text config formats
    p.ends_with(".cht") || p.ends_with(".clt") || p.ends_with(".dct") || p.ends_with(".dlp") ||
    p.ends_with(".act") || p.ends_with(".ais") || p.ends_with(".aoc") || p.ends_with(".config") ||
    p.ends_with(".env") || p.ends_with(".ffx") || p.ends_with(".ot") || p.ends_with(".otc") ||
    p.ends_with(".tgt") || p.ends_with(".ui") || p.ends_with(".dgr") || p.ends_with(".sm") ||
    p.ends_with(".tmo") || p.ends_with(".arl") || p.ends_with(".atlas") || p.ends_with(".filter") ||
    p.ends_with(".chr") || p.ends_with(".tdf") || p.ends_with(".ot") || p.ends_with(".ais") ||
    // Plain UTF-16LE text formats that were previously falling through to the
    // hex viewer despite being fully readable (confirmed against real game data).
    p.ends_with(".tdt") || p.ends_with(".tmd") || p.ends_with(".epk") ||
    p.ends_with(".it") || p.ends_with(".fgp") || p.ends_with(".tgr") ||
    p.ends_with(".atl") || p.ends_with(".geal") || p.ends_with(".gcf") || p.ends_with(".mtd") ||
    p.ends_with(".toy") || p.ends_with(".tst") || is_shader_source(&p)
}

/// Text formats with a dedicated view: JSON-bodied materials, environments, timelines
/// and v5 emitters; keyword trails/emitters; dungeon graphs; rooms; skinned meshes.
fn is_structured_text(path: &str) -> bool {
    let p = path.to_lowercase();
    p.ends_with(".mat") || p.ends_with(".env") || p.ends_with(".atl") || p.ends_with(".pet") || p.ends_with(".trl") || p.ends_with(".dgr") || p.ends_with(".arm") || p.ends_with(".sm")
}

/// Splits a file into its plain-text header (`version 5`, …) and the JSON document that follows.
fn json_body(text: &str) -> Option<(String, serde_json::Value)> {
    let (header, body) = crate::parsers::utils::split_json_body(text)?;
    let value = serde_json::from_str::<serde_json::Value>(body).ok()?;
    Some((header.join(" · "), value))
}

/// What monsters carry, with the index (by address) and game it was read for.
type CarriedItems = ((usize, bool), std::sync::Arc<HashMap<String, crate::ui::animated_object_viewer::Carried>>);
type DoodadCatalogCache = ((usize, bool), std::sync::Arc<crate::parsers::hideout::DoodadCatalog>);
type MusicCatalogCache = ((usize, bool), std::sync::Arc<HashMap<String, crate::ui::hideout_viewer::MusicEntry>>);
type Batch<D> = Vec<(String, Option<D>)>;

/// What a hideout-style view is built from: a file the user opened, or an area of the Levels page.
enum Build {
    File(String),
    /// An area of the Levels page, with the quest flags its objects are drawn for and optional hideout decorations.
    Area(crate::ui::levels_page::Area, Vec<String>, crate::ui::hideouts_page::HideoutDecorations),
    Generated(crate::ui::levels_page::Area, std::sync::Arc<crate::level_gen::client::Layout>, Vec<String>, Option<(std::path::PathBuf, std::path::PathBuf)>, crate::ui::hideouts_page::HideoutDecorations),
}

enum HideoutSlot {
    Loading(
        std::sync::mpsc::Receiver<std::sync::Arc<crate::ui::hideout_viewer::Hideout>>,
        std::sync::Arc<crate::ui::hideout_viewer::BuildProgress>,
        Option<std::sync::Arc<crate::ui::hideout_viewer::Hideout>>,
    ),
    Ready(std::sync::Arc<crate::ui::hideout_viewer::Hideout>),
}

enum AnimatedSlot {
    Loading(std::sync::mpsc::Receiver<Option<std::sync::Arc<crate::ui::animated_object_viewer::AnimatedObject>>>),
    Ready(Option<std::sync::Arc<crate::ui::animated_object_viewer::AnimatedObject>>),
}

/// What a worker thread decodes one batch at a time, kept by path (`None` = it could not be decoded), the oldest dropped past `limit`.
struct Background<D, T> {
    cache: HashMap<String, Option<T>>,
    order: Vec<String>,
    pending: std::collections::HashSet<String>,
    rx: Option<std::sync::mpsc::Receiver<Batch<D>>>,
    limit: usize,
    active_keep: usize,
}

impl<D, T> Background<D, T> {
    fn new(limit: usize) -> Self {
        Self { cache: HashMap::new(), order: Vec::new(), pending: std::collections::HashSet::new(), rx: None, limit, active_keep: limit }
    }

    fn touch(&mut self, path: &str) {
        if let Some(pos) = self.order.iter().position(|p| p == path) {
            let item = self.order.remove(pos);
            self.order.push(item);
        }
    }

    /// The paths neither decoded nor on their way, and where to send them once decoded; `None` while a batch is out.
    fn start(&mut self, mut paths: Vec<String>) -> Option<(Vec<String>, std::sync::mpsc::Sender<Batch<D>>)> {
        paths.sort();
        paths.dedup();
        self.active_keep = self.limit.max(paths.len());
        let mut missing = Vec::new();
        for p in paths {
            if self.cache.contains_key(&p) {
                self.touch(&p);
            } else if !self.pending.contains(&p) {
                missing.push(p);
            }
        }
        if self.rx.is_some() || missing.is_empty() {
            return None;
        }
        self.pending.extend(missing.iter().cloned());
        let (tx, rx) = std::sync::mpsc::channel();
        self.rx = Some(rx);
        Some((missing, tx))
    }

    fn poll(&mut self, ctx: &egui::Context, keep: impl Fn(&str, D) -> T) {
        let Some(rx) = &self.rx else { return };
        // A finished batch raises no input event, so the wait for one has to ask for its own frames.
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        match rx.try_recv() {
            Ok(batch) => {
                self.rx = None;
                for (path, decoded) in batch {
                    self.pending.remove(&path);
                    let kept = decoded.map(|decoded| keep(&path, decoded));
                    if self.cache.insert(path.clone(), kept).is_some() {
                        self.touch(&path);
                    } else {
                        self.order.push(path);
                    }
                }
                let cap = self.limit.max(self.active_keep);
                while self.order.len() > cap {
                    let old = self.order.remove(0);
                    self.cache.remove(&old);
                }
                ctx.request_repaint();
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                self.pending.clear();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }
}

/// What each material gives the 3D preview: its colour texture and its surface map, decoded.
fn fetch_mesh_textures(
    reader: Option<&GgpkReader>,
    index: &crate::bundles::index::Index,
    steam_loader: Option<&crate::bundles::steam::SteamBundleLoader>,
    materials: Vec<String>,
) -> Batch<crate::ui::mesh_preview::Material> {
    use crate::ui::material_viewer::{alpha_cut, colour_texture, glow, graph_colour_texture, graph_paths, is_depth_override, is_minimap_only, is_opaque, is_opaque_pass, is_shadow_only, is_transparent_mask, is_water, is_water_path, own_alpha_cut, surface_texture, ALPHA_CUT};
    use crate::ui::mesh_preview::{GlowMap, Material, MeshTexture};
    use rayon::iter::{IntoParallelIterator, ParallelIterator};
    // A whole room asks for hundreds of materials at once, which at full size would not fit in memory.
    let largest = match materials.len() {
        0..=16 => 1024,
        17..=64 => 512,
        _ => 256,
    };
    let by_file = crate::bundles::extract::FileByFile::new(index, reader, steam_loader);
    // PoE 2 keeps some textures only as a `.dds.header` stub of their smallest mips.
    let decode = |texture: &str| {
        let info = resolve_texture_path(index, texture).or_else(|| find_file_info_by_path(index, &format!("{}.header", texture)))?;
        let bytes = by_file.read(&info.path)?;
        decode_dds_rgba_sized(dds_payload(&bytes), largest).map(|(image, _)| image)
    };
    let graph_cache = std::sync::Mutex::new(HashMap::<String, (Option<String>, Option<f32>, Option<String>)>::new());
    let graph_meta = |graph: &str| {
        let key = graph.to_ascii_lowercase();
        if let Some(known) = graph_cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return known.clone();
        }
        let meta = by_file
            .read(graph)
            .and_then(|bytes| serde_json::from_str::<serde_json::Value>(crate::parsers::utils::decode_text_lossy(&bytes).trim_start_matches('\u{feff}')).ok())
            .map_or((None, None, None), |g| (g["overriden_blend_mode"].as_str().map(str::to_string), own_alpha_cut(&g), graph_colour_texture(&g)));
        graph_cache.lock().unwrap_or_else(|e| e.into_inner()).insert(key, meta.clone());
        meta
    };
    let graph_blend = |graph: &str| graph_meta(graph).0;
    materials
        .into_par_iter()
        .map(|material| {
            // Effects ask for their textures by name, with no material around them.
            if material.to_ascii_lowercase().ends_with(".dds") {
                let colour = decode(&material).map(|image| MeshTexture::new(&image));
                return (material, colour.map(|colour| Material { colour: Some(colour), surface: None, glow: None, hidden: false, minimap_only: false, water: false, depth_override: false, opaque: false }));
            }
            let doc = by_file
                .read(&material)
                .and_then(|bytes| json_body(&crate::parsers::utils::decode_text_lossy(&bytes)));
            let read = doc.map(|(_, doc)| {
                let colour_path = colour_texture(&doc).or_else(|| graph_paths(&doc).iter().find_map(|g| graph_meta(g).2));
                let colour = colour_path.as_deref().and_then(decode).map(|mut image| {
                    // An opaque material keeps something other than coverage in its colour texture's alpha channel.
                    if is_opaque(&doc) {
                        image.pixels_mut().for_each(|pixel| pixel.0[3] = 255);
                    }
                    MeshTexture::cut_at(&image, alpha_cut(&doc, |graph| graph_meta(graph).1).unwrap_or(ALPHA_CUT))
                });
                let surface = surface_texture(&doc).and_then(|(texture, packing)| Some((MeshTexture::new(&decode(&texture)?), packing)));
                let glow_def = glow(&doc);
                let has_visual = colour_path.is_some() || glow_def.is_some();
                let glow = glow_def.and_then(|g| {
                    let mask = g.mask.as_deref().and_then(decode).map(|image| MeshTexture::new(&image));
                    Some(GlowMap { texture: MeshTexture::new(&decode(&g.texture)?), mask, colour: g.colour })
                });
                let (minimap_only, depth_override) = (is_minimap_only(&doc), is_depth_override(&doc, graph_blend));
                let water = is_water(&doc, graph_blend) || (!has_visual && is_water_path(&material));
                // A material that names no texture would be drawn in a colour of our own, which the game never shows.
                let hidden = minimap_only || depth_override || is_shadow_only(&doc) || is_transparent_mask(&doc) || (!has_visual && !water);
                Material { colour, surface, glow, hidden, minimap_only, water, depth_override, opaque: is_opaque_pass(&doc, graph_blend) }
            });
            (material, read)
        })
        .collect()
}

/// Small RGBA previews for texture paths, decoded without touching the on-disk art cache.
fn fetch_thumbnails(
    reader: Option<&GgpkReader>,
    index: &crate::bundles::index::Index,
    steam_loader: Option<&crate::bundles::steam::SteamBundleLoader>,
    paths: Vec<String>,
    max_px: u32,
) -> Batch<egui::ColorImage> {
    paths
        .into_iter()
        .map(|path| {
            let img = resolve_texture_path(index, &path)
                .and_then(|info| extract_bundle_file_sync(info, index, reader, steam_loader))
                .and_then(|bytes| decode_dds_rgba(&bytes))
                .map(|img| {
                    let (w, h) = (img.width().max(1), img.height().max(1));
                    let scale = (max_px as f32 / w as f32).min(max_px as f32 / h as f32).min(1.0);
                    let small = image::imageops::thumbnail(&img, ((w as f32 * scale) as u32).max(1), ((h as f32 * scale) as u32).max(1));
                    rgba_to_color_image(&small)
                });
            (path, img)
        })
        .collect()
}

/// Shader sources (and their includes) get HLSL highlighting.
fn is_shader_source(path: &str) -> bool {
    let p = path.to_lowercase();
    p.ends_with(".hlsl") || p.ends_with(".vshader") || p.ends_with(".pshader") ||
    p.ends_with(".fx") || p.ends_with(".inc") || p.ends_with(".h")
}

/// Files parsed and shown as a JSON tree. `.hideout` decoration files are UTF-8 JSON.
fn is_json_path(path: &str) -> bool {
    let p = path.to_lowercase();
    p.ends_with(".json") || p.ends_with(".hideout")
}

/// PoE 2 `.dds.header` files carry a small streaming prefix before a regular
/// DDS (header + lowest mips). Returns the slice starting at the `DDS ` magic.
fn dds_payload(data: &[u8]) -> &[u8] {
    let scan = data.len().min(64);
    data[..scan]
        .windows(4)
        .position(|w| w == b"DDS ")
        .map(|off| &data[off..])
        .unwrap_or(data)
}

fn is_non_playable_media(path: &str) -> bool {
    let p = path.to_lowercase();
    p.ends_with(".bk2") || p.ends_with(".wem") || p.ends_with(".bank") || p.ends_with(".mp4")
}

struct BinkMeta {
    codec: String,
    frame_count: Option<u32>,
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<f32>,
    audio_tracks: Option<u32>,
}

fn parse_bink_meta(data: &[u8]) -> Option<BinkMeta> {
    if data.len() < 4 { return None; }
    let magic = std::str::from_utf8(&data[0..3]).ok()?;
    let version = data[3] as char;
    match magic {
        "BIK" => {
            let codec = format!("Bink 1 (v{})", version);
            if data.len() < 44 {
                return Some(BinkMeta { codec, frame_count: None, width: None, height: None, fps: None, audio_tracks: None });
            }
            let frame_count = u32::from_le_bytes(data[8..12].try_into().ok()?);
            let width       = u32::from_le_bytes(data[20..24].try_into().ok()?);
            let height      = u32::from_le_bytes(data[24..28].try_into().ok()?);
            let fps_num     = u32::from_le_bytes(data[28..32].try_into().ok()?);
            let fps_den     = u32::from_le_bytes(data[32..36].try_into().ok()?);
            let audio_tracks = u32::from_le_bytes(data[40..44].try_into().ok()?);
            let fps = if fps_den > 0 { Some(fps_num as f32 / fps_den as f32) } else { None };
            Some(BinkMeta { codec, frame_count: Some(frame_count), width: Some(width), height: Some(height), fps, audio_tracks: Some(audio_tracks) })
        }
        "KB2" => {
            // Bink 2: 0=magic(4), 4=filesize, 8=num_frames, 12=largest_frame, 16=fps_num, 20=fps_den, 24=flags, 28=num_audio_tracks, 32=width, 36=height
            let codec = format!("Bink 2 (v{})", version);
            if data.len() < 40 {
                return Some(BinkMeta { codec, frame_count: None, width: None, height: None, fps: None, audio_tracks: None });
            }
            let frame_count  = u32::from_le_bytes(data[8..12].try_into().ok()?);
            let fps_num      = u32::from_le_bytes(data[16..20].try_into().ok()?);
            let fps_den      = u32::from_le_bytes(data[20..24].try_into().ok()?);
            let audio_tracks = u32::from_le_bytes(data[28..32].try_into().ok()?);
            let width        = u32::from_le_bytes(data[32..36].try_into().ok()?);
            let height       = u32::from_le_bytes(data[36..40].try_into().ok()?);
            let fps = if fps_den > 0 { Some(fps_num as f32 / fps_den as f32) } else { None };
            Some(BinkMeta { codec, frame_count: Some(frame_count), width: Some(width), height: Some(height), fps, audio_tracks: Some(audio_tracks) })
        }
        _ => None,
    }
}

fn is_image_path(path: &str) -> bool {
    let p = path.to_lowercase();
    p.ends_with(".dds") || p.ends_with(".dds.header") || p.ends_with(".png") || p.ends_with(".jpg") ||
    p.ends_with(".jpeg") || p.ends_with(".webp") || p.ends_with(".bmp")
}

fn display_name_from_path(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
        .to_string()
}

fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect()
}

fn format_file_size(size: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    let size_f = size as f64;
    if size_f >= GB {
        format!("{:.2} GB", size_f / GB)
    } else if size_f >= MB {
        format!("{:.1} MB", size_f / MB)
    } else if size_f >= KB {
        format!("{:.1} KB", size_f / KB)
    } else {
        format!("{} B", size)
    }
}

/// What to say about a file that ends like a DAT table but has no row marker.
fn describe_not_a_table(data: &[u8]) -> Vec<String> {
    use crate::ui::components::thousands;
    match crate::parsers::mat_table::parse(data) {
        Ok(table) => {
            let combinations: std::collections::HashSet<u64> = table.keys.iter().map(|(_, combination)| *combination).collect();
            vec![
                "Not a data table. This is the game client's \"mat table\", a lookup that saves it recompiling shaders.".to_string(),
                format!("Version {}. {} entries lead to {} graph combinations, and {} of those have parameters inlined into their shader, {} in all.", table.version, thousands(table.keys.len()), thousands(combinations.len()), thousands(table.records.len()), thousands(table.inlined())),
                "Entries and combinations are named by hashes the client works out at run time, not by file paths, so they cannot be matched to files.".to_string(),
            ]
        }
        Err(_) => vec!["Not a data table. The file ends like one but has no row marker, so it has no rows or columns to show.".to_string()],
    }
}

/// What to say about a file whose kind has no viewer.
fn no_viewer_note(path: &str) -> Vec<String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let why = match name.rsplit_once('.') {
        Some((_, ending)) if !ending.is_empty() => format!("The app has no reader for .{} files.", ending.to_ascii_lowercase()),
        _ => "The app has no reader for this kind of file.".to_string(),
    };
    vec!["This file cannot be shown.".to_string(), why]
}

fn file_kind_label(path: &str) -> &'static str {
    crate::ui::file_kind::FileKind::of(path).label()
}

fn is_supported_format(path: &str) -> Option<crate::parsers::FileFormat> {
    let format = crate::parsers::FileFormat::from_extension(path);
    if format != crate::parsers::FileFormat::Unknown {
        Some(format)
    } else {
        None
    }
}

fn decode_text_with_detection(data: &[u8]) -> String {
    crate::parsers::utils::decode_text_lossy(data)
}

fn parse_with_new_formats(path: &str, data: &[u8]) -> Option<crate::parsers::ParsedContent> {
    if let Some(format) = is_supported_format(path) {
        crate::parsers::parse(format, data).ok()
    } else {
        None
    }
}

fn launch_bink_player(path: &std::path::Path, _game_root: Option<&std::path::Path>) -> Result<(), String> {
    let path_str = path.to_string_lossy().into_owned();

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;

        let raw_tail = format!(r#""{}" /W1280 /H720"#, path_str);

        let try_binkplay = |exe: &std::path::Path| -> bool {
            if !exe.exists() {
                return false;
            }
            std::process::Command::new(exe)
                .raw_arg(&raw_tail)
                .spawn()
                .is_ok()
        };

        let rad_paths = [
            r"C:\Program Files\RADVideo\binkplay.exe",
            r"C:\Program Files (x86)\RADVideo\binkplay.exe",
            r"C:\Program Files\RAD Game Tools\binkplay.exe",
            r"C:\Program Files (x86)\RAD Game Tools\binkplay.exe",
        ];
        for loc in &rad_paths {
            if try_binkplay(std::path::Path::new(loc)) {
                return Ok(());
            }
        }
    }

    if std::process::Command::new("ffplay")
        .args(["-autoexit", "-x", "1280", "-y", "720", "-window_title", "BK2 Preview"])
        .arg(&path_str)
        .spawn()
        .is_ok()
    {
        return Ok(());
    }

    // mpv — common on Linux/macOS, backed by ffmpeg so Bink 2 works
    #[cfg(not(target_os = "windows"))]
    if std::process::Command::new("mpv")
        .args(["--autofit=1280x720", "--title=BK2 Preview"])
        .arg(&path_str)
        .spawn()
        .is_ok()
    {
        return Ok(());
    }

    // vlc — widely available Linux/macOS fallback
    #[cfg(not(target_os = "windows"))]
    if std::process::Command::new("vlc")
        .arg(&path_str)
        .spawn()
        .is_ok()
    {
        return Ok(());
    }

    // Last resort: system default handler (ShellExecute on Windows, xdg-open on Linux,
    // open on macOS). On Windows this respects the .bk2 file-type association set by
    // the RAD installer, which is equivalent to double-clicking the file in Explorer.
    open::that(path).map_err(|e| e.to_string())
}

fn is_dat_path(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".dat") || p.ends_with(".dat64") || p.ends_with(".datc64") || p.ends_with(".datl") || p.ends_with(".datl64")
}

fn dat_row_count(data: &[u8]) -> Option<u32> {
    if data.len() < 12 {
        return None;
    }
    let rc = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    (rc as usize <= data.len()).then_some(rc)
}

/// Row count of every DAT in the index. Each bundle is decompressed once and only the
/// header of each file is read, so this is far cheaper than extracting the tables.
pub(crate) fn scan_table_stats(
    index: &crate::bundles::index::Index,
    reader: Option<&GgpkReader>,
    steam_loader: Option<&crate::bundles::steam::SteamBundleLoader>,
) -> Vec<crate::dat::analysis::TableStats> {
    use crate::dat::analysis::TableStats;
    let mut by_bundle: HashMap<u32, Vec<&crate::bundles::index::FileInfo>> = HashMap::new();
    for f in index.files.values().filter(|f| is_dat_path(&f.path)) {
        by_bundle.entry(f.bundle_index).or_default().push(f);
    }
    let mut out = Vec::new();
    for (bundle_index, files) in by_bundle {
        if bundle_index == crate::bundles::index::GGPK_LOOSE_FILE_SENTINEL {
            let Some(r) = reader else { continue };
            for f in files {
                let Ok(Some(rec)) = r.read_file_by_path(&f.path) else { continue };
                let Ok(data) = r.get_data_slice(rec.data_offset, rec.data_length) else { continue };
                if let Some(row_count) = dat_row_count(data) {
                    out.push(TableStats { path: f.path.clone(), row_count });
                }
            }
            continue;
        }
        let Some(data) = decompress_bundle(bundle_index, index, reader, steam_loader) else { continue };
        for f in files {
            let start = f.file_offset as usize;
            let end = start + f.file_size as usize;
            if end > data.len() {
                continue;
            }
            if let Some(row_count) = dat_row_count(&data[start..end]) {
                out.push(TableStats { path: f.path.clone(), row_count });
            }
        }
    }
    out
}

fn rgba_to_color_image(img: &image::RgbaImage) -> egui::ColorImage {
    let size = [img.width() as usize, img.height() as usize];
    egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw())
}

fn decode_dds_rgba(bytes: &[u8]) -> Option<image::RgbaImage> {
    decode_dds_rgba_sized(bytes, 1024).map(|(img, _)| img)
}

/// Decodes DDS (or PNG/JPG/WebP) bytes, picking a mip that fits `max_dim`,
/// and returns both the image and its full-resolution pixel dimensions.
fn decode_dds_rgba_sized(bytes: &[u8], max_dim: u32) -> Option<(image::RgbaImage, [u32; 2])> {
    let mut cursor = std::io::Cursor::new(bytes);
    if let Ok(dds) = ddsfile::Dds::read(&mut cursor) {
        let orig = [dds.get_width(), dds.get_height()];
        let mips = dds.get_num_mipmap_levels().max(1);
        let mut mip = 0u32;
        let mut dim = orig[0].max(orig[1]);
        while dim > max_dim && mip + 1 < mips {
            mip += 1;
            dim /= 2;
        }
        if let Ok(image) = image_dds::image_from_dds(&dds, mip) {
            return Some((image, orig));
        }
    }
    image::load_from_memory(bytes).ok().map(|img| {
        let rgba = img.to_rgba8();
        let orig = [rgba.width(), rgba.height()];
        (rgba, orig)
    })
}

fn read_cached_dim(path: &std::path::Path) -> Option<[u32; 2]> {
    let text = std::fs::read_to_string(path.with_extension("dim")).ok()?;
    let (w, h) = text.trim().split_once('x')?;
    Some([w.parse().ok()?, h.parse().ok()?])
}

fn write_cached_dim(path: &std::path::Path, dim: [u32; 2]) {
    let _ = std::fs::write(path.with_extension("dim"), format!("{}x{}", dim[0], dim[1]));
}

/// A sheet is decoded at full size, since the rectangles that index into it
/// are in its own pixels.
fn decode_dds_full(bytes: &[u8]) -> Option<image::RgbaImage> {
    let mut cursor = std::io::Cursor::new(bytes);
    if let Ok(dds) = ddsfile::Dds::read(&mut cursor) {
        if let Ok(image) = image_dds::image_from_dds(&dds, 0) {
            return Some(image);
        }
    }
    image::load_from_memory(bytes).ok().map(|img| img.to_rgba8())
}

/// Decoded skill-tree art is cached on disk as PNG, keyed by the file's index
/// entry (path, size, bundle) so it is refreshed when the game updates.
fn tree_art_cache_path(game: crate::settings::Game, path: &str, info: &crate::bundles::index::FileInfo) -> std::path::PathBuf {
    let key = crate::bundles::index::murmur_hash64a(
        format!("{}|{}|{}", path.to_ascii_lowercase(), info.file_size, info.bundle_index).as_bytes(),
    );
    crate::settings::AppSettings::cache_dir(game)
        .join("cache")
        .join("tree_art")
        .join(format!("{:016x}.png", key))
}

/// Fetches and decodes a batch of skill-graph art textures by path.
fn fetch_and_decode_dds_batch(
    reader: Option<&GgpkReader>,
    index: &crate::bundles::index::Index,
    steam_loader: Option<&crate::bundles::steam::SteamBundleLoader>,
    atlas: Option<&crate::skill_tree::ui_atlas::UiAtlas>,
    game: crate::settings::Game,
    paths: Vec<String>,
) -> Vec<(String, Option<(egui::ColorImage, [u32; 2])>)> {
    // Decoded art is cached per game, so clearing one game's cache leaves the
    // other's alone.
    let cache_dir = crate::settings::AppSettings::cache_dir(game).join("cache").join("tree_art");
    let _ = std::fs::create_dir_all(&cache_dir);

    // Group by bundle so each bundle is decompressed once per batch. A path
    // PoE 1 keeps inside a sheet is read as that sheet and cut out of it.
    let mut jobs: Vec<(String, Option<&crate::bundles::index::FileInfo>, Option<crate::skill_tree::ui_atlas::AtlasEntry>)> = paths
        .into_iter()
        .map(|p| match resolve_texture_path(index, &p) {
            Some(info) => (p, Some(info), None),
            None => match atlas.and_then(|a| a.lookup(&p)) {
                Some(entry) => (p, resolve_texture_path(index, &entry.sheet), Some(entry.clone())),
                None => (p, None, None),
            },
        })
        .collect();
    jobs.sort_by_key(|(_, info, _)| info.map(|i| (i.bundle_index, i.file_offset)).unwrap_or((u32::MAX, 0)));

    let mut current_bundle: Option<(u32, Vec<u8>)> = None;
    let mut current_sheet: Option<(String, Option<image::RgbaImage>)> = None;
    jobs.into_iter()
        .map(|(path, info, entry)| {
            let Some(info) = info else { return (path, None) };
            let cache_file = tree_art_cache_path(game, &path, info);
            let lower = path.to_ascii_lowercase();
            let is_large_backdrop = lower.contains("atlaspassivebackground")
                || lower.contains("atlasmaintreebg")
                || lower.contains("breachtreepassivebackground")
                || lower.contains("baseclassillustrations")
                || lower.contains("passivetreemaincircle");
            if let Ok(img) = image::open(&cache_file) {
                let rgba = img.to_rgba8();
                let cached_dim = read_cached_dim(&cache_file).or_else(|| entry.as_ref().map(|e| [e.width(), e.height()]));
                if let Some(dim) = cached_dim {
                    return (path, Some((rgba_to_color_image(&rgba), dim)));
                }
                if !is_large_backdrop {
                    let dim = [rgba.width(), rgba.height()];
                    return (path, Some((rgba_to_color_image(&rgba), dim)));
                }
            }
            let bytes = if info.bundle_index == crate::bundles::index::GGPK_LOOSE_FILE_SENTINEL
                || info.bundle_index == crate::bundles::steam::LOOSE_FILE_SENTINEL
            {
                extract_bundle_file_sync(info, index, reader, steam_loader)
            } else {
                if current_bundle.as_ref().map(|(b, _)| *b != info.bundle_index).unwrap_or(true) {
                    current_bundle = decompress_bundle(info.bundle_index, index, reader, steam_loader).map(|d| (info.bundle_index, d));
                }
                current_bundle.as_ref().and_then(|(_, data)| {
                    let start = info.file_offset as usize;
                    let end = start + info.file_size as usize;
                    (end <= data.len()).then(|| data[start..end].to_vec())
                })
            };
            let decoded = match &entry {
                // Sheet coordinates are full-resolution, so the sheet is
                // decoded at its own size and kept for its other images.
                Some(entry) => {
                    if current_sheet.as_ref().map(|(p, _)| *p != entry.sheet).unwrap_or(true) {
                        current_sheet = Some((entry.sheet.clone(), bytes.as_deref().and_then(decode_dds_full)));
                    }
                    current_sheet
                        .as_ref()
                        .and_then(|(_, sheet)| sheet.as_ref())
                        .and_then(|sheet| crate::skill_tree::ui_atlas::crop(sheet, entry))
                        .map(|img| {
                            let dim = [img.width(), img.height()];
                            (img, dim)
                        })
                }
                None => {
                    let max_dim = if is_large_backdrop { 2048 } else { 1024 };
                    bytes.and_then(|b| decode_dds_rgba_sized(&b, max_dim))
                }
            };
            if let Some((img, dim)) = &decoded {
                let _ = img.save(&cache_file);
                write_cached_dim(&cache_file, *dim);
            }
            (path, decoded.map(|(i, dim)| (rgba_to_color_image(&i), dim)))
        })
        .collect()
}

fn render_parsed_content(ui: &mut egui::Ui, file_name: &str, parsed: &crate::parsers::ParsedContent) {
    let format = crate::parsers::FileFormat::from_extension(file_name);

    match format {
        crate::parsers::FileFormat::FMT | crate::parsers::FileFormat::GT | crate::parsers::FileFormat::GFT | crate::parsers::FileFormat::ECF => {
            GraphicsViewer::show(ui, file_name, parsed);
        }
        crate::parsers::FileFormat::SMD => {
            SkeletalViewer::show(ui, file_name, parsed);
        }
        _ => {
            TextConfigViewer::show(ui, file_name, parsed);
        }
    }
}

#[cfg(test)]
mod unreadable_tests {
    use super::*;

    #[test]
    fn a_file_with_no_viewer_shows_a_note_and_its_bytes_only_when_asked() {
        let lines = no_viewer_note("Art/Thing.XYZ");
        assert_eq!(lines, ["This file cannot be shown.", "The app has no reader for .xyz files."]);
        assert_eq!(no_viewer_note("folder.with.dots/noending")[1], "The app has no reader for this kind of file.");

        let view = std::cell::RefCell::new(ContentView::default());
        view.borrow_mut().insert_raw(7, vec![0xAB; 64]);
        let draw = |ui: &mut egui::Ui| view.borrow_mut().show_unreadable(ui, 7, &lines, false);
        let text = crate::ui::patch_page::painted_text(draw);
        assert!(text.contains("This file cannot be shown.") && text.contains("Show bytes") && !text.contains("AB AB"), "{}", text);
        view.borrow_mut().bytes_shown.insert(7);
        assert!(crate::ui::patch_page::painted_text(draw).contains("AB AB AB"));

        let nothing_kept = crate::ui::patch_page::painted_text(|ui| view.borrow_mut().show_unreadable(ui, 8, &lines, false));
        assert!(nothing_kept.contains("This file cannot be shown.") && !nothing_kept.contains("Show bytes"), "{}", nothing_kept);
        let on_request = crate::ui::patch_page::painted_text(|ui| view.borrow_mut().show_unreadable(ui, 8, &lines, true));
        assert!(on_request.contains("Show bytes"));
    }

    #[test]
    fn a_file_that_only_ends_like_a_table_is_described_without_its_bytes() {
        let lines = describe_not_a_table(&[1, 2, 3]);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("Not a data table.") && !lines[0].contains("below"));
    }
}

#[cfg(test)]
mod background_tests {
    use super::*;

    fn deliver(bg: &mut Background<u32, u32>, ctx: &egui::Context, paths: &[&str]) {
        let Some((missing, tx)) = bg.start(paths.iter().map(|p| p.to_string()).collect()) else { return };
        tx.send(missing.into_iter().map(|p| (p, Some(1))).collect()).unwrap();
        bg.poll(ctx, |_, d| d);
    }

    #[test]
    fn what_is_in_view_stays_past_the_limit_and_the_least_recently_used_goes_first() {
        let ctx = egui::Context::default();
        let mut bg: Background<u32, u32> = Background::new(2);
        deliver(&mut bg, &ctx, &["a", "b", "c"]);
        assert_eq!(bg.cache.len(), 3, "a view of three keeps all three");
        deliver(&mut bg, &ctx, &["a"]);
        deliver(&mut bg, &ctx, &["a", "d"]);
        let mut kept: Vec<&str> = bg.cache.keys().map(String::as_str).collect();
        kept.sort();
        assert_eq!(kept, ["a", "d"]);
    }

    #[test]
    fn a_worker_that_dies_frees_its_paths_to_be_asked_again() {
        let ctx = egui::Context::default();
        let mut bg: Background<u32, u32> = Background::new(4);
        let (_, tx) = bg.start(vec!["a".to_string()]).unwrap();
        drop(tx);
        bg.poll(&ctx, |_, d| d);
        assert!(bg.rx.is_none() && bg.pending.is_empty());
        assert!(bg.start(vec!["a".to_string()]).is_some());
    }
}

#[cfg(test)]
mod load_tests {
    use super::*;

    /// The worker half of opening a file — `read_file` then `decode_file` —
    /// against the real GGPK, one file per viewer kind.
    /// `cargo test --release -- --ignored real_file_loads --nocapture`
    #[test]
    #[ignore]
    fn real_file_loads() {
        let settings = crate::settings::AppSettings::load();
        let reader = GgpkReader::open(settings.ggpk_path.expect("no ggpk_path configured")).unwrap();
        let cache_path = crate::settings::AppSettings::get_app_data_dir().join(crate::settings::INDEX_CACHE_FILENAME);
        let index = crate::bundles::index::Index::load_from_cache(&cache_path).expect("run the app once to build the index cache");
        for path in [
            "art/2dart/atlas/atlas.dds",
            "data/balance/baseitemtypes.datc64",
            "metadata/passiveskillgraph.psg",
            "data/statdescriptions/stat_descriptions.csd",
            "shaders/archnemesiseffects.hlsl",
        ] {
            let fi = find_file_info_by_path(&index, path).unwrap_or_else(|| panic!("{} not in the index", path));
            let start = std::time::Instant::now();
            let data = crate::bundles::extract::read_file(fi, &index, Some(&reader), None, None).unwrap();
            let decoded = decode_file(&fi.path, data);
            let kind = match &decoded {
                Decoded::Dat(d) => format!("dat, {} bytes", d.len()),
                Decoded::Image(img) => format!("image {:?}", img.as_ref().map(|i| i.size).unwrap()),
                Decoded::Csd(csd) => format!("csd, {} entries", csd.as_ref().unwrap().entries.len()),
                Decoded::Psg(psg) => format!("psg, {} groups", psg.as_ref().map_err(|(e, _)| e).unwrap().0.groups.len()),
                Decoded::Raw(d) => format!("raw, {} bytes", d.len()),
                _ => "other".to_string(),
            };
            println!("{:45} {:>6.0} ms  {}", path, start.elapsed().as_secs_f64() * 1000.0, kind);
            assert!(kind != "other", "{} decoded to an unexpected kind", path);
        }
    }
}

#[cfg(test)]
mod skill_graph_pipeline_tests {
    use super::*;
    use crate::bundles::index::Index as BundleIndex;
    use std::sync::Arc;

    /// End-to-end check against the real GGPK: builds the full skill graph
    /// database (nodes + art) for a given `.psg`, derives the texture paths
    /// it needs, and fetches+decodes a sample of them — catching any
    /// regression in the fetch/decode wiring that a GUI click can't easily
    /// be automated to exercise in CI.
    fn check_tree(psg_path: &str, min_nodes: usize) {
        let settings = crate::settings::AppSettings::load();
        let ggpk_path = settings.ggpk_path.expect("no ggpk_path configured");
        let reader = Arc::new(GgpkReader::open(&ggpk_path).unwrap());
        let cache_path = crate::settings::AppSettings::get_app_data_dir().join(crate::settings::INDEX_CACHE_FILENAME);
        let index = Arc::new(BundleIndex::load_from_cache(&cache_path).expect("run the app once to build the index cache"));
        let schema_text = std::fs::read_to_string(crate::settings::AppSettings::get_app_data_dir().join("schema.min.json"))
            .expect("schema.min.json not found (run the app once first)");
        let schema: crate::dat::schema::Schema = serde_json::from_str(&schema_text).unwrap();

        let db = build_skill_graph_db(Some(&reader), &index, None, &schema).expect("skill graph db build failed");
        assert!(db.nodes.len() > 1000, "expected the shared PassiveSkills table to have >1000 rows");
        assert!(!db.art_sets.is_empty(), "expected at least one resolved UIArt tree context");

        let psg_info = find_file_info_by_path(&index, psg_path).expect("psg file not found in index");
        let psg_bytes = extract_bundle_file_sync(psg_info, &index, Some(&reader), None).expect("failed to read psg");
        let psg = crate::dat::psg::parse_psg(&psg_bytes).expect("failed to parse psg");

        let node_count = psg.groups.iter().flat_map(|g| &g.nodes).filter(|n| db.nodes.contains_key(&n.skill_id)).count();
        assert!(node_count >= min_nodes, "{}: expected >= {} resolved nodes, got {}", psg_path, min_nodes, node_count);

        let needed = collect_needed_texture_paths(&psg, &db);
        assert!(!needed.is_empty(), "{}: expected at least one texture path to fetch", psg_path);

        // Test each texture "family" separately — icons (SkillIcons),
        // connectors (PassiveTree), and UI chrome (UIImages: group
        // backgrounds + node frames) resolve via different path rules (see
        // `dds_path_candidates`), so a plain alphabetical sample could
        // silently skip one family entirely.
        for (label, filter) in [
            ("icons", "skillicons"),
            ("connectors", "passivetree"),
            ("ui chrome (backgrounds/frames)", "uiimages"),
        ] {
            let family: Vec<String> = needed
                .iter()
                .filter(|p| p.to_ascii_lowercase().contains(filter))
                .take(10)
                .cloned()
                .collect();
            if family.is_empty() {
                continue; // not every tree references every family (e.g. atlas has no jewel sockets)
            }
            let decoded = fetch_and_decode_dds_batch(Some(&reader), &index, None, None, crate::settings::Game::Poe2, family.clone());
            let ok_count = decoded.iter().filter(|(_, img)| img.is_some()).count();
            assert!(
                ok_count * 2 >= family.len(),
                "{}: expected at least half of the sampled {} textures to decode, got {}/{} ({:?})",
                psg_path, label, ok_count, family.len(), family
            );
        }
    }

    #[test]
    #[ignore]
    fn atlas_tree_art_pipeline() {
        check_tree("metadata/atlasskillgraphs/atlasskillgraph.psg", 100);
    }

    #[test]
    #[ignore]
    fn chayula_tree_art_pipeline() {
        check_tree("metadata/leagueskillgraphs/chayulatreepassiveskillgraph.psg", 100);
    }

    #[test]
    #[ignore]
    fn passive_tree_art_pipeline() {
        check_tree("metadata/passiveskillgraph.psg", 100);
    }
}

#[cfg(test)]
mod schema_discovery_tests {
    use super::*;
    use crate::bundles::index::Index as BundleIndex;
    use crate::dat::analysis::{self, TableStats};
    use crate::dat::reader::DatReader;
    use std::sync::Arc;

    /// Runs the discovery heuristics over the real game data: every schema table is
    /// checked for drift and re-fitted, and every known foreign key is re-derived from
    /// row counts alone to measure how often tightest-fit ranking finds the true target.
    /// Run with: cargo test --release schema_discovery_real_data -- --ignored --nocapture
    #[test]
    #[ignore]
    fn schema_discovery_real_data() {
        let settings = crate::settings::AppSettings::load();
        let ggpk_path = settings.ggpk_path.expect("no ggpk_path configured");
        let reader = Arc::new(GgpkReader::open(&ggpk_path).unwrap());
        let is_poe2 = reader.is_poe2_heuristic();
        let cache_path = crate::settings::AppSettings::get_app_data_dir().join(crate::settings::INDEX_CACHE_FILENAME);
        let index = Arc::new(BundleIndex::load_from_cache(&cache_path).expect("run the app once to build the index cache"));
        let schema_text = std::fs::read_to_string(crate::settings::AppSettings::get_app_data_dir().join("schema.min.json"))
            .expect("schema.min.json not found (run the app once first)");
        let schema: crate::dat::schema::Schema = serde_json::from_str(&schema_text).unwrap();

        // DISCOVERY_EXTS=1 prints a histogram of file extensions in the index.
        if std::env::var("DISCOVERY_EXTS").is_ok() {
            let mut counts: HashMap<String, (usize, u64)> = HashMap::new();
            for f in index.files.values() {
                let ext = f.path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
                let e = counts.entry(ext).or_default();
                e.0 += 1;
                e.1 += f.file_size as u64;
            }
            let mut rows: Vec<_> = counts.into_iter().collect();
            rows.sort_by(|a, b| b.1 .0.cmp(&a.1 .0));
            for (ext, (n, bytes)) in rows.iter().take(60) {
                println!("ext {:<12} {:>7} files {:>8.1} MB", ext, n, *bytes as f64 / 1e6);
            }
        }

        // DISCOVERY_SAMPLE=ao,mat,pet prints the head of a few files per extension (UTF-16 decoded when BOM'd).
        if let Ok(exts) = std::env::var("DISCOVERY_SAMPLE") {
            for ext in exts.split(',') {
                let suffix = format!(".{}", ext.trim().to_ascii_lowercase());
                let mut files: Vec<&crate::bundles::index::FileInfo> = index
                    .files
                    .values()
                    .filter(|f| f.path.to_ascii_lowercase().ends_with(&suffix) && f.file_size > 64)
                    .collect();
                files.sort_by_key(|f| f.file_size);
                let picks = [files.get(files.len() / 4), files.get(files.len() / 2), files.get(files.len() * 3 / 4)];
                for fi in picks.into_iter().flatten() {
                    let Some(bytes) = extract_bundle_file_sync(fi, &index, Some(&reader), None) else { continue };
                    let text = if bytes.starts_with(&[0xFF, 0xFE]) {
                        let u: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                        Some(String::from_utf16_lossy(&u))
                    } else if bytes.iter().take(512).all(|b| *b == 9 || *b == 10 || *b == 13 || (32..127).contains(b)) {
                        Some(String::from_utf8_lossy(&bytes).to_string())
                    } else {
                        None
                    };
                    println!("----- {} ({} bytes) -----", fi.path, bytes.len());
                    match text {
                        Some(t) => println!("{}", t.chars().take(700).collect::<String>()),
                        None => println!("binary: {:02X?}", &bytes[..bytes.len().min(48)]),
                    }
                }
            }
        }

        // DISCOVERY_VIEWERS=1 runs every dedicated parser over samples of real files and reports success rates.
        if std::env::var("DISCOVERY_VIEWERS").is_ok() {
            let sample = |ext: &str, n: usize| -> Vec<&crate::bundles::index::FileInfo> {
                let suffix = format!(".{}", ext);
                let mut files: Vec<&crate::bundles::index::FileInfo> =
                    index.files.values().filter(|f| f.path.to_ascii_lowercase().ends_with(&suffix) && f.file_size > 32).collect();
                files.sort_by_key(|f| f.path_hash);
                let step = (files.len() / n).max(1);
                files.into_iter().step_by(step).take(n).collect()
            };
            let text_of = |fi: &crate::bundles::index::FileInfo| extract_bundle_file_sync(fi, &index, Some(&reader), None).map(|b| crate::parsers::utils::decode_text_lossy(&b));
            for ext in ["ao", "ot", "it", "act", "epk"] {
                let files = sample(ext, 60);
                let (mut ok, mut with_extends, mut fails) = (0, 0, Vec::new());
                for fi in &files {
                    let Some(t) = text_of(fi) else { continue };
                    let d = crate::parsers::object_dsl::parse(&t);
                    if !d.components.is_empty() || !d.props.is_empty() {
                        ok += 1;
                    } else if fails.len() < 3 {
                        fails.push(fi.path.clone());
                    }
                    if d.extends.is_some() {
                        with_extends += 1;
                    }
                }
                println!("viewer {:<4} object    {:>3}/{:<3} parsed · {} with extends · empty: {:?}", ext, ok, files.len(), with_extends, fails);
                for path in &fails {
                    if let Some(t) = find_file_info_by_path(&index, path).and_then(text_of) {
                        println!("    head of {}: {:?}", path, t.chars().take(160).collect::<String>());
                    }
                }
            }
            for ext in ["trl", "pet"] {
                let files = sample(ext, 60);
                let (mut curves_ok, mut json_ok, mut fails) = (0, 0, Vec::new());
                for fi in &files {
                    let Some(t) = text_of(fi) else { continue };
                    if json_body(&t).is_some() {
                        json_ok += 1;
                        continue;
                    }
                    let c = crate::parsers::curves::parse(&t);
                    if c.blocks.iter().any(|b| !b.curves.is_empty()) {
                        curves_ok += 1;
                    } else if fails.len() < 3 {
                        fails.push(fi.path.clone());
                    }
                }
                println!("viewer {:<4} curves    {:>3}/{:<3} with curves · {} json · no curves: {:?}", ext, curves_ok, files.len(), json_ok, fails);
            }
            for ext in ["mat", "env", "atl"] {
                let files = sample(ext, 80);
                let (mut ok, mut fails) = (0, Vec::new());
                for fi in &files {
                    let Some(t) = text_of(fi) else { continue };
                    if json_body(&t).is_some() {
                        ok += 1;
                    } else if fails.len() < 3 {
                        fails.push(fi.path.clone());
                    }
                }
                println!("viewer {:<4} json      {:>3}/{:<3} parsed · not json: {:?}", ext, ok, files.len(), fails);
            }
            {
                let files = sample("dgr", 60);
                let (mut ok, mut fails) = (0, Vec::new());
                for fi in &files {
                    let Some(t) = text_of(fi) else { continue };
                    match crate::parsers::level::parse_dgr(&t) {
                        Ok(g) if !g.nodes.is_empty() => ok += 1,
                        Ok(_) => fails.push(format!("{} (no nodes)", fi.path)),
                        Err(e) => {
                            if fails.len() < 3 {
                                fails.push(format!("{} ({})", fi.path, e));
                            }
                        }
                    }
                }
                println!("viewer dgr  graph     {:>3}/{:<3} parsed · {:?}", ok, files.len(), fails);
                for f in &fails {
                    let path = f.split(" (").next().unwrap_or(f);
                    if let Some(t) = find_file_info_by_path(&index, path).and_then(text_of) {
                        println!("    head of {}: {:?}", path, t.chars().take(220).collect::<String>());
                    }
                }
            }
            for ext in ["fmt", "tgm", "smd", "ast"] {
                let files = sample(ext, 25);
                let (mut parsed, mut drawable, mut fails) = (0, 0, Vec::new());
                let t0 = std::time::Instant::now();
                for fi in &files {
                    let Some(bytes) = extract_bundle_file_sync(fi, &index, Some(&reader), None) else { continue };
                    match crate::parsers::model::parse_model(&fi.path, &bytes) {
                        Ok(m) => {
                            parsed += 1;
                            if crate::ui::mesh_preview::extract(&m).is_some() {
                                drawable += 1;
                            } else if fails.len() < 3 {
                                let summary = m.summary().to_string();
                                fails.push(format!("{} :: {}", fi.path, summary.chars().take(260).collect::<String>()));
                            }
                        }
                        Err(e) => {
                            if fails.len() < 3 {
                                fails.push(format!("{} ({})", fi.path, e));
                            }
                        }
                    }
                }
                println!("viewer {:<4} mesh      {:>3}/{:<3} parsed · {} drawable · {:.1?} · {:?}", ext, parsed, files.len(), drawable, t0.elapsed(), fails);
            }
        }

        let t0 = std::time::Instant::now();
        let stats = scan_table_stats(&index, Some(&reader), None);
        println!("scan_table_stats: {} tables in {:.1?}", stats.len(), t0.elapsed());
        assert!(stats.len() > 100, "expected the index to hold hundreds of DAT files");

        // DISCOVERY_FIND=mat_table prints every DAT whose path contains the text and whether it parses.
        if let Ok(needle) = std::env::var("DISCOVERY_FIND") {
            let needle = needle.to_ascii_lowercase();
            for ts in stats.iter().filter(|t| t.path.to_ascii_lowercase().contains(&needle)) {
                let parsed = find_file_info_by_path(&index, &ts.path)
                    .and_then(|fi| extract_bundle_file_sync(fi, &index, Some(&reader), None))
                    .map(|bytes| {
                        let len = bytes.len();
                        match DatReader::new(bytes, &ts.path) {
                            Ok(d) => format!("{} bytes · {} rows · row_len {:?} · 64-bit {}", len, d.row_count, d.row_length, d.is_64bit),
                            Err(e) => format!("{} bytes · not a DAT table: {}", len, e),
                        }
                    })
                    .unwrap_or_else(|| "could not extract".into());
                let stem = ts.path.rsplit('/').next().unwrap_or("").rsplit_once('.').map(|(s, _)| s).unwrap_or("");
                let in_schema = schema.tables.iter().any(|t| t.name.eq_ignore_ascii_case(stem));
                println!("find {:<50} schema:{} · {}", ts.path, in_schema, parsed);
            }
        }

        let mut tables: Vec<&TableStats> = stats
            .iter()
            .filter(|t| {
                // PoE 1 keeps tables in data/, PoE 2 in data/balance/; language copies sit one level deeper.
                let p = t.path.to_ascii_lowercase();
                let dir = p.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                p.ends_with(".datc64") && (dir == "data" || dir == "data/balance")
            })
            .collect();
        tables.sort_by(|a, b| a.path.cmp(&b.path));
        println!("{} base-language tables", tables.len());

        let (mut checked, mut drifted, mut unknown) = (0usize, 0usize, 0usize);
        let (mut fk_total, mut fk_top1, mut fk_top5) = (0usize, 0usize, 0usize);
        let mut misses: Vec<String> = Vec::new();
        let t1 = std::time::Instant::now();
        for ts in tables {
            let stem = ts.path.rsplit('/').next().unwrap().trim_end_matches(".datc64");
            let Some(tdef) = schema.find_table(stem, is_poe2) else {
                unknown += 1;
                println!("unknown {:<36} {} rows", stem, ts.row_count);
                continue;
            };
            let Some(fi) = find_file_info_by_path(&index, &ts.path) else { continue };
            let Some(bytes) = extract_bundle_file_sync(fi, &index, Some(&reader), None) else { continue };
            let Ok(dat) = DatReader::new(bytes, &ts.path) else { continue };
            let Some(row_len) = dat.row_length else { continue };
            if dat.row_count == 0 {
                continue;
            }
            checked += 1;
            let schema_width = tdef.row_width(dat.is_64bit);
            if row_len != schema_width {
                drifted += 1;
                let cols = analysis::analyze(&dat);
                let (aligned, report) = analysis::align_schema(tdef, &cols, dat.is_64bit);
                assert_eq!(aligned.row_width(dat.is_64bit), row_len, "aligned layout must tile the row: {}", ts.path);
                println!(
                    "drift {:<36} file {:>4} schema {:>4} → matched {:>3} added {:>2} dropped {:?}",
                    tdef.name, row_len, schema_width, report.matched, report.added.len(), report.dropped
                );
                // DISCOVERY_DUMP=SkillGems prints the newly exposed columns with sample values.
                if std::env::var("DISCOVERY_DUMP").map(|v| v.eq_ignore_ascii_case(&tdef.name)).unwrap_or(false) {
                    let rows: Vec<_> = (0..dat.row_count.min(3)).filter_map(|r| dat.read_row(r, &aligned).ok()).collect();
                    for &ci in &report.added {
                        let col = &aligned.columns[ci];
                        let samples: Vec<String> = rows
                            .iter()
                            .filter_map(|vals| vals.get(ci))
                            .map(|v| {
                                let mut s = dat.value_to_json(v, col).to_string();
                                if s.len() > 60 {
                                    s.truncate(60);
                                    s.push('…');
                                }
                                s
                            })
                            .collect();
                        println!("    new {:<22} {}", col.name.clone().unwrap_or_default(), samples.join(" | "));
                    }
                }
                continue;
            }
            let base_dir = ts.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            for (ci, st) in analysis::foreign_key_stats(&dat, tdef).iter().enumerate() {
                let (Some(st), Some(refr)) = (st, tdef.columns[ci].references.as_ref()) else { continue };
                if st.non_null == 0 {
                    continue;
                }
                let ranked = analysis::rank_targets(st, &stats, base_dir, "datc64", &ts.path.to_ascii_lowercase(), 5, tdef.columns[ci].name.as_deref());
                fk_total += 1;
                match ranked.iter().position(|c| c.stem.eq_ignore_ascii_case(&refr.table)) {
                    Some(0) => {
                        fk_top1 += 1;
                        fk_top5 += 1;
                    }
                    Some(_) => fk_top5 += 1,
                    None => {
                        if misses.len() < 20 {
                            let col = tdef.columns[ci].name.clone().unwrap_or_default();
                            let got: Vec<&str> = ranked.iter().map(|c| c.stem.as_str()).collect();
                            misses.push(format!("{}.{} → {} (max index {}, got {:?})", tdef.name, col, refr.table, st.max_index, got));
                        }
                    }
                }
            }
        }
        println!("checked {} tables in {:.1?} · drifted {} · not in schema {}", checked, t1.elapsed(), drifted, unknown);
        println!(
            "foreign keys {} · true target ranked #1: {} ({:.0}%) · in top 5: {} ({:.0}%)",
            fk_total,
            fk_top1,
            100.0 * fk_top1 as f32 / fk_total.max(1) as f32,
            fk_top5,
            100.0 * fk_top5 as f32 / fk_total.max(1) as f32
        );
        for m in &misses {
            println!("  miss {}", m);
        }
        assert!(checked > 100);
        assert!(fk_total > 50);
        assert!(fk_top5 * 2 >= fk_total, "tightest-fit ranking should put the true target in the top 5 at least half the time");
    }
}
