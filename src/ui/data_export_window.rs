//! Options for the data exports: which dumps to write, whether to pull the
//! art with them, and where they land. One dialog serves the RePoE-style
//! dumps, Path of Building's data files and passive trees, and the
//! whole-table dump.

use crate::data_export::DataExportOptions;
use crate::settings::Game;
use crate::ui::components::button::{action, Kind};
use crate::ui::components::{card, modal, modal_section};
use eframe::egui;

/// One dump in the list: its name, what it holds, whether it is ticked, and
/// why this game leaves it out.
struct ModuleChoice {
    name: &'static str,
    summary: &'static str,
    on: bool,
    skipped: Option<&'static str>,
}

/// Which export the dialog configures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportKind {
    /// RePoE-style dumps, one per game concept.
    Semantic,
    /// Path of Building's `src/Data` files, as pob-data JSON.
    Pob,
    /// Path of Building's `src/TreeData` folders.
    Tree,
    /// Official GGG atlas skill tree export (`grindinggear/atlastree-export`).
    Atlas,
    /// Every DAT table, whole.
    Tables,
}

impl ExportKind {
    fn registry(self) -> Vec<crate::data_export::modules::Module> {
        match self {
            ExportKind::Semantic => crate::data_export::registry(),
            ExportKind::Pob => crate::pob_export::registry(),
            ExportKind::Tree => crate::pob_tree::registry(),
            ExportKind::Atlas | ExportKind::Tables => Vec::new(),
        }
    }

    /// What one entry in the module list is called.
    fn unit(self, count: usize) -> &'static str {
        match (self, count) {
            (ExportKind::Tree, 1) => "tree",
            (ExportKind::Tree, _) => "trees",
            (_, 1) => "dump",
            _ => "dumps",
        }
    }
}

pub struct DataExportWindow {
    kind: ExportKind,
    open: bool,
    /// Which game the open install is, so dumps the other game owns are shown as such.
    game: Game,
    /// Selected state per module, in registry order.
    modules: Vec<ModuleChoice>,
    images: bool,
    trade_stats: bool,
    /// Leave null-valued keys out of the JSON.
    strip_null: bool,
    /// Put the export in a folder named after the patch.
    versioned: bool,
    /// Patch read from the install, if the client log named one.
    version: Option<String>,
    table_formats: crate::table_export::Formats,
    /// Table names to limit the table export to, comma separated; empty writes them all.
    only_tables: String,
}

impl Default for DataExportWindow {
    fn default() -> Self {
        Self::new(ExportKind::Semantic)
    }
}

impl DataExportWindow {
    pub fn new(kind: ExportKind) -> Self {
        Self {
            kind,
            open: false,
            game: Game::default(),
            modules: kind
                .registry()
                .into_iter()
                .map(|m| ModuleChoice { name: m.name, summary: m.summary, on: true, skipped: None })
                .collect(),
            images: false,
            trade_stats: false,
            strip_null: false,
            versioned: true,
            version: None,
            table_formats: Default::default(),
            only_tables: String::new(),
        }
    }

    pub fn open_with(&mut self, version: Option<String>, game: Game) {
        self.open = true;
        self.version = version;
        self.game = game;
        // Every dump this game writes starts ticked: a dump greyed out for the
        // other game must not stay unticked once it applies again.
        for (module, choice) in self.kind.registry().into_iter().zip(&mut self.modules) {
            choice.skipped = module.skip_reason(game);
            choice.on = choice.skipped.is_none();
        }
    }

    /// The dumps this game can write.
    fn available(&self) -> impl Iterator<Item = &ModuleChoice> {
        self.modules.iter().filter(|m| m.skipped.is_none())
    }

