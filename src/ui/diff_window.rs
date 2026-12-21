use eframe::egui;
use egui_extras::{Column, TableBuilder};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

use crate::bundles::cdn::CdnBundleLoader;
use crate::bundles::index::Index;
use crate::bundles::steam::SteamBundleLoader;
use crate::dat::diff::{diff_table, TableDiff};
use crate::dat::relational::FileSource;
use crate::dat::schema::Schema;
use crate::dat::table_store::{self, StoredTables};
use crate::data_export::source::GameFiles;
use crate::diff::{DiffEntry, DiffResult, FolderBreakdown, SnapshotMeta};
use crate::ggpk::reader::GgpkReader;
use crate::search::Query;
use crate::settings::Game;
use crate::ui::components::button::{action as action_button, Kind};
use crate::ui::components::{card, hint, modal, thousands};
use crate::ui::file_kind::{self, FileKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiffTab {
    Modified,
    Added,
    Removed,
    Touched,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortField {
    Path,
    Delta,
    NewSize,
    OldSize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableDiffTab {
    Modified,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CompareSide {
    Current,
    Snapshot(usize),
    StoredTables(String),
}

#[derive(Debug, Clone)]
enum TableSideSource {
    Stored(String),
    CurrentInstall,
    None,
}

struct SnapshotItem {
    path: PathBuf,
    meta: SnapshotMeta,
    disk_size: u64,
    has_tables: bool,
}

struct CompletedDiff {
    old_label: String,
    new_label: String,
    old_version: String,
    new_version: String,
    old_tables: TableSideSource,
    new_tables: TableSideSource,
    result: DiffResult,
    folders: Vec<FolderBreakdown>,
    net_delta: i64,
    can_diff_rows: bool,
}

struct ActiveTableDiff {
    path_hash: u64,
    diff: TableDiff,
    tab: TableDiffTab,
    filter: String,
    column_filter: Option<String>,
    cached_tab: TableDiffTab,
    cached_filter: String,
    cached_column: Option<String>,
    // For Modified: (row_idx, cell_idx); for Added/Removed: (row_idx, 0).
    cached_rows: Vec<(usize, usize)>,
    cache_valid: bool,
}

pub struct DiffContext<'a> {
    pub index: Option<&'a Arc<Index>>,
    pub reader: Option<&'a Arc<GgpkReader>>,
    pub steam: Option<&'a SteamBundleLoader>,
    pub cdn: Option<&'a CdnBundleLoader>,
    pub schema: Option<&'a Schema>,
    pub patch_version: &'a str,
    pub source: &'a str,
}

pub struct DiffWindow {
    open: bool,
    game: Game,
    snapshots: Vec<SnapshotItem>,
    table_only_versions: Vec<String>,
    base: Option<CompareSide>,
    target: Option<CompareSide>,
    manage_snapshots: bool,
    confirm_delete: Option<usize>,

    snapshot_rx: Option<Receiver<Result<PathBuf, String>>>,
    diff_rx: Option<Receiver<Result<CompletedDiff, String>>>,
    table_diff_rx: Option<(u64, Receiver<Result<TableDiff, String>>)>,

    completed: Option<CompletedDiff>,
    active_table: Option<ActiveTableDiff>,

    tab: DiffTab,
    filter: String,
    kind_filter: Option<FileKind>,
    show_folders: bool,
    sort_field: SortField,
    sort_asc: bool,

    cached_tab: DiffTab,
    cached_filter: String,
    cached_kind: Option<FileKind>,
    cached_sort: (SortField, bool),
    cached_rows: Vec<usize>,
    cached_kind_counts: Vec<(FileKind, usize)>,
    cache_valid: bool,

    status: Option<(String, bool)>,
    pub navigate_to: Option<u64>,
}

impl Default for DiffWindow {
    fn default() -> Self {
        Self {
            open: false,
            game: Game::default(),
            snapshots: Vec::new(),
            table_only_versions: Vec::new(),
            base: None,
            target: None,
            manage_snapshots: false,
            confirm_delete: None,
            snapshot_rx: None,
            diff_rx: None,
            table_diff_rx: None,
            completed: None,
            active_table: None,
            tab: DiffTab::Modified,
            filter: String::new(),
            kind_filter: None,
            show_folders: false,
            sort_field: SortField::Path,
            sort_asc: true,
            cached_tab: DiffTab::Modified,
            cached_filter: String::new(),
            cached_kind: None,
            cached_sort: (SortField::Path, true),
            cached_rows: Vec::new(),
            cached_kind_counts: Vec::new(),
            cache_valid: false,
            status: None,
            navigate_to: None,
        }
    }
}

fn format_bytes(size: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let s = size as f64;
    if s >= GB {
        format!("{:.2} GB", s / GB)
    } else if s >= MB {
        format!("{:.1} MB", s / MB)
    } else if s >= KB {
        format!("{:.1} KB", s / KB)
    } else {
        format!("{} B", size)
    }
}

fn format_delta(delta: i64) -> String {
    if delta == 0 {
        "0 B".to_string()
    } else if delta > 0 {
        format!("+{}", format_bytes(delta as u64))
    } else {
        format!("-{}", format_bytes(delta.unsigned_abs()))
    }
}

fn muted(dark_mode: bool) -> egui::Color32 {
    modal::shade(dark_mode, [140, 140, 150], [80, 80, 90])
}

fn tab_color(tab: DiffTab, dark_mode: bool) -> egui::Color32 {
    match tab {
        DiffTab::Modified => modal::shade(dark_mode, [251, 191, 36], [180, 120, 0]),
        DiffTab::Added => modal::shade(dark_mode, [74, 222, 128], [22, 163, 74]),
        DiffTab::Removed => modal::shade(dark_mode, [248, 113, 113], [220, 38, 38]),
        DiffTab::Touched => modal::shade(dark_mode, [96, 165, 250], [37, 99, 235]),
    }
}

fn delta_color(delta: i64, dark_mode: bool) -> egui::Color32 {
    if delta > 0 {
        modal::shade(dark_mode, [74, 222, 128], [22, 163, 74])
    } else if delta < 0 {
        modal::shade(dark_mode, [248, 113, 113], [220, 38, 38])
    } else {
        muted(dark_mode)
    }
}

fn matches_query(path: &str, query: &Query) -> bool {
    if query.is_empty() {
        return true;
    }
    let lower = path.to_ascii_lowercase();
    if !query.extensions.is_empty() && !query.extensions.iter().any(|ext| lower.ends_with(ext)) {
        return false;
    }
    let passes_through = |folder: &str| {
        lower
            .match_indices(folder)
            .any(|(at, _)| at == 0 || lower.as_bytes()[at - 1] == b'/')
    };
    if !query.folders.iter().all(|f| passes_through(f)) {
        return false;
    }
    if query.excluded.iter().any(|ex| lower.contains(ex)) {
        return false;
    }
    query.terms.iter().all(|t| lower.contains(t))
}

fn tile(ui: &mut egui::Ui, value: &str, label: &str, color: Option<egui::Color32>) {
    let dark_mode = ui.visuals().dark_mode;
    let ink = color.unwrap_or_else(|| ui.visuals().text_color());
    egui::Frame::none()
        .fill(ui.visuals().widgets.noninteractive.bg_fill)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .inner_margin(egui::Margin::symmetric(12.0, 7.0))
        .rounding(egui::Rounding::same(6.0))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_min_width(88.0);
                ui.label(egui::RichText::new(value).size(18.0).strong().color(ink));
                ui.label(egui::RichText::new(label).size(10.0).monospace().color(muted(dark_mode)));
            });
        });
}

enum LoadedSide {
    Indexed {
        label: String,
        version: String,
        index: Arc<Index>,
        tables: TableSideSource,
    },
    TablesOnly {
        label: String,
        version: String,
    },
}

enum SideRequest {
    Current {
        version: String,
        index: Arc<Index>,
        reader: Option<Arc<GgpkReader>>,
        steam: Option<SteamBundleLoader>,
        cdn: Option<CdnBundleLoader>,
    },
    Snapshot {
        path: PathBuf,
        meta: SnapshotMeta,
    },
    StoredTables {
        version: String,
    },
}

