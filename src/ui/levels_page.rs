//! The Levels page: every area the game lists, by act, with the selected one laid out in 3D: a hideout by its one room, any other area by the game client's own generator for a seed.

use crate::bundles::index::Index;
use crate::bundles::steam::SteamBundleLoader;
use crate::dat::schema::Schema;
use crate::ggpk::reader::GgpkReader;
use crate::level_gen::client::Layout;
use crate::ui::components::hint;
use crate::ui::components::modal::shade;
use eframe::egui;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

const ROW_HEIGHT: f32 = 24.0;

/// Where the open install's files and tables come from.
pub struct Sources<'a> {
    pub index: &'a Arc<Index>,
    pub reader: Option<&'a Arc<GgpkReader>>,
    pub steam: Option<&'a SteamBundleLoader>,
    pub schema: Option<&'a Schema>,
    pub is_poe2: bool,
    /// The folder the install's game client sits in.
    pub install: Option<std::path::PathBuf>,
    /// Where this patch's started client and generated layouts are kept.
    pub keep: std::path::PathBuf,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Group {
    Town,
    Act(i64),
    Hideout,
    Map,
}

impl Group {
    fn label(self) -> String {
        match self {
            Group::Town => "Towns".to_string(),
            Group::Act(n) => format!("Act {n}"),
            Group::Hideout => "Hideouts".to_string(),
            Group::Map => "Maps".to_string(),
        }
    }
}

/// An area of the WorldAreas table and the room graph it is built from.
#[derive(Clone, Debug)]
pub struct Area {
    pub id: String,
    pub name: String,
    pub group: Group,
    pub graph: String,
    /// The `.env` the area is lit by; empty when its row names none.
    pub env: String,
    /// How many rooms the graph places; 0 when it cannot be read.
    pub rooms: usize,
    pub level: u8,
    /// Default `.hideout` decoration preset for hideout areas, if `Hideouts.datc64` lists one.
    pub hideout_file: Option<String>,
    /// `Hideouts.HASH16` required when exporting a `.hideout` file for this hideout.
    pub hideout_hash: u32,
    pub is_mtx: bool,
}

impl Area {
    /// Whether the page can lay the area out: a hideout by its one room, any other area by the client's generator.
    pub fn drawable(&self) -> bool {
        self.seeded() || self.rooms == 1
    }

    /// Whether the game draws this area's tiles at random from its seed: everywhere but a hideout.
    pub fn seeded(&self) -> bool {
        self.group != Group::Hideout
    }

    /// Whether this area always uses fixed seed 1 (towns have a single canonical layout).
    pub fn fixed_seed(&self) -> bool {
        self.group == Group::Town
    }

    fn matches(&self, words: &[String]) -> bool {
        let (name, id) = (self.name.to_lowercase(), self.id.to_lowercase());
        words.iter().all(|w| name.contains(w.as_str()) || id.contains(w.as_str()))
    }
}

/// Every area with a room graph, towns first, then each act in order, then hideouts and maps, in the table's order within each.
/// Every quest flag a quest step names, in the order the QuestStates table first names it, which runs quest by quest through the acts; none when the table cannot be read.
pub fn quest_order(source: &dyn crate::dat::relational::FileSource, schema: &Schema, is_poe2: bool) -> Vec<String> {
    let tables = crate::dat::relational::RelationalReader::new(source, schema, is_poe2);
    let Some(steps) = tables.table("QuestStates").filter(|t| !t.fit.is_broken()) else { return Vec::new() };
    let mut order = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in steps.rows() {
        for column in ["FlagsPresent", "FlagsMissing"] {
            for flag in tables.deref_list_ids(row, column) {
                if seen.insert(flag.clone()) {
                    order.push(flag);
                }
            }
        }
    }
    order
}

/// Reads many files at once, each `None` when it cannot be read.
pub type Many<'a> = dyn Fn(&[String]) -> Vec<Option<Vec<u8>>> + 'a;

pub fn read_areas(source: &dyn crate::dat::relational::FileSource, many: &Many<'_>, schema: &Schema, is_poe2: bool) -> Result<Vec<Area>, String> {
    let tables = crate::dat::relational::RelationalReader::new(source, schema, is_poe2);
    let areas = tables.table("WorldAreas").ok_or("This install has no WorldAreas table.")?;
    if areas.fit.is_broken() {
        return Err("The WorldAreas table does not fit the schema on this patch, so the areas cannot be listed.".to_string());
    }
    let topologies = areas.require(&["Topologies", "TopologiesKeys"])?;
    let mut listed: Vec<(Area, usize)> = Vec::new();
    for (order, row) in areas.rows().enumerate() {
        let is_town = row.bool("IsTown");
        let is_hideout = row.bool("IsHideout");
        let is_map_area = row.bool("IsMapArea");
        if crate::ui::hideouts_page::is_hideout_row(is_town, is_hideout, is_map_area, row.id()) {
            continue;
        }
        let Some(graph) = tables.deref_list(row, topologies).first().map(|t| t.row().string("DGRFile")).filter(|g| !g.is_empty()) else { continue };
        let group = if is_town {
            Group::Town
        } else if is_map_area {
            Group::Map
        } else {
            Group::Act(row.int("Act"))
        };
        let name = Some(row.string("Name")).filter(|n| !n.is_empty()).unwrap_or_else(|| row.id().to_string());
        let env = tables.deref(row, "Environment").map(|e| e.row().string("Base_ENVFile")).unwrap_or_default();
        let level = row.int("AreaLevel").clamp(1, 255) as u8;
        listed.push((Area { id: row.id().to_string(), name, group, graph, env, rooms: 0, level, hideout_file: None, hideout_hash: 0, is_mtx: false }, order));
    }
    let graphs: Vec<String> = listed.iter().map(|(a, _)| a.graph.clone()).collect();
    for ((area, _), bytes) in listed.iter_mut().zip(many(&graphs)) {
        let text = bytes.map(|b| crate::parsers::utils::decode_text_lossy(&b)).unwrap_or_default();
        area.rooms = crate::parsers::level::parse_dgr(&text).map_or(0, |g| g.nodes.len());
    }
    listed.sort_by_key(|(area, order)| (area.group, *order));
    Ok(listed.into_iter().map(|(area, _)| area).collect())
}

