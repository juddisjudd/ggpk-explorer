//! The settings page. It fills the window in place of the file tree and the
//! viewer, with its sections down the side, and saves each change as it is made.

use crate::settings::{AppSettings, Game};
use crate::ui::components::{card, modal};
use crate::update::{Install, UpdateState};
use eframe::egui;
use std::sync::mpsc::{channel, Receiver};
use std::thread;

#[derive(PartialEq)]
pub enum SchemaUpdateStatus {
    Checking,
    UpToDate,
    UpdateAvailable,
    Error(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Games,
    Appearance,
    Schema,
    Storage,
    About,
}

impl Section {
    const ALL: [Section; 5] = [Section::Games, Section::Appearance, Section::Schema, Section::Storage, Section::About];

    fn label(self) -> &'static str {
        match self {
            Section::Games => "Games",
            Section::Appearance => "Appearance",
            Section::Schema => "Schema",
            Section::Storage => "Storage",
            Section::About => "About",
        }
    }
}

const GAMES: [Game; 2] = [Game::Poe2, Game::Poe1];
const NAV_WIDTH: f32 = 170.0;
const CONTENT_WIDTH: f32 = 680.0;

pub struct SettingsWindow {
    open: bool,
    section: Section,
    fetch_rx: Option<Receiver<Result<String, String>>>,
    fetching: Option<Game>,
    fetch_status_msg: Option<(Game, String)>,
    pub request_update_schema: bool,
    pub schema_status_msg: Option<String>,
    pub schema_update_status: SchemaUpdateStatus,
    /// Cache size per game, indexed by `Game::is_poe2()`, once it is measured.
    cache_sizes: [Option<u64>; 2],
    cache_rx: Option<Receiver<(bool, u64)>>,
    cache_status_msg: Option<String>,
    /// The game the user just picked, for the app to open that install.
    pub requested_game: Option<Game>,
}

impl Default for SettingsWindow {
    fn default() -> Self {
        Self {
            open: false,
            section: Section::Games,
            fetch_rx: None,
            fetching: None,
            fetch_status_msg: None,
            request_update_schema: false,
            schema_status_msg: None,
            schema_update_status: SchemaUpdateStatus::Checking,
            cache_sizes: [None, None],
            cache_rx: None,
            cache_status_msg: None,
            requested_game: None,
        }
    }
}

impl SettingsWindow {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    /// Opens on the section where each game's install path is set.
    pub fn open_games(&mut self) {
        self.section = Section::Games;
        self.open();
    }

    /// Opens on the version and its updates.
    pub fn open_about(&mut self) {
        self.section = Section::About;
        self.open();
    }

    pub fn open(&mut self) {
        self.open = true;
        self.cache_status_msg = None;
        self.measure_caches();
    }

    /// Sizes both games' caches off the UI thread; each answer arrives on its own.
    fn measure_caches(&mut self) {
        self.cache_sizes = [None, None];
        let (tx, rx) = channel();
        self.cache_rx = Some(rx);
        thread::spawn(move || {
            for game in GAMES {
                let _ = tx.send((game.is_poe2(), AppSettings::get_cache_size(game)));
            }
        });
    }

    fn poll(&mut self, settings: &mut AppSettings) {
        if let (Some(game), Some(rx)) = (self.fetching, &self.fetch_rx) {
            let outcome = match rx.try_recv() {
                Ok(Ok(version)) => {
                    settings.set_patch_version(game, version);
                    Some("Updated".to_string())
                }
                Ok(Err(e)) => Some(format!("Error: {}", e)),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some("Thread died".to_string()),
            };
            if let Some(message) = outcome {
                self.fetch_status_msg = Some((game, message));
                self.fetching = None;
                self.fetch_rx = None;
            }
        }
        if let Some(rx) = &self.cache_rx {
            while let Ok((is_poe2, size)) = rx.try_recv() {
                self.cache_sizes[usize::from(is_poe2)] = Some(size);
            }
        }
    }

