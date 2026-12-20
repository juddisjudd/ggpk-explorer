use eframe::egui;
use crate::ggpk::reader::GgpkReader;
use crate::ui::tree_view::TreeView;
use crate::ui::content_view::ContentView;
use rfd::FileDialog;
use std::sync::Arc;

#[derive(Clone, PartialEq, Debug)]
pub enum FileSelection {
    GgpkOffset(u64),
    BundleFile(u64),
    Folder {
        hashes: Vec<u64>,
        name: String,
        path: String,
    },
    SearchResults {
        term: String,
        hashes: Vec<u64>,
    },
}

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::thread;


pub struct ExplorerApp {
    reader: Option<Arc<GgpkReader>>,
    steam_loader: Option<Arc<crate::bundles::steam::SteamBundleLoader>>,
    tree_view: TreeView,
    pub content_view: ContentView,
    pub status_msg: String,
    pub selected_file: Option<FileSelection>,
    pub is_poe2: bool,
    pub bundle_index: Option<Arc<crate::bundles::index::Index>>,
    

    load_rx: Option<Receiver<Result<(Option<Arc<GgpkReader>>, Option<Arc<crate::bundles::index::Index>>, bool, PathBuf, String, TreeView), String>>>,
    pub patch_version_rx: Option<Receiver<(crate::settings::Game, Result<String, String>)>>,
    pub schema_update_rx: Option<Receiver<Result<String, String>>>,
    pub schema_check_rx: Option<Receiver<Result<i64, String>>>,
    pub export_status_rx: Option<Receiver<crate::export::ExportStatus>>,
    pub auto_snapshot_rx: Option<Receiver<(crate::settings::Game, String, String)>>,
    patch_check_rx: Option<Receiver<Result<crate::patch_check::Report, String>>>,
    /// The game and patch the running check is for; the CDN check of a new patch is not the open install's.
    patch_check_for: Option<(crate::settings::Game, String)>,
    /// The check recorded for the open patch, and when it was written.
    patch_report: Option<crate::patch_check::Report>,
    patch_checked_at: Option<String>,
    patch_page: crate::ui::patch_page::PatchPage,
    is_loading: bool,

    pub settings: crate::settings::AppSettings,
    pub settings_window: crate::ui::settings_window::SettingsWindow,
    pub export_window: crate::ui::export_window::ExportWindow,
    pub data_export_window: crate::ui::data_export_window::DataExportWindow,
    pub pob_export_window: crate::ui::data_export_window::DataExportWindow,
    pub pob_tree_export_window: crate::ui::data_export_window::DataExportWindow,
    pub atlas_export_window: crate::ui::data_export_window::DataExportWindow,
    pub table_export_window: crate::ui::data_export_window::DataExportWindow,
    pub diff_window: crate::ui::diff_window::DiffWindow,
    pub show_about: bool,
    pub update_state: crate::update::UpdateState,
    pub sidebar_expanded: bool,
    pub inspector_open: bool,
    pub command_palette: crate::ui::command_palette::CommandPalette,
    search_page: crate::ui::search_page::SearchPage,
    levels_page: crate::ui::levels_page::LevelsPage,
    pub last_theme_dark: Option<bool>,
    pub last_applied_theme: Option<String>,
    window_state: crate::ui::window_state::WindowState,
}