    /// The options as chosen. `only` is left empty when everything is ticked,
    /// so the export runs its full set rather than a list that happens to
    /// match.
    pub fn options(&self) -> DataExportOptions {
        let all = self.available().all(|m| m.on);
        DataExportOptions {
            only: if self.kind == ExportKind::Tables {
                self.only_tables.split(',').map(str::trim).filter(|t| !t.is_empty()).map(str::to_string).collect()
            } else if all {
                Vec::new()
            } else {
                self.available().filter(|m| m.on).map(|m| m.name.to_string()).collect()
            },
            images: self.images && self.kind == ExportKind::Semantic,
            trade_stats: self.trade_stats && self.kind == ExportKind::Semantic,
            // PoB names a tree's folder after its patch, so the tree export needs it even when flat.
            version: (self.versioned || self.kind == ExportKind::Tree).then(|| self.version.clone()).flatten(),
            flat: !self.versioned,
            strip_null: self.strip_null && matches!(self.kind, ExportKind::Semantic | ExportKind::Tables),
            table_formats: self.table_formats,
            zst: false,
            campaign_rewards: false,
        }
    }

    fn selected(&self) -> usize {
        self.available().filter(|m| m.on).count()
    }

    fn ready(&self) -> bool {
        match self.kind {
            ExportKind::Atlas | ExportKind::Tables => true,
            ExportKind::Tree => self.version.is_some() && self.selected() > 0,
            _ => self.selected() > 0,
        }
    }

    /// Draws the dialog; true means the user asked to export.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        let mut open = self.open;
        if !open {
            return false;
        }
        let mut confirmed = false;
        let mut should_close = false;