/// A line of the list: a group's heading or an area by its place in the areas.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Line {
    Heading(Group),
    Area(usize),
}

fn lines(areas: &[Area], filter: &str) -> Vec<Line> {
    let words: Vec<String> = filter.split_whitespace().map(str::to_lowercase).collect();
    let mut out = Vec::new();
    let mut group = None;
    for (i, area) in areas.iter().enumerate().filter(|(_, a)| a.matches(&words)) {
        if group != Some(area.group) {
            group = Some(area.group);
            out.push(Line::Heading(area.group));
        }
        out.push(Line::Area(i));
    }
    out
}

/// A seed observed in a game client log (`Generating level <L> area "<ID>" with seed <S>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogSeed {
    pub level: u8,
    pub seed: u32,
}

/// Parses `Generating level <L> area "<ID>" with seed <S>` lines from a game log, newest first, deduplicated per area.
pub fn parse_log_seeds(text: &str) -> HashMap<String, Vec<LogSeed>> {
    let mut by_area: HashMap<String, Vec<LogSeed>> = HashMap::new();
    for line in text.lines().rev() {
        let Some(after_level) = line.split_once("Generating level ").map(|(_, rest)| rest) else { continue };
        let Some((level_str, after_area)) = after_level.split_once(" area \"") else { continue };
        let Some((area_id, after_seed)) = after_area.split_once("\" with seed ") else { continue };
        let seed_str = after_seed.split_whitespace().next().unwrap_or("");
        let (Ok(level), Ok(seed)) = (level_str.trim().parse::<u8>(), seed_str.parse::<u32>()) else { continue };
        let list = by_area.entry(area_id.to_string()).or_default();
        let entry = LogSeed { level, seed };
        if !list.contains(&entry) {
            list.push(entry);
        }
    }
    by_area
}

/// Reads the tail of a log file (up to `max_bytes`) so huge Client.txt files stay fast.
fn read_log_tail(path: &std::path::Path, max_bytes: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let skip = len.saturating_sub(max_bytes);
    if skip > 0 {
        let _ = file.seek(SeekFrom::Start(skip));
    }
    let mut bytes = Vec::with_capacity((len - skip) as usize);
    file.read_to_end(&mut bytes).ok()?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if skip > 0 {
        if let Some(nl) = text.find('\n') {
            text.drain(..=nl);
        }
    }
    Some(text)
}

/// Loads seeds from the install's `logs/LatestClient.txt` and `logs/Client.txt` (newest first).
fn read_install_log_seeds(install: &std::path::Path) -> HashMap<String, Vec<LogSeed>> {
    const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;
    let logs = install.join("logs");
    let mut combined = HashMap::new();
    for name in ["LatestClient.txt", "Client.txt"] {
        let path = logs.join(name);
        if let Some(text) = read_log_tail(&path, MAX_LOG_BYTES) {
            merge_log_seeds(&mut combined, parse_log_seeds(&text));
        }
    }
    combined
}

fn merge_log_seeds(target: &mut HashMap<String, Vec<LogSeed>>, incoming: HashMap<String, Vec<LogSeed>>) {
    for (area, seeds) in incoming {
        let list = target.entry(area).or_default();
        for seed in seeds {
            if !list.contains(&seed) {
                list.push(seed);
            }
        }
    }
}

/// Scans `keep` for already-generated `{id}-{level}-{seed}.v{LAYOUT_VERSION}.json` files.
pub fn scan_cached_seeds(keep: &std::path::Path) -> HashMap<String, Vec<LogSeed>> {
    let suffix = format!(".v{LAYOUT_VERSION}.json");
    let mut by_area: HashMap<String, Vec<LogSeed>> = HashMap::new();
    for entry in std::fs::read_dir(keep).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(stem) = name.to_str().and_then(|s| s.strip_suffix(&suffix)) else { continue };
        let Some((rest, seed_str)) = stem.rsplit_once('-') else { continue };
        let Some((id, level_str)) = rest.rsplit_once('-') else { continue };
        let (Ok(level), Ok(seed)) = (level_str.parse::<u8>(), seed_str.parse::<u32>()) else { continue };
        let list = by_area.entry(id.to_string()).or_default();
        let entry = LogSeed { level, seed };
        if !list.contains(&entry) {
            list.push(entry);
        }
    }
    for list in by_area.values_mut() {
        list.sort_by_key(|s| (s.seed, s.level));
    }
    by_area
}

fn next_random_seed(state: &mut u64) -> u32 {
    if *state == 0 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0x9E37_79B9_7F4A_7C15, |d| d.as_nanos() as u64);
        *state = nanos ^ 0xA076_1D64_78BD_642F;
    }
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    let out = (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32;
    if out == 0 { 1 } else { out }
}