impl ExplorerApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let settings = crate::settings::AppSettings::load();

        // Apply theme preferences dynamically on startup
        let is_dark = match settings.theme.as_str() {
            "light" => false,
            "dark" => true,
            _ => _cc.egui_ctx.style().visuals.dark_mode,
        };

        _cc.egui_ctx.options_mut(|o| {
            o.theme_preference = match settings.theme.as_str() {
                "dark" => egui::ThemePreference::Dark,
                "light" => egui::ThemePreference::Light,
                _ => egui::ThemePreference::System,
            };
        });

        let mut style = (*_cc.egui_ctx.style()).clone();
        if is_dark {
            crate::ui::theme::PremiumDarkTheme::apply_to_style(&mut style);
        } else {
            crate::ui::theme::PremiumLightTheme::apply_to_style(&mut style);
        }
        _cc.egui_ctx.set_style(style);

        let mut content_view = ContentView::default();
        
        let app_data_dir = crate::settings::AppSettings::get_app_data_dir();
        let default_schema_path = app_data_dir.join("schema.min.json");
        let default_schema_path_str = default_schema_path.to_string_lossy().to_string();
        
        let schema_path = settings.schema_local_path.as_deref().unwrap_or(&default_schema_path_str);

        if let Ok(data) = std::fs::read(schema_path) {
             if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&data) {
                 let created_at = value.get("createdAt")
                    .and_then(|v| v.as_i64())
                    .map(|ts| {
                         let dt = chrono::DateTime::from_timestamp(ts, 0);
                         dt.map(|d| d.format("%Y-%m-%d %H:%M:%S UTC").to_string())
                           .unwrap_or_else(|| "Invalid Timestamp".to_string())
                    })
                    .unwrap_or_else(|| "Unknown".to_string());
                 
                 if let Ok(s) = serde_json::from_value::<crate::dat::schema::Schema>(value) {
                     content_view.set_dat_schema(s, created_at);
                 } else {
                     println!("Failed to parse schema structure");
                 }
             } else {
                 println!("Failed to parse schema JSON");
             }
        } else {
             println!("Failed to read schema.min.json at {}", schema_path);
        }
        content_view.dat_viewer.load_overrides();


        let patch_ver = settings.poe2_patch_version.as_str();
        

        let cache_root = app_data_dir.join("cache");
        if !cache_root.exists() {
            let _ = std::fs::create_dir_all(&cache_root);
        }
        
        let cdn = crate::bundles::cdn::CdnBundleLoader::new(&cache_root, Some(patch_ver), crate::settings::Game::Poe2);
        content_view.set_cdn_loader(cdn);

        let mut app = Self {
            reader: None,
            steam_loader: None,
            tree_view: TreeView::default(),
            content_view,
            status_msg: "Ready".into(),
            selected_file: None,
            is_poe2: false,
            bundle_index: None,
            load_rx: None,
            patch_version_rx: None,
            schema_update_rx: None,
            schema_check_rx: None,
            export_status_rx: None,
            auto_snapshot_rx: None,
            patch_check_rx: None,
            patch_check_for: None,
            patch_report: None,
            patch_checked_at: None,
            patch_page: Default::default(),
            is_loading: false,
            settings: settings.clone(),
            settings_window: crate::ui::settings_window::SettingsWindow::new(),
            export_window: crate::ui::export_window::ExportWindow::new(),
            data_export_window: Default::default(),
            pob_export_window: crate::ui::data_export_window::DataExportWindow::new(
                crate::ui::data_export_window::ExportKind::Pob,
            ),
            pob_tree_export_window: crate::ui::data_export_window::DataExportWindow::new(
                crate::ui::data_export_window::ExportKind::Tree,
            ),
            atlas_export_window: crate::ui::data_export_window::DataExportWindow::new(
                crate::ui::data_export_window::ExportKind::Atlas,
            ),
            table_export_window: crate::ui::data_export_window::DataExportWindow::new(
                crate::ui::data_export_window::ExportKind::Tables,
            ),
            diff_window: crate::ui::diff_window::DiffWindow::default(),
            show_about: false,
            update_state: crate::update::UpdateState::new(),
            sidebar_expanded: true,
            inspector_open: true,
            command_palette: crate::ui::command_palette::CommandPalette::default(),
            search_page: crate::ui::search_page::SearchPage::default(),
            levels_page: crate::ui::levels_page::LevelsPage::default(),
            last_theme_dark: Some(is_dark),
            last_applied_theme: Some(settings.theme.clone()),
            window_state: crate::ui::window_state::WindowState::restore(_cc, settings.window_maximized),
        };


        // The install to open is the one saved for the game last used.
        let game = app.settings.game;
        if let Some(path) = app.settings.steam_path_for(game).cloned() {
            let p = std::path::PathBuf::from(&path);
            if p.join("_.index.bin").exists() {
                app.open_steam_path(p.clone(), &_cc.egui_ctx);
                let loader = crate::bundles::steam::SteamBundleLoader::new(p.clone());
                app.steam_loader = Some(std::sync::Arc::new(loader.clone()));
                app.content_view.set_steam_loader(loader);
            }
        } else if let Some(path) = app.settings.ggpk_path_for(game).cloned() {
            let p = std::path::PathBuf::from(&path);
            if p.exists() {
                app.open_ggpk_path(p, &_cc.egui_ctx);
            }
        }

        // Start Auto-Check Schema
        let (tx, rx) = channel();
        app.schema_check_rx = Some(rx);
        thread::spawn(move || {
            let result = fetch_latest_schema_timestamp();
             let _ = tx.send(result);
        });

        if app.settings.auto_detect_patch_version {
            app.start_patch_version_refresh();
        }

        app
    }

    fn open_ggpk(&mut self, ctx: &egui::Context) {
        if let Some(path) = FileDialog::new().add_filter("GGPK", &["ggpk"]).pick_file() {
            let game = path.parent().and_then(crate::data_export::detect_game).unwrap_or(self.settings.game);
            self.settings.game = game;
            self.settings.set_ggpk_path(game, Some(path.to_string_lossy().to_string()));
            self.settings.set_steam_path(game, None);
            self.settings.save();
            self.steam_loader = None;
            self.content_view.steam_loader = None;
            self.open_ggpk_path(path, ctx);
        }
    }

    /// Opens the install saved for `game`, so picking a game in settings
    /// switches what the app is reading rather than only what it will read next
    /// time.
    fn switch_game(&mut self, game: crate::settings::Game, ctx: &egui::Context) {
        let steam = self.settings.steam_path_for(game).map(PathBuf::from).filter(|p| p.join("_.index.bin").exists());
        let ggpk = self.settings.ggpk_path_for(game).map(PathBuf::from).filter(|p| p.exists());
        if steam.is_none() && ggpk.is_none() {
            self.patch_page.close();
            self.settings_window.open_games();
            self.status_msg = format!("No {} install found. Set its path here, or open one from File.", game.label());
            return;
        }
        self.settings.game = game;
        self.settings.save();
        // A file open in one game is not in the other's index.
        self.selected_file = None;
        if let Some(p) = steam {
            self.reader = None;
            let loader = crate::bundles::steam::SteamBundleLoader::new(p.clone());
            self.steam_loader = Some(Arc::new(loader.clone()));
            self.content_view.set_steam_loader(loader);
            self.open_steam_path(p, ctx);
        } else if let Some(p) = ggpk {
            self.steam_loader = None;
            self.content_view.steam_loader = None;
            self.open_ggpk_path(p, ctx);
        }
    }

    fn start_patch_version_refresh(&mut self) {
        if self.patch_version_rx.is_some() {
            return;
        }

        let game = self.settings.game;
        let logged = self.settings.patch_protocol(game);
        let (tx, rx) = channel();
        self.patch_version_rx = Some(rx);

        thread::spawn(move || {
            let _ = tx.send((game, crate::patch_server::live(game, logged).map(|patch| patch.version)));
        });
    }

    fn start_schema_update(&mut self) {
        if self.schema_update_rx.is_some() {
            return;
        }

        self.content_view.dat_viewer.request_update_schema = false;
        self.settings_window.request_update_schema = false;

        self.status_msg = "Updating Schema...".to_string();
        self.settings_window.schema_status_msg = Some("Updating...".to_string());
        self.is_loading = true;

        let app_data_dir = crate::settings::AppSettings::get_app_data_dir();
        let default_path = app_data_dir.join("schema.min.json");
        let default_path_str = default_path.to_string_lossy().to_string();

        let target_path = self.settings.schema_local_path.clone().unwrap_or(default_path_str);

        let (tx, rx) = channel();
        self.schema_update_rx = Some(rx);

        thread::spawn(move || {
            let _ = tx.send(download_latest_schema(&target_path));
        });
    }

    fn open_ggpk_path(&mut self, path: PathBuf, ctx: &egui::Context) {
        self.status_msg = format!("Opening {}... (This may take a moment)", path.display());
            self.is_loading = true;
            self.reader = None;
            self.bundle_index = None;
            self.tree_view = TreeView::default();
            self.content_view.reset_for_new_source();

            let (tx, rx) = channel();
            self.load_rx = Some(rx);

            let path_clone = path.clone();
            let ctx_clone = ctx.clone();
            let schema_for_enrich = self.content_view.dat_viewer.schema.clone();
            let cdn_for_enrich = self.content_view.cdn_loader.clone();
            let hide_shader_cache = self.settings.hide_shader_cache;
            let fallback_game = self.settings.game;

            thread::spawn(move || {
                let start_total = std::time::Instant::now();
                let result = (|| -> Result<(Option<Arc<GgpkReader>>, Option<Arc<crate::bundles::index::Index>>, bool, PathBuf, String, TreeView), String> {
                    let start_open = std::time::Instant::now();
                    let reader_inner = GgpkReader::open(&path_clone)
                        .map_err(|e| format!("Failed to open GGPK: {}", e))?;
                    println!("GgpkReader::open took {:?}", start_open.elapsed());
                    
                    let reader = Arc::new(reader_inner);

                    // A patch rewrites bundle contents under unchanged names, so
                    // caches built for an earlier one describe this install wrongly.
                    let game = path_clone
                        .parent()
                        .and_then(crate::data_export::detect_game)
                        .unwrap_or(fallback_game);
                    // The caches belong to the bundled install of this game, never to an old GGPK with no bundles.
                    let pre_bundle = !reader.has_bundle_index();
                    if let Some(version) = path_clone.parent().and_then(crate::data_export::detect_version).filter(|_| !pre_bundle) {
                        match crate::settings::AppSettings::sync_cache_to_patch(&version, game) {
                            Ok(true) => println!("Patch {} — cleared caches built for an earlier patch", version),
                            Ok(false) => {}
                            Err(e) => println!("Could not clear the caches for patch {}: {}", version, e),
                        }
                    }
                    
                    let mut bundle_index = None;
                    let mut raw_index: Option<crate::bundles::index::Index> = None;
                    let mut extra_status = String::new();


                    let cache_path = crate::settings::AppSettings::index_cache_path(game);
                    let mut loaded_from_cache = false;

                    if pre_bundle {
                        raw_index = Some(crate::bundles::index::Index::from_ggpk_records(&reader));
                        extra_status = " (no bundles)".to_string();
                    } else if cache_path.exists() {
                         eprintln!("Found cache file, attempting to load...");
                         let start_cache = std::time::Instant::now();
                         match crate::bundles::index::Index::load_from_cache(&cache_path) {
                             Ok(index) => {
                                 println!("Index::load_from_cache took {:?}", start_cache.elapsed());
                                 raw_index = Some(index);
                                 extra_status = " (Cached)".to_string();
                                 loaded_from_cache = true;
                                 eprintln!("Index loaded from cache successfully.");
                             },
                             Err(e) => {
                                 eprintln!("Failed to load cache: {}", e);

                             }
                         }
                    }


                    if !loaded_from_cache && !pre_bundle {
                        let start_scan = std::time::Instant::now();
                        eprintln!("Cache missing or invalid. Parsing Bundles2/_.index.bin...");
                        
                        match reader.read_file_by_path("Bundles2/_.index.bin") {
                            Ok(Some(file_record)) => {
                                match reader.get_data_slice(file_record.data_offset, file_record.data_length) {
                                    Ok(data) => {
                                        let mut cursor = std::io::Cursor::new(data);
                                        match crate::bundles::bundle::Bundle::read_header(&mut cursor) {
                                            Ok(bundle) => {
                                                eprintln!("Decompressing Index Bundle ({} bytes)...", bundle.uncompressed_size);
                                                match bundle.decompress(&mut cursor) {
                                                    Ok(decompressed) => {
                                                        eprintln!("Parsing Decompressed Index...");
                                                        match crate::bundles::index::Index::read(&decompressed) {
                                                            Ok(mut index) => {
                                                                println!("Bundle Index parsing took {:?}", start_scan.elapsed());
                                                                index.add_ggpk_streamed_textures(&reader);

                                                                eprintln!("Saving Index to cache...");
                                                                if let Err(e) = index.save_to_cache(&cache_path) {
                                                                    println!("Failed to save cache: {}", e);
                                                                } else {
                                                                    println!("Cache saved successfully.");
                                                                }

                                                                raw_index = Some(index);
                                                                extra_status = " (Bundled)".to_string();
                                                            },
                                                            Err(e) => extra_status = format!(" (Index Parse Error: {})", e),
                                                        }
                                                    },
                                                    Err(e) => extra_status = format!(" (Decompress Error: {})", e),
                                                }
                                            },
                                            Err(e) => extra_status = format!(" (Bundle Header Error: {})", e),
                                        }
                                    },
                                    Err(e) => extra_status = format!(" (Read Error: {})", e),
                                }
                            },
                            Ok(std::option::Option::None) => {
                                eprintln!("Bundles2/_.index.bin not found. This is normal for PoE 1 or un-bundled GGPKs.");
                            }, 
                            Err(e) => extra_status = format!(" (Find Error: {})", e),
                        }
                    }
                    
                    // Enrich unresolved path hashes by scanning dat file @file columns
                    if let Some(mut index) = raw_index {
                        // --- Diagnostic: Bundle Index Statistics ---
                        let total_bundles = index.bundles.len();
                        let folders_bundles = index.bundles.iter().filter(|b| b.name.starts_with("Folders/") || b.name.starts_with("folders/")).count();
                        let regular_bundles = total_bundles - folders_bundles;
                        let total_files = index.files.len();
                        let files_with_paths = index.files.values().filter(|f| !f.path.is_empty()).count();
                        let files_in_folders_bundles = index.files.values().filter(|f| {
                            if let Some(b) = index.bundles.get(f.bundle_index as usize) {
                                b.name.starts_with("Folders/") || b.name.starts_with("folders/")
                            } else { false }
                        }).count();
                        println!("=== Bundle Index Stats ===");
                        println!("  Bundles: {} total ({} regular, {} Folders/)", total_bundles, regular_bundles, folders_bundles);
                        println!("  Files: {} total ({} with paths, {} without)", total_files, files_with_paths, total_files - files_with_paths);
                        println!("  Files in Folders/ bundles: {} ({:.1}%)", files_in_folders_bundles, if total_files > 0 { files_in_folders_bundles as f64 / total_files as f64 * 100.0 } else { 0.0 });
                        // Print a few sample bundle names
                        for (i, b) in index.bundles.iter().take(5).enumerate() {
                            println!("  Bundle[{}]: '{}' ({}B)", i, b.name, b.uncompressed_size);
                        }
                        if total_bundles > 5 {
                            println!("  ... and {} more bundles", total_bundles - 5);
                        }
                        println!("==========================");

                        let unresolved = index.files.values().filter(|f| f.path.is_empty()).count();
                        if unresolved > 0 {
                            if let Some(ref schema) = schema_for_enrich {
                                let cdn_ref = cdn_for_enrich.as_ref();
                                let enriched = crate::bundles::path_enrichment::enrich_paths_from_dat(
                                    &mut index, schema, Some(&*reader), cdn_ref, None,
                                );
                                if enriched > 0 {
                                    println!("Path enrichment resolved {} new paths from dat files", enriched);
                                    if let Err(e) = index.save_to_cache(&cache_path) {
                                        println!("Failed to save enriched cache: {}", e);
                                    }
                                }
                            }
                        }

                        // Inject loose GGPK records (FMOD/*.bank, Media/*.bk2, ...)
                        // so they show up in the tree. Runs after enrichment and
                        // is never persisted to the index cache (idempotent).
                        if !pre_bundle {
                            let start_loose = std::time::Instant::now();
                            let loose_added = index.add_ggpk_loose_files(&reader);
                            println!("Injected {} loose GGPK files into index in {:?}", loose_added, start_loose.elapsed());
                        }

                        if hide_shader_cache {
                            let dropped = index.drop_shader_cache();
                            println!("Dropped {} shader cache entries from index", dropped);
                        }

                        bundle_index = Some(Arc::new(index));
                    }

                    // A PoE 1 GGPK carries a bundle index too, so only where the
                    // tables sit says which game this is.
                    let is_poe2 = bundle_index
                        .as_deref()
                        .and_then(crate::data_export::game_from_index)
                        .unwrap_or(game)
                        .is_poe2();
                    if is_poe2 != game.is_poe2() {
                        println!(
                            "Install holds {} data but its log said {} — caches for this run used {}",
                            crate::settings::Game::from_is_poe2(is_poe2).label(),
                            game.label(),
                            game.label()
                        );
                    }
                    
                    let mut tree_view = None;
                    if loaded_from_cache {
                        let tree_cache_path = crate::settings::AppSettings::tree_cache_path(game, hide_shader_cache);
                        if tree_cache_path.exists() {
                            eprintln!("Found tree cache file, attempting to load...");
                            let start_tree_cache = std::time::Instant::now();
                            match TreeView::load_nodes_from_cache(&tree_cache_path) {
                                Ok(nodes) => {
                                    println!("TreeView loaded from cache took {:?}", start_tree_cache.elapsed());
                                    tree_view = Some(TreeView::new_with_nodes(Some(reader.clone()), nodes));
                                }
                                Err(e) => {
                                    eprintln!("Failed to load tree cache: {}", e);
                                }
                            }
                        }
                    }

                    let tree_view = if let Some(tv) = tree_view {
                        tv
                    } else {
                        let start_tree = std::time::Instant::now();
                        let tv = if let Some(idx) = &bundle_index {
                            let built_tv = TreeView::new_bundled(Some(reader.clone()), idx);
                            let tree_cache_path = crate::settings::AppSettings::tree_cache_path(game, hide_shader_cache);
                            eprintln!("Saving TreeView to cache...");
                            if pre_bundle {
                                println!("Tree cache skipped: it belongs to the bundled install");
                            } else if let Err(e) = built_tv.save_nodes_to_cache(&tree_cache_path) {
                                println!("Failed to save tree cache: {}", e);
                            } else {
                                println!("Tree cache saved successfully.");
                            }
                            built_tv
                        } else {
                            TreeView::new(reader.clone())
                        };
                        println!("TreeView creation/build took {:?}", start_tree.elapsed());
                        tv
                    };

                    println!("Total Loading Thread took {:?}", start_total.elapsed());

                    Ok((Some(reader), bundle_index, is_poe2, path_clone, extra_status, tree_view))
                })();
                
                let _ = tx.send(result);
                ctx_clone.request_repaint();
            });
    }

    fn open_steam_dir(&mut self, ctx: &egui::Context) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Select Path of Exile 2 folder or Bundles2 subfolder")
            .pick_folder()
        {
            // Accept either the game root (containing Bundles2/) or Bundles2/ directly
            let bundles2 = if path.join("Bundles2").join("_.index.bin").exists() {
                path.join("Bundles2")
            } else if path.join("_.index.bin").exists() {
                path.clone()
            } else {
                self.status_msg = "No _.index.bin found — select the game root or its Bundles2 folder".to_string();
                return;
            };
            let game = bundles2.parent().and_then(crate::data_export::detect_game).unwrap_or(self.settings.game);
            self.settings.game = game;
            self.settings.set_steam_path(game, Some(bundles2.to_string_lossy().to_string()));
            self.settings.set_ggpk_path(game, None);
            self.settings.save();
            self.reader = None;
            self.open_steam_path(bundles2, ctx);
        }
    }

    fn open_steam_path(&mut self, bundles2_dir: std::path::PathBuf, ctx: &egui::Context) {
        self.status_msg = format!("Loading Steam bundles from {}...", bundles2_dir.display());
        self.is_loading = true;
        self.reader = None;
        self.steam_loader = None;
        self.bundle_index = None;
        self.tree_view = TreeView::default();
        self.content_view.reset_for_new_source();

        let (tx, rx) = channel();
        self.load_rx = Some(rx);

        let ctx_clone = ctx.clone();
        let path_clone = bundles2_dir.clone();
        let schema_for_enrich = self.content_view.dat_viewer.schema.clone();
        let hide_shader_cache = self.settings.hide_shader_cache;
        let fallback_game = self.settings.game;

        thread::spawn(move || {
            let result = (|| -> Result<(Option<Arc<GgpkReader>>, Option<Arc<crate::bundles::index::Index>>, bool, PathBuf, String, TreeView), String> {
                let steam = crate::bundles::steam::SteamBundleLoader::new(path_clone.clone());

                let index_bytes = steam.load_index_bytes()
                    .map_err(|e| format!("Failed to read _.index.bin: {}", e))?;

                // The index.bin is itself a bundle — decompress it
                let mut cursor = std::io::Cursor::new(&index_bytes);
                let bundle = crate::bundles::bundle::Bundle::read_header(&mut cursor)
                    .map_err(|e| format!("Bundle header error: {}", e))?;
                let decompressed = bundle.decompress(&mut cursor)
                    .map_err(|e| format!("Decompress error: {}", e))?;

                let mut index = crate::bundles::index::Index::read(&decompressed)
                    .map_err(|e| format!("Index parse error: {}", e))?;
                steam.add_streamed_textures_to_index(&mut index);

                // Path enrichment from dat files
                if let Some(ref schema) = schema_for_enrich {
                    let unresolved = index.files.values().filter(|f| f.path.is_empty()).count();
                    if unresolved > 0 {
                        let enriched = crate::bundles::path_enrichment::enrich_paths_from_dat(
                            &mut index, schema, None, None, Some(&steam),
                        );
                        if enriched > 0 {
                            println!("Steam path enrichment resolved {} paths", enriched);
                        }
                    }
                }

                // Inject loose files from the game root (Art/, etc.) so they appear in the tree
                steam.add_loose_files_to_index(&mut index);

                if hide_shader_cache {
                    let dropped = index.drop_shader_cache();
                    println!("Dropped {} shader cache entries from index", dropped);
                }

                let tree_view = TreeView::new_bundled(None, &index);
                let is_poe2 = crate::data_export::game_from_index(&index)
                    .or_else(|| path_clone.parent().and_then(crate::data_export::detect_game))
                    .unwrap_or(fallback_game)
                    .is_poe2();
                let bundle_index = Some(Arc::new(index));

                Ok((None, bundle_index, is_poe2, path_clone, " (Steam)".to_string(), tree_view))
            })();

            let _ = tx.send(result);
            ctx_clone.request_repaint();
        });

        // Store the loader so content_view can use it for file reads
        let loader = crate::bundles::steam::SteamBundleLoader::new(bundles2_dir);
        self.steam_loader = Some(Arc::new(loader.clone()));
        self.content_view.set_steam_loader(loader);
    }

    fn current_location_label(&self) -> String {
        match &self.selected_file {
            Some(FileSelection::BundleFile(hash)) => self
                .bundle_index
                .as_ref()
                .and_then(|index| index.files.get(hash))
                .map(|file| file.path.clone())
                .unwrap_or_else(|| format!("Bundle {:016x}", hash)),
            Some(FileSelection::Folder { path, .. }) => path.clone(),
            Some(FileSelection::SearchResults { term, .. }) => format!("Search: \"{}\"", term),
            Some(FileSelection::GgpkOffset(offset)) => self
                .reader
                .as_ref()
                .and_then(|reader| reader.read_file_record(*offset).ok())
                .map(|file| file.name)
                .unwrap_or_else(|| format!("GGPK Offset 0x{:x}", offset)),
            std::option::Option::None => {
                if self.reader.is_some() {
                    "Folder: Bundles".to_string()
                } else {
                    "No data source loaded".to_string()
                }
            }
        }
    }

    fn format_bytes(size: u64) -> String {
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

    /// Keeps the opened patch's tables on a worker thread, to re-fit the next
    /// patch against once the CDN stops serving this one.
    fn keep_tables(game: crate::settings::Game, version: String, files: crate::data_export::source::GameFiles) {
        if crate::dat::table_store::has(game, &version) {
            return;
        }
        std::thread::spawn(move || match crate::dat::table_store::ensure_saved(&files, game, &version) {
            Ok(Some(n)) => println!("Kept {} table(s) of patch {} to re-fit the next patch against", n, version),
            Ok(None) => {}
            Err(e) => println!("Could not keep the tables of patch {}: {}", version, e),
        });
    }

    /// Checks a patch the app has not seen on a worker thread: keeps its
    /// tables, re-fits what it moved from the last kept patch, and saves the
    /// re-fits as custom layouts. Without a schema it only keeps the tables.
    fn start_patch_check<F>(&mut self, game: crate::settings::Game, version: String, source: F)
    where
        F: FnOnce() -> Result<crate::data_export::source::GameFiles, String> + Send + 'static,
    {
        if self.patch_check_rx.is_some() {
            return;
        }
        let schema = self.content_view.dat_viewer.community_schema().cloned();
        let (tx, rx) = channel();
        self.patch_check_rx = Some(rx);
        self.patch_check_for = Some((game, version.clone()));
        self.status_msg = format!("Checking patch {} against the schema…", version);
        thread::spawn(move || {
            let result = source().and_then(|files| match schema {
                Some(schema) => {
                    let overrides = crate::dat::overrides::Overrides::default_path();
                    crate::patch_check::run(&files, game, &version, &schema, &overrides, true)
                }
                None => crate::dat::table_store::ensure_saved(&files, game, &version)
                    .map(|kept| crate::patch_check::Report { version: version.clone(), kept, ..Default::default() }),
            });
            let _ = tx.send(result);
        });
    }

    fn poll_patch_check(&mut self) {
        let Some(rx) = &self.patch_check_rx else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("the patch check stopped without a result".to_string()),
        };
        self.patch_check_rx = None;
        let checked = self.patch_check_for.take();
        match result {
            Ok(report) => {
                for line in report.lines() {
                    println!("{}", line);
                }
                self.status_msg = report.headline();
                if report.written && (!report.refitted.is_empty() || !report.retired.is_empty()) {
                    self.content_view.dat_viewer.load_overrides();
                }
                if let Some((game, version)) = checked.filter(|c| *c == self.current_patch()) {
                    self.load_patch_report(game, &version);
                }
            }
            Err(e) => self.status_msg = format!("Patch check failed: {}", e),
        }
    }

    /// Acts on the patch a game's server says is live. An install's log decides what its caches hold, so only a game read off the CDN has them cleared here.
    fn live_patch_found(&mut self, game: crate::settings::Game, version: String) {
        let installed = self.settings.installed_patch(game);
        if installed.as_deref() == Some(version.as_str()) {
            return;
        }
        if let Some(installed) = installed {
            self.status_msg = format!("{} patch {} is live; this install is on {}", game.label(), version, installed);
            self.check_live_patch(game, version);
            return;
        }
        let old_version = self.settings.patch_version(game).to_string();
        if old_version == version {
            return;
        }
        self.settings.set_patch_version(game, version.clone());
        self.settings.save();
        if self.settings.game == game {
            self.content_view.update_cdn_version(&version);
        }
        self.status_msg = format!("New patch {} — snapshotting previous index...", version);
        let (tx, rx) = channel();
        self.auto_snapshot_rx = Some(rx);
        thread::spawn(move || {
            let cache_path = crate::settings::AppSettings::index_cache_path(game);
            let mut snapshot_note = String::new();
            if !old_version.is_empty() && cache_path.exists() && !crate::diff::has_snapshot_for_version(&old_version, game) {
                match crate::bundles::index::Index::load_from_cache(&cache_path) {
                    Ok(mut index) => {
                        index.drop_shader_cache();
                        match crate::diff::take_snapshot(&index, &old_version, "auto (pre-patch index cache)", game) {
                            Ok(_) => snapshot_note = format!(", snapshot of {} saved", old_version),
                            Err(e) => println!("Auto-snapshot failed: {}", e),
                        }
                    }
                    Err(e) => println!("Auto-snapshot: failed to load index cache: {}", e),
                }
            }
            let message = match crate::settings::AppSettings::clear_cache(game) {
                Ok(()) => {
                    println!("Cleared disk cache after patch change: {} -> {}", old_version, version);
                    let _ = crate::settings::AppSettings::stamp_cache_patch(&version, game);
                    format!("Updated {} patch version to {} (cache cleared{})", game.label(), version, snapshot_note)
                }
                Err(e) => {
                    println!("Failed to clear cache after patch change: {}", e);
                    format!("Updated {} patch version to {}{}", game.label(), version, snapshot_note)
                }
            };
            let _ = tx.send((game, version, message));
        });
    }

    /// Checks a live patch from the CDN, which has it before the install updates and while the last patch's tables are at hand.
    fn check_live_patch(&mut self, game: crate::settings::Game, version: String) {
        if version.is_empty() || crate::patch_check::was_checked(game, &version) {
            return;
        }
        let cdn_version = version.clone();
        self.start_patch_check(game, version, move || {
            let cdn = crate::bundles::cdn::CdnBundleLoader::new(&crate::settings::AppSettings::file_cache_dir(game), Some(&cdn_version), game);
            let index = cdn.fetch_index().map_err(|e| format!("could not read patch {} from the CDN: {}", cdn_version, e))?;
            Ok(crate::data_export::source::GameFiles::new(None, Arc::new(index), None, Some(cdn)))
        });
    }

    /// The game and patch of the install the app is reading.
    fn current_patch(&self) -> (crate::settings::Game, String) {
        let game = crate::settings::Game::from_is_poe2(self.is_poe2);
        (game, self.settings.patch_version(game).to_string())
    }

    /// Shows the check recorded for a patch, with when its record was written.
    fn load_patch_report(&mut self, game: crate::settings::Game, version: &str) {
        let written = std::fs::metadata(crate::patch_check::report_path(game, version)).and_then(|m| m.modified()).ok();
        self.patch_report = crate::patch_check::load(game, version);
        self.content_view.dat_viewer.set_client_layouts(crate::dat::exe_layout::kept(game, version));
        self.patch_checked_at = written.map(|at| chrono::DateTime::<chrono::Local>::from(at).format("%Y-%m-%d %H:%M").to_string());
    }

    /// Checks the open patch again, on request from the patch page.
    fn recheck_patch(&mut self) {
        let (game, version) = self.current_patch();
        let Some(index) = self.bundle_index.clone().filter(|i| !i.is_pre_bundle() && !version.is_empty()) else {
            self.status_msg = "This install has no patch to check".to_string();
            return;
        };
        let files = crate::data_export::source::GameFiles::new(self.reader.clone(), index, self.content_view.steam_loader.clone(), None);
        self.start_patch_check(game, version, move || Ok(files));
    }

    /// A top-level table in the open install, by its name.
    fn table_selection(&self, name: &str) -> Option<FileSelection> {
        let path = format!("{}{}.datc64", crate::dat::table_store::table_dir(self.current_patch().0), name.to_ascii_lowercase());
        let index = self.bundle_index.as_ref()?;
        index.files.iter().find(|(_, file)| file.path.eq_ignore_ascii_case(&path)).map(|(hash, _)| FileSelection::BundleFile(*hash))
    }

    /// Opens the data export dialog, with the patch the install is on so it
    /// can offer to name the folder after it.
    fn open_data_export(&mut self, kind: crate::ui::data_export_window::ExportKind) {
        if self.bundle_index.is_none() {
            self.status_msg = "Open a GGPK or Steam folder first".to_string();
            return;
        }
        if self.content_view.dat_viewer.schema.is_none() {
            self.status_msg = "Schema not loaded yet — open a DAT file first".to_string();
            return;
        }
        // The open install decides the game, so the dialog gates on what is loaded.
        let game = crate::settings::Game::from_is_poe2(self.is_poe2);
        let install_root = self
            .settings
            .ggpk_path_for(game)
            .or(self.settings.steam_path_for(game))
            .and_then(|path| std::path::Path::new(path).parent());
        let version = install_root.and_then(crate::data_export::detect_version);
        match kind {
            crate::ui::data_export_window::ExportKind::Semantic => self.data_export_window.open_with(version, game),
            crate::ui::data_export_window::ExportKind::Pob => self.pob_export_window.open_with(version, game),
            crate::ui::data_export_window::ExportKind::Tree => self.pob_tree_export_window.open_with(version, game),
            crate::ui::data_export_window::ExportKind::Atlas => self.atlas_export_window.open_with(version, game),
            crate::ui::data_export_window::ExportKind::Tables => self.table_export_window.open_with(version, game),
        }
    }

    /// Writes the semantic JSON dumps (mods, skills, base items, stat
    /// translations) into a folder the user picks. Same work as the
    /// `export-data` subcommand, reported through the usual status channel.
    fn start_data_export(
        &mut self,
        options: crate::data_export::DataExportOptions,
        kind: crate::ui::data_export_window::ExportKind,
    ) {
        let Some(index) = self.bundle_index.clone() else {
            self.status_msg = "Open a GGPK or Steam folder first".to_string();
            return;
        };
        let Some(schema) = self.content_view.dat_viewer.schema.clone() else {
            self.status_msg = "Schema not loaded yet — open a DAT file first".to_string();
            return;
        };
        let Some(out_dir) = rfd::FileDialog::new()
            .set_title(match kind {
                crate::ui::data_export_window::ExportKind::Semantic => "Choose a folder for the game data export",
                crate::ui::data_export_window::ExportKind::Pob => "Choose a folder for the PoB data export",
                crate::ui::data_export_window::ExportKind::Tree => "Choose a folder for the PoB tree export",
                crate::ui::data_export_window::ExportKind::Atlas => "Choose a folder for the atlas tree export",
                crate::ui::data_export_window::ExportKind::Tables => "Choose a folder for the table export",
            })
            .pick_folder()
        else {
            return;
        };

        let files = crate::data_export::source::GameFiles::new(
            self.reader.clone(),
            index,
            self.content_view.steam_loader.clone(),
            self.content_view.cdn_loader.clone(),
        );
        let is_poe2 = self.is_poe2;
        let (tx, rx) = channel();
        self.export_status_rx = Some(rx);
        self.status_msg = "Starting game data export...".to_string();
        self.is_loading = true;
        thread::spawn(move || match kind {
            crate::ui::data_export_window::ExportKind::Semantic => {
                crate::data_export::run(files, schema, is_poe2, out_dir, options, tx)
            }
            crate::ui::data_export_window::ExportKind::Pob => {
                crate::pob_export::run(files, schema, is_poe2, out_dir, options, tx)
            }
            crate::ui::data_export_window::ExportKind::Tree => {
                crate::pob_tree::run(files, schema, is_poe2, out_dir, options, tx)
            }
            crate::ui::data_export_window::ExportKind::Atlas => {
                let target_dir = match (&options.version, options.flat) {
                    (Some(version), false) => out_dir.join(options.folder_name(version)),
                    _ => out_dir,
                };
                let source = crate::skill_tree_export::TreeExportSource::with_cdn(
                    files.reader,
                    files.index,
                    files.steam,
                    files.cdn,
                    schema,
                );
                let psg_path = crate::skill_tree_export::ATLAS_PSG_PATH;
                let Some(bytes) = source.fetch(psg_path) else {
                    let _ = tx.send(crate::export::ExportStatus::Error(format!("Could not read {}", psg_path)));
                    return;
                };
                match crate::dat::psg::parse_psg(&bytes) {
                    Ok(psg) => crate::skill_tree_export::run_tree_export(
                        source,
                        psg_path.to_string(),
                        psg,
                        None,
                        crate::skill_tree_export::TreeExportOptions::default(),
                        target_dir,
                        tx,
                    ),
                    Err(e) => {
                        let _ = tx.send(crate::export::ExportStatus::Error(format!("Could not parse {}: {}", psg_path, e)));
                    }
                }
            }
            crate::ui::data_export_window::ExportKind::Tables => {
                crate::table_export::run(files, schema, is_poe2, out_dir, options, tx)
            }
        });
    }

    /// Runs the official-layout skill tree export when the export dialog
    /// targeted a single `.psg` with the "Skill tree" format selected.
    fn try_start_tree_export(&mut self, hashes: &[u64], target_dir: &std::path::Path) -> bool {
        if self.export_window.settings.psg_format != crate::export::PsgFormat::Tree || hashes.len() != 1 {
            return false;
        }
        let Some(index) = self.bundle_index.clone() else { return false };
        let Some(info) = index.files.get(&hashes[0]).cloned() else { return false };
        if !info.path.to_ascii_lowercase().ends_with(".psg") {
            return false;
        }
        let Some(schema) = self.content_view.dat_viewer.schema.clone() else {
            self.status_msg = "Schema not loaded yet — open a DAT file first".to_string();
            return true;
        };
        let source = crate::skill_tree_export::TreeExportSource::with_cdn(
            self.reader.clone(),
            index,
            self.content_view.steam_loader.clone(),
            self.content_view.cdn_loader.clone(),
            schema,
        );
        let db = self.content_view.skill_graph_db.clone();
        let out_dir = target_dir.to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        self.export_status_rx = Some(rx);
        self.status_msg = "Starting skill tree export...".to_string();
        self.is_loading = true;
        std::thread::spawn(move || {
            let Some(bytes) = source.fetch(&info.path) else {
                let _ = tx.send(crate::export::ExportStatus::Error(format!("Could not read {}", info.path)));
                return;
            };
            match crate::dat::psg::parse_psg(&bytes) {
                Ok(psg) => crate::skill_tree_export::run_tree_export(source, info.path.clone(), psg, db, crate::skill_tree_export::TreeExportOptions::default(), out_dir, tx),
                Err(e) => {
                    let _ = tx.send(crate::export::ExportStatus::Error(format!("Could not parse {}: {}", info.path, e)));
                }
            }
        });
        true
    }

    fn show_inspector(&mut self, ctx: &egui::Context) {
        egui::SidePanel::right("inspector_panel")
            .resizable(true)
            .min_width(220.0)
            .default_width(240.0)
            .frame(egui::Frame {
                inner_margin: egui::Margin::same(0.0),
                fill: ctx.style().visuals.panel_fill,
                stroke: egui::Stroke::NONE,
                ..Default::default()
            })
            .show(ctx, |ui| {
                let header_w = ui.available_width();
                ui.allocate_ui_with_layout(
                    egui::vec2(header_w, 34.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add_space(10.0);
                        ui.label(
                            egui::RichText::new("INSPECTOR")
                                .monospace()
                                .size(10.5)
                                .color(egui::Color32::from_rgb(113, 113, 122)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_space(6.0);
                            let btn_size = egui::vec2(20.0, 20.0);
                            let (rect, response) = ui.allocate_exact_size(btn_size, egui::Sense::click());
                            let color = if response.hovered() {
                                egui::Color32::from_rgb(239, 68, 68)
                            } else {
                                egui::Color32::from_rgb(113, 113, 122)
                            };
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                "x",
                                egui::FontId::proportional(13.0),
                                color,
                            );
                            if response.on_hover_text("Close").clicked() {
                                self.inspector_open = false;
                            }
                        });
                    },
                );
                ui.separator();

                // Content area with left/right padding
                egui::Frame {
                    inner_margin: egui::Margin { left: 10.0, right: 10.0, top: 8.0, bottom: 8.0 },
                    ..Default::default()
                }
                .show(ui, |ui| {
                    match &self.selected_file {
                        Some(FileSelection::BundleFile(hash)) => {
                            if let Some(index) = &self.bundle_index {
                                if let Some(file) = index.files.get(hash) {
                                    ui.label(
                                        egui::RichText::new(&file.path)
                                            .monospace()
                                            .size(11.5),
                                    );
                                    ui.add_space(10.0);
                                    inspector_kv(ui, "Type", std::path::Path::new(&file.path).extension().and_then(|ext| ext.to_str()).unwrap_or("unknown"));
                                    inspector_kv(ui, "Size", &Self::format_bytes(file.file_size as u64));
                                    inspector_kv(ui, "Hash", &format!("{:016x}", hash));
                                }
                            }
                        }
                        Some(FileSelection::Folder { hashes, path, .. }) => {
                            ui.label(
                                egui::RichText::new(path)
                                    .monospace()
                                    .size(11.5),
                            );
                            ui.add_space(10.0);
                            inspector_kv(ui, "Type", "folder");
                            inspector_kv(ui, "Items", &hashes.len().to_string());
                        }
                        Some(FileSelection::SearchResults { term, hashes }) => {
                            ui.label(
                                egui::RichText::new(format!("Search: \"{}\"", term))
                                    .monospace()
                                    .size(11.5),
                            );
                            ui.add_space(10.0);
                            inspector_kv(ui, "Type", "search results");
                            inspector_kv(ui, "Matches", &hashes.len().to_string());
                        }
                        Some(FileSelection::GgpkOffset(offset)) => {
                            ui.label(
                                egui::RichText::new(self.current_location_label())
                                    .monospace()
                                    .size(11.5),
                            );
                            ui.add_space(10.0);
                            inspector_kv(ui, "Type", "raw record");
                            inspector_kv(ui, "Offset", &format!("0x{:x}", offset));
                        }
                        std::option::Option::None => {
                            ui.add_space(ui.available_height() * 0.4);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    egui::RichText::new("Select a file to inspect")
                                        .size(11.5)
                                        .color(egui::Color32::from_rgb(126, 126, 134)),
                                );
                            });
                        }
                    }
                });
            });
    }

}

