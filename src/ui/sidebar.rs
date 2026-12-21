use crate::dat::schema::Schema;
use crate::ui::export_window::ExportWindow;
use crate::ui::tree_view::{TreeView, TreeViewAction};
use eframe::egui;

pub struct Sidebar;

impl Sidebar {
    fn hover_icon_button(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
        let button_size = egui::vec2(24.0, 24.0);
        let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
        let (rect, response) = ui.allocate_exact_size(button_size, sense);

        let dark_mode = ui.visuals().dark_mode;
        if enabled && response.hovered() {
            let bg_color = if dark_mode {
                egui::Color32::from_rgb(42, 42, 46)
            } else {
                egui::Color32::from_rgb(220, 220, 225)
            };
            ui.painter().rect_filled(rect, egui::Rounding::same(4.0), bg_color);
        }

        let text_color = if !enabled {
            if dark_mode {
                egui::Color32::from_rgb(72, 72, 80)
            } else {
                egui::Color32::from_rgb(180, 180, 190)
            }
        } else if response.hovered() {
            if dark_mode {
                egui::Color32::from_rgb(228, 228, 231)
            } else {
                egui::Color32::from_rgb(24, 24, 28)
            }
        } else if dark_mode {
            egui::Color32::from_rgb(161, 161, 170)
        } else {
            egui::Color32::from_rgb(80, 80, 90)
        };

        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(14.0),
            text_color,
        );

        if enabled {
            response.on_hover_cursor(egui::CursorIcon::PointingHand)
        } else {
            response
        }
    }

    pub fn show(
        ctx: &egui::Context,
        expanded: &mut bool,
        tree_view: &mut TreeView,
        selected_file: &mut Option<crate::ui::app::FileSelection>,
        schema: Option<&Schema>,
        reader_available: bool,
        export_window: &mut ExportWindow,
    ) {
        let panel_frame = egui::Frame {
            inner_margin: egui::Margin::same(0.0),
            fill: ctx.style().visuals.panel_fill,
            stroke: egui::Stroke::NONE,
            ..Default::default()
        };

        let panel = egui::SidePanel::left("tree_panel")
            .resizable(*expanded)
            .frame(panel_frame);

        let max_w = (ctx.screen_rect().width() * 0.6).max(320.0);
        let panel = if *expanded {
            panel.min_width(240.0).default_width(260.0).max_width(max_w)
        } else {
            panel.exact_width(32.0)
        };

        panel.show(ctx, |ui| {
            if *expanded {
                Self::show_expanded(ui, expanded, tree_view, selected_file, schema, reader_available, export_window);
            } else {
                Self::show_collapsed(ui, expanded);
            }
        });
    }

    fn show_expanded(
        ui: &mut egui::Ui,
        expanded: &mut bool,
        tree_view: &mut TreeView,
        selected_file: &mut Option<crate::ui::app::FileSelection>,
        schema: Option<&Schema>,
        reader_available: bool,
        export_window: &mut ExportWindow,
    ) {
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
            let header_w = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(header_w, 34.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.add_space(10.0);
                    let label_color = if ui.visuals().dark_mode {
                        egui::Color32::from_rgb(113, 113, 122)
                    } else {
                        egui::Color32::from_rgb(80, 80, 90)
                    };
                    ui.label(
                        egui::RichText::new("GGPK Content")
                            .monospace()
                            .size(10.5)
                            .color(label_color),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(6.0);
                        if Self::hover_icon_button(ui, "«", true)
                            .on_hover_text("Collapse Sidebar")
                            .clicked()
                        {
                            *expanded = false;
                        }
                        if reader_available {
                            let can_collapse = tree_view.has_expanded_folders();
                            if Self::hover_icon_button(ui, "⊟", can_collapse)
                                .on_hover_text("Collapse all folders")
                                .clicked()
                            {
                                tree_view.collapse_all();
                            }
                            let can_locate = tree_view.can_locate_open();
                            if Self::hover_icon_button(ui, "◎", can_locate)
                                .on_hover_text("Reveal open file in tree")
                                .clicked()
                            {
                                tree_view.locate_open();
                            }
                        }
                    });
                },
            );
            ui.separator();

            if reader_available {
                egui::Frame {
                    inner_margin: egui::Margin { left: 6.0, right: 4.0, top: 4.0, bottom: 4.0 },
                    ..Default::default()
                }
                .show(ui, |ui| {
                    let action = tree_view.show(ui, selected_file, schema);
                    Self::handle_tree_action(action, export_window);
                });
            } else {
                ui.centered_and_justified(|ui| {
                    ui.label("No data loaded");
                });
            }
        });
    }

    fn show_collapsed(ui: &mut egui::Ui, expanded: &mut bool) {
        ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
            ui.add_space(8.0);
            if Self::hover_icon_button(ui, ">", true)
                .on_hover_text("Expand Sidebar")
                .clicked()
            {
                *expanded = true;
            }
        });
    }

    fn handle_tree_action(action: TreeViewAction, export_window: &mut ExportWindow) {
        match action {
            TreeViewAction::None | TreeViewAction::Select => {}
            TreeViewAction::RequestExport { hashes, immediate_hashes, name, is_folder, settings } => {
                export_window.open_for(&name, is_folder);
                export_window.hashes = hashes;
                export_window.immediate_hashes = immediate_hashes;
                if let Some(s) = settings {
                    export_window.settings = s;
                }
            }
        }
    }
}