        let (title, blurb) = match self.kind {
            ExportKind::Semantic => (
                "Export Game Data",
                "Joined JSON for mods, skills, base items and stat text, in the shape RePoE publishes.",
            ),
            ExportKind::Pob => (
                "Export PoB Data",
                "Path of Building's data files: bases, skills, gems, mods, minions and stat descriptions, as the JSON repoe-fork publishes as pob-data. Files PoB writes by hand are listed in export_report.json.",
            ),
            ExportKind::Tree => (
                "Export PoB Tree",
                "Path of Building's passive tree folders, as in its src/TreeData. PoE 2 gets 0_X with tree.lua, tree.json, the texture sheets and orbit images. PoE 1 gets 3_X and 3_X_ruthless with tree.lua, sprites.lua and the sheet images. Assets adds what PoB keeps beside those folders: legion sheets, class backgrounds, jewel circles and the Assets rings.",
            ),
            ExportKind::Atlas => (
                "Export Atlas Tree",
                "Official GGG atlas skill tree export (grindinggear/atlastree-export layout). For PoE 1, writes data.json, league.json, ruthless.json, ruthless-league.json, and all sprite sheets across five zoom levels under assets/. For PoE 2, writes data.json, sprite sheets, and an HTML viewer.",
            ),
            ExportKind::Tables => (
                "Export DAT Tables",
                "Every table in the install, one file each. A foreign key names its target row by that row's unique key. Tables whose layout no longer matches the schema are left out and listed in export_report.json.",
            ),
        };
        let kind = self.kind;
        let close = modal::show(ctx, title, title, 460.0, |ui| {
            modal::body(ui, |ui| {
                let muted = if ui.visuals().dark_mode {
                    egui::Color32::from_rgb(113, 113, 122)
                } else {
                    egui::Color32::from_rgb(80, 80, 90)
                };

                modal::lead(ui, blurb);
                let skipped = self.modules.len() - self.available().count();
                let reading = match skipped {
                    0 => format!("Reading {}", self.game.label()),
                    1 => format!("Reading {}. 1 {} belongs to the other game.", self.game.label(), kind.unit(1)),
                    n => format!("Reading {}. {} {} belong to the other game.", self.game.label(), n, kind.unit(n)),
                };
                ui.label(egui::RichText::new(reading).size(12.0).color(muted));

                modal_section(ui, "DESTINATION");
                match &self.version {
                    Some(version) => {
                        let folder = self.options().folder_name(version);
                        ui.checkbox(&mut self.versioned, format!("Put it in a folder named {}", folder))
                            .on_hover_text(
                                "A stripped export lands in its own folder, so it sits beside the \
                                 full one instead of overwriting it.",
                            );
                    }
                    None => {
                        ui.add_enabled(false, egui::Checkbox::new(&mut false, "Patch folder"));
                        let why = match kind {
                            ExportKind::Tree => "Could not read the patch from the client log. PoB names each tree folder after its patch, so the tree cannot be exported. Start the game once to write the log.",
                            _ => "Could not read the patch from the client log",
                        };
                        ui.label(egui::RichText::new(why).size(10.5).color(muted));
                    }
                }

                if kind == ExportKind::Semantic {
                    modal_section(ui, "EXTRAS");
                    ui.checkbox(&mut self.images, "Include item, skill and buff icons")
                        .on_hover_text(
                            "Exports the art the dumps point at, as PNG and WebP under the same paths \
                             the game uses. About 5,000 images, and roughly a minute.",
                        );
                    ui.checkbox(&mut self.trade_stats, "Add trade site search ids to stat text")
                        .on_hover_text(
                            "Looks each stat's wording up on the official trade site and records the ids \
                             it searches under, so a mod can be turned into a trade filter. \
                             Matches about 400 stats; needs the site to be reachable.",
                        );
                    ui.checkbox(&mut self.strip_null, "Leave out keys with no value")
                        .on_hover_text(
                            "Drops every null from the JSON, so an entry lists only what it has — an \
                             amulet stops carrying the 28 weapon and armour fields it has no use for. \
                             Halves base_items.json and takes about 14% off the whole export. Off by \
                             default, because the published files keep the nulls.",
                        );
                }

                if kind == ExportKind::Tables {
                    modal_section(ui, "FORMAT");
                    ui.horizontal(|ui| {
                        use crate::table_export::Formats;
                        ui.radio_value(&mut self.table_formats, Formats { json: true, csv: false }, "JSON");
                        ui.radio_value(&mut self.table_formats, Formats { json: false, csv: true }, "CSV");
                        ui.radio_value(&mut self.table_formats, Formats { json: true, csv: true }, "Both");
                    });
                    ui.checkbox(&mut self.strip_null, "Leave out keys with no value");
                    modal_section(ui, "TABLES");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.only_tables)
                            .hint_text(crate::ui::components::hint(ui, "All tables, or names like Mods, Stats"))
                            .desired_width(f32::INFINITY),
                    );
                }

                if !matches!(kind, ExportKind::Atlas | ExportKind::Tables) {
                    ui.horizontal(|ui| {
                        modal_section(ui, if kind == ExportKind::Tree { "TREES" } else { "DUMPS" });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("None").clicked() {
                                self.modules.iter_mut().for_each(|m| m.on = false);
                            }
                            if ui.small_button("All").clicked() {
                                self.modules.iter_mut().for_each(|m| m.on = m.skipped.is_none());
                            }
                        });
                    });

                    let room = (ui.ctx().screen_rect().height() - 540.0).clamp(130.0, 320.0);
                    card(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(room).auto_shrink([false, true]).show(ui, |ui| {
                            for module in &mut self.modules {
                                let enabled = module.skipped.is_none();
                                ui.add_enabled(enabled, egui::Checkbox::new(&mut module.on, module.name))
                                    .on_hover_text(module.skipped.unwrap_or(module.summary));
                            }
                        });
                    });

                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(format!("SELECTED · {} of {}", self.selected(), self.available().count()))
                            .monospace()
                            .size(10.5)
                            .color(muted),
                    );
                }

            });
            modal::footer(ui, |ui| {
                let ready = self.ready();
                if action(ui, "Choose folder and export", Kind::Primary, ready).clicked() {
                    confirmed = true;
                    should_close = true;
                }
                if action(ui, "Cancel", Kind::Secondary, true).clicked() {
                    should_close = true;
                }
            });
        });

        if close || should_close {
            open = false;
        }
        self.open = open;
        confirmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window() -> DataExportWindow {
        DataExportWindow { version: Some("4.5.4.11".into()), ..Default::default() }
    }

    /// Opening the dialog on one game and then the other must not leave the
    /// first game's dumps unticked, or that export quietly runs a short list.
    #[test]
    fn switching_game_restores_the_dumps_that_apply_again() {
        let mut w = window();
        w.open_with(Some("3.29.3.3".into()), Game::Poe1);
        assert!(w.modules.iter().any(|m| m.name == "augments" && m.skipped.is_some() && !m.on));
        assert!(w.options().only.is_empty(), "a full PoE 1 selection runs every PoE 1 dump");

        w.open_with(Some("4.5.5.2".into()), Game::Poe2);
        let augments = w.modules.iter().find(|m| m.name == "augments").unwrap();
        assert!(augments.skipped.is_none() && augments.on, "augments is a PoE 2 dump and comes back ticked");
        assert!(w.options().only.is_empty(), "a full PoE 2 selection runs every PoE 2 dump");
    }

    #[test]
    fn everything_ticked_asks_for_no_filter() {
        let options = window().options();
        assert!(options.only.is_empty(), "a full selection runs the whole set");
        assert_eq!(options.version.as_deref(), Some("4.5.4.11"));
        assert!(!options.flat);
    }

    #[test]
    fn a_subset_is_passed_through_by_name() {
        let mut w = window();
        w.modules.iter_mut().for_each(|m| m.on = m.name == "mods");
        assert_eq!(w.options().only, vec!["mods".to_string()]);
    }

    #[test]
    fn a_stripped_export_gets_its_own_patch_folder() {
        let mut w = window();
        assert_eq!(w.options().folder_name("4.5.4.11"), "4.5.4.11");
        w.strip_null = true;
        assert_eq!(w.options().folder_name("4.5.4.11"), "4.5.4.11-stripped");
        assert!(w.options().strip_null);
    }

    #[test]
    fn the_pob_dialog_lists_the_pob_modules_and_no_extras() {
        let mut w = DataExportWindow::new(ExportKind::Pob);
        w.images = true;
        w.strip_null = true;
        w.open_with(Some("4.5.5.3".into()), Game::Poe2);
        assert!(w.modules.iter().any(|m| m.name == "stat_descriptions"));
        assert!(w.modules.iter().any(|m| m.name == "mod_master" && m.skipped.is_some()));
        let options = w.options();
        assert!(!options.images && !options.strip_null, "the extras belong to the RePoE export");
        assert!(options.only.is_empty());
    }

    #[test]
    fn the_tree_dialog_keeps_the_patch_even_when_flat() {
        let mut w = DataExportWindow::new(ExportKind::Tree);
        w.strip_null = true;
        w.open_with(Some("4.5.5.4".into()), Game::Poe2);
        assert!(w.modules.iter().any(|m| m.name == "ruthless" && m.skipped.is_some() && !m.on));
        w.versioned = false;
        let options = w.options();
        assert_eq!(options.version.as_deref(), Some("4.5.5.4"), "the tree module names its folder from the patch");
        assert!(options.flat && !options.strip_null && options.only.is_empty());
        assert!(w.ready());

        w.open_with(None, Game::Poe1);
        assert!(!w.ready(), "without a patch the tree has no folder name");
        assert!(w.modules.iter().all(|m| m.on), "PoE 1 writes both trees");
    }

    #[test]
    fn the_table_dialog_passes_formats_and_table_names() {
        let mut w = DataExportWindow::new(ExportKind::Tables);
        w.open_with(Some("0.5.5.4".into()), Game::Poe2);
        assert!(w.modules.is_empty());
        w.only_tables = " Mods, ,Stats ".into();
        w.strip_null = true;
        w.table_formats = crate::table_export::Formats { json: true, csv: true };
        let options = w.options();
        assert_eq!(options.only, vec!["Mods".to_string(), "Stats".to_string()]);
        assert!(options.strip_null && options.table_formats.csv && options.table_formats.json);
    }

    #[test]
    fn the_atlas_dialog_is_ready_without_modules_and_honours_flat() {
        let mut w = DataExportWindow::new(ExportKind::Atlas);
        w.open_with(Some("3.30.0.3".into()), Game::Poe1);
        assert!(w.modules.is_empty());
        assert!(w.ready());
        assert_eq!(w.options().version.as_deref(), Some("3.30.0.3"));
        assert!(!w.options().flat);

        w.versioned = false;
        assert!(w.options().flat);
        assert_eq!(w.options().version, None);

        w.open_with(None, Game::Poe1);
        assert!(w.ready());
    }

    #[test]
    fn unticking_the_patch_folder_writes_flat() {
        let mut w = window();
        w.versioned = false;
        let options = w.options();
        assert!(options.flat);
        assert_eq!(options.version, None);
    }
}