/// What the generator says while it runs, then what it laid out.
enum Event {
    Step(&'static str),
    Done(Result<Layout, String>),
}

/// A layout request sent to the persistent warm worker.
struct WorkRequest {
    id: String,
    level: u8,
    seed: u32,
    tx: Sender<Event>,
    ctx: egui::Context,
}

/// Keeps the game client binary, started snapshot, and bundle chunk cache warm across layouts.
struct Worker {
    install: Option<std::path::PathBuf>,
    keep: std::path::PathBuf,
    tx: Sender<WorkRequest>,
}

/// A layout being generated.
struct Job {
    key: Key,
    name: String,
    step: &'static str,
    started: std::time::Instant,
    rx: Receiver<Event>,
}

/// An area, its level and a seed.
type Key = (String, u8, u32);

/// What a click on the page asks of the app.
#[derive(Default)]
pub struct LevelsActions {
    pub open: Option<String>,
}

type Loaded = Result<Arc<Vec<Area>>, String>;

/// Lays out an area beside the list, with the client's layout and the quest flags held; gives the flags that change it once it is built.
pub type Draw<'a> = dyn FnMut(&mut egui::Ui, &Area, Option<&Arc<Layout>>, &[String]) -> Option<Vec<String>> + 'a;

#[derive(Default)]
pub struct LevelsPage {
    open: bool,
    focus: bool,
    filter: String,
    areas: Option<Loaded>,
    loading: Option<Receiver<(Loaded, Vec<String>, HashMap<String, Vec<LogSeed>>)>>,
    selected: Option<usize>,
    /// The index the areas were read from, so a new install reads them again.
    read_from: usize,
    waiting_for_schema: bool,
    seed: String,
    rng_state: u64,
    job: Option<Job>,
    worker: Option<Worker>,
    layouts: HashMap<Key, Result<Arc<Layout>, String>>,
    /// Seeds parsed from the install's game logs or an imported log file, newest first per area ID.
    log_seeds: HashMap<String, Vec<LogSeed>>,
    /// Imported log file label shown in the Seeds menu.
    imported_log: Option<String>,
    /// Cached layouts found on disk in `sources.keep`, grouped by area ID.
    cached_seeds: HashMap<String, Vec<LogSeed>>,
    cached_from: Option<std::path::PathBuf>,
    /// The quest flags the player is taken to hold, in every area alike.
    held: Vec<String>,
    /// Each area's flags that show or hide its objects, once it has been built.
    offered: HashMap<String, Vec<String>>,
    /// Every quest flag in the order the quest steps first name them.
    quest_order: Vec<String>,
    /// The flags ticked while the story menu is open, held once it closes, since each set of flags builds the area again.
    choosing: Option<Vec<String>>,
}

impl LevelsPage {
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

    /// Forgets the areas: they belong to the install that was open.
    pub fn reset(&mut self) {
        self.areas = None;
        self.loading = None;
        self.selected = None;
        self.layouts.clear();
        self.worker = None;
        self.log_seeds.clear();
        self.imported_log = None;
        self.cached_seeds.clear();
        self.cached_from = None;
    }

    /// Starts reading the areas of the install open, once, and takes them in when they are read.
    pub fn read(&mut self, ctx: &egui::Context, sources: &Sources) {
        let key = Arc::as_ptr(sources.index) as usize;
        if self.read_from != key {
            self.reset();
            self.read_from = key;
        }
        if self.cached_from.as_deref() != Some(sources.keep.as_path()) {
            self.cached_seeds = scan_cached_seeds(&sources.keep);
            self.cached_from = Some(sources.keep.clone());
        }
        if let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok((loaded, quest_order, log_seeds)) => {
                    self.selected = loaded.as_ref().ok().and_then(|areas| areas.iter().position(Area::drawable));
                    self.areas = Some(loaded);
                    self.quest_order = quest_order;
                    merge_log_seeds(&mut self.log_seeds, log_seeds);
                    self.loading = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.areas = Some(Err("Reading the areas stopped with an error.".to_string()));
                    self.loading = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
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
        let (index, reader, steam, is_poe2, install, ctx) = (Arc::clone(sources.index), sources.reader.cloned(), sources.steam.cloned(), sources.is_poe2, sources.install.clone(), ctx.clone());
        std::thread::spawn(move || {
            let one = |p: &str| crate::bundles::extract::find_file_info_by_path(&index, p).and_then(|f| crate::bundles::extract::extract_bundle_file_sync(f, &index, reader.as_deref(), steam.as_ref()));
            let many = |paths: &[String]| crate::bundles::extract::extract_many(paths, &index, reader.as_deref(), steam.as_ref());
            let log_seeds = install.as_deref().map(read_install_log_seeds).unwrap_or_default();
            let _ = tx.send((read_areas(&one, &many, &schema, is_poe2).map(Arc::new), quest_order(&one, &schema, is_poe2), log_seeds));
            ctx.request_repaint();
        });
    }

    /// The page, once `read` has run this frame; `draw` lays out the selected area beside the list, with the layout the client generated for an area outside a hideout.
    pub fn show(&mut self, ui: &mut egui::Ui, sources: Option<&Sources>, draw: &mut Draw<'_>) -> LevelsActions {
        let loaded = sources.is_some();
        let mut actions = LevelsActions::default();
        let mut leave = crate::ui::components::modal::page_escape(ui.ctx());
        ui.horizontal(|ui| {
            ui.heading("Levels");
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
                    ui.label(hint(ui, if self.waiting_for_schema { "Waiting for the table schema" } else { "Reading the areas" }));
                });
                return actions;
            }
        };

