use crate::bundles::index::Index;
use crate::ggpk::reader::GgpkReader;
use crate::ui::components::{hint, modal, thousands};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread;

const ROW_HEIGHT: f32 = 22.0;
const INDENT_STEP: f32 = 14.0;
const TREE_ZSTD_MAGIC: &[u8; 8] = b"GGPKTRZ1";

type FilterPayload = (Vec<bool>, Vec<u32>, usize, u64, Vec<u64>);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlatNode {
    pub name: String,
    pub children: Vec<usize>,
    pub file_hash: Option<u64>,
    pub parent: Option<usize>,
}

#[derive(Clone, Copy)]
struct VisibleRow {
    node_idx: usize,
    depth: u16,
    is_dir: bool,
    is_expanded: bool,
}

#[derive(Clone, PartialEq)]
enum Viewing {
    File(u64),
    Folder(String),
}

impl Viewing {
    fn of(selection: &Option<crate::ui::app::FileSelection>) -> Option<Self> {
        match selection {
            Some(crate::ui::app::FileSelection::BundleFile(hash)) => Some(Self::File(*hash)),
            Some(crate::ui::app::FileSelection::Folder { path, .. }) => Some(Self::Folder(path.clone())),
            _ => None,
        }
    }
}

pub enum TreeViewAction {
    None,
    Select,
    RequestExport {
        hashes: Vec<u64>,
        immediate_hashes: Option<Vec<u64>>,
        name: String,
        is_folder: bool,
        settings: Option<crate::export::ExportSettings>,
    },
}

pub struct TreeView {
    reader: Option<Arc<GgpkReader>>,
    pub nodes: Vec<FlatNode>,
    root_id: Option<usize>,

    hash_to_node: HashMap<u64, usize>,
    subtree_files: Vec<u32>,
    filter_meta: Arc<Vec<(usize, Option<u64>)>>,

    expanded: HashSet<usize>,
    filter_collapsed: HashSet<usize>,
    visible: Vec<VisibleRow>,
    visible_dirty: bool,
    open_row_index: Option<usize>,
    scroll_to_row: Option<usize>,
    has_focus: bool,

    search_term: String,
    active_search_term: String,
    search_tx: Option<Sender<FilterPayload>>,
    search_rx: Option<Receiver<FilterPayload>>,
    matched_results: Vec<bool>,
    matched_descendants: Vec<u32>,
    match_count: usize,
    is_searching: bool,
    search_generation: u64,
    search_index: Option<Arc<Index>>,
    typed: String,
    typed_at: Option<std::time::Instant>,

    schema_sig: Option<(u64, usize, usize)>,
    schema_tables: HashSet<String>,

    viewing: Option<Viewing>,
    open_path: Vec<usize>,
}

impl Default for TreeView {
    fn default() -> Self {
        Self {
            reader: None,
            nodes: Vec::new(),
            root_id: None,
            hash_to_node: HashMap::new(),
            subtree_files: Vec::new(),
            filter_meta: Arc::new(Vec::new()),
            expanded: HashSet::new(),
            filter_collapsed: HashSet::new(),
            visible: Vec::new(),
            visible_dirty: true,
            open_row_index: None,
            scroll_to_row: None,
            has_focus: false,
            search_term: String::new(),
            active_search_term: String::new(),
            search_tx: None,
            search_rx: None,
            matched_results: Vec::new(),
            matched_descendants: Vec::new(),
            match_count: 0,
            is_searching: false,
            search_generation: 0,
            search_index: None,
            typed: String::new(),
            typed_at: None,
            schema_sig: None,
            schema_tables: HashSet::new(),
            viewing: None,
            open_path: Vec::new(),
        }
    }
}

fn format_compact_count(n: u32) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{}k", n / 1_000)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn format_file_size(size: u32) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    let s = size as f64;
    if s >= MB {
        format!("{:.1} MB", s / MB)
    } else if s >= KB {
        format!("{:.1} KB", s / KB)
    } else {
        format!("{} B", size)
    }
}

fn filter_nodes(nodes: &[(usize, Option<u64>)], index: &Index, query: &crate::search::Query) -> (Vec<bool>, Vec<u32>, usize, Vec<u64>) {
    let (hits, _) = crate::search::matches(index, query, crate::search::Mode::Exact, &|_| 0);
    let count = hits.len();
    let matched_hashes: Vec<u64> = crate::search::rank(index, hits, 20_000).iter().map(|hit| hit.hash).collect();
    let matched: HashSet<u64> = matched_hashes.iter().copied().collect();
    let results: Vec<bool> = nodes.iter().map(|(_, hash)| hash.is_some_and(|h| matched.contains(&h))).collect();
    let mut descendants = vec![0u32; nodes.len()];
    for id in (1..nodes.len()).rev() {
        let here = u32::from(results[id]) + descendants[id];
        if here > 0 {
            if let Some(parent) = descendants.get_mut(nodes[id].0) {
                *parent = parent.saturating_add(here);
            }
        }
    }
    (results, descendants, count, matched_hashes)
}

fn build_indexes(nodes: &[FlatNode]) -> (HashMap<u64, usize>, Vec<u32>, Arc<Vec<(usize, Option<u64>)>>) {
    let mut hash_to_node = HashMap::with_capacity(nodes.len());
    let mut subtree_files = vec![0u32; nodes.len()];
    let mut meta = Vec::with_capacity(nodes.len());
    for (idx, node) in nodes.iter().enumerate() {
        if let Some(h) = node.file_hash {
            hash_to_node.insert(h, idx);
            subtree_files[idx] = 1;
        }
        meta.push((node.parent.unwrap_or(0), node.file_hash));
    }
    for idx in (1..nodes.len()).rev() {
        let count = subtree_files[idx];
        if count > 0 {
            if let Some(parent) = nodes[idx].parent {
                if let Some(slot) = subtree_files.get_mut(parent) {
                    *slot = slot.saturating_add(count);
                }
            }
        }
    }
    (hash_to_node, subtree_files, Arc::new(meta))
}