fn handle_resize_zones(ctx: &egui::Context) {
    let screen = ctx.screen_rect();
    let border: f32 = 6.0;

    let pos = match ctx.input(|i| i.pointer.latest_pos()) {
        Some(p) => p,
        std::option::Option::None => return,
    };

    let on_left   = pos.x < screen.min.x + border;
    let on_right  = pos.x > screen.max.x - border;
    let on_top    = pos.y < screen.min.y + border;
    let on_bottom = pos.y > screen.max.y - border;

    let dir = match (on_left, on_right, on_top, on_bottom) {
        (true,  _,     true,  _    ) => Some(egui::ResizeDirection::NorthWest),
        (_,     true,  true,  _    ) => Some(egui::ResizeDirection::NorthEast),
        (true,  _,     _,     true ) => Some(egui::ResizeDirection::SouthWest),
        (_,     true,  _,     true ) => Some(egui::ResizeDirection::SouthEast),
        (true,  false, false, false) => Some(egui::ResizeDirection::West),
        (false, true,  false, false) => Some(egui::ResizeDirection::East),
        (false, false, true,  false) => Some(egui::ResizeDirection::North),
        (false, false, false, true ) => Some(egui::ResizeDirection::South),
        _ => None,
    };

    if let Some(dir) = dir {
        let cursor = match dir {
            egui::ResizeDirection::North | egui::ResizeDirection::South => egui::CursorIcon::ResizeVertical,
            egui::ResizeDirection::East  | egui::ResizeDirection::West  => egui::CursorIcon::ResizeHorizontal,
            egui::ResizeDirection::NorthEast | egui::ResizeDirection::SouthWest => egui::CursorIcon::ResizeNeSw,
            egui::ResizeDirection::NorthWest | egui::ResizeDirection::SouthEast => egui::CursorIcon::ResizeNwSe,
        };
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        }
    }
}

