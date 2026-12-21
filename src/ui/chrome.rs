use crate::settings::Game;
use eframe::egui;

/// What the title bar's game menu shows.
pub struct GameSwitch {
    /// The game being read, or the one being opened.
    pub game: Game,
    pub loaded: bool,
    pub busy: bool,
    /// Whether an install is saved for PoE 1 and for PoE 2, in that order.
    pub saved: [bool; 2],
}

pub struct ChromeActions {
    pub switch_game: Option<Game>,
    pub open_install_paths: bool,
    pub open_ggpk: bool,
    pub open_steam: bool,
    pub open_settings: bool,
    pub open_home: bool,
    pub open_search: bool,
    pub open_levels: bool,
    pub open_hideouts: bool,
    pub open_patch: bool,
    pub open_diff: bool,
    pub export_data: bool,
    pub export_pob: bool,
    pub export_tree: bool,
    pub export_atlas: bool,
    pub export_tables: bool,
    pub open_command_palette: bool,
}

impl ChromeActions {
    fn new() -> Self {
        Self {
            switch_game: None,
            open_install_paths: false,
            open_ggpk: false,
            open_steam: false,
            open_settings: false,
            open_home: false,
            open_search: false,
            open_levels: false,
            open_hideouts: false,
            open_patch: false,
            open_diff: false,
            export_data: false,
            export_pob: false,
            export_tree: false,
            export_atlas: false,
            export_tables: false,
            open_command_palette: false,
        }
    }
}

#[derive(Debug, PartialEq)]
enum GamePick {
    Game(Game),
    InstallPaths,
}

fn full_name(game: Game) -> &'static str {
    match game {
        Game::Poe1 => "Path of Exile 1",
        Game::Poe2 => "Path of Exile 2",
    }
}

pub struct AppChrome;