        egui::SidePanel::left("levels_list").resizable(true).default_width(290.0).width_range(220.0..=480.0).show_inside(ui, |ui| {
            ui.add_space(6.0);
            let field = ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text(hint(ui, "Find an area")).desired_width(f32::INFINITY));
            if std::mem::take(&mut self.focus) {
                field.request_focus();
            }
            ui.add_space(6.0);
            let lines = lines(&areas, &self.filter);
            self.step(ui, &lines, field.has_focus());
            self.list(ui, &areas, &lines);
        });

        let Some(area) = self.selected.and_then(|i| areas.get(i)) else {
            ui.add_space(8.0);
            ui.label(hint(ui, "No area is selected."));
            return actions;
        };
        if let Some(sources) = sources {
            self.generated(ui, area, sources, draw, &mut actions);
        }
        actions
    }

    /// An area outside a hideout: its seed and the button that runs the client's generator, then the layout once there is one.
    fn generated(&mut self, ui: &mut egui::Ui, area: &Area, sources: &Sources, draw: &mut Draw<'_>, actions: &mut LevelsActions) {
        self.poll(ui.ctx(), &sources.keep);
        let fixed = area.fixed_seed();
        if !fixed && self.seed.is_empty() {
            self.seed = "1".to_string();
        }
        let seed = if fixed { Some(1) } else { self.seed.trim().parse::<u32>().ok() };
        let key = seed.map(|seed| (area.id.clone(), area.level, seed));
        if let Some(key) = &key {
            if !self.layouts.contains_key(key) {
                if let Some(kept) = kept_layout(&sources.keep, key) {
                    self.layouts.insert(key.clone(), Ok(Arc::new(kept)));
                }
            }
        }
        let have = key.as_ref().and_then(|k| self.layouts.get(k)).cloned();
        let running_here = self.job.as_ref().is_some_and(|j| Some(&j.key) == key.as_ref());
        egui::Frame::none().inner_margin(egui::Margin { left: 8.0, top: 8.0, bottom: 6.0, ..Default::default() }).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong(&area.name);
                ui.add_space(12.0);
                let mut wanted = false;
                if fixed {
                    ui.label(egui::RichText::new("Fixed layout (seed 1)").weak());
                } else {
                    ui.label(egui::RichText::new("Seed").weak());
                    let field = ui.add(egui::TextEdit::singleline(&mut self.seed).desired_width(90.0).char_limit(10));
                    wanted = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.button("Random").on_hover_text("Pick a random seed").clicked() {
                        self.seed = next_random_seed(&mut self.rng_state).to_string();
                    }
                    self.seed_picker(ui, &area.id);
                }
                let can = seed.is_some() && self.job.is_none() && !matches!(have, Some(Ok(_)));
                let button_label = if fixed && area.rooms == 1 { "Full town layout" } else { "Lay out" };
                let clicked = ui.add_enabled(can, egui::Button::new(button_label)).clicked();
                if (clicked || wanted && can) && key.is_some() {
                    self.start(ui.ctx(), area, key.clone().unwrap(), sources);
                }
                if matches!(have, Some(Ok(_))) {
                    self.story(ui, &area.id);
                }
                if let Some(job) = &self.job {
                    ui.spinner();
                    let what = if running_here { job.step.to_string() } else { format!("Laying out {}", job.name) };
                    ui.label(hint(ui, &format!("{what}, {} s", job.started.elapsed().as_secs())));
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
                }
            });
            match (&have, seed) {
                (_, None) => {
                    ui.label(hint(ui, "A seed is a whole number from 0 to 4294967295."));
                }
                (Some(Err(why)), _) => {
                    ui.label(hint(ui, why));
                }
                (None, _) if !running_here && fixed && area.rooms == 1 => {
                    ui.label(hint(ui, "Showing 1-room ground preview. Click Full town layout to run the client generator for NPCs, fog, and story states."));
                }
                (None, _) if !running_here => {
                    let msg = if self.worker.is_some() {
                        "Runs the warm game client generator for this seed."
                    } else {
                        "Runs the game client's own generator for this seed: first area on a patch warms up the client, later seeds run faster."
                    };
                    ui.label(hint(ui, msg));
                }
                _ => {}
            }
            if area.rooms > 0 {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Room graph").weak());
                    crate::ui::links::labelled_link(ui, &area.graph[area.graph.rfind('/').map_or(0, |i| i + 1)..], &area.graph, &mut actions.open);
                });
            }
        });
        if let Some(Ok(layout)) = &have {
            if let Some(flags) = draw(ui, area, Some(layout), &self.held) {
                self.offer(&area.id, flags);
            }
        } else if fixed && area.rooms == 1 && !matches!(have, Some(Err(_))) {
            if let Some(flags) = draw(ui, area, None, &self.held) {
                self.offer(&area.id, flags);
            }
        }
    }

    /// Cached seeds and seeds seen in game logs for `area_id`, plus an action to import a Client.txt / campaign log.
    fn seed_picker(&mut self, ui: &mut egui::Ui, area_id: &str) {
        let cached = self.cached_seeds.get(area_id).cloned().unwrap_or_default();
        let logged = self.log_seeds.get(area_id).cloned().unwrap_or_default();
        let total = cached.len() + logged.iter().filter(|l| !cached.iter().any(|c| c.seed == l.seed)).count();
        let label = if total == 0 { "Seeds".to_string() } else { format!("Seeds ({total})") };
        let mut chosen: Option<u32> = None;
        let mut import_log = false;
        ui.menu_button(label, |ui| {
            if !cached.is_empty() {
                ui.label(hint(ui, "Cached on disk"));
                for entry in cached.iter().take(12) {
                    if ui.button(format!("{}  (lvl {})", entry.seed, entry.level)).clicked() {
                        chosen = Some(entry.seed);
                        ui.close_menu();
                    }
                }
                ui.separator();
            }
            if !logged.is_empty() {
                let heading = match &self.imported_log {
                    Some(name) => format!("From logs ({name})"),
                    None => "From game log".to_string(),
                };
                ui.label(hint(ui, &heading));
                for entry in logged.iter().take(15) {
                    if ui.button(format!("{}  (lvl {})", entry.seed, entry.level)).clicked() {
                        chosen = Some(entry.seed);
                        ui.close_menu();
                    }
                }
                ui.separator();
            } else if cached.is_empty() {
                ui.label(hint(ui, "No cached or logged seeds for this area yet."));
                ui.separator();
            }
            if ui.button("Import Client.txt / log...").clicked() {
                import_log = true;
                ui.close_menu();
            }
        });
        if let Some(seed) = chosen {
            self.seed = seed.to_string();
        }
        if import_log {
            if let Some(path) = rfd::FileDialog::new().add_filter("Game log", &["txt", "log"]).pick_file() {
                if let Some(text) = read_log_tail(&path, 32 * 1024 * 1024) {
                    merge_log_seeds(&mut self.log_seeds, parse_log_seeds(&text));
                    self.imported_log = path.file_name().map(|n| n.to_string_lossy().into_owned());
                }
            }
        }
    }

    /// Keeps the flags an area's objects answer to, in story order; a flag the table lacks goes last.
    fn offer(&mut self, area: &str, mut flags: Vec<String>) {
        if self.offered.get(area).is_some_and(|known| known.len() == flags.len()) {
            return;
        }
        flags.sort_by_key(|f| self.quest_order.iter().position(|q| q == f).unwrap_or(usize::MAX));
        self.offered.insert(area.to_string(), flags);
    }

    /// The quest flags the area's objects answer to, each a box to hold it, as a menu beside the seed.
    fn story(&mut self, ui: &mut egui::Ui, area: &str) {
        let Some(flags) = self.offered.get(area).filter(|f| !f.is_empty()) else { return };
        let choice = self.choosing.as_ref().unwrap_or(&self.held);
        let holding = flags.iter().filter(|f| choice.contains(f)).count();
        let label = if holding == 0 { "Story".to_string() } else { format!("Story: {holding} of {}", flags.len()) };
        let (held, choosing) = (&self.held, &mut self.choosing);
        let open = ui
            .menu_button(label, |ui| {
                let choice = choosing.get_or_insert_with(|| held.clone());
                ui.label(hint(ui, "Quest flags the player holds"));
                ui.add_space(2.0);
                for flag in flags {
                    let mut on = choice.contains(flag);
                    if ui.checkbox(&mut on, flag).changed() {
                        if on {
                            choice.push(flag.clone());
                        } else {
                            choice.retain(|h| h != flag);
                        }
                    }
                }
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    if ui.button("Hold all").clicked() {
                        choice.retain(|h| !flags.contains(h));
                        choice.extend(flags.iter().cloned());
                    }
                    if ui.button("Hold none").clicked() {
                        choice.retain(|h| !flags.contains(h));
                    }
                });
            })
            .inner
            .is_some();
        if !open {
            if let Some(mut choice) = self.choosing.take() {
                choice.sort();
                self.held = choice;
            }
        }
    }

    /// Runs the client's generator for `key` on the persistent warm worker thread.
    fn start(&mut self, ctx: &egui::Context, area: &Area, key: Key, sources: &Sources) {
        let reuse = self.worker.as_ref().is_some_and(|w| w.install == sources.install && w.keep == sources.keep);
        if !reuse {
            let (req_tx, req_rx) = channel::<WorkRequest>();
            let (index, reader, steam, install, keep) = (Arc::clone(sources.index), sources.reader.cloned(), sources.steam.cloned(), sources.install.clone(), sources.keep.clone());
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
                            let exe = install.as_deref().and_then(crate::dat::exe_layout::client_binary).ok_or("There is no game client beside this install, and the generator runs the client's own code.")?;
                            warm = Some(crate::level_gen::client::WarmClient::open(&exe, &keep.join(STARTED), source, &step).map_err(|e| format!("The generator stopped: {e}"))?);
                        }
                        let client = warm.as_ref().unwrap();
                        let layout = client.generate_area(source, &req.id, req.level, req.seed, &step).map_err(|e| format!("The generator stopped: {e}"))?;
                        let _ = std::fs::write(layout_path(&keep, &(req.id.clone(), req.level, req.seed)), serde_json::to_string(&layout).unwrap_or_default());
                        Ok(layout)
                    })();
                    let _ = req.tx.send(Event::Done(done));
                    req.ctx.request_repaint();
                }
            });
            self.worker = Some(Worker { install: sources.install.clone(), keep: sources.keep.clone(), tx: req_tx });
        }
        let (tx, rx) = channel();
        let (id, level, seed) = key.clone();
        if let Some(worker) = &self.worker {
            let _ = worker.tx.send(WorkRequest { id, level, seed, tx, ctx: ctx.clone() });
        }
        let initial_step = if reuse { "Laying out the area" } else { "Reading the game client" };
        self.job = Some(Job { key, name: area.name.clone(), step: initial_step, started: std::time::Instant::now(), rx });
    }

    /// Takes in what the running generator says.
    fn poll(&mut self, ctx: &egui::Context, keep: &std::path::Path) {
        let Some(job) = &mut self.job else { return };
        loop {
            match job.rx.try_recv() {
                Ok(Event::Step(step)) => job.step = step,
                Ok(Event::Done(done)) => {
                    let key = job.key.clone();
                    if done.is_ok() {
                        let list = self.cached_seeds.entry(key.0.clone()).or_default();
                        let entry = LogSeed { level: key.1, seed: key.2 };
                        if !list.contains(&entry) {
                            list.push(entry);
                            list.sort_by_key(|s| (s.seed, s.level));
                        }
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

    /// Up and down move the selection through the areas shown, from the find field too, but not while another text field has the keys.
    fn step(&mut self, ui: &egui::Ui, lines: &[Line], in_field: bool) {
        if !in_field && ui.ctx().wants_keyboard_input() {
            return;
        }
        let (down, up) = ui.input(|i| (i.key_pressed(egui::Key::ArrowDown), i.key_pressed(egui::Key::ArrowUp)));
        if !down && !up {
            return;
        }
        let shown: Vec<usize> = lines.iter().filter_map(|l| if let Line::Area(i) = l { Some(*i) } else { None }).collect();
        let at = self.selected.and_then(|s| shown.iter().position(|&i| i == s));
        let next = match (at, down) {
            (None, _) => shown.first(),
            (Some(at), true) => shown.get(at + 1).or(shown.last()),
            (Some(at), false) => shown.get(at.saturating_sub(1)),
        };
        if let Some(&next) = next {
            self.selected = Some(next);
        }
    }

    fn list(&mut self, ui: &mut egui::Ui, areas: &[Area], lines: &[Line]) {
        let dark_mode = ui.visuals().dark_mode;
        if lines.is_empty() {
            ui.label(hint(ui, "No area matches."));
            return;
        }
        // Zero item spacing before show_rows so egui's visible row count matches our ROW_HEIGHT rows.
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, ROW_HEIGHT, lines.len(), |ui, range| {
                for line in &lines[range] {
                    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_HEIGHT), match line {
                        Line::Heading(_) => egui::Sense::hover(),
                        Line::Area(_) => egui::Sense::click(),
                    });
                    match *line {
                        Line::Heading(group) => {
                            let galley = ui.painter().layout_no_wrap(group.label(), egui::FontId::proportional(12.0), shade(dark_mode, [150, 150, 160], [96, 96, 108]));
                            ui.painter().galley(egui::pos2(rect.left() + 4.0, rect.bottom() - galley.size().y - 3.0), galley, egui::Color32::PLACEHOLDER);
                        }
                        Line::Area(i) => {
                            let area = &areas[i];
                            let selected = self.selected == Some(i);
                            response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, &area.name));
                            if selected {
                                ui.painter().rect_filled(rect, 4.0, ui.visuals().selection.bg_fill);
                            } else if response.hovered() {
                                ui.painter().rect_filled(rect, 4.0, shade(dark_mode, [28, 28, 33], [236, 238, 244]));
                            }
                            if response.has_focus() {
                                ui.painter().rect_stroke(rect, 4.0, ui.visuals().selection.stroke);
                            }
                            let ink = match (selected, area.drawable()) {
                                (true, _) => ui.visuals().strong_text_color(),
                                (false, true) => shade(dark_mode, [228, 228, 234], [28, 28, 34]),
                                (false, false) => shade(dark_mode, [124, 124, 134], [128, 128, 140]),
                            };
                            let rooms = match area.rooms {
                                0 => String::new(),
                                1 => "1 room".to_string(),
                                n => format!("{n} rooms"),
                            };
                            let count = ui.painter().layout_no_wrap(rooms, egui::FontId::proportional(11.5), shade(dark_mode, [104, 104, 112], [150, 150, 160]));
                            let mut job = egui::text::LayoutJob::simple_singleline(area.name.clone(), egui::FontId::proportional(12.5), ink);
                            job.wrap = egui::text::TextWrapping { max_width: rect.width() - count.size().x - 30.0, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
                            let name = ui.painter().layout_job(job);
                            ui.painter().galley(egui::pos2(rect.left() + 12.0, rect.center().y - name.size().y / 2.0), name, egui::Color32::PLACEHOLDER);
                            ui.painter().galley(egui::pos2(rect.right() - count.size().x - 8.0, rect.center().y - count.size().y / 2.0), count, egui::Color32::PLACEHOLDER);
                            if response.on_hover_text(area.id.as_str()).clicked() {
                                self.selected = Some(i);
                            }
                        }
                    }
                }
            });
        });
    }
}