fn fetch_tables_for_request(game: Game, req: &SideRequest) -> Option<HashMap<String, Vec<u8>>> {
    match req {
        SideRequest::Current { version, index, reader, steam, cdn } => {
            if !version.is_empty() {
                if let Some(stored) = StoredTables::open(game, version) {
                    return Some(stored.load_all(game));
                }
            }
            let files = GameFiles::new(reader.clone(), Arc::clone(index), steam.clone(), cdn.clone());
            let paths = table_store::table_paths(&files, game);
            let loaded = files.fetch_many(&paths);
            (!loaded.is_empty()).then_some(loaded)
        }
        SideRequest::Snapshot { meta, .. } => {
            StoredTables::open(game, &meta.patch_version).map(|s| s.load_all(game))
        }
        SideRequest::StoredTables { version } => {
            StoredTables::open(game, version).map(|s| s.load_all(game))
        }
    }
}

fn load_side(game: Game, req: &SideRequest) -> Result<LoadedSide, String> {
    match req {
        SideRequest::Current { version, index, .. } => {
            let label = if version.is_empty() {
                "Current index".to_string()
            } else {
                format!("Current ({})", version)
            };
            let tables = if !version.is_empty() && table_store::has(game, version) {
                TableSideSource::Stored(version.clone())
            } else {
                TableSideSource::CurrentInstall
            };
            Ok(LoadedSide::Indexed {
                label,
                version: version.clone(),
                index: Arc::clone(index),
                tables,
            })
        }
        SideRequest::Snapshot { path, meta } => {
            let (loaded_meta, index) = crate::diff::load_snapshot(path)
                .map_err(|e| format!("Failed to load snapshot {}: {}", meta.patch_version, e))?;
            let tables = if table_store::has(game, &loaded_meta.patch_version) {
                TableSideSource::Stored(loaded_meta.patch_version.clone())
            } else {
                TableSideSource::None
            };
            Ok(LoadedSide::Indexed {
                label: format!("{} ({})", loaded_meta.patch_version, loaded_meta.created_at_label()),
                version: loaded_meta.patch_version,
                index: Arc::new(index),
                tables,
            })
        }
        SideRequest::StoredTables { version } => Ok(LoadedSide::TablesOnly {
            label: format!("{} (tables)", version),
            version: version.clone(),
        }),
    }
}

impl DiffWindow {
    pub fn open_window(&mut self) {
        self.open = true;
        self.confirm_delete = None;
        self.status = None;
        self.refresh();
    }

    pub fn refresh(&mut self) {
        let game = self.game;
        let raw_snaps = crate::diff::list_snapshots(game);
        self.snapshots = raw_snaps
            .into_iter()
            .map(|(path, meta)| {
                let disk_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                let has_tables = !meta.patch_version.is_empty() && table_store::has(game, &meta.patch_version);
                SnapshotItem { path, meta, disk_size, has_tables }
            })
            .collect();

        let snap_versions: std::collections::HashSet<&str> = self
            .snapshots
            .iter()
            .map(|s| s.meta.patch_version.as_str())
            .collect();
        self.table_only_versions = table_store::versions(game)
            .into_iter()
            .filter(|v| !snap_versions.contains(v.as_str()))
            .collect();

        let valid = |side: &CompareSide| match side {
            CompareSide::Current => true,
            CompareSide::Snapshot(i) => *i < self.snapshots.len(),
            CompareSide::StoredTables(v) => self.table_only_versions.contains(v),
        };
        if self.base.as_ref().is_some_and(|s| !valid(s)) {
            self.base = None;
        }
        if self.target.as_ref().is_some_and(|s| !valid(s)) {
            self.target = None;
        }
    }

    fn ensure_defaults(&mut self, index_loaded: bool, current_version: &str) {
        if self.target.is_none() || (!index_loaded && self.target == Some(CompareSide::Current)) {
            self.target = if index_loaded {
                Some(CompareSide::Current)
            } else if !self.snapshots.is_empty() {
                Some(CompareSide::Snapshot(0))
            } else {
                self.table_only_versions.first().cloned().map(CompareSide::StoredTables)
            };
        }

        let target_ver = self.side_version(self.target.as_ref(), current_version);
        if self.base.is_none() || (!index_loaded && self.base == Some(CompareSide::Current)) {
            let older_snap = self
                .snapshots
                .iter()
                .enumerate()
                .find(|(i, s)| {
                    Some(CompareSide::Snapshot(*i)) != self.target
                        && (target_ver.is_empty() || s.meta.patch_version != target_ver)
                })
                .map(|(i, _)| CompareSide::Snapshot(i));

            let older_tables = self
                .table_only_versions
                .iter()
                .find(|v| {
                    Some(CompareSide::StoredTables((*v).clone())) != self.target
                        && (target_ver.is_empty() || v.as_str() != target_ver)
                })
                .cloned()
                .map(CompareSide::StoredTables);

            let any_other = self
                .snapshots
                .iter()
                .enumerate()
                .find(|(i, _)| Some(CompareSide::Snapshot(*i)) != self.target)
                .map(|(i, _)| CompareSide::Snapshot(i))
                .or_else(|| {
                    self.table_only_versions
                        .iter()
                        .find(|v| Some(CompareSide::StoredTables((*v).clone())) != self.target)
                        .cloned()
                        .map(CompareSide::StoredTables)
                });

            self.base = older_snap.or(older_tables).or(any_other);
        }
    }