fn inspector_kv(ui: &mut egui::Ui, key: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(key)
                .size(10.5)
                .color(egui::Color32::from_rgb(113, 113, 122)),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new(value)
                    .size(11.0)
                    .color(egui::Color32::from_rgb(228, 228, 231)),
            );
        });
    });
}

fn fetch_latest_schema_timestamp() -> Result<i64, String> {
    let url = "https://github.com/poe-tool-dev/dat-schema/releases/latest/download/schema.min.json";
    let client = reqwest::blocking::Client::new();
    let resp = client
        .get(url)
        .header("User-Agent", "ggpk-explorer/0.1.0")
        .send()
        .map_err(|e| format!("Network Error: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("HTTP Error: {}", resp.status()));
    }

    let val: serde_json::Value = resp.json().map_err(|e| format!("JSON Error: {}", e))?;
    val.get("createdAt")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| "JSON missing 'createdAt'".to_string())
}

fn download_latest_schema(target_path: &str) -> Result<String, String> {
    let url = "https://github.com/poe-tool-dev/dat-schema/releases/latest/download/schema.min.json";
    let client = reqwest::blocking::Client::new();
    let resp = client
        .get(url)
        .header("User-Agent", "ggpk-explorer/0.1.0")
        .send()
        .map_err(|e| format!("Network Error: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("HTTP Error: {}", resp.status()));
    }

    let text = resp.text().map_err(|e| format!("Failed to read text: {}", e))?;

    if let Err(e) = serde_json::from_str::<serde_json::Value>(&text) {
        return Err(format!("Invalid JSON received: {}", e));
    }

    std::fs::write(target_path, &text)
        .map_err(|e| format!("Failed to write schema to {}: {}", target_path, e))?;

    Ok(text)
}

impl eframe::App for ExplorerApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.window_state.save(storage);
    }

    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.window_state.track(ctx);
        // Enforce the preferred theme (Dark, Light, or System) dynamically
        let current_pref = self.settings.theme.as_str();
        if self.last_applied_theme.as_deref() != Some(current_pref) {
            ctx.options_mut(|o| {
                o.theme_preference = match current_pref {
                    "dark" => egui::ThemePreference::Dark,
                    "light" => egui::ThemePreference::Light,
                    _ => egui::ThemePreference::System,
                };
            });
            self.last_applied_theme = Some(self.settings.theme.clone());
        }

        let current_dark = ctx.style().visuals.dark_mode;
        if self.last_theme_dark != Some(current_dark) {
            ctx.style_mut(|style| {
                if current_dark {
                    crate::ui::theme::PremiumDarkTheme::apply_to_style(style);
                } else {
                    crate::ui::theme::PremiumLightTheme::apply_to_style(style);
                }
            });
            self.last_theme_dark = Some(current_dark);
        }

        self.update_state.poll();
        if matches!(self.update_state.install(), crate::update::Install::Downloading(_)) {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        // Poll loader independently of shared is_loading so concurrent schema/export jobs cannot strand it.
        if let Some(rx) = &self.load_rx {
            match rx.try_recv() {
                Ok(result) => {
                    self.load_rx = None;
                    self.is_loading = self.export_status_rx.is_some() || self.schema_update_rx.is_some();
                         
                         match result {
                             Ok((reader_opt, index, is_poe2, path, extra_status, tree_view)) => {
                                 self.reader = reader_opt.clone();
                                 self.bundle_index = index;
                                 self.is_poe2 = is_poe2;
                                 // What was opened decides the game, and the log beside it the patch.
                                 let game = crate::settings::Game::from_is_poe2(is_poe2);
                                 // An old GGPK with no bundles has no patch to check, and its log must not move the saved patch.
                                 let pre_bundle = self.bundle_index.as_deref().is_some_and(|i| i.is_pre_bundle());
                                 let version = path.parent().and_then(crate::data_export::detect_version).filter(|_| !pre_bundle);
                                 let known = self.settings.patch_version(game).to_string();
                                 // A file the install lacks comes from this game's CDN, at the patch the install is on.
                                 let cdn_version = version.clone().unwrap_or_else(|| known.clone());
                                 self.content_view.set_cdn_loader(crate::bundles::cdn::CdnBundleLoader::new(
                                     &crate::settings::AppSettings::file_cache_dir(game),
                                     Some(cdn_version.as_str()).filter(|v| !v.is_empty()),
                                     game,
                                 ));
                                 self.patch_report = None;
                                 self.patch_checked_at = None;
                                 if let Some(version) = &version {
                                     self.load_patch_report(game, version);
                                 }
                                 if let (Some(version), Some(index)) = (version.clone(), self.bundle_index.clone()) {
                                     let files = crate::data_export::source::GameFiles::new(
                                         self.reader.clone(),
                                         index,
                                         self.content_view.steam_loader.clone(),
                                         None,
                                     );
                                     match crate::patch_check::was_checked(game, &version) {
                                         true => Self::keep_tables(game, version, files),
                                         false => self.start_patch_check(game, version, move || Ok(files)),
                                     }
                                 }
                                 if self.settings.game != game || version.as_deref().is_some_and(|v| v != known) {
                                     self.settings.game = game;
                                     if let Some(version) = version {
                                         self.settings.set_patch_version(game, version);
                                     }
                                     self.settings.save();
                                 }
                                 self.tree_view = tree_view;
                                 self.tree_view.set_search_index(self.bundle_index.clone());
                                 self.search_page.reset();
                                 self.levels_page.reset();

                                 if let Some(reader) = &reader_opt {
                                     let game_ver = if self.is_poe2 { "PoE 2" } else { "PoE 1" };
                                     println!("Opened {:?} (v{}, {}){}", path, reader.version, game_ver, extra_status);
                                 } else {
                                     println!("Opened Steam directory {:?}{}", path, extra_status);
                                 }
                                 self.status_msg = String::new();
                             },
                             Err(e) => {
                                 self.status_msg = format!("Error: {}", e);
                             }
                         }
                     },
                     Err(std::sync::mpsc::TryRecvError::Empty) => {},
                     Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                         self.load_rx = None;
                         self.is_loading = self.export_status_rx.is_some() || self.schema_update_rx.is_some();
                         self.status_msg = "Error: Loading thread disconnected (Panic?)".to_string();
                         eprintln!("Loading thread disconnected!");
                     }
                 }
        }
        
    
        let is_loaded = self.reader.is_some() || self.bundle_index.is_some();
        let selected_before = self.selected_file.clone();
        let on_home = is_loaded && self.selected_file.is_none();
        let location = match (self.settings_window.is_open(), self.patch_page.is_open(), self.search_page.is_open(), self.levels_page.is_open()) {
            (true, ..) => "Settings".to_string(),
            (false, true, ..) => "Patch".to_string(),
            (false, false, true, _) => "Search".to_string(),
            (false, false, false, true) => "Levels".to_string(),
            (false, false, false, false) if on_home => "Home".to_string(),
            (false, false, false, false) => self.current_location_label(),
        };
        // A page has no file for the inspector to describe.
        let on_page = on_home || self.settings_window.is_open() || self.patch_page.is_open() || self.search_page.is_open() || self.levels_page.is_open();
        // While a game is opening, the switch already shows the one that was asked for.
        let settled = is_loaded && !self.is_loading;
        let games = crate::ui::chrome::GameSwitch {
            game: if settled { crate::settings::Game::from_is_poe2(self.is_poe2) } else { self.settings.game },
            loaded: is_loaded || self.is_loading,
            busy: self.is_loading,
            saved: [crate::settings::Game::Poe1, crate::settings::Game::Poe2].map(|game| self.settings.ggpk_path_for(game).or(self.settings.steam_path_for(game)).is_some()),
        };
        let chrome_actions = crate::ui::chrome::AppChrome::show(
            ctx,
            &location,
            &self.status_msg,
            is_loaded,
            self.is_loading,
            &mut self.inspector_open,
            &games,
        );

        if let Some(game) = chrome_actions.switch_game {
            self.switch_game(game, ctx);
        }
        if chrome_actions.open_ggpk {
            self.open_ggpk(ctx);
        }
        if chrome_actions.open_steam {
            self.open_steam_dir(ctx);
        }
        if chrome_actions.export_data {
            self.open_data_export(crate::ui::data_export_window::ExportKind::Semantic);
        }
        if chrome_actions.export_pob {
            self.open_data_export(crate::ui::data_export_window::ExportKind::Pob);
        }
        if chrome_actions.export_tree {
            self.open_data_export(crate::ui::data_export_window::ExportKind::Tree);
        }
        if chrome_actions.export_atlas {
            self.open_data_export(crate::ui::data_export_window::ExportKind::Atlas);
        }
        if chrome_actions.export_tables {
            self.open_data_export(crate::ui::data_export_window::ExportKind::Tables);
        }
        if self.data_export_window.show(ctx) {
            let options = self.data_export_window.options();
            self.start_data_export(options, crate::ui::data_export_window::ExportKind::Semantic);
        }
        if self.pob_export_window.show(ctx) {
            let options = self.pob_export_window.options();
            self.start_data_export(options, crate::ui::data_export_window::ExportKind::Pob);
        }
        if self.pob_tree_export_window.show(ctx) {
            let options = self.pob_tree_export_window.options();
            self.start_data_export(options, crate::ui::data_export_window::ExportKind::Tree);
        }
        if self.atlas_export_window.show(ctx) {
            let options = self.atlas_export_window.options();
            self.start_data_export(options, crate::ui::data_export_window::ExportKind::Atlas);
        }
        if self.table_export_window.show(ctx) {
            let options = self.table_export_window.options();
            self.start_data_export(options, crate::ui::data_export_window::ExportKind::Tables);
        }
        if chrome_actions.open_settings {
            self.patch_page.close();
            self.settings_window.open();
        }
        if chrome_actions.open_patch {
            self.settings_window.close();
            self.patch_page.open();
        }
        if chrome_actions.open_home {
            self.settings_window.close();
            self.patch_page.close();
            self.search_page.close();
            self.levels_page.close();
            self.selected_file = None;
        }
        if chrome_actions.open_search || ctx.input(|i| i.modifiers.command && i.modifiers.shift && i.key_pressed(egui::Key::F)) {
            self.settings_window.close();
            self.patch_page.close();
            self.levels_page.close();
            self.search_page.open();
        }
        if chrome_actions.open_levels {
            self.settings_window.close();
            self.patch_page.close();
            self.search_page.close();
            self.levels_page.open();
        }
        if chrome_actions.open_diff {
            self.diff_window.open_window();
        }
        if chrome_actions.open_about {
            self.show_about = true;
        }
        if chrome_actions.toggle_inspector {
            self.inspector_open = !self.inspector_open;
        }
        if chrome_actions.open_command_palette {
            self.command_palette.open();
        }

        // Bottom Panel (Status Bar)
        // Extract schema date from content view
        let schema_date = self.content_view.dat_viewer.schema_date.clone();
        // With nothing open, the chip names the game that would be opened.
        let game = match is_loaded {
            true => crate::settings::Game::from_is_poe2(self.is_poe2),
            false => self.settings.game,
        };
        let poe_version = match self.settings.patch_version(game) {
            "" => "unknown".to_string(),
            version => version.to_string(),
        };

        let patch_running = self.patch_check_for.as_ref().is_some_and(|checked| *checked == self.current_patch());
        let patch_health = crate::ui::patch_page::health(self.patch_report.as_ref(), patch_running);
        let clicks = crate::ui::status_bar::StatusBar::show(
            ctx,
            &self.status_msg,
            self.is_loading,
            self.reader.is_some() || self.bundle_index.is_some(),
            game.label(),
            &poe_version,
            &schema_date,
            self.update_state.latest_version.as_deref(),
            is_loaded.then_some(&patch_health),
        );
        if clicks.patch {
            self.settings_window.close();
            self.patch_page.open();
        }
        if clicks.update {
            match (self.update_state.install(), &self.update_state.release_url) {
                (crate::update::Install::Unavailable, Some(url)) => {
                    let _ = open::that(url);
                }
                _ => self.show_about = true,
            }
        }

        // Export Window logic
        let _ = self.export_window.show(ctx);
        if self.export_window.confirmed {
             self.export_window.confirmed = false;
             if let Some(target_dir) = rfd::FileDialog::new().set_directory("/").pick_folder() {
                 let mut settings = self.export_window.settings.clone();
                 settings.is_poe2 = self.is_poe2;
                 let hashes = if self.export_window.settings.recursive {
                     self.export_window.hashes.clone()
                 } else {
                     self.export_window
                         .immediate_hashes
                         .clone()
                         .unwrap_or_else(|| self.export_window.hashes.clone())
                 };
                 
                 if self.try_start_tree_export(&hashes, &target_dir) {
                     // handled by the skill tree exporter
                 } else if self.reader.is_some() || self.bundle_index.is_some() {
                     let bundle_index = self.bundle_index.clone();
                     let reader_clone = self.reader.clone();
                     
                     let (tx, rx) = std::sync::mpsc::channel();
                     self.export_status_rx = Some(rx);
                     self.status_msg = "Starting Export...".to_string();
                     self.is_loading = true;
                     
                     let schema_clone = self.content_view.dat_viewer.schema.clone();
                     let cdn_loader = self.content_view.cdn_loader.clone();
                     let steam_loader = self.content_view.steam_loader.clone();
                     
                     std::thread::spawn(move || {
                         crate::export::run_export(
                            hashes,
                            reader_clone,
                            bundle_index,
                            settings,
                            target_dir,
                            cdn_loader,
                            steam_loader,
                            schema_clone,
                            tx,
                            None
                         );
                     });
                 }
            }
        }

        if self.tree_view.is_searching() {
            ctx.request_repaint();
        }

        if let Some(rx) = &self.patch_version_rx {
            match rx.try_recv() {
                Ok((game, Ok(version))) => {
                    self.patch_version_rx = None;
                    self.live_patch_found(game, version);
                },
                Ok((game, Err(e))) => {
                    if self.status_msg == "Ready" {
                        self.status_msg = format!("Could not ask which {} patch is live: {}", game.label(), e);
                    }
                    self.patch_version_rx = None;
                },
                Err(std::sync::mpsc::TryRecvError::Empty) => {},
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.patch_version_rx = None;
                }
            }
        }

        self.poll_patch_check();

        if let Some(rx) = &self.auto_snapshot_rx {
            match rx.try_recv() {
                Ok((game, version, message)) => {
                    self.status_msg = message;
                    self.auto_snapshot_rx = None;
                    if self.diff_window.is_open() {
                        self.diff_window.refresh();
                    }
                    self.check_live_patch(game, version);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.auto_snapshot_rx = None;
                }
            }
        }

        self.command_palette.handle_shortcut(ctx);

        // Inspector toggle shortcut (Ctrl+I)
        if ctx.input(|i| i.key_pressed(egui::Key::I) && i.modifiers.ctrl && !i.modifiers.shift) {
            self.inspector_open = !self.inspector_open;
        }

        if self.command_palette.is_open() {
            ctx.request_repaint();
        }

        // Sidebar
        let reader_available = self.reader.is_some() || self.bundle_index.is_some();
        let schema_ref = self.content_view.dat_viewer.schema.as_ref();
        
        crate::ui::sidebar::Sidebar::show(
            ctx,
            &mut self.sidebar_expanded,
            &mut self.tree_view,
            &mut self.selected_file,
            schema_ref,
            reader_available,
            &mut self.export_window
        );

        if self.inspector_open && !on_page {
            self.show_inspector(ctx);
        }

        // Central Panel
        let schema_date_for_settings = self.content_view.dat_viewer.schema_date.clone();
        let (open_game, open_version) = self.current_patch();
        let mut patch_actions = crate::ui::patch_page::PatchActions::default();
        let mut home_actions = crate::ui::home::HomeActions::default();
        let mut search_actions = crate::ui::search_page::SearchActions::default();
        let mut levels_actions = crate::ui::levels_page::LevelsActions::default();
        egui::CentralPanel::default().show(ctx, |ui| {
             if self.settings_window.is_open() {
                 let loaded = (self.reader.is_some() || self.bundle_index.is_some())
                     .then(|| crate::settings::Game::from_is_poe2(self.is_poe2));
                 self.settings_window.show(ui, &mut self.settings, Some(&schema_date_for_settings), loaded);
             } else if self.patch_page.is_open() {
                 let view = crate::ui::patch_page::PatchView {
                     game: is_loaded.then_some(open_game),
                     version: &open_version,
                     report: self.patch_report.as_ref(),
                     running: patch_running,
                     checked_at: self.patch_checked_at.as_deref(),
                 };
                 patch_actions = self.patch_page.show(ui, &view);
             } else if self.search_page.is_open() {
                 let sources = self.bundle_index.as_ref().map(|index| crate::ui::search_page::Sources { index, reader: self.reader.as_ref(), steam: self.content_view.steam_loader.as_ref() });
                 search_actions = self.search_page.show(ui, sources);
             } else if self.levels_page.is_open() {
                 let install = self.settings.install_root(open_game).map(std::path::Path::to_path_buf);
                 let keep = crate::settings::AppSettings::cache_dir(open_game).join(crate::ui::levels_page::KEPT_FOLDER).join(&open_version);
                 let steam = self.content_view.steam_loader.clone();
                 if let Some(index) = self.bundle_index.as_ref() {
                     let sources = crate::ui::levels_page::Sources { index, reader: self.reader.as_ref(), steam: steam.as_ref(), schema: self.content_view.dat_viewer.schema.as_ref(), is_poe2: self.is_poe2, install: install.clone(), keep: keep.clone() };
                     self.levels_page.read(ui.ctx(), &sources);
                 }
                 let client = install.clone().map(|install| (install, keep.clone()));
                 let sources = self.bundle_index.as_ref().map(|index| crate::ui::levels_page::Sources { index, reader: self.reader.as_ref(), steam: steam.as_ref(), schema: None, is_poe2: self.is_poe2, install, keep });
                 let (content_view, reader, index) = (&mut self.content_view, self.reader.clone(), self.bundle_index.clone());
                 levels_actions = self.levels_page.show(ui, sources.as_ref(), &mut |ui, area, layout, held| {
                     let index = index.as_ref()?;
                     match layout {
                         Some(layout) => content_view.show_generated(ui, area, layout, held, client.clone(), reader.clone(), index),
                         None => content_view.show_level(ui, area, held, reader.clone(), index),
                     }
                 });
             } else if is_loaded && self.selected_file.is_none() {
                 let headline = self.patch_report.as_ref().map(|r| r.headline());
                 let source = self.settings.steam_path_for(open_game).or(self.settings.ggpk_path_for(open_game)).cloned().unwrap_or_default();
                 let view = crate::ui::home::HomeView {
                     game: open_game,
                     version: &open_version,
                     source: &source,
                     files: self.bundle_index.as_ref().map_or(0, |index| index.files.len()),
                     schema_date: &schema_date_for_settings,
                     health: &patch_health,
                     headline: headline.as_deref(),
                 };
                 home_actions = crate::ui::home::show(ui, &view);
             } else if self.reader.is_some() || self.bundle_index.is_some() {
                 self.content_view.show(ui, self.reader.clone(), self.selected_file.clone(), self.is_poe2, &self.bundle_index);
             } else {
                 ui.centered_and_justified(|ui| {
                     if self.is_loading {
                        ui.label(
                            egui::RichText::new("Loading game data...")
                                .color(egui::Color32::from_rgb(126, 126, 134)),
                        );
                     } else {
                         crate::ui::components::card(ui, |ui| {
                             ui.vertical_centered(|ui| {
                                 ui.heading("Open a GGPK file or Steam folder to begin");
                                 ui.add_space(6.0);
                                 ui.label("Use File → Open GGPK... for the standalone installer, or File → Open Steam Folder... for the Steam version.");
                             });
                         });
                     }
                 });
             }
        });

        if let Some(opened) = search_actions.open {
            if let Some(file) = self.bundle_index.as_ref().and_then(|index| index.files.get(&opened.hash)) {
                self.content_view.focus_match(opened.hash, &file.path, opened.line, &opened.text);
            }
            self.selected_file = Some(FileSelection::BundleFile(opened.hash));
            self.search_page.close();
        }
        if let (Some(path), Some(index)) = (levels_actions.open, self.bundle_index.as_ref()) {
            self.content_view.open_path(index, &path);
        }
        if let Some(kind) = home_actions.filter_kind {
            self.tree_view.set_filter(&kind.query());
        }
        if patch_actions.check_again {
            self.recheck_patch();
        }
        if patch_actions.open_folder {
            if let Some(dir) = crate::patch_check::report_path(open_game, &open_version).parent() {
                let _ = open::that(dir);
            }
        }
        if let Some(name) = patch_actions.open_table {
            match self.table_selection(&name) {
                Some(selection) => {
                    self.selected_file = Some(selection);
                    self.patch_page.close();
                }
                None => self.status_msg = format!("{} is not in this install", name),
            }
        }
        if home_actions.open_patch {
            self.patch_page.open();
        }
        if home_actions.open_diff {
            self.diff_window.open_window();
        }
        if home_actions.open_palette {
            self.command_palette.open();
        }
        for (wanted, kind) in [
            (home_actions.export_data, crate::ui::data_export_window::ExportKind::Semantic),
            (home_actions.export_pob, crate::ui::data_export_window::ExportKind::Pob),
            (home_actions.export_tree, crate::ui::data_export_window::ExportKind::Tree),
            (home_actions.export_atlas, crate::ui::data_export_window::ExportKind::Atlas),
            (home_actions.export_tables, crate::ui::data_export_window::ExportKind::Tables),
        ] {
            if wanted {
                self.open_data_export(kind);
            }
        }

        // Handle Export Requests from Content View
        if let Some((hashes, name, settings)) = self.content_view.export_requested.take() {
             let is_folder = hashes.len() > 1; 
             self.export_window.open_for(&name, is_folder);
             self.export_window.hashes = hashes;
               self.export_window.immediate_hashes = None;
             if let Some(s) = settings {
                 self.export_window.settings = s;
             }
        }
        
        if let Some(selection) = self.content_view.selection_requested.take() {
            self.selected_file = Some(selection);
        }

        if let Some(hash) = self.command_palette.show(ctx, self.bundle_index.as_ref()) {
            self.settings_window.close();
            self.patch_page.close();
            self.selected_file = Some(FileSelection::BundleFile(hash));
        }
        if let Some(FileSelection::BundleFile(hash)) = &self.selected_file {
            self.command_palette.note_opened(*hash);
        }

        // Poll Export Status
        if let Some(rx) = self.export_status_rx.take() {
            let mut keep = true;
            loop {
                match rx.try_recv() {
                    Ok(status) => match status {
                        crate::export::ExportStatus::Progress { current, total, filename } => {
                            self.status_msg = format!("Exporting: [{}/{}] {}", current, total, filename);
                        }
                        crate::export::ExportStatus::Complete { count: _, errors: _, message } => {
                            self.status_msg = message;
                            keep = false;
                            break;
                        }
                        crate::export::ExportStatus::Error(e) => {
                            self.status_msg = format!("Export Critical Error: {}", e);
                            keep = false;
                            break;
                        }
                    },
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        ctx.request_repaint_after(std::time::Duration::from_millis(100));
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.status_msg = "Export Thread Disconnected".to_string();
                        keep = false;
                        break;
                    }
                }
            }
            if keep {
                self.export_status_rx = Some(rx);
            } else {
                self.is_loading = self.load_rx.is_some() || self.schema_update_rx.is_some();
            }
        }


        let diff_game = if is_loaded { open_game } else { self.settings.game };
        let diff_source = self.settings.steam_path_for(diff_game).or(self.settings.ggpk_path_for(diff_game)).cloned().unwrap_or_default();
        self.diff_window.show(ctx, &self.bundle_index, diff_game, self.settings.patch_version(diff_game), &diff_source);
        if let Some(hash) = self.diff_window.navigate_to.take() {
            self.selected_file = Some(FileSelection::BundleFile(hash));
        }

        if let Some(game) = self.settings_window.requested_game.take() {
            self.switch_game(game, ctx);
        }

        if is_loaded && self.settings.patch_version(open_game) != open_version {
            self.content_view.update_cdn_version(self.settings.patch_version(open_game));
        }

        if let Some(rx) = &self.schema_update_rx {
             match rx.try_recv() {
                 Ok(Ok(text)) => {
                     self.status_msg = "Schema Updated Successfully!".to_string();
                     self.settings_window.schema_status_msg = Some("Updated!".to_string());
                     

                     if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                          let created_at = value.get("createdAt")
                             .and_then(|v| v.as_i64())
                             .map(|ts| {
                                 let dt = chrono::DateTime::from_timestamp(ts, 0);
                                 dt.map(|d| d.format("%Y-%m-%d %H:%M:%S UTC").to_string())
                                   .unwrap_or_else(|| "Invalid Timestamp".to_string())
                             })
                             .unwrap_or_else(|| "Unknown".to_string());
                          
                          if let Ok(s) = serde_json::from_value::<crate::dat::schema::Schema>(value) {
                              self.content_view.set_dat_schema(s, created_at);
                          } else {
                              self.status_msg = "Failed to parse new schema structure".to_string();
                          }
                      } else {
                          self.status_msg = "Failed to parse new schema JSON".to_string();
                      }
                     
                      self.schema_update_rx = None;
                      self.is_loading = self.load_rx.is_some() || self.export_status_rx.is_some();
                  },
                  Ok(Err(e)) => {
                      self.status_msg = format!("Schema Update Failed: {}", e);
                      self.settings_window.schema_status_msg = Some("Failed".to_string());
                      self.schema_update_rx = None;
                      self.is_loading = self.load_rx.is_some() || self.export_status_rx.is_some();
                  },
                  Err(std::sync::mpsc::TryRecvError::Empty) => {},
                  Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                      self.status_msg = "Schema Update Thread Died".to_string();
                      self.schema_update_rx = None;
                      self.is_loading = self.load_rx.is_some() || self.export_status_rx.is_some();
                  }
             }
        }

        // Poll Schema Check
        if let Some(rx) = &self.schema_check_rx {
             match rx.try_recv() {
                 Ok(Ok(remote_ts)) => {
                     // Get local timestamp
                     let local_ts = self.content_view.dat_viewer.schema.as_ref()
                        .map(|_| self.content_view.dat_viewer.schema_date.clone()) 
                        .and_then(|s| chrono::NaiveDateTime::parse_from_str(&s, "%Y-%m-%d %H:%M:%S UTC").ok())
                        .map(|dt| dt.and_utc().timestamp());
                     
                     if let Some(local) = local_ts {
                         if remote_ts > local {
                             self.settings_window.schema_update_status = crate::ui::settings_window::SchemaUpdateStatus::UpdateAvailable;
                             if self.settings.auto_update_schema {
                                 self.settings_window.request_update_schema = true;
                             }
                         } else {
                             self.settings_window.schema_update_status = crate::ui::settings_window::SchemaUpdateStatus::UpToDate;
                         }
                     } else {
                         // Local schema might be missing or invalid date
                         self.settings_window.schema_update_status = crate::ui::settings_window::SchemaUpdateStatus::UpdateAvailable;
                         if self.settings.auto_update_schema {
                             self.settings_window.request_update_schema = true;
                         }
                     }
                     self.schema_check_rx = None;
                 },
                 Ok(Err(e)) => {
                     self.settings_window.schema_update_status = crate::ui::settings_window::SchemaUpdateStatus::Error(e);
                     self.schema_check_rx = None;
                 },
                 Err(std::sync::mpsc::TryRecvError::Empty) => {},
                 Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                     self.schema_check_rx = None;
                 }
             }
        }

        if (self.content_view.dat_viewer.request_update_schema || self.settings_window.request_update_schema) && self.schema_update_rx.is_none() {
            self.start_schema_update();
        }

        if self.selected_file.is_some() && self.selected_file != selected_before {
            self.patch_page.close();
            self.search_page.close();
            self.levels_page.close();
        }

        handle_resize_zones(ctx);
        
        if self.show_about {
            use crate::ui::components::{modal, modal_section};
            let close = modal::show(ctx, "about", "About", 380.0, |ui| {
                modal::body(ui, |ui| {
                    let muted = ui.visuals().weak_text_color();
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add(egui::Image::new(egui::include_image!("../../assets/icon-48x48.png")).fit_to_exact_size(egui::vec2(40.0, 40.0)));
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(egui::RichText::new("GGPK Explorer").size(16.0).strong());
                            ui.label(egui::RichText::new(format!("Version {} · by Judd", env!("CARGO_PKG_VERSION"))).size(12.0).color(muted));
                        });
                    });

                    modal_section(ui, "UPDATES");
                    if self.update_state.pending {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(egui::RichText::new("Checking...").size(12.5).color(egui::Color32::from_rgb(161, 161, 170)));
                        });
                    } else if let Some(ver) = self.update_state.latest_version.clone() {
                        use crate::update::Install;
                        ui.label(egui::RichText::new(format!("New version: {}", ver)).size(12.5).color(egui::Color32::from_rgb(74, 222, 128)));
                        let url = self.update_state.release_url.clone();
                        let open_page = |ui: &mut egui::Ui, label: &str| {
                            if let Some(url) = &url {
                                if ui.button(label).clicked() {
                                    let _ = open::that(url);
                                }
                            }
                        };
                        match self.update_state.install().clone() {
                            Install::Unavailable => open_page(ui, "Download Update"),
                            Install::Available => {
                                ui.horizontal(|ui| {
                                    if ui.button("Install Update").clicked() {
                                        self.update_state.start_install();
                                    }
                                    open_page(ui, "Release Notes");
                                });
                            }
                            Install::Downloading(percent) => {
                                ui.add(egui::ProgressBar::new(percent as f32 / 100.0).desired_width(220.0).text(format!("Downloading {}%", percent)));
                            }
                            Install::Ready => {
                                if ui.button("Restart to Update").clicked() && self.update_state.apply_on_exit() {
                                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                }
                            }
                            Install::Failed(err) => {
                                ui.label(egui::RichText::new(err).size(12.5).color(egui::Color32::from_rgb(239, 68, 68)));
                                ui.horizontal(|ui| {
                                    if ui.button("Try Again").clicked() {
                                        self.update_state.start_install();
                                    }
                                    open_page(ui, "Download from GitHub");
                                });
                            }
                        }
                    } else if let Some(err) = &self.update_state.error_msg {
                        ui.label(egui::RichText::new(format!("Error: {}", err)).size(12.5).color(egui::Color32::from_rgb(239, 68, 68)));
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Up to date").size(12.5).color(egui::Color32::from_rgb(113, 113, 122)));
                            if ui.small_button("Check again").clicked() {
                                self.update_state = crate::update::UpdateState::new();
                            }
                        });
                    }

                    modal_section(ui, "LINKS");
                    ui.horizontal(|ui| {
                        ui.hyperlink_to("GitHub", "https://github.com/juddisjudd/ggpk-explorer");
                        ui.label(egui::RichText::new("·").color(muted));
                        ui.hyperlink_to("Ko-fi", "https://ko-fi.com/ohitsjudd");
                    });

                    modal_section(ui, "BUILT ON");
                    ui.horizontal(|ui| {
                        let credits = [("ooz", "https://github.com/zao/ooz"), ("dat-schema", "https://github.com/poe-tool-dev/dat-schema"), ("poe-dat-viewer", "https://github.com/SnosMe/poe-dat-viewer"), ("LibGGPK3", "https://github.com/aianlinb/LibGGPK3")];
                        for (index, (name, url)) in credits.into_iter().enumerate() {
                            if index > 0 {
                                ui.label(egui::RichText::new("·").color(muted));
                            }
                            ui.hyperlink_to(name, url);
                        }
                    });
                    ui.add_space(6.0);
                });
            });
            if close {
                self.show_about = false;
            }
        }
    }
}