pub(crate) fn beta_tag(ui: &mut egui::Ui) {
    let ink = match ui.visuals().dark_mode {
        true => egui::Color32::from_rgb(250, 204, 21),
        false => egui::Color32::from_rgb(180, 83, 9),
    };
    egui::Frame::none()
        .fill(ink.gamma_multiply(0.12))
        .stroke(egui::Stroke::new(1.0_f32, ink.gamma_multiply(0.45)))
        .rounding(egui::Rounding::same(9.0))
        .inner_margin(egui::Margin::symmetric(7.0, 1.0))
        .show(ui, |ui| ui.label(egui::RichText::new("Beta").size(11.5).color(ink)))
        .response
        .on_hover_text("Some areas do not lay out yet, and some of what the game draws is left out and named under each level.");
}

/// The started client's file in a patch's folder.
pub(crate) const STARTED: &str = "client.zst";
/// The folder beside the caches that holds a folder per patch.
pub const KEPT_FOLDER: &str = "level_gen";

/// Raised when a layout holds more than before, so layouts kept without it are laid out again.
const LAYOUT_VERSION: u32 = 3;

pub(crate) fn layout_path(keep: &std::path::Path, (id, level, seed): &(String, u8, u32)) -> std::path::PathBuf {
    keep.join(format!("{id}-{level}-{seed}.v{LAYOUT_VERSION}.json"))
}