    /// Draws the page. `loaded` is the game the open install belongs to, so the
    /// cards can say which one the app is actually reading.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut AppSettings,
        schema_date: Option<&str>,
        loaded: Option<Game>,
        update: &mut UpdateState,
    ) {
        let mut leave = modal::page_escape(ui.ctx());
        let before = serde_json::to_string(settings).ok();
        self.poll(settings);

        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(NAV_WIDTH);
                ui.add_space(6.0);
                ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.spacing_mut().button_padding = egui::vec2(10.0, 6.0);
                    for section in Section::ALL {
                        let text = egui::RichText::new(section.label()).size(13.0);
                        if ui.selectable_label(self.section == section, text).clicked() {
                            self.section = section;
                        }
                    }
                });
            });
            ui.separator();
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.heading(self.section.label());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        leave |= modal::page_close(ui);
                    });
                });
                ui.add_space(6.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.set_max_width(CONTENT_WIDTH);
                    ui.spacing_mut().item_spacing.y = 6.0;
                    match self.section {
                        Section::Games => self.games(ui, settings, loaded),
                        Section::Appearance => Self::appearance(ui, settings),
                        Section::Schema => self.schema(ui, settings, schema_date),
                        Section::Storage => self.storage(ui),
                        Section::About => Self::about(ui, update),
                    }
                });
            });
        });

        if serde_json::to_string(settings).ok() != before {
            settings.save();
        }
        if leave {
            self.open = false;
        }
    }

    fn games(&mut self, ui: &mut egui::Ui, settings: &mut AppSettings, loaded: Option<Game>) {
        ui.checkbox(&mut settings.auto_detect_patch_version, "Check for a new patch when the app starts")
            .on_hover_text("Asks the game's own patch server, the way the game client does");
        for game in GAMES {
            ui.add_space(4.0);
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(game.label()).size(14.0).strong());
                    if loaded == Some(game) {
                        ui.label(egui::RichText::new("Loaded").size(11.5).color(accent(ui)));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let has_install =
                            settings.ggpk_path_for(game).is_some() || settings.steam_path_for(game).is_some();
                        let label = if loaded == Some(game) { "Reopen" } else { "Open" };
                        if ui.add_enabled(has_install, egui::Button::new(label)).clicked() {
                            settings.game = game;
                            self.requested_game = Some(game);
                        }
                    });
                });

                let mut ggpk = settings.ggpk_path_for(game).cloned().unwrap_or_default();
                ui.horizontal(|ui| {
                    field_label(ui, "GGPK");
                    if ui.text_edit_singleline(&mut ggpk).changed() {
                        settings.set_ggpk_path(game, (!ggpk.is_empty()).then_some(ggpk.clone()));
                    }
                    if ui.button("Browse").clicked() {
                        if let Some(p) = rfd::FileDialog::new().add_filter("GGPK", &["ggpk"]).pick_file() {
                            settings.set_ggpk_path(game, Some(p.to_string_lossy().to_string()));
                            settings.set_steam_path(game, None);
                            settings.game = game;
                            self.requested_game = Some(game);
                        }
                    }
                });

                let mut steam = settings.steam_path_for(game).cloned().unwrap_or_default();
                ui.horizontal(|ui| {
                    field_label(ui, "Steam");
                    if ui.text_edit_singleline(&mut steam).changed() {
                        settings.set_steam_path(game, (!steam.is_empty()).then_some(steam.clone()));
                    }
                    if ui.button("Browse").clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_folder() {
                            settings.set_steam_path(game, Some(p.to_string_lossy().to_string()));
                            settings.set_ggpk_path(game, None);
                            settings.game = game;
                            self.requested_game = Some(game);
                        }
                    }
                });

                ui.horizontal(|ui| {
                    field_label(ui, "Patch");
                    let mut version = settings.patch_version(game).to_string();
                    if ui.text_edit_singleline(&mut version).on_hover_text("Set from the install's client log when it opens").changed() {
                        settings.set_patch_version(game, version);
                    }
                    if self.fetching == Some(game) {
                        ui.spinner();
                    } else if ui.add_enabled(self.fetching.is_none(), egui::Button::new("Auto detect")).on_hover_text("Ask the game's patch server which patch is live").clicked() {
                        self.fetching = Some(game);
                        self.fetch_status_msg = Some((game, "Fetching...".to_string()));
                        let (tx, rx) = channel();
                        self.fetch_rx = Some(rx);
                        let logged = settings.patch_protocol(game);
                        thread::spawn(move || {
                            let _ = tx.send(crate::patch_server::live(game, logged).map(|patch| patch.version));
                        });
                    }
                    if let Some((asked, msg)) = &self.fetch_status_msg {
                        if *asked == game {
                            note(ui, msg);
                        }
                    }
                });
            });
        }
    }

    fn appearance(ui: &mut egui::Ui, settings: &mut AppSettings) {
        ui.horizontal(|ui| {
            field_label(ui, "Theme");
            for (value, label) in [("system", "System"), ("dark", "Dark"), ("light", "Light")] {
                ui.selectable_value(&mut settings.theme, value.to_string(), label);
            }
        });

        group(ui, "File tree");
        ui.checkbox(&mut settings.hide_shader_cache, "Hide shader cache files").on_hover_text(
            "shadercache*/ holds ~2.8 million compiled shader blobs (two thirds of the index). Hiding them cuts memory and search time.",
        );
        note(ui, "Applies the next time a game is opened.");
    }

    fn schema(&mut self, ui: &mut egui::Ui, settings: &mut AppSettings, schema_date: Option<&str>) {
        ui.horizontal(|ui| {
            field_label(ui, "File");
            let mut path = settings.schema_local_path.clone().unwrap_or_default();
            if ui.text_edit_singleline(&mut path).changed() {
                settings.schema_local_path = if path.is_empty() { None } else { Some(path) };
            }
            if ui.button("Browse").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file() {
                    settings.schema_local_path = Some(p.to_string_lossy().to_string());
                }
            }
        });
        if let Some(date) = schema_date {
            note(ui, &format!("Last updated: {}", date));
        }
        ui.checkbox(&mut settings.auto_update_schema, "Update the schema when a newer release is out");
        ui.horizontal(|ui| {
            if ui.button("Update now").clicked() {
                self.schema_status_msg = Some("Updating...".to_string());
                self.request_update_schema = true;
            }
            if let Some(msg) = &self.schema_status_msg {
                note(ui, msg);
            }
            match &self.schema_update_status {
                SchemaUpdateStatus::Checking => {
                    ui.spinner();
                }
                SchemaUpdateStatus::UpToDate => {
                    ui.label(egui::RichText::new("Up to date").size(11.5).color(accent(ui)));
                }
                SchemaUpdateStatus::UpdateAvailable => {
                    ui.label(egui::RichText::new("Update available").size(11.5).color(caution(ui)));
                }
                SchemaUpdateStatus::Error(e) => {
                    ui.label(egui::RichText::new(format!("Check failed: {}", e)).size(11.5).color(danger()));
                }
            }
        });
    }

    fn storage(&mut self, ui: &mut egui::Ui) {
        note(ui, "The bundle index, the file tree and CDN downloads, kept for each game.");
        for game in GAMES {
            ui.horizontal(|ui| {
                field_label(ui, game.label());
                note(ui, &size_text(self.cache_sizes[usize::from(game.is_poe2())]));
                if ui.small_button("Clear").clicked() {
                    match AppSettings::clear_cache(game) {
                        Ok(_) => {
                            self.cache_sizes[usize::from(game.is_poe2())] = Some(0);
                            self.cache_status_msg = Some(format!("{} cache cleared", game.label()));
                        }
                        Err(e) => self.cache_status_msg = Some(format!("Error: {}", e)),
                    }
                }
            });
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Clear both").clicked() {
                match AppSettings::clear_cache(Game::Poe2).and(AppSettings::clear_cache(Game::Poe1)) {
                    Ok(_) => {
                        self.cache_sizes = [Some(0), Some(0)];
                        self.cache_status_msg = Some("Cache cleared".to_string());
                    }
                    Err(e) => self.cache_status_msg = Some(format!("Error: {}", e)),
                }
            }
            if ui.button("Measure again").clicked() {
                self.measure_caches();
            }
            if let Some(msg) = &self.cache_status_msg {
                note(ui, msg);
            }
        });
    }

    fn about(ui: &mut egui::Ui, update: &mut UpdateState) {
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(egui::include_image!("../../assets/icon-48x48.png")).fit_to_exact_size(egui::vec2(40.0, 40.0)));
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(egui::RichText::new("GGPK Explorer").size(16.0).strong());
                note(ui, &format!("Version {}, by Judd", env!("CARGO_PKG_VERSION")));
            });
        });

        group(ui, "Updates");
        if update.pending {
            ui.horizontal(|ui| {
                ui.spinner();
                note(ui, "Checking...");
            });
        } else if let Some(version) = update.latest_version.clone() {
            ui.label(egui::RichText::new(format!("New version: {}", version)).size(12.5).color(accent(ui)));
            let url = update.release_url.clone();
            let open_page = |ui: &mut egui::Ui, label: &str| {
                if let Some(url) = &url {
                    if ui.button(label).clicked() {
                        let _ = open::that(url);
                    }
                }
            };
            match update.install().clone() {
                Install::Unavailable => open_page(ui, "Download update"),
                Install::Available => {
                    ui.horizontal(|ui| {
                        if ui.button("Install update").clicked() {
                            update.start_install();
                        }
                        open_page(ui, "Release notes");
                    });
                }
                Install::Downloading(percent) => {
                    ui.add(egui::ProgressBar::new(percent as f32 / 100.0).desired_width(220.0).text(format!("Downloading {}%", percent)));
                }
                Install::Ready => {
                    if ui.button("Restart to update").clicked() && update.apply_on_exit() {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                Install::Failed(err) => {
                    ui.label(egui::RichText::new(err).size(12.5).color(danger()));
                    ui.horizontal(|ui| {
                        if ui.button("Try again").clicked() {
                            update.start_install();
                        }
                        open_page(ui, "Download from GitHub");
                    });
                }
            }
        } else if let Some(err) = update.error_msg.clone() {
            ui.label(egui::RichText::new(format!("Could not check for updates: {}", err)).size(12.5).color(danger()));
            if ui.small_button("Check again").clicked() {
                *update = UpdateState::new();
            }
        } else {
            ui.horizontal(|ui| {
                note(ui, "Up to date");
                if ui.small_button("Check again").clicked() {
                    *update = UpdateState::new();
                }
            });
        }

        group(ui, "Links");
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            ui.hyperlink_to("GitHub", "https://github.com/juddisjudd/ggpk-explorer");
            ui.hyperlink_to("Ko-fi", "https://ko-fi.com/ohitsjudd");
        });

        group(ui, "Built on");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let credits = [("ooz", "https://github.com/zao/ooz"), ("dat-schema", "https://github.com/poe-tool-dev/dat-schema"), ("poe-dat-viewer", "https://github.com/SnosMe/poe-dat-viewer"), ("LibGGPK3", "https://github.com/aianlinb/LibGGPK3")];
            for (name, url) in credits {
                ui.hyperlink_to(name, url);
            }
        });
    }
}