impl AppChrome {
    fn nav_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
        let font_id = egui::FontId::proportional(13.0);
        let text_width = ui
            .fonts(|fonts| {
                fonts
                    .layout_no_wrap(label.to_string(), font_id.clone(), egui::Color32::WHITE)
                    .size()
                    .x
            })
            .max(1.0);
        let button_h = 24.0;
        let button_w = text_width + 16.0;
        let next_rect = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(button_w, button_h));
        let is_hovered = ui
            .ctx()
            .pointer_latest_pos()
            .map(|p| next_rect.contains(p))
            .unwrap_or(false);

        let dark_mode = ui.visuals().dark_mode;
        let fill = if is_hovered {
            if dark_mode {
                egui::Color32::from_rgb(23, 23, 23)
            } else {
                egui::Color32::from_rgb(230, 230, 235)
            }
        } else {
            egui::Color32::TRANSPARENT
        };
        let text_color = if is_hovered {
            if dark_mode {
                egui::Color32::from_rgb(228, 228, 231)
            } else {
                egui::Color32::from_rgb(24, 24, 28)
            }
        } else {
            if dark_mode {
                egui::Color32::from_rgb(161, 161, 170)
            } else {
                egui::Color32::from_rgb(70, 70, 80)
            }
        };

        ui.add(
            egui::Button::new(egui::RichText::new(label).size(13.0).color(text_color))
                .fill(fill)
                .stroke(egui::Stroke::NONE)
                .rounding(egui::Rounding::same(4.0))
                .min_size(egui::vec2(button_w, button_h)),
        )
    }

    /// The game being read, as a menu that holds the other game and the install paths.
    fn game_menu(ui: &mut egui::Ui, games: &GameSwitch) -> Option<GamePick> {
        let dark_mode = ui.visuals().dark_mode;
        let shade = |dark: u8, light: u8| egui::Color32::from_gray(if dark_mode { dark } else { light });
        let label = if games.loaded { games.game.label() } else { "Choose game" };
        let ink = match (games.busy, games.loaded) {
            (true, _) => shade(120, 140),
            (false, true) => shade(244, 20),
            (false, false) => shade(161, 75),
        };
        let galley = ui.painter().layout_no_wrap(label.to_string(), egui::FontId::proportional(12.5), ink);
        let size = egui::vec2(galley.size().x + 30.0, 24.0);
        let sense = if games.busy { egui::Sense::hover() } else { egui::Sense::click() };
        let (rect, response) = ui.allocate_exact_size(size, sense);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, !games.busy, label));
        let popup = ui.make_persistent_id("game_menu");
        let open = ui.memory(|m| m.is_popup_open(popup));
        let fill = if open || response.hovered() { shade(46, 218) } else { shade(32, 228) };
        ui.painter().rect_filled(rect, 4.0, fill);
        ui.painter().galley(egui::pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0), galley, ink);
        let tip = egui::pos2(rect.right() - 11.0, rect.center().y + 2.0);
        let chevron = egui::Stroke::new(1.3_f32, shade(150, 90));
        ui.painter().line_segment([tip + egui::vec2(-3.5, -3.5), tip], chevron);
        ui.painter().line_segment([tip, tip + egui::vec2(3.5, -3.5)], chevron);
        let response = response.on_hover_text(if games.busy { "Opening a game" } else { "Switch game" });
        if response.clicked() {
            ui.memory_mut(|m| m.toggle_popup(popup));
        }

        let mut pick = None;
        egui::popup_below_widget(ui, popup, &response, egui::PopupCloseBehavior::CloseOnClick, |ui| {
            ui.set_min_width(210.0);
            ui.spacing_mut().item_spacing.y = 1.0;
            for game in [Game::Poe2, Game::Poe1] {
                let current = games.loaded && games.game == game;
                let saved = games.saved[usize::from(game.is_poe2())];
                if Self::menu_row(ui, full_name(game), current, (!saved).then_some("Set up")).clicked() && !current {
                    pick = Some(GamePick::Game(game));
                }
            }
            ui.separator();
            if Self::menu_row(ui, "Install paths", false, None).clicked() {
                pick = Some(GamePick::InstallPaths);
            }
        });
        if pick.is_some() {
            ui.memory_mut(|m| m.close_popup());
        }
        pick
    }

    fn menu_row(ui: &mut egui::Ui, label: &str, checked: bool, note: Option<&str>) -> egui::Response {
        let dark_mode = ui.visuals().dark_mode;
        let shade = |dark: u8, light: u8| egui::Color32::from_gray(if dark_mode { dark } else { light });
        let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 26.0), egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, checked, label));
        if response.hovered() {
            ui.painter().rect_filled(rect, 4.0, shade(39, 230));
        }
        let ink = shade(236, 24);
        if checked {
            let c = egui::pos2(rect.left() + 12.0, rect.center().y);
            let tick = egui::Stroke::new(1.5_f32, ink);
            ui.painter().line_segment([c + egui::vec2(-3.5, 0.0), c + egui::vec2(-1.0, 3.0)], tick);
            ui.painter().line_segment([c + egui::vec2(-1.0, 3.0), c + egui::vec2(4.0, -3.5)], tick);
        }
        let font = egui::FontId::proportional(12.5);
        ui.painter().text(egui::pos2(rect.left() + 26.0, rect.center().y), egui::Align2::LEFT_CENTER, label, font.clone(), ink);
        if let Some(note) = note {
            ui.painter().text(egui::pos2(rect.right() - 8.0, rect.center().y), egui::Align2::RIGHT_CENTER, note, egui::FontId::proportional(11.5), shade(130, 110));
        }
        response
    }

    fn nav_button_menu(ui: &mut egui::Ui, label: &str, add_contents: impl FnOnce(&mut egui::Ui)) {
        let prev_inactive = ui.visuals().widgets.inactive.clone();
        let prev_hovered = ui.visuals().widgets.hovered.clone();
        let prev_active = ui.visuals().widgets.active.clone();
        let prev_open = ui.visuals().widgets.open.clone();

        // Must zero BOTH bg_fill and weak_bg_fill — egui 0.29 Button uses weak_bg_fill
        // for its background rect, not bg_fill.
        let dark_mode = ui.visuals().dark_mode;
        let inactive_text = if dark_mode {
            egui::Color32::from_rgb(161, 161, 170)
        } else {
            egui::Color32::from_rgb(70, 70, 80)
        };
        let hover_bg = if dark_mode {
            egui::Color32::from_rgb(39, 39, 42)
        } else {
            egui::Color32::from_rgb(230, 230, 235)
        };
        let active_text = if dark_mode {
            egui::Color32::from_rgb(228, 228, 231)
        } else {
            egui::Color32::from_rgb(24, 24, 28)
        };

        ui.visuals_mut().widgets.inactive.bg_fill = egui::Color32::TRANSPARENT;
        ui.visuals_mut().widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
        ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::NONE;
        ui.visuals_mut().widgets.inactive.fg_stroke.color = inactive_text;

        ui.visuals_mut().widgets.hovered.bg_fill = hover_bg;
        ui.visuals_mut().widgets.hovered.weak_bg_fill = hover_bg;
        ui.visuals_mut().widgets.hovered.bg_stroke = egui::Stroke::NONE;
        ui.visuals_mut().widgets.hovered.fg_stroke.color = active_text;

        ui.visuals_mut().widgets.active.bg_fill = hover_bg;
        ui.visuals_mut().widgets.active.weak_bg_fill = hover_bg;
        ui.visuals_mut().widgets.active.bg_stroke = egui::Stroke::NONE;
        ui.visuals_mut().widgets.active.fg_stroke.color = active_text;

        ui.visuals_mut().widgets.open.bg_fill = hover_bg;
        ui.visuals_mut().widgets.open.weak_bg_fill = hover_bg;
        ui.visuals_mut().widgets.open.bg_stroke = egui::Stroke::NONE;
        ui.visuals_mut().widgets.open.fg_stroke.color = active_text;

        egui::menu::menu_button(ui, egui::RichText::new(label).size(13.0), add_contents);

        ui.visuals_mut().widgets.inactive = prev_inactive;
        ui.visuals_mut().widgets.hovered = prev_hovered;
        ui.visuals_mut().widgets.active = prev_active;
        ui.visuals_mut().widgets.open = prev_open;
    }

    fn win_button_close(ui: &mut egui::Ui) -> egui::Response {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(46.0, 36.0), egui::Sense::click());
        let color = if response.hovered() {
            egui::Color32::from_rgb(239, 68, 68)
        } else {
            egui::Color32::from_rgb(113, 113, 122)
        };
        let c = rect.center();
        let h = 5.0_f32;
        let stroke = egui::Stroke::new(1.5_f32, color);
        ui.painter().line_segment([egui::pos2(c.x - h, c.y - h), egui::pos2(c.x + h, c.y + h)], stroke);
        ui.painter().line_segment([egui::pos2(c.x + h, c.y - h), egui::pos2(c.x - h, c.y + h)], stroke);
        response
    }

    fn win_button_maximize(ui: &mut egui::Ui) -> egui::Response {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(46.0, 36.0), egui::Sense::click());
        let color = if response.hovered() {
            egui::Color32::from_rgb(74, 222, 128)
        } else {
            egui::Color32::from_rgb(113, 113, 122)
        };
        let icon_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(10.0, 10.0));
        ui.painter().rect_stroke(icon_rect, egui::Rounding::ZERO, egui::Stroke::new(1.5_f32, color));
        response
    }

    fn win_button_minimize(ui: &mut egui::Ui) -> egui::Response {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(46.0, 36.0), egui::Sense::click());
        let color = if response.hovered() {
            egui::Color32::from_rgb(250, 204, 21)
        } else {
            egui::Color32::from_rgb(113, 113, 122)
        };
        let c = rect.center();
        ui.painter().line_segment(
            [egui::pos2(c.x - 5.0, c.y), egui::pos2(c.x + 5.0, c.y)],
            egui::Stroke::new(1.5_f32, color),
        );
        response
    }

    fn show_location_breadcrumbs(ui: &mut egui::Ui, location: &str) {
        let parts: Vec<&str> = location.split('/').filter(|segment| !segment.is_empty()).collect();
        let dark_mode = ui.visuals().dark_mode;
        let root_color = if dark_mode {
            egui::Color32::from_rgb(228, 228, 231)
        } else {
            egui::Color32::from_rgb(24, 24, 28)
        };
        let separator_color = if dark_mode {
            egui::Color32::from_rgb(113, 113, 122)
        } else {
            egui::Color32::from_rgb(120, 120, 130)
        };
        let inactive_part = if dark_mode {
            egui::Color32::from_rgb(161, 161, 170)
        } else {
            egui::Color32::from_rgb(80, 80, 90)
        };
        let active_part = if dark_mode {
            egui::Color32::from_rgb(228, 228, 231)
        } else {
            egui::Color32::from_rgb(24, 24, 28)
        };

        if parts.len() <= 1 {
            ui.label(
                egui::RichText::new(location)
                    .size(11.5)
                    .monospace()
                    .color(root_color),
            );
            return;
        }

        for (idx, part) in parts.iter().enumerate() {
            if idx > 0 {
                ui.label(
                    egui::RichText::new("/")
                        .size(11.0)
                        .monospace()
                        .color(separator_color),
                );
            }
            let is_current = idx + 1 == parts.len();
            ui.label(
                egui::RichText::new(*part)
                    .size(11.5)
                    .monospace()
                    .color(if is_current {
                        active_part
                    } else {
                        inactive_part
                    }),
            );
        }
    }

    pub fn show(
        ctx: &egui::Context,
        location: &str,
        location_meta: Option<(&str, Option<&str>)>,
        _status_msg: &str,
        _has_reader: bool,
        _is_loading: bool,
        games: &GameSwitch,
    ) -> ChromeActions {
        let mut actions = ChromeActions::new();

        egui::TopBottomPanel::top("app_chrome")
            .resizable(false)
            .frame(egui::Frame {
                inner_margin: egui::Margin::same(0.0),
                fill: ctx.style().visuals.panel_fill,
                stroke: egui::Stroke::NONE,
                ..Default::default()
            })
            .show(ctx, |ui| {
                // ── Titlebar row ─────────────────────────────────
                let titlebar_height = 36.0;
                let available_w = ui.available_width();
                let titlebar_rect = egui::Rect::from_min_size(
                    ui.cursor().min,
                    egui::vec2(available_w, titlebar_height),
                );

                // Register drag sense first; buttons painted after take input priority
                let drag_resp = ui.interact(
                    titlebar_rect,
                    egui::Id::new("titlebar_drag"),
                    egui::Sense::click_and_drag(),
                );
                if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if drag_resp.double_clicked() {
                    let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                }

                // Render titlebar content on top.
                // allocate_ui_with_layout gives the child UI an explicit (avail_w × 36)
                // rect so Align::Center has a real height to work with.
                ui.allocate_ui_with_layout(
                    egui::vec2(available_w, titlebar_height),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add_space(12.0);
                        ui.add(
                            egui::Image::new(egui::include_image!("../../assets/icon-16x16.png"))
                                .fit_to_exact_size(egui::vec2(16.0, 16.0)),
                        );
                        ui.add_space(6.0);
                        let title_color = if ui.visuals().dark_mode {
                            egui::Color32::from_rgb(161, 161, 170)
                        } else {
                            egui::Color32::from_rgb(70, 70, 80)
                        };
                        ui.label(
                            egui::RichText::new("GGPK Explorer")
                                .size(12.5)
                                .color(title_color),
                        );

                        ui.add_space(10.0);
                        match Self::game_menu(ui, games) {
                            Some(GamePick::Game(game)) => actions.switch_game = Some(game),
                            Some(GamePick::InstallPaths) => actions.open_install_paths = true,
                            None => {}
                        }
                        ui.add_space(6.0);

                        let mut open_ggpk = false;
                        let mut open_steam = false;
                        let mut export_data = false;
                        let mut export_pob = false;
                        let mut export_tree = false;
                        let mut export_atlas = false;
                        let mut export_tables = false;
                        Self::nav_button_menu(ui, "File", |ui| {
                            if ui.button("Open GGPK...").clicked() {
                                open_ggpk = true;
                                ui.close_menu();
                            }
                            if ui.button("Open Steam Folder...").clicked() {
                                open_steam = true;
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui
                                .button("Export Game Data...")
                                .on_hover_text(
                                    "Write the semantic JSON dumps: mods, skills, base items, stat translations",
                                )
                                .clicked()
                            {
                                export_data = true;
                                ui.close_menu();
                            }
                            if ui
                                .button("Export PoB Data...")
                                .on_hover_text(
                                    "Write Path of Building's data files (bases, skills, gems, mods, minions, stat descriptions) as pob-data JSON",
                                )
                                .clicked()
                            {
                                export_pob = true;
                                ui.close_menu();
                            }
                            if ui
                                .button("Export PoB Tree...")
                                .on_hover_text("Write Path of Building's passive tree folders (src/TreeData) for the open patch")
                                .clicked()
                            {
                                export_tree = true;
                                ui.close_menu();
                            }
                            if ui
                                .button("Export Atlas Tree...")
                                .on_hover_text("Write the atlas skill tree in GGG's official atlastree-export layout (data.json, league.json, ruthless variants, and sprite sheets)")
                                .clicked()
                            {
                                export_atlas = true;
                                ui.close_menu();
                            }
                            if ui
                                .button("Export DAT Tables...")
                                .on_hover_text("Write every DAT table whole, as JSON and/or CSV, with foreign keys named by their target row's key")
                                .clicked()
                            {
                                export_tables = true;
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.button("Exit").clicked() {
                                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                                ui.close_menu();
                            }
                        });
                        if open_ggpk {
                            actions.open_ggpk = true;
                        }
                        if open_steam {
                            actions.open_steam = true;
                        }
                        if export_data {
                            actions.export_data = true;
                        }
                        if export_pob {
                            actions.export_pob = true;
                        }
                        if export_tree {
                            actions.export_tree = true;
                        }
                        if export_atlas {
                            actions.export_atlas = true;
                        }
                        if export_tables {
                            actions.export_tables = true;
                        }

                        if Self::nav_button(ui, "Home").clicked() {
                            actions.open_home = true;
                        }

                        if Self::nav_button(ui, "Search").on_hover_text("Find text inside the game's files (Ctrl+Shift+F)").clicked() {
                            actions.open_search = true;
                        }

                        if Self::nav_button(ui, "Levels").on_hover_text("Towns, act areas, and maps, drawn in 3D where they can be").clicked() {
                            actions.open_levels = true;
                        }

                        if Self::nav_button(ui, "Hideouts").on_hover_text("Browse, import, edit, and export hideouts in 3D").clicked() {
                            actions.open_hideouts = true;
                        }

                        if Self::nav_button(ui, "Patch").clicked() {
                            actions.open_patch = true;
                        }

                        if Self::nav_button(ui, "Diff").clicked() {
                            actions.open_diff = true;
                        }

                        if Self::nav_button(ui, "Settings").clicked() {
                            actions.open_settings = true;
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if Self::win_button_close(ui).clicked() {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                            let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                            if Self::win_button_maximize(ui).clicked() {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                            }
                            if Self::win_button_minimize(ui).clicked() {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                            }
                        });
                    },
                );

                ui.separator();

                // ── Path / breadcrumb bar ─────────────────────────
                let crumb_w = ui.available_width();
                ui.allocate_ui_with_layout(
                    egui::vec2(crumb_w, 30.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add_space(12.0);
                        let path_label_color = if ui.visuals().dark_mode {
                            egui::Color32::from_rgb(113, 113, 122)
                        } else {
                            egui::Color32::from_rgb(100, 100, 110)
                        };
                        ui.label(
                            egui::RichText::new("PATH")
                                .size(10.5)
                                .monospace()
                                .color(path_label_color),
                        );
                        ui.add_space(4.0);
                        Self::show_location_breadcrumbs(ui, location);
                        if let Some((meta_text, copy_value)) = location_meta {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.add_space(12.0);
                                let text = egui::RichText::new(meta_text)
                                    .size(11.0)
                                    .monospace()
                                    .color(path_label_color);
                                if let Some(val) = copy_value {
                                    if ui
                                        .add(egui::Button::new(text).frame(false))
                                        .on_hover_text(format!("Click to copy {}", val))
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        ui.ctx().copy_text(val.to_string());
                                    }
                                } else {
                                    ui.label(text);
                                }
                            });
                        }
                    },
                );

                ui.separator();
            });

        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => Some(text.visual_bounding_rect().center()),
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, label)),
            _ => None,
        }
    }

    /// Opens the menu by clicking its button, which reads `button`, then clicks the row `row`; returns what the menu asked for.
    fn picked(games: &GameSwitch, button: &str, row: &str) -> Option<GamePick> {
        let ctx = egui::Context::default();
        let mut picked = None;
        let mut frame = |events: Vec<egui::Event>| {
            let output = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(pick) = AppChrome::game_menu(ui, games) {
                        picked = Some(pick);
                    }
                });
            });
            output.shapes
        };
        let click = |at: egui::Pos2| {
            let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            [vec![egui::Event::PointerMoved(at)], vec![button(true)], vec![button(false)]]
        };
        let shapes = frame(vec![]);
        let at = shapes.iter().find_map(|s| find(&s.shape, button)).expect("the menu button did not draw");
        let mut shapes = Vec::new();
        for events in click(at) {
            shapes = frame(events);
        }
        shapes = frame(vec![]).into_iter().chain(shapes).collect();
        let at = shapes.iter().find_map(|s| find(&s.shape, row))?;
        for events in click(at) {
            frame(events);
        }
        picked
    }

    #[test]
    fn the_menu_asks_for_the_game_that_is_not_being_read() {
        let reading_poe1 = GameSwitch { game: Game::Poe1, loaded: true, busy: false, saved: [true, true] };
        assert_eq!(picked(&reading_poe1, "PoE 1", "Path of Exile 2"), Some(GamePick::Game(Game::Poe2)));
        assert_eq!(picked(&reading_poe1, "PoE 1", "Path of Exile 1"), None);
        assert_eq!(picked(&reading_poe1, "PoE 1", "Install paths"), Some(GamePick::InstallPaths));
    }

    #[test]
    fn a_game_with_no_install_can_still_be_asked_for() {
        let only_poe2 = GameSwitch { game: Game::Poe2, loaded: true, busy: false, saved: [false, true] };
        assert_eq!(picked(&only_poe2, "PoE 2", "Path of Exile 1"), Some(GamePick::Game(Game::Poe1)));
        let nothing_open = GameSwitch { game: Game::Poe2, loaded: false, busy: false, saved: [false, true] };
        assert_eq!(picked(&nothing_open, "Choose game", "Path of Exile 2"), Some(GamePick::Game(Game::Poe2)));
    }

    #[test]
    fn the_menu_waits_while_a_load_or_export_runs() {
        let busy = GameSwitch { game: Game::Poe1, loaded: true, busy: true, saved: [true, true] };
        assert_eq!(picked(&busy, "PoE 1", "Path of Exile 2"), None);
    }
}