pub(crate) fn kept_layout(keep: &std::path::Path, key: &(String, u8, u32)) -> Option<Layout> {
    serde_json::from_slice(&std::fs::read(layout_path(keep, key)).ok()?).ok()
}

/// Removes what earlier patches kept beside this one's folder: a started client belongs to one patch and holds about 40 MB.
pub(crate) fn forget_other_patches(keep: &std::path::Path) {
    let (Some(parent), Some(name)) = (keep.parent(), keep.file_name()) else { return };
    if parent.file_name() != Some(std::ffi::OsStr::new(KEPT_FOLDER)) {
        return;
    }
    for entry in std::fs::read_dir(parent).into_iter().flatten().flatten() {
        if entry.file_name() != name && entry.path().is_dir() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(name: &str, group: Group, rooms: usize) -> Area {
        Area { id: name.replace(' ', ""), name: name.to_string(), group, graph: format!("{name}.dgr"), env: String::new(), rooms, level: 1, hideout_file: None, hideout_hash: 0, is_mtx: false }
    }

    #[test]
    fn the_list_heads_each_group_and_keeps_only_areas_that_match_every_word() {
        let areas = [area("Clearfell Encampment", Group::Town, 1), area("The Riverbank", Group::Act(1), 23), area("Clearfell", Group::Act(1), 19), area("Canal Hideout", Group::Hideout, 1)];
        assert_eq!(lines(&areas, ""), [Line::Heading(Group::Town), Line::Area(0), Line::Heading(Group::Act(1)), Line::Area(1), Line::Area(2), Line::Heading(Group::Hideout), Line::Area(3)]);
        assert_eq!(lines(&areas, "CLEARFELL"), [Line::Heading(Group::Town), Line::Area(0), Line::Heading(Group::Act(1)), Line::Area(2)]);
        assert_eq!(lines(&areas, "clearfell camp"), [Line::Heading(Group::Town), Line::Area(0)]);
        assert!(lines(&areas, "nowhere").is_empty());
    }

    #[test]
    fn a_hideout_is_drawn_from_its_one_room_and_every_other_area_by_its_seed() {
        assert!(area("Clearfell Encampment", Group::Town, 1).drawable());
        assert!(area("The Riverbank", Group::Act(1), 23).drawable());
        assert!(area("Broken", Group::Act(1), 0).drawable());
        assert!(area("Canal Hideout", Group::Hideout, 1).drawable());
        assert!(!area("Broken Hideout", Group::Hideout, 0).drawable());
        assert!(area("Clearfell Encampment", Group::Town, 1).seeded());
        assert!(!area("Canal Hideout", Group::Hideout, 1).seeded());
    }

    #[test]
    fn towns_come_first_then_the_acts_in_order_then_hideouts_and_maps() {
        let mut groups = vec![Group::Map, Group::Act(2), Group::Hideout, Group::Act(1), Group::Town];
        groups.sort();
        assert_eq!(groups, [Group::Town, Group::Act(1), Group::Act(2), Group::Hideout, Group::Map]);
        assert!(area("Clearfell Encampment", Group::Town, 1).fixed_seed());
        assert!(!area("Clearfell", Group::Act(1), 19).fixed_seed());
        assert!(!area("Canal Hideout", Group::Hideout, 1).fixed_seed());
    }

    #[test]
    fn parses_game_log_seeds_newest_first_and_deduplicates() {
        let sample = "\
2025/04/05 16:40:27 659150484 cff945b9 [DEBUG Client 1244] Generating level 15 area \"G1_town\" with seed 1
2025/04/05 16:41:09 659192640 cff945b9 [DEBUG Client 1244] Generating level 1 area \"G1_1\" with seed 3013347851
2025/04/05 16:45:11 659434100 cff945b9 [DEBUG Client 1244] Generating level 1 area \"G1_1\" with seed 3013347851
2025/04/05 16:50:11 659734100 cff945b9 [DEBUG Client 1244] Generating level 2 area \"G1_1\" with seed 42
";
        let seeds = parse_log_seeds(sample);
        assert_eq!(seeds["G1_town"], vec![LogSeed { level: 15, seed: 1 }]);
        assert_eq!(seeds["G1_1"], vec![LogSeed { level: 2, seed: 42 }, LogSeed { level: 1, seed: 3013347851 }]);
    }

    #[test]
    fn scans_cached_layout_files_by_area_id() {
        let dir = std::env::temp_dir().join(format!("ggpk-cached-seeds-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join(format!("G1_1-2-999.v{LAYOUT_VERSION}.json")), "{}");
        let _ = std::fs::write(dir.join(format!("G1_town-15-1.v{LAYOUT_VERSION}.json")), "{}");
        let _ = std::fs::write(dir.join("client.zst"), "x");
        let found = scan_cached_seeds(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found["G1_1"], vec![LogSeed { level: 2, seed: 999 }]);
        assert_eq!(found["G1_town"], vec![LogSeed { level: 15, seed: 1 }]);
        assert!(!found.contains_key("client"));
    }

    #[test]
    #[ignore]
    fn an_acts_areas_lay_out_real_data() {
        let exe = std::fs::read(std::env::var("LEVEL_GEN_CLIENT").expect("LEVEL_GEN_CLIENT names a client the generator is mapped for")).unwrap();
        let keep = std::path::PathBuf::from(std::env::var("LEVEL_GEN_SNAPSHOT").expect("LEVEL_GEN_SNAPSHOT names where the started client is kept"));
        let act: i64 = std::env::var("LEVEL_GEN_ACT").ok().and_then(|a| a.parse().ok()).unwrap_or(1);
        let workers: usize = std::env::var("LEVEL_GEN_WORKERS").ok().and_then(|w| w.parse().ok()).unwrap_or(4);
        let out = std::env::var_os("LEVEL_GEN_OUT").map(std::path::PathBuf::from);
        let (reader, index) = crate::parsers::real_source();
        let one = |p: &str| crate::bundles::extract::find_file_info_by_path(&index, p).and_then(|f| crate::bundles::extract::extract_bundle_file_sync(f, &index, Some(&reader), None));
        let many = |paths: &[String]| crate::bundles::extract::extract_many(paths, &index, Some(&reader), None);
        let path = crate::settings::AppSettings::get_app_data_dir().join("schema.min.json");
        let schema: Schema = serde_json::from_str(&std::fs::read_to_string(path).expect("a cached schema")).expect("a schema");
        let areas = read_areas(&one, &many, &schema, true).expect("the areas");
        let only: Option<Vec<String>> = std::env::var("LEVEL_GEN_AREAS").ok().map(|ids| ids.split(',').map(str::to_string).collect());
        let act: Vec<&Area> = areas.iter().filter(|a| a.group == Group::Act(act) && only.as_ref().is_none_or(|ids| ids.contains(&a.id))).collect();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let results = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let bundles = crate::bundles::extract::FileByFile::new(&index, Some(&reader), None);
                    let read = |p: &str| bundles.read(p);
                    let holds = |p: &str| bundles.holds(p);
                    let list = |p: &str| bundles.list(p);
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(area) = act.get(i) else { break };
                        let clock = std::time::Instant::now();
                        let layout = crate::level_gen::client::generate_area(&exe, crate::level_gen::client::Source { read: &read, holds: &holds, list: &list }, &keep, &area.id, area.level, 1, &|_| {});
                        let summary = match &layout {
                            Ok(layout) => {
                                if let Some(out) = &out {
                                    std::fs::write(layout_path(out, &(area.id.clone(), area.level, 1)), serde_json::to_string(layout).unwrap()).unwrap();
                                }
                                let [width, height] = layout.size;
                                let mut covered = vec![0u8; (width * height) as usize];
                                for tile in &layout.tiles {
                                    let Ok(size) = crate::parsers::tdt::read_tile(&tile.path, &read).map(|t| t.size) else { continue };
                                    let [w, h] = if tile.orientation % 2 == 1 { [size[1], size[0]] } else { size };
                                    for y in tile.at[1]..(tile.at[1] + h).min(height) {
                                        for x in tile.at[0]..(tile.at[0] + w).min(width) {
                                            covered[(y * width + x) as usize] = covered[(y * width + x) as usize].saturating_add(1);
                                        }
                                    }
                                }
                                let empty = covered.iter().filter(|n| **n == 0).count();
                                let twice = covered.iter().filter(|n| **n > 1).count();
                                Ok(format!("{width} x {height}, {} tiles, {} objects, {empty} cells empty, {twice} covered twice", layout.tiles.len(), layout.objects.len()))
                            }
                            Err(e) => Err(e.clone()),
                        };
                        println!("{:<8} {:<30} {:>4.0} s  {:?}", area.id, area.name, clock.elapsed().as_secs_f32(), summary);
                        results.lock().unwrap().push((area.id.clone(), summary));
                    }
                });
            }
        });
        let results = results.into_inner().unwrap();
        let failed: Vec<_> = results.iter().filter(|(_, r)| r.is_err()).collect();
        println!("{} of {} areas laid out", results.len() - failed.len(), results.len());
        for (id, error) in &failed {
            println!("FAILED {id}: {:?}", error);
        }
        assert!(failed.is_empty(), "{} areas failed", failed.len());
    }

    #[test]
    #[ignore]
    fn areas_real_data() {
        let (reader, index) = crate::parsers::real_source();
        let one = |p: &str| crate::bundles::extract::find_file_info_by_path(&index, p).and_then(|f| crate::bundles::extract::extract_bundle_file_sync(f, &index, Some(&reader), None));
        let many = |paths: &[String]| crate::bundles::extract::extract_many(paths, &index, Some(&reader), None);
        let path = crate::settings::AppSettings::get_app_data_dir().join("schema.min.json");
        let schema: Schema = serde_json::from_str(&std::fs::read_to_string(path).expect("a cached schema")).expect("a schema");
        let areas = read_areas(&one, &many, &schema, true).expect("the areas");
        let files = crate::ui::hideout_viewer::Files { one: &one, many: &many, progress: None };
        let one_room: Vec<&Area> = areas.iter().filter(|a| a.rooms == 1).collect();
        let (mut drawn, mut skies) = (0, 0);
        for area in &one_room {
            let built = crate::ui::hideout_viewer::Hideout::area(&area.name, &area.graph, &area.env, area.seeded(), &[], &files);
            let tris = built.scene.as_ref().map_or(0, |g| g.triangle_count());
            drawn += usize::from(tris > 0);
            skies += usize::from(built.lighting.as_ref().is_some_and(|l| l.diffuse.is_some() && l.specular.is_some()));
            println!("{:<10} {:<32} {:>9} tris  {}", format!("{:?}", area.group), area.name, tris, built.left_out.join(" "));
        }
        println!("{} areas, {} with one room, {} of those drawn, {} lit by their own sky", areas.len(), one_room.len(), drawn, skies);
        assert!(areas.iter().any(|a| a.id == "G1_town" && a.group == Group::Town && a.drawable() && a.env.to_lowercase().ends_with(".env")));
        assert!(drawn * 2 >= one_room.len(), "{drawn} of {}", one_room.len());
        assert!(skies * 2 >= one_room.len(), "{skies} of {} have a sky", one_room.len());
    }
}