/// A heading inside a section, for the few sections that hold more than one kind of setting.
fn group(ui: &mut egui::Ui, text: &str) {
    ui.add_space(10.0);
    ui.label(egui::RichText::new(text).size(13.0).strong());
}

/// The name in front of a row's field, a fixed width so the fields line up.
fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.allocate_ui_with_layout(egui::vec2(56.0, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_width(56.0);
        ui.label(egui::RichText::new(text).size(12.5));
    });
}

fn accent(ui: &egui::Ui) -> egui::Color32 {
    match ui.visuals().dark_mode {
        true => egui::Color32::from_rgb(74, 222, 128),
        false => egui::Color32::from_rgb(22, 163, 74),
    }
}

fn caution(ui: &egui::Ui) -> egui::Color32 {
    match ui.visuals().dark_mode {
        true => egui::Color32::from_rgb(250, 204, 21),
        false => egui::Color32::from_rgb(217, 119, 6),
    }
}

fn danger() -> egui::Color32 {
    egui::Color32::from_rgb(239, 68, 68)
}

fn note(ui: &mut egui::Ui, text: &str) {
    let color = if ui.visuals().dark_mode {
        egui::Color32::from_rgb(113, 113, 122)
    } else {
        egui::Color32::from_rgb(80, 80, 90)
    };
    ui.label(egui::RichText::new(text).size(11.5).color(color));
}

fn size_text(size: Option<u64>) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    match size {
        None => "measuring…".to_string(),
        Some(size) if size > GB => format!("{:.2} GB", size as f64 / GB as f64),
        Some(size) if size > MB => format!("{:.2} MB", size as f64 / MB as f64),
        Some(size) => format!("{} bytes", size),
    }
}