fn draw_chevron(painter: &egui::Painter, center: egui::Pos2, expanded: bool, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.3_f32, color);
    if expanded {
        let a = egui::pos2(center.x - 3.5, center.y - 1.5);
        let b = egui::pos2(center.x, center.y + 2.5);
        let c = egui::pos2(center.x + 3.5, center.y - 1.5);
        painter.line_segment([a, b], stroke);
        painter.line_segment([b, c], stroke);
    } else {
        let a = egui::pos2(center.x - 1.5, center.y - 3.5);
        let b = egui::pos2(center.x + 2.5, center.y);
        let c = egui::pos2(center.x - 1.5, center.y + 3.5);
        painter.line_segment([a, b], stroke);
        painter.line_segment([b, c], stroke);
    }
}

fn truncated_job(text: &str, color: egui::Color32, max_width: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        text,
        0.0,
        egui::TextFormat::simple(egui::FontId::proportional(13.0), color),
    );
    job.wrap = egui::text::TextWrapping {
        max_width: max_width.max(24.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    job
}

impl TreeView {
    pub fn is_searching(&self) -> bool {
        self.is_searching
    }

    pub fn can_locate_open(&self) -> bool {
        !self.open_path.is_empty()
    }

    pub fn has_expanded_folders(&self) -> bool {
        !self.expanded.is_empty() || (!self.active_search_term.is_empty() && self.match_count < 500)
    }

    pub fn collapse_all(&mut self) {
        self.expanded.clear();
        if !self.active_search_term.is_empty() && self.match_count < 500 {
            if let Some(root_id) = self.root_id {
                for &child in &self.nodes[root_id].children {
                    if self.nodes[child].file_hash.is_none() {
                        self.filter_collapsed.insert(child);
                    }
                }
            }
        }
        self.visible_dirty = true;
    }

    pub fn locate_open(&mut self) {
        if self.open_path.is_empty() {
            return;
        }
        self.expand_open_path();
        self.rebuild_visible_if_needed();
        self.scroll_to_row = self.open_row_index;
    }

    pub fn set_search_index(&mut self, index: Option<Arc<Index>>) {
        self.search_index = index;
    }

    pub fn set_filter(&mut self, text: &str) {
        self.search_term = text.to_string();
        self.typed = self.search_term.clone();
        self.typed_at = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(1));
    }

    pub fn new(reader: Arc<GgpkReader>) -> Self {
        Self {
            reader: Some(reader),
            ..Default::default()
        }
    }

    pub fn new_bundled(reader: Option<Arc<GgpkReader>>, index: &Index) -> Self {
        let nodes = Self::build_flat_tree(index);
        Self::new_with_nodes(reader, nodes)
    }

    pub fn new_with_nodes(reader: Option<Arc<GgpkReader>>, nodes: Vec<FlatNode>) -> Self {
        let root_id = if nodes.is_empty() { None } else { Some(0) };
        let (hash_to_node, subtree_files, filter_meta) = build_indexes(&nodes);
        let (tx, rx) = channel();
        Self {
            reader,
            nodes,
            root_id,
            hash_to_node,
            subtree_files,
            filter_meta,
            search_tx: Some(tx),
            search_rx: Some(rx),
            visible_dirty: true,
            ..Default::default()
        }
    }

    pub fn save_nodes_to_cache<P: AsRef<std::path::Path>>(&self, path: P) -> std::io::Result<()> {
        let file = std::fs::File::create(path)?;
        let mut writer = std::io::BufWriter::new(file);
        writer.write_all(TREE_ZSTD_MAGIC)?;
        let mut encoder = zstd::stream::write::Encoder::new(writer, 3)?;
        bincode::serialize_into(&mut encoder, &self.nodes).map_err(std::io::Error::other)?;
        encoder.finish()?;
        Ok(())
    }

    pub fn load_nodes_from_cache<P: AsRef<std::path::Path>>(path: P) -> std::io::Result<Vec<FlatNode>> {
        let file = std::fs::File::open(path)?;
        let mut reader = std::io::BufReader::new(file);
        let mut magic = [0u8; 8];
        reader.read_exact(&mut magic)?;
        if &magic == TREE_ZSTD_MAGIC {
            let decoder = zstd::stream::read::Decoder::new(reader)?;
            bincode::deserialize_from(decoder).map_err(std::io::Error::other)
        } else {
            bincode::deserialize_from(magic.as_slice().chain(reader)).map_err(std::io::Error::other)
        }
    }

    fn node_path(&self, node_idx: usize) -> String {
        if node_idx >= self.nodes.len() {
            return String::new();
        }
        let mut parts = Vec::new();
        let mut current = Some(node_idx);
        while let Some(idx) = current {
            if idx >= self.nodes.len() {
                break;
            }
            let name = &self.nodes[idx].name;
            if idx != 0 && !name.is_empty() {
                parts.push(name.as_str());
            }
            current = self.nodes[idx].parent;
        }
        parts.reverse();
        parts.join("/")
    }

    fn path_to(&self, viewing: &Option<Viewing>) -> Vec<usize> {
        let root = self.root_id;
        let target = match viewing {
            Some(Viewing::File(hash)) => self.hash_to_node.get(hash).copied(),
            Some(Viewing::Folder(path)) => root.and_then(|root| {
                path.split('/').filter(|part| !part.is_empty()).try_fold(root, |at, part| {
                    self.nodes[at]
                        .children
                        .iter()
                        .copied()
                        .find(|&child| self.nodes[child].file_hash.is_none() && self.nodes[child].name == part)
                })
            }),
            None => None,
        };
        let mut path: Vec<usize> = std::iter::successors(target, |&at| self.nodes[at].parent)
            .take_while(|&at| Some(at) != root)
            .collect();
        path.reverse();
        path
    }

    fn build_flat_tree(index: &Index) -> Vec<FlatNode> {
        let start = std::time::Instant::now();
        let mut paths: Vec<(&u64, &crate::bundles::index::FileInfo)> = index.files.iter().collect();
        paths.sort_unstable_by(|a, b| a.1.path.cmp(&b.1.path));

        let mut nodes = Vec::with_capacity(index.files.len() + index.files.len() / 8 + 1);
        nodes.push(FlatNode {
            name: "Bundles".to_string(),
            children: Vec::new(),
            file_hash: None,
            parent: None,
        });

        let mut stack: Vec<usize> = vec![0];
        for (hash, info) in paths {
            let mut parts = info.path.split('/').filter(|s| !s.is_empty()).peekable();
            let mut depth = 0;
            let mut matched = true;

            while let Some(part) = parts.next() {
                if matched {
                    if depth < stack.len() - 1 {
                        let node_idx = stack[depth + 1];
                        if nodes[node_idx].name == part {
                            depth += 1;
                            continue;
                        }
                    }
                    stack.truncate(depth + 1);
                    matched = false;
                }

                let is_file = parts.peek().is_none();
                let parent_idx = *stack.last().unwrap();
                let new_idx = nodes.len();
                nodes.push(FlatNode {
                    name: part.to_string(),
                    children: Vec::new(),
                    file_hash: is_file.then_some(*hash),
                    parent: Some(parent_idx),
                });
                nodes[parent_idx].children.push(new_idx);
                if !is_file {
                    stack.push(new_idx);
                }
            }

            if matched {
                stack.truncate(depth + 1);
            }
        }

        // Detach each children vec to sort by directory-first + name without cloning strings.
        for i in 0..nodes.len() {
            if nodes[i].children.len() > 1 {
                let mut children = std::mem::take(&mut nodes[i].children);
                children.sort_unstable_by(|&a, &b| {
                    let (na, nb) = (&nodes[a], &nodes[b]);
                    let a_dir = na.file_hash.is_none() || !na.children.is_empty();
                    let b_dir = nb.file_hash.is_none() || !nb.children.is_empty();
                    b_dir.cmp(&a_dir).then_with(|| na.name.cmp(&nb.name))
                });
                nodes[i].children = children;
            }
        }
        println!("Tree Build took {:?}", start.elapsed());
        nodes
    }

    fn ensure_schema_cache(&mut self, schema: Option<&crate::dat::schema::Schema>) {
        let Some(s) = schema else {
            if self.schema_sig.is_some() {
                self.schema_sig = None;
                self.schema_tables.clear();
            }
            return;
        };
        let custom_count = s.tables.iter().filter(|t| t.custom).count();
        let sig = (s.created_at, s.tables.len(), custom_count);
        if self.schema_sig == Some(sig) {
            return;
        }
        self.schema_tables = s.tables.iter().map(|t| t.name.to_ascii_lowercase()).collect();
        self.schema_sig = Some(sig);
    }

    fn is_dir_expanded(&self, node_idx: usize) -> bool {
        if !self.active_search_term.is_empty() && self.match_count < 500 {
            !self.filter_collapsed.contains(&node_idx)
        } else {
            self.expanded.contains(&node_idx)
        }
    }

    fn set_dir_expanded(&mut self, node_idx: usize, open: bool) {
        if !self.active_search_term.is_empty() && self.match_count < 500 {
            if open {
                self.filter_collapsed.remove(&node_idx);
            } else {
                self.filter_collapsed.insert(node_idx);
            }
        } else if open {
            self.expanded.insert(node_idx);
        } else {
            self.expanded.remove(&node_idx);
        }
        self.visible_dirty = true;
    }

    fn expand_open_path(&mut self) {
        for &node_idx in &self.open_path {
            if self.nodes.get(node_idx).is_some_and(|n| n.file_hash.is_none()) && self.open_path.last() != Some(&node_idx) {
                self.expanded.insert(node_idx);
                self.filter_collapsed.remove(&node_idx);
            }
        }
        self.visible_dirty = true;
    }

    fn set_subtree_expanded(&mut self, root_idx: usize, open: bool) {
        let mut stack = vec![root_idx];
        let mut visited = 0usize;
        while let Some(idx) = stack.pop() {
            if visited >= 2000 {
                break;
            }
            if self.nodes[idx].file_hash.is_none() {
                self.set_dir_expanded(idx, open);
                visited += 1;
                for &child in &self.nodes[idx].children {
                    if self.nodes[child].file_hash.is_none() {
                        stack.push(child);
                    }
                }
            }
        }
    }

    fn rebuild_visible_if_needed(&mut self) {
        if !self.visible_dirty {
            return;
        }
        self.visible.clear();
        self.open_row_index = None;
        let Some(root_id) = self.root_id else {
            self.visible_dirty = false;
            return;
        };
        if self.nodes.is_empty() {
            self.visible_dirty = false;
            return;
        }

        let filtering = !self.active_search_term.is_empty();
        let active_node = self.open_path.last().copied();
        let mut stack: Vec<(usize, u16)> = Vec::new();
        for &child in self.nodes[root_id].children.iter().rev() {
            stack.push((child, 0));
        }

        while let Some((node_idx, depth)) = stack.pop() {
            if filtering {
                let matched = self.matched_results.get(node_idx).copied().unwrap_or(false);
                let below = self.matched_descendants.get(node_idx).copied().unwrap_or(0);
                if !matched && below == 0 {
                    continue;
                }
            }
            let node = &self.nodes[node_idx];
            let is_dir = node.file_hash.is_none();
            let is_expanded = is_dir && self.is_dir_expanded(node_idx);
            if active_node == Some(node_idx) {
                self.open_row_index = Some(self.visible.len());
            }
            self.visible.push(VisibleRow {
                node_idx,
                depth,
                is_dir,
                is_expanded,
            });
            if is_expanded {
                let next_depth = depth.saturating_add(1);
                for &child in node.children.iter().rev() {
                    stack.push((child, next_depth));
                }
            }
        }

        self.visible_dirty = false;
    }

    fn select_node(&self, node_idx: usize, selected_file: &mut Option<crate::ui::app::FileSelection>, action: &mut TreeViewAction) {
        let node = &self.nodes[node_idx];
        if let Some(hash) = node.file_hash {
            *selected_file = Some(crate::ui::app::FileSelection::BundleFile(hash));
            *action = TreeViewAction::Select;
        } else {
            let mut hashes = Vec::new();
            self.collect_immediate_hashes(node_idx, &mut hashes);
            *selected_file = Some(crate::ui::app::FileSelection::Folder {
                hashes,
                name: node.name.clone(),
                path: self.node_path(node_idx),
            });
            *action = TreeViewAction::Select;
        }
    }

    fn handle_keyboard(
        &mut self,
        ctx: &egui::Context,
        selected_file: &mut Option<crate::ui::app::FileSelection>,
        action: &mut TreeViewAction,
    ) {
        if !self.has_focus || self.visible.is_empty() || ctx.wants_keyboard_input() {
            return;
        }
        let (down, up, right, left, enter) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowRight),
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::Enter),
            )
        });
        if !(down || up || right || left || enter) {
            return;
        }

        let current = self.open_row_index.unwrap_or(0).min(self.visible.len() - 1);
        if down {
            let next = (current + 1).min(self.visible.len() - 1);
            let node_idx = self.visible[next].node_idx;
            self.select_node(node_idx, selected_file, action);
            self.scroll_to_row = Some(next);
        } else if up {
            let prev = current.saturating_sub(1);
            let node_idx = self.visible[prev].node_idx;
            self.select_node(node_idx, selected_file, action);
            self.scroll_to_row = Some(prev);
        } else if right {
            let row = self.visible[current];
            if row.is_dir {
                if !row.is_expanded {
                    self.set_dir_expanded(row.node_idx, true);
                } else if current + 1 < self.visible.len() && self.visible[current + 1].depth > row.depth {
                    let child_idx = self.visible[current + 1].node_idx;
                    self.select_node(child_idx, selected_file, action);
                    self.scroll_to_row = Some(current + 1);
                }
            }
        } else if left {
            let row = self.visible[current];
            if row.is_dir && row.is_expanded {
                self.set_dir_expanded(row.node_idx, false);
            } else if let Some(parent_node) = self.nodes[row.node_idx].parent {
                if Some(parent_node) != self.root_id {
                    if let Some(parent_row) = self.visible[..current].iter().rposition(|r| r.node_idx == parent_node) {
                        self.select_node(parent_node, selected_file, action);
                        self.scroll_to_row = Some(parent_row);
                    }
                }
            }
        } else if enter {
            let row = self.visible[current];
            if row.is_dir {
                self.set_dir_expanded(row.node_idx, !row.is_expanded);
            } else {
                self.select_node(row.node_idx, selected_file, action);
            }
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        selected_file: &mut Option<crate::ui::app::FileSelection>,
        schema: Option<&crate::dat::schema::Schema>,
    ) -> TreeViewAction {
        let mut action = TreeViewAction::None;
        let mut trigger_search = false;
        let dark_mode = ui.visuals().dark_mode;
        let label_color = modal::shade(dark_mode, [113, 113, 122], [80, 80, 90]);

        self.ensure_schema_cache(schema);

        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("FILTER TREE")
                    .monospace()
                    .size(10.5)
                    .color(label_color),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.is_searching {
                    ui.spinner();
                } else if !self.active_search_term.is_empty() {
                    ui.label(
                        egui::RichText::new(format!("{} matches", thousands(self.match_count)))
                            .size(10.5)
                            .monospace()
                            .color(label_color),
                    );
                }
            });
        });

        // Fix the filter row's outer width so TextEdit margin + clear button cannot grow SidePanel frame-over-frame.
        let row_w = ui.available_width().max(80.0);
        ui.allocate_ui_with_layout(
            egui::vec2(row_w, 24.0),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                let has_text = !self.search_term.is_empty();
                if has_text {
                    if ui
                        .add_sized([20.0, 20.0], egui::Button::new(egui::RichText::new("×").size(12.0)).frame(false))
                        .on_hover_text("Clear filter")
                        .clicked()
                    {
                        self.search_term.clear();
                        self.typed.clear();
                        trigger_search = true;
                    }
                }
                let edit_w = ui.available_width().max(40.0);
                let response = ui.add_sized(
                    [edit_w, 22.0],
                    egui::TextEdit::singleline(&mut self.search_term)
                        .id(ui.make_persistent_id("search_box"))
                        .hint_text(hint(ui, "name  *.ext  folder/  !word"))
                        .desired_width(f32::INFINITY),
                );
                if response.gained_focus() {
                    self.has_focus = false;
                }
                if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    trigger_search = true;
                }
            },
        );

        if self.search_term != self.typed {
            self.typed = self.search_term.clone();
            self.typed_at = Some(std::time::Instant::now());
        }
        let wanted = self.search_term.trim();
        if wanted != self.active_search_term && !trigger_search && (wanted.is_empty() || wanted.len() >= 2) {
            match self.typed_at.is_some_and(|at| at.elapsed() >= std::time::Duration::from_millis(300)) {
                true => trigger_search = true,
                false => ui.ctx().request_repaint_after(std::time::Duration::from_millis(100)),
            }
        }

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(2.0);

        if let Some(rx) = &self.search_rx {
            while let Ok((results, descendants, count, gen, matched_hashes)) = rx.try_recv() {
                if gen == self.search_generation {
                    self.matched_results = results;
                    self.matched_descendants = descendants;
                    self.match_count = count;
                    self.is_searching = false;
                    self.filter_collapsed.clear();
                    self.visible_dirty = true;

                    *selected_file = Some(crate::ui::app::FileSelection::SearchResults {
                        term: self.active_search_term.clone(),
                        hashes: matched_hashes,
                    });
                }
            }
        }

        if trigger_search {
            self.active_search_term = self.search_term.trim().to_string();
            self.search_generation += 1;
            let query = crate::search::Query::parse(&self.active_search_term);

            if let (false, Some(tx), Some(index)) = (query.is_empty(), &self.search_tx, &self.search_index) {
                let (tx, index, gen_id, ctx) = (tx.clone(), Arc::clone(index), self.search_generation, ui.ctx().clone());
                let nodes = Arc::clone(&self.filter_meta);
                self.is_searching = true;

                thread::spawn(move || {
                    let (results, descendants, count, matched_hashes) = filter_nodes(&nodes, &index, &query);
                    let _ = tx.send((results, descendants, count, gen_id, matched_hashes));
                    ctx.request_repaint();
                });
            } else {
                self.is_searching = false;
                self.matched_results.clear();
                self.matched_descendants.clear();
                self.filter_collapsed.clear();
                self.match_count = 0;
                self.visible_dirty = true;
            }
        }

        let viewing = Viewing::of(selected_file);
        if viewing != self.viewing {
            self.open_path = self.path_to(&viewing);
            self.viewing = viewing;
            if !self.open_path.is_empty() {
                self.expand_open_path();
                self.rebuild_visible_if_needed();
                self.scroll_to_row = self.open_row_index;
            } else {
                self.open_row_index = None;
            }
        }

        self.rebuild_visible_if_needed();
        self.handle_keyboard(ui.ctx(), selected_file, &mut action);
        self.rebuild_visible_if_needed();

        let mut pending_toggle: Option<(usize, bool)> = None;
        let mut pending_subtree: Option<(usize, bool)> = None;
        let mut pending_filter: Option<String> = None;
        let mut clicked_any_row = false;

        ui.push_id("tree_scroll", |ui| {
            // Must be set before show_rows so ScrollArea uses ROW_HEIGHT without outer item_spacing.
            ui.spacing_mut().item_spacing.y = 0.0;
            if self.root_id.is_some() && !self.nodes.is_empty() {
                let total_rows = self.visible.len();
                let scroll_target = self.scroll_to_row.take();
                let open_node = self.open_path.last().copied();
                let open_row_idx = self.open_row_index;
                let filtering = !self.active_search_term.is_empty();

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .drag_to_scroll(false)
                    .show_rows(ui, ROW_HEIGHT, total_rows, |ui, row_range| {
                        let avail_w = ui.available_width();
                        let top_y = ui.min_rect().top();

                        if let Some(target_idx) = scroll_target {
                            let target_y = top_y + target_idx as f32 * ROW_HEIGHT;
                            let target_rect = egui::Rect::from_min_size(
                                egui::pos2(ui.min_rect().left(), target_y),
                                egui::vec2(avail_w.max(1.0), ROW_HEIGHT),
                            );
                            ui.scroll_to_rect(target_rect, Some(egui::Align::Center));
                        }

                        if total_rows == 0 && filtering && !self.is_searching {
                            ui.add_space(8.0);
                            ui.label(egui::RichText::new("No matching files").size(12.0).color(label_color));
                            return;
                        }

                        let guide_dim = modal::shade(dark_mode, [36, 36, 42], [224, 224, 232]);
                        let guide_lit = modal::shade(dark_mode, [120, 120, 130], [130, 130, 142]);
                        let active_fill = modal::shade(dark_mode, [40, 40, 46], [220, 225, 238]);
                        let active_bar = modal::shade(dark_mode, [236, 236, 240], [24, 24, 28]);
                        let hover_fill = modal::shade(dark_mode, [26, 26, 30], [234, 236, 242]);
                        let count_color = modal::shade(dark_mode, [104, 104, 114], [128, 128, 138]);
                        let chevron_color = modal::shade(dark_mode, [132, 132, 142], [100, 100, 112]);

                        for row_idx in row_range {
                            let row = self.visible[row_idx];
                            let node = &self.nodes[row.node_idx];
                            let is_viewing = open_node == Some(row.node_idx);
                            let on_path = !is_viewing && self.open_path.contains(&row.node_idx);

                            let (rect, response) = ui.allocate_exact_size(egui::vec2(avail_w, ROW_HEIGHT), egui::Sense::click());
                            if is_viewing {
                                ui.painter().rect_filled(rect, 0.0, active_fill);
                                ui.painter().rect_filled(
                                    egui::Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())),
                                    0.0,
                                    active_bar,
                                );
                            } else if response.hovered() {
                                ui.painter().rect_filled(rect, 3.0, hover_fill);
                            }

                            for level in 0..row.depth as usize {
                                let gx = ui.painter().round_to_pixel_center(rect.left() + 8.0 + level as f32 * INDENT_STEP);
                                let lit = open_row_idx.is_some_and(|open_r| row_idx <= open_r)
                                    && self.open_path.get(level).is_some_and(|&anc| {
                                        let mut cur = Some(row.node_idx);
                                        let mut inside = false;
                                        while let Some(c) = cur {
                                            if c == anc {
                                                inside = true;
                                                break;
                                            }
                                            cur = self.nodes[c].parent;
                                        }
                                        inside
                                    });
                                let col = if lit { guide_lit } else { guide_dim };
                                ui.painter().line_segment(
                                    [egui::pos2(gx, rect.top()), egui::pos2(gx, rect.bottom())],
                                    egui::Stroke::new(1.0_f32, col),
                                );
                            }

                            let indent_x = rect.left() + 6.0 + row.depth as f32 * INDENT_STEP;

                            if row.is_dir {
                                let chevron_rect = egui::Rect::from_min_size(
                                    egui::pos2(indent_x, rect.top()),
                                    egui::vec2(16.0, ROW_HEIGHT),
                                );
                                draw_chevron(ui.painter(), chevron_rect.center(), row.is_expanded, chevron_color);

                                let count_val = if filtering {
                                    self.matched_descendants.get(row.node_idx).copied().unwrap_or(0)
                                } else {
                                    self.subtree_files.get(row.node_idx).copied().unwrap_or(0)
                                };
                                let count_text = format_compact_count(count_val);
                                let count_galley = ui.painter().layout_no_wrap(
                                    count_text,
                                    egui::FontId::monospace(10.0),
                                    count_color,
                                );
                                let count_w = count_galley.size().x + 8.0;

                                let text_x = indent_x + 17.0;
                                let text_w = (rect.right() - text_x - count_w - 4.0).max(20.0);
                                let text_color = match (dark_mode, is_viewing || on_path) {
                                    (true, true) => egui::Color32::from_rgb(236, 236, 240),
                                    (true, false) => egui::Color32::from_rgb(200, 200, 206),
                                    (false, true) => egui::Color32::from_rgb(20, 20, 24),
                                    (false, false) => egui::Color32::from_rgb(40, 40, 48),
                                };
                                let name_galley = ui.fonts(|f| f.layout_job(truncated_job(&node.name, text_color, text_w)));
                                ui.painter().galley(
                                    egui::pos2(text_x, rect.center().y - name_galley.size().y * 0.5),
                                    name_galley,
                                    text_color,
                                );
                                ui.painter().galley(
                                    egui::pos2(rect.right() - count_galley.size().x - 10.0, rect.center().y - count_galley.size().y * 0.5),
                                    count_galley,
                                    count_color,
                                );

                                if response.clicked() {
                                    clicked_any_row = true;
                                    let on_chevron = response
                                        .interact_pointer_pos()
                                        .is_some_and(|p| p.x <= chevron_rect.right() + 2.0);
                                    pending_toggle = Some((row.node_idx, !row.is_expanded));
                                    if !on_chevron {
                                        self.select_node(row.node_idx, selected_file, &mut action);
                                    }
                                }

                                let response = response.on_hover_ui_at_pointer(|ui| {
                                    let path = self.node_path(row.node_idx);
                                    ui.label(egui::RichText::new(path).monospace().size(11.0));
                                    ui.label(
                                        egui::RichText::new(format!("{} files", thousands(count_val as usize)))
                                            .size(11.0)
                                            .color(label_color),
                                    );
                                });

                                response.context_menu(|ui| {
                                    if ui.button("Export Folder...").clicked() {
                                        let mut immediate_hashes = Vec::new();
                                        self.collect_immediate_hashes(row.node_idx, &mut immediate_hashes);
                                        let mut hashes = Vec::new();
                                        self.collect_hashes(row.node_idx, &mut hashes);
                                        action = TreeViewAction::RequestExport {
                                            hashes,
                                            immediate_hashes: Some(immediate_hashes),
                                            name: node.name.clone(),
                                            is_folder: true,
                                            settings: None,
                                        };
                                        ui.close_menu();
                                    }
                                    if ui.button("Filter to this folder").clicked() {
                                        pending_filter = Some(format!("{}/", self.node_path(row.node_idx)));
                                        ui.close_menu();
                                    }
                                    if ui.button("Copy folder path").clicked() {
                                        ui.ctx().copy_text(self.node_path(row.node_idx));
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    if ui.button("Expand all inside").clicked() {
                                        pending_subtree = Some((row.node_idx, true));
                                        ui.close_menu();
                                    }
                                    if ui.button("Collapse all inside").clicked() {
                                        pending_subtree = Some((row.node_idx, false));
                                        ui.close_menu();
                                    }
                                });
                            } else if let Some(hash) = node.file_hash {
                                let dot_center = egui::pos2(indent_x + 8.0, rect.center().y);
                                let kind = crate::ui::file_kind::FileKind::of(&node.name);
                                crate::ui::file_kind::dot(ui.painter(), dot_center, kind, dark_mode);

                                let mut text_color = modal::shade(dark_mode, [220, 220, 226], [30, 30, 36]);
                                let mut schema_note: Option<&str> = None;
                                if crate::ui::file_kind::is_table(&node.name) && self.schema_sig.is_some() {
                                    let stem = node
                                        .name
                                        .rsplit_once('.')
                                        .map(|(s, _)| s)
                                        .unwrap_or(&node.name)
                                        .to_ascii_lowercase();
                                    if !self.schema_tables.contains(&stem) {
                                        let empty = self
                                            .search_index
                                            .as_ref()
                                            .and_then(|index| index.files.get(&hash))
                                            .is_some_and(|file| file.file_size <= 12);
                                        if empty {
                                            text_color = modal::shade(dark_mode, [110, 110, 120], [150, 150, 160]);
                                            schema_note = Some("An empty table that is not in the schema");
                                        } else {
                                            text_color = modal::shade(dark_mode, [245, 158, 11], [180, 110, 0]);
                                            schema_note = Some("Not in the schema: its columns are guessed from the data");
                                        }
                                    }
                                }

                                let text_x = indent_x + 17.0;
                                let text_w = (rect.right() - text_x - 6.0).max(20.0);
                                let name_galley = ui.fonts(|f| f.layout_job(truncated_job(&node.name, text_color, text_w)));
                                ui.painter().galley(
                                    egui::pos2(text_x, rect.center().y - name_galley.size().y * 0.5),
                                    name_galley,
                                    text_color,
                                );

                                if response.clicked() {
                                    clicked_any_row = true;
                                    self.select_node(row.node_idx, selected_file, &mut action);
                                }

                                let response = response.on_hover_ui_at_pointer(|ui| {
                                    let path = self.node_path(row.node_idx);
                                    ui.label(egui::RichText::new(path).monospace().size(11.0));
                                    if let Some(size) = self
                                        .search_index
                                        .as_ref()
                                        .and_then(|idx| idx.files.get(&hash))
                                        .map(|f| f.file_size)
                                    {
                                        ui.label(
                                            egui::RichText::new(format_file_size(size))
                                                .size(11.0)
                                                .color(label_color),
                                        );
                                    }
                                    if let Some(note) = schema_note {
                                        ui.label(egui::RichText::new(note).size(11.0).color(text_color));
                                    }
                                });

                                response.context_menu(|ui| {
                                    if ui.button("Export...").clicked() {
                                        action = TreeViewAction::RequestExport {
                                            hashes: vec![hash],
                                            immediate_hashes: None,
                                            name: node.name.clone(),
                                            is_folder: false,
                                            settings: None,
                                        };
                                        ui.close_menu();
                                    }
                                    if ui.button("Copy path").clicked() {
                                        ui.ctx().copy_text(self.node_path(row.node_idx));
                                        ui.close_menu();
                                    }
                                    if ui.button("Copy file name").clicked() {
                                        ui.ctx().copy_text(node.name.clone());
                                        ui.close_menu();
                                    }
                                });
                            }
                        }
                    });
            } else if let Some(reader) = &self.reader {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .drag_to_scroll(false)
                    .show(ui, |ui| {
                        let root_offset = reader.root_offset;
                        self.render_directory(ui, reader, root_offset, "Root", selected_file, &mut action, schema);
                    });
            }
        });

        if clicked_any_row {
            self.has_focus = true;
        } else if ui.input(|i| i.pointer.any_click()) {
            let inside = ui
                .input(|i| i.pointer.interact_pos())
                .is_some_and(|p| ui.min_rect().contains(p));
            if !inside {
                self.has_focus = false;
            }
        }

        if let Some((idx, open)) = pending_toggle {
            self.set_dir_expanded(idx, open);
        }
        if let Some((idx, open)) = pending_subtree {
            self.set_subtree_expanded(idx, open);
        }
        if let Some(filter) = pending_filter {
            self.set_filter(&filter);
        }

        if matches!(action, TreeViewAction::Select) {
            self.viewing = Viewing::of(selected_file);
            self.open_path = self.path_to(&self.viewing);
            self.visible_dirty = true;
            self.rebuild_visible_if_needed();
        }

        action
    }

    fn collect_hashes(&self, node_idx: usize, hashes: &mut Vec<u64>) {
        if node_idx >= self.nodes.len() {
            return;
        }
        let node = &self.nodes[node_idx];
        if let Some(h) = node.file_hash {
            hashes.push(h);
        }
        for &child in &node.children {
            self.collect_hashes(child, hashes);
        }
    }

    fn collect_immediate_hashes(&self, node_idx: usize, hashes: &mut Vec<u64>) {
        if node_idx >= self.nodes.len() {
            return;
        }
        let node = &self.nodes[node_idx];
        for &child_idx in &node.children {
            let child = &self.nodes[child_idx];
            if let Some(h) = child.file_hash {
                hashes.push(h);
            }
        }
    }

    fn render_directory(
        &self,
        ui: &mut egui::Ui,
        reader: &GgpkReader,
        offset: u64,
        name: &str,
        selected_file: &mut Option<crate::ui::app::FileSelection>,
        action: &mut TreeViewAction,
        schema: Option<&crate::dat::schema::Schema>,
    ) {
        let id = ui.make_persistent_id(offset);
        let response = egui::CollapsingHeader::new(name)
            .id_salt(id)
            .show(ui, |ui| match reader.read_directory(offset) {
                Ok(dir) => {
                    use crate::ggpk::record::RecordTag;
                    let mut valid_entries = Vec::new();
                    for entry in dir.entries {
                        if let Ok(header) = reader.read_record_header(entry.offset) {
                            valid_entries.push((entry, header));
                        }
                    }
                    valid_entries.sort_by(|a, b| {
                        let a_is_dir = matches!(a.1.tag, RecordTag::PDIR);
                        let b_is_dir = matches!(b.1.tag, RecordTag::PDIR);
                        if a_is_dir != b_is_dir {
                            b_is_dir.cmp(&a_is_dir)
                        } else {
                            a.0.offset.cmp(&b.0.offset)
                        }
                    });

                    for (entry, header) in valid_entries {
                        match header.tag {
                            RecordTag::PDIR => match reader.read_directory(entry.offset) {
                                Ok(sub_dir) => {
                                    self.render_directory(ui, reader, entry.offset, &sub_dir.name, selected_file, action, schema);
                                }
                                Err(_) => {
                                    ui.label("<Read Error>");
                                }
                            },
                            RecordTag::FILE => match reader.read_file_record(entry.offset) {
                                Ok(file) => {
                                    let mut label = egui::RichText::new(&file.name);
                                    if crate::ui::file_kind::is_table(&file.name) && self.schema_sig.is_some() {
                                        let stem = file
                                            .name
                                            .rsplit_once('.')
                                            .map(|(s, _)| s)
                                            .unwrap_or(&file.name)
                                            .to_ascii_lowercase();
                                        if !self.schema_tables.contains(&stem) {
                                            label = label.color(egui::Color32::from_rgb(245, 158, 11));
                                        }
                                    }
                                    let response = ui.button(label);
                                    if response.clicked() {
                                        *selected_file = Some(crate::ui::app::FileSelection::GgpkOffset(entry.offset));
                                    }
                                    response.context_menu(|ui| {
                                        if ui.button("Export...").clicked() {
                                            *action = TreeViewAction::RequestExport {
                                                hashes: vec![entry.offset],
                                                immediate_hashes: None,
                                                name: file.name.clone(),
                                                is_folder: false,
                                                settings: None,
                                            };
                                            ui.close_menu();
                                        }
                                    });
                                }
                                Err(_) => {
                                    ui.label("<Read Error>");
                                }
                            },
                            _ => {}
                        }
                    }
                }
                Err(e) => {
                    ui.label(format!("Error reading directory: {}", e));
                }
            });

        response.header_response.context_menu(|ui| {
            if ui.button("Export Folder...").clicked() {
                let mut immediate_hashes = Vec::new();
                self.collect_ggpk_immediate_hashes(reader, offset, &mut immediate_hashes);
                let mut hashes = Vec::new();
                self.collect_ggpk_hashes(reader, offset, &mut hashes);
                *action = TreeViewAction::RequestExport {
                    hashes,
                    immediate_hashes: Some(immediate_hashes),
                    name: name.to_string(),
                    is_folder: true,
                    settings: None,
                };
                ui.close_menu();
            }
        });
    }

    fn collect_ggpk_hashes(&self, reader: &GgpkReader, dir_offset: u64, hashes: &mut Vec<u64>) {
        if let Ok(dir) = reader.read_directory(dir_offset) {
            for entry in dir.entries {
                if let Ok(header) = reader.read_record_header(entry.offset) {
                    match header.tag {
                        crate::ggpk::record::RecordTag::FILE => hashes.push(entry.offset),
                        crate::ggpk::record::RecordTag::PDIR => {
                            self.collect_ggpk_hashes(reader, entry.offset, hashes)
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn collect_ggpk_immediate_hashes(&self, reader: &GgpkReader, dir_offset: u64, hashes: &mut Vec<u64>) {
        if let Ok(dir) = reader.read_directory(dir_offset) {
            for entry in dir.entries {
                if let Ok(header) = reader.read_record_header(entry.offset) {
                    if matches!(header.tag, crate::ggpk::record::RecordTag::FILE) {
                        hashes.push(entry.offset);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod filter_tests {
    use super::*;
    use crate::bundles::index::FileInfo;

    fn sample_index(paths: &[&str]) -> Index {
        let files = paths
            .iter()
            .enumerate()
            .map(|(i, path)| {
                (
                    i as u64,
                    FileInfo {
                        path_hash: i as u64,
                        bundle_index: 0,
                        file_offset: 0,
                        file_size: (i as u32 + 1) * 100,
                        path: path.to_string(),
                    },
                )
            })
            .collect();
        Index { files, ..Index::default() }
    }

    #[test]
    fn a_filter_keeps_matching_files_and_counts_matches_in_parent_folders() {
        let index = sample_index(&["art/items/sword.dds", "art/items/axe.dds", "metadata/items/sword.ot", "readme.txt"]);
        let tree = TreeView::build_flat_tree(&index);
        let nodes: Vec<(usize, Option<u64>)> = tree.iter().map(|node| (node.parent.unwrap_or(0), node.file_hash)).collect();
        let named = |flags: &[bool]| -> Vec<String> {
            let mut names: Vec<String> = tree.iter().zip(flags).filter(|(_, kept)| **kept).map(|(node, _)| node.name.clone()).collect();
            names.sort();
            names
        };

        let (results, above, count, hashes) = filter_nodes(&nodes, &index, &crate::search::Query::parse("sword art/"));
        assert_eq!((count, hashes), (1, vec![0]));
        assert_eq!(named(&results), ["sword.dds"]);
        let art_idx = tree.iter().position(|n| n.name == "art").unwrap();
        let meta_idx = tree.iter().position(|n| n.name == "metadata").unwrap();
        assert_eq!(above[art_idx], 1);
        assert_eq!(above[meta_idx], 0);

        let (results, above, count, hashes) = filter_nodes(&nodes, &index, &crate::search::Query::parse("*.dds"));
        assert_eq!(count, 2);
        assert_eq!(named(&results), ["axe.dds", "sword.dds"]);
        assert_eq!(hashes, [1, 0]);
        assert_eq!(above[art_idx], 2);
    }

    #[test]
    fn what_the_viewer_has_open_is_found_with_the_folders_above_it() {
        let index = sample_index(&["art/items/sword.dds", "art/items/axe.dds", "metadata/items/sword.ot"]);
        let tree = TreeView::new_with_nodes(None, TreeView::build_flat_tree(&index));
        let names = |path: Vec<usize>| -> Vec<String> { path.iter().map(|&at| tree.nodes[at].name.clone()).collect() };

        assert_eq!(names(tree.path_to(&Some(Viewing::File(2)))), ["metadata", "items", "sword.ot"]);
        assert_eq!(names(tree.path_to(&Some(Viewing::Folder("art/items".into())))), ["art", "items"]);
        assert!(tree.path_to(&Some(Viewing::Folder("art/weapons".into()))).is_empty());
        assert!(tree.path_to(&Some(Viewing::File(9))).is_empty());
        assert!(tree.path_to(&None).is_empty());
    }

    #[test]
    fn virtualized_visible_list_handles_large_folders_without_truncation() {
        let paths: Vec<String> = (0..3_500).map(|i| format!("art/items/item_{:04}.dds", i)).collect();
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        let index = sample_index(&refs);
        let mut tree = TreeView::new_bundled(None, &index);
        tree.rebuild_visible_if_needed();
        assert_eq!(tree.visible.len(), 1);

        let art_idx = tree.visible[0].node_idx;
        tree.set_dir_expanded(art_idx, true);
        tree.rebuild_visible_if_needed();
        assert_eq!(tree.visible.len(), 2);

        let items_idx = tree.visible[1].node_idx;
        tree.set_dir_expanded(items_idx, true);
        tree.rebuild_visible_if_needed();
        assert_eq!(tree.visible.len(), 3_502);
        assert_eq!(tree.subtree_files[art_idx], 3_500);

        tree.collapse_all();
        tree.rebuild_visible_if_needed();
        assert_eq!(tree.visible.len(), 1);
    }

    #[test]
    fn tree_cache_writes_compressed_and_reads_legacy_uncompressed() {
        let index = sample_index(&["art/a.dds", "data/b.datc64"]);
        let tree = TreeView::new_bundled(None, &index);
        let dir = std::env::temp_dir().join(format!("ggpk-tree-cache-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let zst_path = dir.join("zst.cache");
        tree.save_nodes_to_cache(&zst_path).unwrap();
        let loaded = TreeView::load_nodes_from_cache(&zst_path).unwrap();
        assert_eq!(loaded.len(), tree.nodes.len());

        let legacy_path = dir.join("legacy.cache");
        std::fs::write(&legacy_path, bincode::serialize(&tree.nodes).unwrap()).unwrap();
        let loaded_legacy = TreeView::load_nodes_from_cache(&legacy_path).unwrap();
        assert_eq!(loaded_legacy.len(), tree.nodes.len());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tree_renders_filter_bar_folders_and_reveals_selected_file() {
        use crate::ui::patch_page::painted_text;

        let index = Arc::new(sample_index(&["art/items/sword.dds", "data/balance/mods.datc64"]));
        let mut tree = TreeView::new_bundled(None, &index);
        tree.set_search_index(Some(Arc::clone(&index)));

        let tree = std::cell::RefCell::new(tree);
        let sel = std::cell::RefCell::new(Some(crate::ui::app::FileSelection::BundleFile(0)));
        let text = painted_text(|ui| {
            tree.borrow_mut().show(ui, &mut sel.borrow_mut(), None);
        });
        for expected in ["FILTER TREE", "art", "items", "sword.dds", "data"] {
            assert!(text.contains(expected), "missing {:?} in:\n{}", expected, text);
        }
        assert!(tree.borrow().can_locate_open());
        assert!(tree.borrow().has_expanded_folders());
    }

    #[test]
    fn show_rows_fills_viewport_despite_outer_item_spacing() {
        let paths: Vec<String> = (0..100).map(|i| format!("f{:03}.txt", i)).collect();
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        let index = Arc::new(sample_index(&refs));
        let mut tree = TreeView::new_bundled(None, &index);
        tree.set_search_index(Some(Arc::clone(&index)));

        let ctx = egui::Context::default();
        let mut sel = None;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 500.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                    tree.show(ui, &mut sel, None);
                });
            },
        );
        fn max_y(shape: &egui::Shape) -> f32 {
            match shape {
                egui::Shape::Text(t) => t.visual_bounding_rect().bottom(),
                egui::Shape::Vec(v) => v.iter().map(max_y).fold(0.0_f32, f32::max),
                _ => 0.0,
            }
        }
        let bottom = output.shapes.iter().map(|s| max_y(&s.shape)).fold(0.0_f32, f32::max);
        assert!(bottom > 470.0, "rows stopped at y={bottom}, leaving empty space at the bottom");
    }

    #[test]
    fn filtering_in_sidebar_does_not_expand_panel_width() {
        let index = Arc::new(sample_index(&[
            "art/2ditems/jewels/diamondjewel.dds",
            "art/microtransactions/aura/harmony_heritage/mb/aura_heritage_diamond.fmt",
            "art/pet/kiwi/diamond/diamondkiwieffect.amd",
        ]));
        let mut tree = TreeView::new_bundled(None, &index);
        tree.set_search_index(Some(Arc::clone(&index)));
        tree.set_filter("diamond");

        let ctx = egui::Context::default();
        let mut expanded = true;
        let mut sel = None;
        let mut export = crate::ui::export_window::ExportWindow::new();
        let mut widths = Vec::new();
        for _ in 0..20 {
            let mut panel_w = 0.0_f32;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 800.0))),
                    ..Default::default()
                },
                |ctx| {
                    crate::ui::sidebar::Sidebar::show(ctx, &mut expanded, &mut tree, &mut sel, None, true, &mut export);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        panel_w = ui.min_rect().left();
                    });
                },
            );
            widths.push(panel_w);
        }
        let first = widths[1];
        let last = *widths.last().unwrap();
        assert!(
            (last - first).abs() < 1.0 && last < 280.0,
            "sidebar expanded while filtering: widths={widths:?}"
        );
    }
}