    fn side_version<'a>(&'a self, side: Option<&'a CompareSide>, current_version: &'a str) -> &'a str {
        match side {
            Some(CompareSide::Current) => current_version,
            Some(CompareSide::Snapshot(i)) => self
                .snapshots
                .get(*i)
                .map(|s| s.meta.patch_version.as_str())
                .unwrap_or(""),
            Some(CompareSide::StoredTables(v)) => v.as_str(),
            None => "",
        }
    }

    fn side_label(&self, side: &CompareSide, current_version: &str) -> String {
        match side {
            CompareSide::Current => {
                if current_version.is_empty() {
                    "Current install".to_string()
                } else {
                    format!("Current ({})", current_version)
                }
            }
            CompareSide::Snapshot(i) => match self.snapshots.get(*i) {
                Some(s) => {
                    let tables = if s.has_tables { " · tables" } else { "" };
                    format!("{} · {}{}", s.meta.patch_version, s.meta.created_at_label(), tables)
                }
                None => "Missing snapshot".to_string(),
            },
            CompareSide::StoredTables(v) => format!("{} · DAT tables only", v),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    fn entries<'a>(result: &'a DiffResult, tab: DiffTab) -> &'a [DiffEntry] {
        match tab {
            DiffTab::Modified => &result.modified,
            DiffTab::Added => &result.added,
            DiffTab::Removed => &result.removed,
            DiffTab::Touched => &result.touched,
        }
    }

    fn build_request(&self, side: &CompareSide, ctx: &DiffContext<'_>) -> Option<SideRequest> {
        match side {
            CompareSide::Current => Some(SideRequest::Current {
                version: ctx.patch_version.to_string(),
                index: Arc::clone(ctx.index?),
                reader: ctx.reader.cloned(),
                steam: ctx.steam.cloned(),
                cdn: ctx.cdn.cloned(),
            }),
            CompareSide::Snapshot(i) => self.snapshots.get(*i).map(|s| SideRequest::Snapshot {
                path: s.path.clone(),
                meta: s.meta.clone(),
            }),
            CompareSide::StoredTables(v) => Some(SideRequest::StoredTables { version: v.clone() }),
        }
    }

    fn start_take_snapshot(&mut self, egui_ctx: &egui::Context, index: Arc<Index>, patch_version: String, source: String) {
        if self.snapshot_rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        self.snapshot_rx = Some(rx);
        self.status = Some(("Saving compressed snapshot...".to_string(), false));
        let egui_ctx = egui_ctx.clone();
        let game = self.game;
        std::thread::spawn(move || {
            let result = crate::diff::take_snapshot(&index, &patch_version, &source, game)
                .map_err(|e| format!("Snapshot failed: {}", e));
            let _ = tx.send(result);
            egui_ctx.request_repaint();
        });
    }

    fn start_compare(&mut self, egui_ctx: &egui::Context, old_req: SideRequest, new_req: SideRequest) {
        if self.diff_rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        self.diff_rx = Some(rx);
        self.active_table = None;
        self.table_diff_rx = None;
        self.status = Some(("Comparing patches...".to_string(), false));
        let egui_ctx = egui_ctx.clone();
        let game = self.game;
        std::thread::spawn(move || {
            let res = (|| -> Result<CompletedDiff, String> {
                let old_side = load_side(game, &old_req)?;
                let new_side = load_side(game, &new_req)?;

                match (old_side, new_side) {
                    (
                        LoadedSide::Indexed { label: old_label, version: old_version, index: old_idx, tables: old_tables_src },
                        LoadedSide::Indexed { label: new_label, version: new_version, index: new_idx, tables: new_tables_src },
                    ) => {
                        let mut result = crate::diff::diff_indexes(&old_idx, &new_idx);
                        let can_diff_rows = !matches!(old_tables_src, TableSideSource::None)
                            && !matches!(new_tables_src, TableSideSource::None);
                        if can_diff_rows {
                            if let (Some(old_map), Some(new_map)) =
                                (fetch_tables_for_request(game, &old_req), fetch_tables_for_request(game, &new_req))
                            {
                                result.refine_with_tables(game, &old_map, &new_map);
                            }
                        }
                        let folders = result.folder_breakdown();
                        let net_delta = result.net_size_delta();
                        Ok(CompletedDiff {
                            old_label,
                            new_label,
                            old_version,
                            new_version,
                            old_tables: old_tables_src,
                            new_tables: new_tables_src,
                            result,
                            folders,
                            net_delta,
                            can_diff_rows,
                        })
                    }
                    (old_side, new_side) => {
                        let (old_label, old_version, old_tables_src) = match old_side {
                            LoadedSide::Indexed { label, version, tables, .. } => (label, version, tables),
                            LoadedSide::TablesOnly { label, version } => (label, version.clone(), TableSideSource::Stored(version)),
                        };
                        let (new_label, new_version, new_tables_src) = match new_side {
                            LoadedSide::Indexed { label, version, tables, .. } => (label, version, tables),
                            LoadedSide::TablesOnly { label, version } => (label, version.clone(), TableSideSource::Stored(version)),
                        };
                        let old_map = fetch_tables_for_request(game, &old_req)
                            .ok_or_else(|| format!("No stored DAT tables for {}", old_label))?;
                        let new_map = fetch_tables_for_request(game, &new_req)
                            .ok_or_else(|| format!("No stored DAT tables for {}", new_label))?;
                        let result = crate::diff::diff_table_maps(&old_map, &new_map);
                        let folders = result.folder_breakdown();
                        let net_delta = result.net_size_delta();
                        Ok(CompletedDiff {
                            old_label,
                            new_label,
                            old_version,
                            new_version,
                            old_tables: old_tables_src,
                            new_tables: new_tables_src,
                            result,
                            folders,
                            net_delta,
                            can_diff_rows: true,
                        })
                    }
                }
            })();
            let _ = tx.send(res);
            egui_ctx.request_repaint();
        });
    }

    fn start_table_diff(&mut self, egui_ctx: &egui::Context, path: String, path_hash: u64, ctx: &DiffContext<'_>) {
        let Some(completed) = &self.completed else { return };
        let Some(schema) = ctx.schema.cloned() else {
            self.status = Some(("Schema is not loaded yet — open a DAT file or update schema in Settings".to_string(), true));
            return;
        };
        let old_src = completed.old_tables.clone();
        let new_src = completed.new_tables.clone();
        let index = ctx.index.cloned();
        let reader = ctx.reader.cloned();
        let steam = ctx.steam.cloned();
        let cdn = ctx.cdn.cloned();
        let game = self.game;

        let (tx, rx) = channel();
        self.table_diff_rx = Some((path_hash, rx));
        self.status = Some((format!("Diffing rows of {}...", path), false));
        let egui_ctx = egui_ctx.clone();

        std::thread::spawn(move || {
            let open_source = |src: &TableSideSource| -> Result<Box<dyn FileSource>, String> {
                match src {
                    TableSideSource::Stored(ver) => StoredTables::open(game, ver)
                        .map(|s| Box::new(s) as Box<dyn FileSource>)
                        .ok_or_else(|| format!("Stored tables for patch {} are no longer on disk", ver)),
                    TableSideSource::CurrentInstall => {
                        let idx = index
                            .as_ref()
                            .ok_or_else(|| "Open the install to read current DAT tables".to_string())?;
                        Ok(Box::new(GameFiles::new(reader.clone(), Arc::clone(idx), steam.clone(), cdn.clone())))
                    }
                    TableSideSource::None => Err("No DAT tables are stored for that patch".to_string()),
                }
            };
            let res = (|| -> Result<TableDiff, String> {
                let old_fs = open_source(&old_src)?;
                let new_fs = open_source(&new_src)?;
                let old_bytes = old_fs
                    .fetch(&path)
                    .ok_or_else(|| format!("{} not found in base patch tables", path))?;
                let new_bytes = new_fs
                    .fetch(&path)
                    .ok_or_else(|| format!("{} not found in target patch tables", path))?;
                diff_table(&path, old_bytes, new_bytes, &*old_fs, &*new_fs, &schema, game.is_poe2())
            })();
            let _ = tx.send(res);
            egui_ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        if let Some(rx) = &self.snapshot_rx {
            match rx.try_recv() {
                Ok(Ok(path)) => {
                    self.snapshot_rx = None;
                    self.status = Some((
                        format!("Snapshot saved: {}", path.file_name().and_then(|n| n.to_str()).unwrap_or("?")),
                        false,
                    ));
                    self.refresh();
                }
                Ok(Err(e)) => {
                    self.snapshot_rx = None;
                    self.status = Some((e, true));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.snapshot_rx = None;
                    self.status = Some(("Snapshot thread died".to_string(), true));
                }
            }
        }
        if let Some(rx) = &self.diff_rx {
            match rx.try_recv() {
                Ok(Ok(completed)) => {
                    self.diff_rx = None;
                    self.status = None;
                    self.tab = if !completed.result.modified.is_empty() {
                        DiffTab::Modified
                    } else if !completed.result.added.is_empty() {
                        DiffTab::Added
                    } else if !completed.result.removed.is_empty() {
                        DiffTab::Removed
                    } else {
                        DiffTab::Touched
                    };
                    self.kind_filter = None;
                    self.completed = Some(completed);
                    self.cache_valid = false;
                }
                Ok(Err(e)) => {
                    self.diff_rx = None;
                    self.status = Some((e, true));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.diff_rx = None;
                    self.status = Some(("Diff thread died".to_string(), true));
                }
            }
        }
        if let Some((hash, rx)) = &self.table_diff_rx {
            match rx.try_recv() {
                Ok(Ok(diff)) => {
                    let hash = *hash;
                    self.table_diff_rx = None;
                    self.status = None;
                    let tab = if !diff.modified.is_empty() {
                        TableDiffTab::Modified
                    } else if !diff.added.is_empty() {
                        TableDiffTab::Added
                    } else {
                        TableDiffTab::Removed
                    };
                    self.active_table = Some(ActiveTableDiff {
                        path_hash: hash,
                        diff,
                        tab,
                        filter: String::new(),
                        column_filter: None,
                        cached_tab: tab,
                        cached_filter: String::new(),
                        cached_column: None,
                        cached_rows: Vec::new(),
                        cache_valid: false,
                    });
                }
                Ok(Err(e)) => {
                    self.table_diff_rx = None;
                    self.status = Some((e, true));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.table_diff_rx = None;
                    self.status = Some(("Table diff thread died".to_string(), true));
                }
            }
        }
    }

    fn rebuild_filter_cache(&mut self) {
        if self.cache_valid
            && self.cached_tab == self.tab
            && self.cached_filter == self.filter
            && self.cached_kind == self.kind_filter
            && self.cached_sort == (self.sort_field, self.sort_asc)
        {
            return;
        }
        self.cached_rows.clear();
        self.cached_kind_counts.clear();
        if let Some(completed) = &self.completed {
            let entries = Self::entries(&completed.result, self.tab);
            let query = Query::parse(&self.filter);
            let mut counts: [usize; 10] = [0; 10];
            let kind_slot = |k: FileKind| match k {
                FileKind::Table => 0,
                FileKind::Object => 1,
                FileKind::Material => 2,
                FileKind::Image => 3,
                FileKind::Model => 4,
                FileKind::World => 5,
                FileKind::Audio => 6,
                FileKind::Video => 7,
                FileKind::Text => 8,
                FileKind::Other => 9,
            };
            for (i, e) in entries.iter().enumerate() {
                let kind = FileKind::of(&e.path);
                counts[kind_slot(kind)] += 1;
                if self.kind_filter.is_some_and(|wanted| wanted != kind) {
                    continue;
                }
                if query.is_empty() || matches_query(&e.display_path(), &query) {
                    self.cached_rows.push(i);
                }
            }
            for kind in FileKind::NAMED.into_iter().chain([FileKind::Other]) {
                let c = counts[kind_slot(kind)];
                if c > 0 {
                    self.cached_kind_counts.push((kind, c));
                }
            }

            let sort_field = self.sort_field;
            let sort_asc = self.sort_asc;
            if sort_field != SortField::Path || !sort_asc {
                self.cached_rows.sort_unstable_by(|&a, &b| {
                    let (ea, eb) = (&entries[a], &entries[b]);
                    let ord = match sort_field {
                        SortField::Path => ea.path.cmp(&eb.path),
                        SortField::Delta => ea.size_delta().cmp(&eb.size_delta()).then_with(|| ea.path.cmp(&eb.path)),
                        SortField::NewSize => ea.new_size.unwrap_or(0).cmp(&eb.new_size.unwrap_or(0)).then_with(|| ea.path.cmp(&eb.path)),
                        SortField::OldSize => ea.old_size.unwrap_or(0).cmp(&eb.old_size.unwrap_or(0)).then_with(|| ea.path.cmp(&eb.path)),
                    };
                    if sort_asc { ord } else { ord.reverse() }
                });
            }
        }
        self.cached_tab = self.tab;
        self.cached_filter = self.filter.clone();
        self.cached_kind = self.kind_filter;
        self.cached_sort = (self.sort_field, self.sort_asc);
        self.cache_valid = true;
    }

    fn export_csv(&mut self) {
        let Some(completed) = &self.completed else { return };
        let default_name = format!("ggpk-diff-{}-to-{}.csv", completed.old_version, completed.new_version);
        let Some(target) = rfd::FileDialog::new().set_file_name(&default_name).save_file() else {
            return;
        };
        let escape = |s: &str| -> String {
            if s.contains(',') || s.contains('"') {
                format!("\"{}\"", s.replace('"', "\"\""))
            } else {
                s.to_string()
            }
        };
        let mut out = String::from("status,path,path_hash,old_size,new_size,size_delta\n");
        let sections: [(&str, &[DiffEntry]); 4] = [
            ("modified", &completed.result.modified),
            ("added", &completed.result.added),
            ("removed", &completed.result.removed),
            ("touched", &completed.result.touched),
        ];
        for (status, entries) in sections {
            for e in entries {
                out.push_str(&format!(
                    "{},{},{:016x},{},{},{}\n",
                    status,
                    escape(&e.display_path()),
                    e.path_hash,
                    e.old_size.map(|s| s.to_string()).unwrap_or_default(),
                    e.new_size.map(|s| s.to_string()).unwrap_or_default(),
                    e.size_delta(),
                ));
            }
        }
        match std::fs::write(&target, out) {
            Ok(()) => self.status = Some((format!("Exported to {}", target.display()), false)),
            Err(e) => self.status = Some((format!("CSV export failed: {}", e), true)),
        }
    }

    fn export_table_csv(&mut self) {
        let Some(active) = &self.active_table else { return };
        let default_name = format!("{}-diff.csv", active.diff.table_name.to_lowercase());
        let Some(target) = rfd::FileDialog::new().set_file_name(&default_name).save_file() else {
            return;
        };
        match std::fs::write(&target, active.diff.to_csv()) {
            Ok(()) => self.status = Some((format!("Exported to {}", target.display()), false)),
            Err(e) => self.status = Some((format!("CSV export failed: {}", e), true)),
        }
    }

    fn side_choices(&self, index_loaded: bool) -> Vec<CompareSide> {
        let mut out = Vec::new();
        if index_loaded {
            out.push(CompareSide::Current);
        }
        for i in 0..self.snapshots.len() {
            out.push(CompareSide::Snapshot(i));
        }
        for v in &self.table_only_versions {
            out.push(CompareSide::StoredTables(v.clone()));
        }
        out
    }

    fn show_compare_bar(&mut self, ui: &mut egui::Ui, ctx: &DiffContext<'_>) -> Option<PageAction> {
        let mut action = None;
        let index_loaded = ctx.index.is_some();
        let dark_mode = ui.visuals().dark_mode;
        let choices = self.side_choices(index_loaded);
        let busy = self.snapshot_rx.is_some() || self.diff_rx.is_some() || self.table_diff_rx.is_some();

        card(ui, |ui| {
            ui.set_width(ui.available_width());
            if choices.is_empty() {
                ui.label(
                    egui::RichText::new(
                        "No snapshots or stored patches yet. Open a GGPK or Steam folder and take a snapshot to compare after a patch.",
                    )
                    .size(12.0)
                    .color(muted(dark_mode)),
                );
                return;
            }

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(egui::RichText::new("Base").size(11.5).color(muted(dark_mode)));
                let base_text = self
                    .base
                    .as_ref()
                    .map(|s| self.side_label(s, ctx.patch_version))
                    .unwrap_or_else(|| "Select base...".to_string());
                egui::ComboBox::from_id_salt("diff_base_side")
                    .selected_text(egui::RichText::new(base_text).size(12.0))
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        for choice in &choices {
                            let label = self.side_label(choice, ctx.patch_version);
                            ui.selectable_value(&mut self.base, Some(choice.clone()), label);
                        }
                    });

                if ui.button("⇄").on_hover_text("Swap base and target").clicked() {
                    std::mem::swap(&mut self.base, &mut self.target);
                }

                ui.label(egui::RichText::new("Target").size(11.5).color(muted(dark_mode)));
                let target_text = self
                    .target
                    .as_ref()
                    .map(|s| self.side_label(s, ctx.patch_version))
                    .unwrap_or_else(|| "Select target...".to_string());
                egui::ComboBox::from_id_salt("diff_target_side")
                    .selected_text(egui::RichText::new(target_text).size(12.0))
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        for choice in &choices {
                            let label = self.side_label(choice, ctx.patch_version);
                            ui.selectable_value(&mut self.target, Some(choice.clone()), label);
                        }
                    });

                let can_compare = !busy
                    && self.base.is_some()
                    && self.target.is_some()
                    && self.base != self.target;
                if action_button(ui, "Compare", Kind::Primary, can_compare).clicked() {
                    action = Some(PageAction::Compare);
                }

                if busy {
                    ui.spinner();
                }

                if !self.snapshots.is_empty() {
                    let toggle_label = if self.manage_snapshots {
                        format!("Hide snapshots ({})", self.snapshots.len())
                    } else {
                        format!("Snapshots ({})", self.snapshots.len())
                    };
                    if ui.button(egui::RichText::new(toggle_label).size(11.5)).clicked() {
                        self.manage_snapshots = !self.manage_snapshots;
                        self.confirm_delete = None;
                    }
                }
            });

            if self.manage_snapshots && !self.snapshots.is_empty() {
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);
                for i in 0..self.snapshots.len() {
                    let snap = &self.snapshots[i];
                    let tables_tag = if snap.has_tables { "  ·  DAT tables kept" } else { "" };
                    let label = format!(
                        "{}  ·  {}  ·  {} files  ·  {}{}",
                        snap.meta.patch_version,
                        snap.meta.created_at_label(),
                        thousands(snap.meta.file_count as usize),
                        format_bytes(snap.disk_size),
                        tables_tag,
                    );
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(label).monospace().size(11.5))
                            .on_hover_text(snap.meta.source.as_str());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.confirm_delete == Some(i) {
                                if ui
                                    .button(
                                        egui::RichText::new("Confirm delete")
                                            .size(11.0)
                                            .color(tab_color(DiffTab::Removed, dark_mode)),
                                    )
                                    .clicked()
                                {
                                    action = Some(PageAction::DeleteSnapshot(i));
                                }
                            } else if ui.button(egui::RichText::new("Delete").size(11.0)).clicked() {
                                self.confirm_delete = Some(i);
                            }
                        });
                    });
                }
            }
        });

        action
    }

    fn show_file_results(&mut self, ui: &mut egui::Ui, ctx: &DiffContext<'_>) -> Option<PageAction> {
        let mut action = None;
        let dark_mode = ui.visuals().dark_mode;

        let (
            old_label,
            new_label,
            tables_only,
            can_diff_rows,
            same_size_promoted,
            unchanged_filtered,
            mod_count,
            add_count,
            rem_count,
            touch_count,
            net_delta,
            folder_count,
        ) = {
            let Some(c) = &self.completed else { return None };
            (
                c.old_label.clone(),
                c.new_label.clone(),
                c.result.tables_only,
                c.can_diff_rows,
                c.result.same_size_dat_promoted,
                c.result.unchanged_dat_filtered,
                c.result.modified.len(),
                c.result.added.len(),
                c.result.removed.len(),
                c.result.touched.len(),
                c.net_delta,
                c.folders.len(),
            )
        };

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(format!("{}  ->  {}", old_label, new_label))
                    .size(12.5)
                    .strong(),
            );
            if tables_only {
                ui.label(
                    egui::RichText::new("DAT tables only (no full index snapshot)")
                        .size(11.5)
                        .color(muted(dark_mode)),
                );
            } else if same_size_promoted > 0 || unchanged_filtered > 0 {
                ui.label(
                    egui::RichText::new(format!(
                        "DAT byte-check: {} same-size edits promoted, {} unchanged repacks hidden",
                        same_size_promoted, unchanged_filtered
                    ))
                    .size(11.5)
                    .color(muted(dark_mode)),
                );
            }
        });

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            tile(
                ui,
                &thousands(mod_count),
                "MODIFIED",
                (mod_count > 0).then(|| tab_color(DiffTab::Modified, dark_mode)),
            );
            tile(
                ui,
                &thousands(add_count),
                "ADDED",
                (add_count > 0).then(|| tab_color(DiffTab::Added, dark_mode)),
            );
            tile(
                ui,
                &thousands(rem_count),
                "REMOVED",
                (rem_count > 0).then(|| tab_color(DiffTab::Removed, dark_mode)),
            );
            if !tables_only {
                tile(
                    ui,
                    &thousands(touch_count),
                    "REPACKED",
                    (touch_count > 0).then(|| tab_color(DiffTab::Touched, dark_mode)),
                );
            }
            tile(
                ui,
                &format_delta(net_delta),
                "NET SIZE",
                Some(delta_color(net_delta, dark_mode)),
            );
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let tabs: &[(DiffTab, &str, usize)] = if tables_only {
                &[
                    (DiffTab::Modified, "Modified", mod_count),
                    (DiffTab::Added, "Added", add_count),
                    (DiffTab::Removed, "Removed", rem_count),
                ]
            } else {
                &[
                    (DiffTab::Modified, "Modified", mod_count),
                    (DiffTab::Added, "Added", add_count),
                    (DiffTab::Removed, "Removed", rem_count),
                    (DiffTab::Touched, "Repacked", touch_count),
                ]
            };
            for &(tab, name, count) in tabs {
                let text = egui::RichText::new(format!("{} ({})", name, thousands(count)))
                    .size(12.0)
                    .color(tab_color(tab, dark_mode));
                if ui.selectable_label(self.tab == tab, text).clicked() {
                    self.tab = tab;
                    self.kind_filter = None;
                }
            }

            if !tables_only && folder_count > 0 {
                ui.separator();
                let label = if self.show_folders {
                    format!("Hide folders ({})", folder_count)
                } else {
                    format!("Folders ({})", folder_count)
                };
                if ui.selectable_label(self.show_folders, egui::RichText::new(label).size(11.5)).clicked() {
                    self.show_folders = !self.show_folders;
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(egui::RichText::new("Export CSV...").size(11.5)).clicked() {
                    self.export_csv();
                }
            });
        });

        if self.show_folders && !tables_only {
            let mut clicked_folder: Option<String> = None;
            if let Some(completed) = &self.completed {
                card(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                        egui::Grid::new("diff_folder_breakdown")
                            .num_columns(6)
                            .spacing([18.0, 3.0])
                            .show(ui, |ui| {
                                let hdr = |ui: &mut egui::Ui, s: &str| {
                                    ui.label(egui::RichText::new(s).monospace().size(10.5).color(muted(dark_mode)));
                                };
                                hdr(ui, "FOLDER");
                                hdr(ui, "MODIFIED");
                                hdr(ui, "ADDED");
                                hdr(ui, "REMOVED");
                                hdr(ui, "REPACKED");
                                hdr(ui, "NET DELTA");
                                ui.end_row();

                                for row in completed.folders.iter().take(30) {
                                    let is_real = !row.folder.starts_with('<');
                                    let label = egui::RichText::new(&row.folder).monospace().size(11.5);
                                    if is_real {
                                        if ui.selectable_label(false, label).on_hover_text("Filter to this folder").clicked() {
                                            clicked_folder = Some(format!("{}/", row.folder));
                                        }
                                    } else {
                                        ui.label(label);
                                    }
                                    ui.label(egui::RichText::new(thousands(row.modified)).monospace().size(11.0).color(tab_color(DiffTab::Modified, dark_mode)));
                                    ui.label(egui::RichText::new(thousands(row.added)).monospace().size(11.0).color(tab_color(DiffTab::Added, dark_mode)));
                                    ui.label(egui::RichText::new(thousands(row.removed)).monospace().size(11.0).color(tab_color(DiffTab::Removed, dark_mode)));
                                    ui.label(egui::RichText::new(thousands(row.touched)).monospace().size(11.0).color(tab_color(DiffTab::Touched, dark_mode)));
                                    ui.label(egui::RichText::new(format_delta(row.net_bytes)).monospace().size(11.0).color(delta_color(row.net_bytes, dark_mode)));
                                    ui.end_row();
                                }
                            });
                    });
                });
            }
            if let Some(folder) = clicked_folder {
                self.filter = folder;
            }
        }

        if self.tab == DiffTab::Touched {
            ui.label(
                egui::RichText::new(
                    "Same size, but the containing bundle was repacked — non-DAT files may or may not have changed.",
                )
                .size(11.0)
                .color(muted(dark_mode)),
            );
        }

        self.rebuild_filter_cache();

        if !tables_only && self.cached_kind_counts.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 4.0);
                if ui
                    .selectable_label(self.kind_filter.is_none(), egui::RichText::new("All types").size(11.5))
                    .clicked()
                {
                    self.kind_filter = None;
                }
                let kinds = self.cached_kind_counts.clone();
                for (kind, count) in kinds {
                    let selected = self.kind_filter == Some(kind);
                    let resp = ui.selectable_label(
                        selected,
                        egui::RichText::new(format!("   {} ({})", kind.name(), thousands(count))).size(11.5),
                    );
                    file_kind::dot(
                        ui.painter(),
                        egui::pos2(resp.rect.left() + 7.0, resp.rect.center().y),
                        kind,
                        dark_mode,
                    );
                    if resp.clicked() {
                        self.kind_filter = if selected { None } else { Some(kind) };
                    }
                }
            });
            self.rebuild_filter_cache();
        }

        let total_in_tab = self
            .completed
            .as_ref()
            .map(|c| Self::entries(&c.result, self.tab).len())
            .unwrap_or(0);
        let showing = self.cached_rows.len();

        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Filter").size(11.5).color(muted(dark_mode)));
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .desired_width(280.0)
                    .hint_text(hint(ui, "*.datc64 metadata/ !shadow")),
            );
            if !self.filter.is_empty() && ui.button("Clear").clicked() {
                self.filter.clear();
            }
            ui.separator();
            ui.label(egui::RichText::new("Sort").size(11.5).color(muted(dark_mode)));
            let sort_label = |f: SortField| match f {
                SortField::Path => "Path",
                SortField::Delta => "Size delta",
                SortField::NewSize => "New size",
                SortField::OldSize => "Old size",
            };
            egui::ComboBox::from_id_salt("diff_sort_field")
                .selected_text(egui::RichText::new(sort_label(self.sort_field)).size(11.5))
                .width(96.0)
                .show_ui(ui, |ui| {
                    for f in [SortField::Path, SortField::Delta, SortField::NewSize, SortField::OldSize] {
                        if ui.selectable_value(&mut self.sort_field, f, sort_label(f)).changed() {
                            self.sort_asc = f == SortField::Path;
                        }
                    }
                });
            let dir = if self.sort_asc { "↑" } else { "↓" };
            if ui.button(dir).on_hover_text("Toggle sort direction").clicked() {
                self.sort_asc = !self.sort_asc;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format!("{} of {}", thousands(showing), thousands(total_in_tab)))
                        .size(11.0)
                        .monospace()
                        .color(muted(dark_mode)),
                );
            });
        });

        self.rebuild_filter_cache();
        ui.add_space(2.0);

        let completed = self.completed.as_ref().unwrap();
        let entries = Self::entries(&completed.result, self.tab);
        let rows = &self.cached_rows;
        let clickable = self.tab != DiffTab::Removed && ctx.index.is_some();
        let show_row_diff_col = can_diff_rows && self.tab == DiffTab::Modified;
        let game = self.game;

        let mut navigate = None;
        let mut diff_table_req: Option<(String, u64)> = None;
        let table_height = (ui.available_height() - 10.0).max(160.0);

        let mut builder = TableBuilder::new(ui)
            .striped(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(300.0))
            .column(Column::exact(84.0))
            .column(Column::exact(84.0))
            .column(Column::exact(90.0));
        if show_row_diff_col {
            builder = builder.column(Column::exact(86.0));
        }

        builder
            .min_scrolled_height(160.0)
            .max_scroll_height(table_height)
            .auto_shrink([false, false])
            .header(22.0, |mut header| {
                let hdr_color = muted(dark_mode);
                header.col(|ui| {
                    ui.label(egui::RichText::new("PATH").monospace().size(10.5).color(hdr_color));
                });
                header.col(|ui| {
                    ui.label(egui::RichText::new("OLD SIZE").monospace().size(10.5).color(hdr_color));
                });
                header.col(|ui| {
                    ui.label(egui::RichText::new("NEW SIZE").monospace().size(10.5).color(hdr_color));
                });
                header.col(|ui| {
                    ui.label(egui::RichText::new("DELTA").monospace().size(10.5).color(hdr_color));
                });
                if show_row_diff_col {
                    header.col(|ui| {
                        ui.label(egui::RichText::new("ROWS").monospace().size(10.5).color(hdr_color));
                    });
                }
            })
            .body(|body| {
                body.rows(22.0, rows.len(), |mut row| {
                    let entry = &entries[rows[row.index()]];
                    let kind = FileKind::of(&entry.path);
                    let display = entry.display_path();
                    row.col(|ui| {
                        let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 14.0), egui::Sense::hover());
                        file_kind::dot(ui.painter(), dot_rect.center(), kind, dark_mode);
                        let text = egui::RichText::new(&display)
                            .monospace()
                            .size(11.5)
                            .color(tab_color(self.tab, dark_mode));
                        if clickable {
                            if ui.selectable_label(false, text).on_hover_text(&display).clicked() {
                                navigate = Some(entry.path_hash);
                            }
                        } else {
                            ui.label(text).on_hover_text(&display);
                        }
                    });
                    let size_color = muted(dark_mode);
                    row.col(|ui| {
                        let s = entry.old_size.map(|s| format_bytes(s as u64)).unwrap_or_else(|| "—".to_string());
                        ui.label(egui::RichText::new(s).monospace().size(11.0).color(size_color));
                    });
                    row.col(|ui| {
                        let s = entry.new_size.map(|s| format_bytes(s as u64)).unwrap_or_else(|| "—".to_string());
                        ui.label(egui::RichText::new(s).monospace().size(11.0).color(size_color));
                    });
                    row.col(|ui| {
                        let delta = entry.size_delta();
                        ui.label(
                            egui::RichText::new(format_delta(delta))
                                .monospace()
                                .size(11.0)
                                .color(delta_color(delta, dark_mode)),
                        );
                    });
                    if show_row_diff_col {
                        row.col(|ui| {
                            if entry.table_stem(game).is_some() {
                                if ui
                                    .button(egui::RichText::new("Diff rows").size(11.0))
                                    .on_hover_text("Inspect added, removed, and changed rows")
                                    .clicked()
                                {
                                    diff_table_req = Some((entry.path.clone(), entry.path_hash));
                                }
                            }
                        });
                    }
                });
            });

        if let Some((path, hash)) = diff_table_req {
            action = Some(PageAction::DiffTable(path, hash));
        }

        if let Some(hash) = navigate {
            let exists = ctx.index.is_some_and(|i| i.files.contains_key(&hash));
            if exists {
                self.navigate_to = Some(hash);
            } else {
                self.status = Some(("File is not present in the currently open index".to_string(), true));
            }
        }

        action
    }

    fn show_table_diff(&mut self, ui: &mut egui::Ui, ctx: &DiffContext<'_>) {
        let dark_mode = ui.visuals().dark_mode;
        let (old_ver, new_ver) = self
            .completed
            .as_ref()
            .map(|c| (c.old_version.clone(), c.new_version.clone()))
            .unwrap_or_default();

        let mut go_back = false;
        let mut do_export = false;
        let mut open_in_viewer = None;

        let Some(active) = &mut self.active_table else { return };

        ui.horizontal(|ui| {
            if ui.button("← Back to file diff").clicked() {
                go_back = true;
            }
            ui.add_space(6.0);
            ui.label(egui::RichText::new(&active.diff.table_name).size(15.0).strong());
            ui.label(
                egui::RichText::new(format!("{} -> {}", old_ver, new_ver))
                    .size(12.0)
                    .monospace()
                    .color(muted(dark_mode)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(egui::RichText::new("Export CSV...").size(11.5)).clicked() {
                    do_export = true;
                }
                if ctx.index.is_some_and(|i| i.files.contains_key(&active.path_hash)) {
                    if ui.button(egui::RichText::new("Open table").size(11.5)).clicked() {
                        open_in_viewer = Some(active.path_hash);
                    }
                }
            });
        });

        let row_delta = active.diff.new_rows as i64 - active.diff.old_rows as i64;
        let delta_sign = if row_delta > 0 {
            format!("+{}", row_delta)
        } else {
            row_delta.to_string()
        };
        let match_info = match &active.diff.key_column {
            Some(col) => format!("Matched by {}", col),
            None => "Matched by row index".to_string(),
        };
        let row_size_info = match (active.diff.old_row_len, active.diff.new_row_len) {
            (Some(a), Some(b)) if a == b => format!("  ·  {} B/row", a),
            (Some(a), Some(b)) => format!("  ·  {} -> {} B/row", a, b),
            _ => String::new(),
        };
        ui.label(
            egui::RichText::new(format!(
                "Rows: {} -> {} ({}){}  ·  {}",
                thousands(active.diff.old_rows),
                thousands(active.diff.new_rows),
                delta_sign,
                row_size_info,
                match_info,
            ))
            .size(11.5)
            .color(muted(dark_mode)),
        );
        if let Some(note) = &active.diff.layout_note {
            ui.label(
                egui::RichText::new(note)
                    .size(11.5)
                    .color(tab_color(DiffTab::Modified, dark_mode)),
            );
        }

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let tabs = [
                (TableDiffTab::Modified, "Modified", active.diff.modified.len(), DiffTab::Modified),
                (TableDiffTab::Added, "Added", active.diff.added.len(), DiffTab::Added),
                (TableDiffTab::Removed, "Removed", active.diff.removed.len(), DiffTab::Removed),
            ];
            for (tab, label, count, color_tab) in tabs {
                let text = egui::RichText::new(format!("{} ({})", label, thousands(count)))
                    .size(12.0)
                    .color(tab_color(color_tab, dark_mode));
                if ui.selectable_label(active.tab == tab, text).clicked() {
                    active.tab = tab;
                }
            }
            ui.separator();
            ui.label(egui::RichText::new("Filter").size(11.5).color(muted(dark_mode)));
            ui.add(
                egui::TextEdit::singleline(&mut active.filter)
                    .desired_width(240.0)
                    .hint_text(hint(ui, "key, column, or value...")),
            );
            if !active.filter.is_empty() && ui.button("Clear").clicked() {
                active.filter.clear();
            }
        });

        if active.tab == TableDiffTab::Modified && !active.diff.column_counts.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 3.0);
                if ui
                    .selectable_label(active.column_filter.is_none(), egui::RichText::new("All columns").size(11.0))
                    .clicked()
                {
                    active.column_filter = None;
                }
                for (col_name, count) in active.diff.column_counts.iter().take(12) {
                    let selected = active.column_filter.as_deref() == Some(col_name.as_str());
                    if ui
                        .selectable_label(
                            selected,
                            egui::RichText::new(format!("{} ({})", col_name, thousands(*count)))
                                .monospace()
                                .size(11.0),
                        )
                        .clicked()
                    {
                        active.column_filter = if selected { None } else { Some(col_name.clone()) };
                    }
                }
            });
        }

        if !active.cache_valid
            || active.cached_tab != active.tab
            || active.cached_filter != active.filter
            || active.cached_column != active.column_filter
        {
            active.cached_rows.clear();
            let needle = active.filter.to_ascii_lowercase();
            match active.tab {
                TableDiffTab::Modified => {
                    for (ri, row) in active.diff.modified.iter().enumerate() {
                        let key_match = needle.is_empty()
                            || row.key.to_ascii_lowercase().contains(&needle)
                            || row
                                .label
                                .as_deref()
                                .is_some_and(|l| l.to_ascii_lowercase().contains(&needle));
                        for (ci, cell) in row.cells.iter().enumerate() {
                            if active
                                .column_filter
                                .as_deref()
                                .is_some_and(|c| c != cell.column.as_str())
                            {
                                continue;
                            }
                            let cell_match = key_match
                                || cell.column.to_ascii_lowercase().contains(&needle)
                                || cell.old_val.to_ascii_lowercase().contains(&needle)
                                || cell.new_val.to_ascii_lowercase().contains(&needle);
                            if cell_match {
                                active.cached_rows.push((ri, ci));
                            }
                        }
                    }
                }
                TableDiffTab::Added | TableDiffTab::Removed => {
                    let list = if active.tab == TableDiffTab::Added {
                        &active.diff.added
                    } else {
                        &active.diff.removed
                    };
                    for (ri, row) in list.iter().enumerate() {
                        let matched = needle.is_empty()
                            || row.key.to_ascii_lowercase().contains(&needle)
                            || row
                                .label
                                .as_deref()
                                .is_some_and(|l| l.to_ascii_lowercase().contains(&needle))
                            || row.fields.iter().any(|(k, v)| {
                                k.to_ascii_lowercase().contains(&needle)
                                    || v.to_ascii_lowercase().contains(&needle)
                            });
                        if matched {
                            active.cached_rows.push((ri, 0));
                        }
                    }
                }
            }
            active.cached_tab = active.tab;
            active.cached_filter = active.filter.clone();
            active.cached_column = active.column_filter.clone();
            active.cache_valid = true;
        }

        ui.add_space(4.0);
        let table_height = (ui.available_height() - 10.0).max(160.0);
        let hdr_color = muted(dark_mode);
        let old_ink = tab_color(DiffTab::Removed, dark_mode);
        let new_ink = tab_color(DiffTab::Added, dark_mode);

        if active.cached_rows.is_empty() {
            ui.label(egui::RichText::new("No matching row changes.").size(12.0).color(hdr_color));
        } else if active.tab == TableDiffTab::Modified {
            let rows = &active.cached_rows;
            let modified = &active.diff.modified;
            TableBuilder::new(ui)
                .striped(true)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::initial(230.0).at_least(140.0).resizable(true))
                .column(Column::initial(160.0).at_least(100.0).resizable(true))
                .column(Column::remainder().at_least(140.0))
                .column(Column::remainder().at_least(140.0))
                .min_scrolled_height(160.0)
                .max_scroll_height(table_height)
                .auto_shrink([false, false])
                .header(22.0, |mut header| {
                    header.col(|ui| {
                        ui.label(egui::RichText::new("ROW KEY").monospace().size(10.5).color(hdr_color));
                    });
                    header.col(|ui| {
                        ui.label(egui::RichText::new("COLUMN").monospace().size(10.5).color(hdr_color));
                    });
                    header.col(|ui| {
                        ui.label(egui::RichText::new("OLD VALUE").monospace().size(10.5).color(hdr_color));
                    });
                    header.col(|ui| {
                        ui.label(egui::RichText::new("NEW VALUE").monospace().size(10.5).color(hdr_color));
                    });
                })
                .body(|body| {
                    body.rows(22.0, rows.len(), |mut row| {
                        let idx = row.index();
                        let (ri, ci) = rows[idx];
                        let prev_same_row = idx > 0 && rows[idx - 1].0 == ri;
                        let r = &modified[ri];
                        let cell = &r.cells[ci];

                        row.col(|ui| {
                            if !prev_same_row {
                                let key_text = match &r.label {
                                    Some(label) => format!("{} ({})", r.key, label),
                                    None => r.key.clone(),
                                };
                                ui.add(
                                    egui::Label::new(egui::RichText::new(&key_text).monospace().size(11.5))
                                        .truncate(),
                                )
                                .on_hover_text(key_text);
                            }
                        });
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(egui::RichText::new(&cell.column).monospace().size(11.5).color(hdr_color))
                                    .truncate(),
                            )
                            .on_hover_text(&cell.column);
                        });
                        row.col(|ui| {
                            let val = if cell.old_val.is_empty() { "—" } else { &cell.old_val };
                            ui.add(
                                egui::Label::new(egui::RichText::new(val).monospace().size(11.5).color(old_ink))
                                    .truncate(),
                            )
                            .on_hover_text(val);
                        });
                        row.col(|ui| {
                            let val = if cell.new_val.is_empty() { "—" } else { &cell.new_val };
                            ui.add(
                                egui::Label::new(egui::RichText::new(val).monospace().size(11.5).color(new_ink))
                                    .truncate(),
                            )
                            .on_hover_text(val);
                        });
                    });
                });
        } else {
            let list = if active.tab == TableDiffTab::Added {
                &active.diff.added
            } else {
                &active.diff.removed
            };
            let accent = if active.tab == TableDiffTab::Added { new_ink } else { old_ink };
            let rows = &active.cached_rows;
            TableBuilder::new(ui)
                .striped(true)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::exact(64.0))
                .column(Column::initial(240.0).at_least(140.0).resizable(true))
                .column(Column::remainder().at_least(220.0))
                .min_scrolled_height(160.0)
                .max_scroll_height(table_height)
                .auto_shrink([false, false])
                .header(22.0, |mut header| {
                    header.col(|ui| {
                        ui.label(egui::RichText::new("ROW").monospace().size(10.5).color(hdr_color));
                    });
                    header.col(|ui| {
                        ui.label(egui::RichText::new("KEY").monospace().size(10.5).color(hdr_color));
                    });
                    header.col(|ui| {
                        ui.label(egui::RichText::new("VALUES").monospace().size(10.5).color(hdr_color));
                    });
                })
                .body(|body| {
                    body.rows(22.0, rows.len(), |mut row| {
                        let (ri, _) = rows[row.index()];
                        let rec = &list[ri];
                        row.col(|ui| {
                            ui.label(
                                egui::RichText::new(format!("#{}", rec.row_index))
                                    .monospace()
                                    .size(11.0)
                                    .color(hdr_color),
                            );
                        });
                        row.col(|ui| {
                            let key_text = match &rec.label {
                                Some(label) => format!("{} ({})", rec.key, label),
                                None => rec.key.clone(),
                            };
                            ui.add(
                                egui::Label::new(egui::RichText::new(&key_text).monospace().size(11.5).color(accent))
                                    .truncate(),
                            )
                            .on_hover_text(key_text);
                        });
                        row.col(|ui| {
                            let summary = rec
                                .fields
                                .iter()
                                .take(8)
                                .map(|(k, v)| format!("{}={}", k, v))
                                .collect::<Vec<_>>()
                                .join(" · ");
                            let full = rec
                                .fields
                                .iter()
                                .map(|(k, v)| format!("{}: {}", k, v))
                                .collect::<Vec<_>>()
                                .join("\n");
                            ui.add(
                                egui::Label::new(egui::RichText::new(&summary).monospace().size(11.0).color(hdr_color))
                                    .truncate(),
                            )
                            .on_hover_text(full);
                        });
                    });
                });
        }

        if go_back {
            self.active_table = None;
        }
        if do_export {
            self.export_table_csv();
        }
        if let Some(hash) = open_in_viewer {
            self.navigate_to = Some(hash);
        }
    }

    pub fn sync(&mut self, game: Game) {
        if self.game != game {
            self.game = game;
            self.base = None;
            self.target = None;
            self.confirm_delete = None;
            self.completed = None;
            self.active_table = None;
            self.table_diff_rx = None;
            self.cache_valid = false;
            self.refresh();
        }
        self.poll();
    }

    pub fn show(&mut self, ui: &mut egui::Ui, ctx: &DiffContext<'_>) {
        let egui_ctx = ui.ctx().clone();
        let dark_mode = ui.visuals().dark_mode;
        let busy = self.snapshot_rx.is_some() || self.diff_rx.is_some() || self.table_diff_rx.is_some();
        let mut leave = false;
        if modal::page_escape(&egui_ctx) {
            if self.active_table.is_some() {
                self.active_table = None;
            } else {
                leave = true;
            }
        }

        let mut take_snap = false;
        ui.horizontal(|ui| {
            ui.heading("Patch diff");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                leave |= modal::page_close(ui);
                let can_snap = ctx.index.is_some() && !busy;
                let resp = action_button(ui, "Take snapshot", Kind::Secondary, can_snap);
                if resp
                    .on_disabled_hover_text("Open a GGPK file or Steam folder first")
                    .clicked()
                {
                    take_snap = true;
                }
            });
        });
        ui.add_space(4.0);
        ui.separator();
        ui.spacing_mut().item_spacing.y = 5.0;

        self.ensure_defaults(ctx.index.is_some(), ctx.patch_version);

        let mut pending = if self.active_table.is_none() {
            self.show_compare_bar(ui, ctx)
        } else {
            None
        };

        if let Some((msg, is_error)) = &self.status {
            let color = if *is_error {
                tab_color(DiffTab::Removed, dark_mode)
            } else {
                muted(dark_mode)
            };
            ui.label(egui::RichText::new(msg).size(11.5).color(color));
        }

        if self.active_table.is_some() {
            self.show_table_diff(ui, ctx);
        } else if self.completed.is_some() {
            if let Some(a) = self.show_file_results(ui, ctx) {
                pending = Some(a);
            }
        }

        if leave {
            self.open = false;
        }
        if take_snap {
            if let Some(index) = ctx.index {
                self.start_take_snapshot(&egui_ctx, Arc::clone(index), ctx.patch_version.to_string(), ctx.source.to_string());
            }
        }
        match pending {
            Some(PageAction::Compare) => {
                if let (Some(base), Some(target)) = (&self.base, &self.target) {
                    if let (Some(old_req), Some(new_req)) = (self.build_request(base, ctx), self.build_request(target, ctx)) {
                        self.start_compare(&egui_ctx, old_req, new_req);
                    }
                }
            }
            Some(PageAction::DeleteSnapshot(i)) => {
                if let Some(snap) = self.snapshots.get(i) {
                    match std::fs::remove_file(&snap.path) {
                        Ok(()) => self.status = Some(("Snapshot deleted".to_string(), false)),
                        Err(e) => self.status = Some((format!("Delete failed: {}", e), true)),
                    }
                }
                self.confirm_delete = None;
                self.refresh();
            }
            Some(PageAction::DiffTable(path, hash)) => {
                self.start_table_diff(&egui_ctx, path, hash, ctx);
            }
            None => {}
        }
    }
}

enum PageAction {
    Compare,
    DeleteSnapshot(usize),
    DiffTable(String, u64),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_query_supports_extensions_folders_terms_and_exclusions() {
        let q = Query::parse("mods *.datc64 data/ !french");
        assert!(matches_query("data/balance/mods.datc64", &q));
        assert!(!matches_query("data/french/mods.datc64", &q));
        assert!(!matches_query("data/balance/mods.txt", &q));
        assert!(!matches_query("metadata/mods.datc64", &q));
    }

    #[test]
    fn format_delta_formats_positive_negative_and_zero() {
        assert_eq!(format_delta(0), "0 B");
        assert_eq!(format_delta(2048), "+2.0 KB");
        assert_eq!(format_delta(-512), "-512 B");
    }

    #[test]
    fn diff_page_renders_summary_and_table_diff_views() {
        use crate::dat::diff::{CellChange, RowChange};
        use crate::ui::patch_page::painted_text;

        let mut win = DiffWindow::default();
        win.open = true;
        let result = DiffResult {
            modified: vec![DiffEntry {
                path_hash: 42,
                path: "data/balance/mods.datc64".to_string(),
                old_size: Some(1000),
                new_size: Some(1250),
            }],
            added: vec![DiffEntry {
                path_hash: 43,
                path: "art/icon.dds".to_string(),
                old_size: None,
                new_size: Some(4096),
            }],
            removed: vec![],
            touched: vec![],
            same_size_dat_promoted: 1,
            unchanged_dat_filtered: 5,
            tables_only: false,
        };
        let folders = result.folder_breakdown();
        let net_delta = result.net_size_delta();
        win.completed = Some(CompletedDiff {
            old_label: "0.5.5.3".to_string(),
            new_label: "Current (0.5.5.4)".to_string(),
            old_version: "0.5.5.3".to_string(),
            new_version: "0.5.5.4".to_string(),
            old_tables: TableSideSource::Stored("0.5.5.3".to_string()),
            new_tables: TableSideSource::CurrentInstall,
            result,
            folders,
            net_delta,
            can_diff_rows: true,
        });
        let ctx = DiffContext {
            index: None,
            reader: None,
            steam: None,
            cdn: None,
            schema: None,
            patch_version: "0.5.5.4",
            source: "",
        };
        let win = std::cell::RefCell::new(win);
        let text = painted_text(|ui| {
            win.borrow_mut().show(ui, &ctx);
        });
        for expected in ["Patch diff", "0.5.5.3  ->  Current (0.5.5.4)", "MODIFIED", "NET SIZE", "data/balance/mods.datc64", "Diff rows"] {
            assert!(text.contains(expected), "missing {:?} in:\n{}", expected, text);
        }

        win.borrow_mut().active_table = Some(ActiveTableDiff {
            path_hash: 42,
            diff: TableDiff {
                table_name: "Mods".to_string(),
                old_rows: 100,
                new_rows: 101,
                old_row_len: Some(32),
                new_row_len: Some(32),
                key_column: Some("Id".to_string()),
                layout_note: None,
                added: vec![],
                removed: vec![],
                modified: vec![RowChange {
                    key: "ModLife1".to_string(),
                    label: Some("of Life".to_string()),
                    old_row: 0,
                    new_row: 0,
                    cells: vec![CellChange {
                        column: "Stat1Max".to_string(),
                        old_val: "10".to_string(),
                        new_val: "15".to_string(),
                    }],
                }],
                column_counts: vec![("Stat1Max".to_string(), 1)],
            },
            tab: TableDiffTab::Modified,
            filter: String::new(),
            column_filter: None,
            cached_tab: TableDiffTab::Modified,
            cached_filter: String::new(),
            cached_column: None,
            cached_rows: Vec::new(),
            cache_valid: false,
        });
        let table_text = painted_text(|ui| {
            win.borrow_mut().show(ui, &ctx);
        });
        for expected in ["← Back to file diff", "Mods", "Matched by Id", "ModLife1 (of Life)", "Stat1Max", "10", "15"] {
            assert!(table_text.contains(expected), "missing {:?} in:\n{}", expected, table_text);
        }
    }
}
