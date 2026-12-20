use std::sync::Arc;
use eframe::egui;
use crate::bundles::index::Index;
use crate::ggpk::reader::GgpkReader;
use std::sync::mpsc::{channel, Sender, Receiver};
use std::thread;
use serde::{Serialize, Deserialize};

pub struct TreeView {
    reader: Option<Arc<GgpkReader>>,
    // Flattened Tree Storage
    pub nodes: Vec<FlatNode>,
    root_id: Option<usize>,

    search_term: String,
    active_search_term: String,
    
    // Search State
    search_tx: Option<Sender<(Vec<bool>, Vec<bool>, usize, u64, Vec<u64>)>>,
    search_rx: Option<Receiver<(Vec<bool>, Vec<bool>, usize, u64, Vec<u64>)>>,
    matched_results: Vec<bool>, 
    matched_descendants: Vec<bool>,
    match_count: usize,
    is_searching: bool,
    search_generation: u64,
    /// The index the filter searches: the nodes hold names, the index whole paths.
    search_index: Option<Arc<Index>>,
    typed: String,
    typed_at: Option<std::time::Instant>,
    // Display State
    render_limit: std::cell::Cell<usize>,
    viewing: Option<Viewing>,
    /// The nodes from the top of the tree down to what the viewer has open.
    open_path: Vec<usize>,
    reveal: Option<Reveal>,
}

/// What the viewer has open, in the terms the tree finds it by.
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

/// Opening the folders down to what the viewer has open, and scrolling to it, after it was opened from somewhere other than the tree.
#[derive(Default)]
struct Reveal {
    started: Option<std::time::Instant>,
    shown: std::cell::Cell<Option<std::time::Instant>>,
}

impl Reveal {
    /// Long enough for the opened folders to finish their animation and the scroll to land.
    const SETTLE: std::time::Duration = std::time::Duration::from_millis(300);
    /// A filter or the row limit can hide the row, and the folders are not held open past this.
    const GIVE_UP: std::time::Duration = std::time::Duration::from_secs(1);

    fn done(&self) -> bool {
        match (self.shown.get(), self.started) {
            (Some(shown), _) => shown.elapsed() > Self::SETTLE,
            (None, Some(started)) => started.elapsed() > Self::GIVE_UP,
            (None, None) => false,
        }
    }
}

/// Paints the row of what the viewer has open across the whole tree, under the row's text.
fn mark_row(ui: &mut egui::Ui, backdrop: egui::layers::ShapeIdx, row: egui::Rect) {
    let rect = egui::Rect::from_x_y_ranges(ui.clip_rect().x_range(), row.y_range());
    let (fill, bar) = match ui.visuals().dark_mode {
        true => (egui::Color32::from_rgb(40, 40, 46), egui::Color32::from_rgb(236, 236, 240)),
        false => (egui::Color32::from_rgb(220, 225, 238), egui::Color32::from_rgb(24, 24, 28)),
    };
    ui.painter().set(backdrop, egui::Shape::rect_filled(rect, 0.0, fill));
    ui.painter().rect_filled(egui::Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())), 0.0, bar);
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlatNode {
    pub name: String,
    pub children: Vec<usize>,
    pub file_hash: Option<u64>,
    pub parent: Option<usize>,
}

/// What a filter keeps of the tree: per node, whether it is a matching file and whether one lies below it; then the match count and the files, best first.
fn filter_nodes(nodes: &[(usize, Option<u64>)], index: &Index, query: &crate::search::Query) -> (Vec<bool>, Vec<bool>, usize, Vec<u64>) {
    let (hits, _) = crate::search::matches(index, query, crate::search::Mode::Exact, &|_| 0);
    let count = hits.len();
    let matched_hashes: Vec<u64> = crate::search::rank(index, hits, 20_000).iter().map(|hit| hit.hash).collect();
    let matched: std::collections::HashSet<u64> = matched_hashes.iter().copied().collect();
    let results: Vec<bool> = nodes.iter().map(|(_, hash)| hash.is_some_and(|hash| matched.contains(&hash))).collect();
    let mut descendants = vec![false; nodes.len()];
    for id in (1..nodes.len()).rev() {
        if results[id] || descendants[id] {
            if let Some(parent) = descendants.get_mut(nodes[id].0) {
                *parent = true;
            }
        }
    }
    (results, descendants, count, matched_hashes)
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

impl Default for TreeView {
    fn default() -> Self {
        Self { 
            reader: None, 
            nodes: Vec::new(),
            root_id: None,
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
            render_limit: std::cell::Cell::new(2000),
            viewing: None,
            open_path: Vec::new(),
            reveal: None,
        }
    }
}

impl TreeView {
    pub fn is_searching(&self) -> bool {
        self.is_searching
    }

    pub fn set_search_index(&mut self, index: Option<Arc<Index>>) {
        self.search_index = index;
    }

    /// Puts `text` in the filter box and runs it on the next frame.
    pub fn set_filter(&mut self, text: &str) {
        self.search_term = text.to_string();
        self.typed = self.search_term.clone();
        self.typed_at = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(1));
    }

    pub fn new(reader: Arc<GgpkReader>) -> Self {
        Self { 
            reader: Some(reader), 
            nodes: Vec::new(),
            root_id: None, 
            ..Default::default()
        }
    }

    pub fn new_bundled(reader: Option<Arc<GgpkReader>>, index: &Index) -> Self {
        let nodes = Self::build_flat_tree(index);
        let root_id = if nodes.is_empty() { None } else { Some(0) };

        let (tx, rx) = channel();

        Self {
            reader,
            nodes,
            root_id,
            search_tx: Some(tx),
            search_rx: Some(rx),
            ..Default::default()
        }
    }

    pub fn new_with_nodes(reader: Option<Arc<GgpkReader>>, nodes: Vec<FlatNode>) -> Self {
        let root_id = if nodes.is_empty() { None } else { Some(0) };
        let (tx, rx) = channel();
        Self {
            reader,
            nodes,
            root_id,
            search_tx: Some(tx),
            search_rx: Some(rx),
            ..Default::default()
        }
    }

    pub fn save_nodes_to_cache<P: AsRef<std::path::Path>>(&self, path: P) -> std::io::Result<()> {
        let file = std::fs::File::create(path)?;
        let mut writer = std::io::BufWriter::new(file);
        bincode::serialize_into(&mut writer, &self.nodes)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))
    }

    pub fn load_nodes_from_cache<P: AsRef<std::path::Path>>(path: P) -> std::io::Result<Vec<FlatNode>> {
        let file = std::fs::File::open(path)?;
        let mut reader = std::io::BufReader::new(file);
        bincode::deserialize_from(&mut reader)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))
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
                parts.push(name.clone());
            }
            current = self.nodes[idx].parent;
        }

        parts.reverse();
        parts.join("/")
    }

    fn path_to(&self, viewing: &Option<Viewing>) -> Vec<usize> {
        let root = self.root_id;
        let target = match viewing {
            Some(Viewing::File(hash)) => self.nodes.iter().position(|node| node.file_hash == Some(*hash)),
            Some(Viewing::Folder(path)) => root.and_then(|root| {
                path.split('/').filter(|part| !part.is_empty()).try_fold(root, |at, part| {
                    self.nodes[at].children.iter().copied().find(|&child| self.nodes[child].file_hash.is_none() && self.nodes[child].name == part)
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
        
        // 1. Collect all paths and hashes
        let mut paths: Vec<(&u64, &crate::bundles::index::FileInfo)> = index.files.iter().collect();
        
        // 2. Sort by path string (Alphabetical)
        // This ensures that for any directory, we encounter its children in order
        paths.sort_by(|a, b| a.1.path.cmp(&b.1.path));
        
        // 3. Build Tree Linearly
        let mut nodes = Vec::new();
        // Create Root
        nodes.push(FlatNode {
            name: "Bundles".to_string(),
            children: Vec::new(),
            file_hash: None,
            parent: None,
        });
        
        // Stack of active directories: (NodeIndex, PathDepth)
        // Starts with Root (0) at depth 0
        let mut stack: Vec<usize> = vec![0];
        // We need to track the current path components for the stack to know when to pop
        // Or we can just look at the next path.
        // Actually, since paths are sorted:
        // A/B/C
        // A/B/D
        
        // We can keep a "current path parts" stack?
        // Or for each new path, we effectively define the path from root.
        
        // Optimization: Reuse the stack.
        // For path "A/B/C":
        // 1. Check if stack[1] == "A". If not, pop stack until match.
        // 2. If stack[1] ok, check stack[2] == "B".
        
        // To do this, we need to store the name in the stack? Or looking up nodes[id].name?
        // nodes[id].name works.
        
        for (_hash, info) in paths {
            let mut parts = info.path.split('/').filter(|s| !s.is_empty()).peekable();
            
            // Find shared prefix length with current stack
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
                    // Mismatch found, pop stack and switch to add mode
                    while stack.len() > depth + 1 {
                        stack.pop();
                    }
                    matched = false;
                }
                
                // Add new node
                let is_file = parts.peek().is_none();
                let name = part.to_string();
                let parent_idx = *stack.last().unwrap();
                
                let new_idx = nodes.len();
                
                let hash = if is_file { Some(*_hash) } else { None };
                
                nodes.push(FlatNode {
                     name,
                     children: Vec::new(),
                     file_hash: hash,
                     parent: Some(parent_idx),
                });
                
                // Add to parent
                nodes[parent_idx].children.push(new_idx);
                
                if !is_file {
                    stack.push(new_idx);
                }
            }
            
            // Logic handled inside loop, but we need to ensure stack is popped if we matched everything but stack was deeper?
            // "depth" tracks how much we matched.
            // If we matched "A/B" but stack was "A/B/C", we need to pop C?
            // Yes.
            // But the iterator finishes. We need to cleanup stack.
            // The loop above only pops if it finds a mismatching *new* part.
            // If the path is shorter than stack, we exit loop but stack is deep.
            
            if matched {
                 while stack.len() > depth + 1 {
                     stack.pop();
                 }
            }
        }
        
        println!("Tree Build (Linear) took {:?}", start.elapsed());

        // 4. Sort Children (Folders First)
        // Iterating is safe because we just modify children vectors
        let sort_start = std::time::Instant::now();
        for i in 0..nodes.len() {
            if !nodes[i].children.is_empty() {
                // We need to sort indices based on the *nodes* they point to.
                // We can't move `nodes` out, but we can access it via slice if we use split_at_mut?
                // Or just clone the children, sort, and put back?
                // Or use a helper that takes &nodes.
                
                // Rust doesn't let us have mutable reference to nodes[i] AND immutable ref to nodes[child] easily inside the closure.
                // But we only need to generic sort the `children` Vec of `nodes[i]`.
                // We can copy the sort criteria (is_dir, name) into a list, sort that, and apply order.
                
                let mut criteria: Vec<(bool, String, usize)> = nodes[i].children.iter().map(|&c_idx| {
                    let c = &nodes[c_idx];
                    let is_dir = c.file_hash.is_none() || !c.children.is_empty(); // Logic: Folders have no hash usually, or have children
                    (is_dir, c.name.clone(), c_idx)
                }).collect();
                
                criteria.sort_by(|a, b| {
                    if a.0 == b.0 {
                        a.1.cmp(&b.1)
                    } else {
                        b.0.cmp(&a.0) // Dirs (true) first
                    }
                });
                
                nodes[i].children = criteria.into_iter().map(|c| c.2).collect();
            }
        }
        println!("Tree Sort took {:?}", sort_start.elapsed());
        
        nodes
    }

    pub fn show(&mut self, ui: &mut egui::Ui, selected_file: &mut Option<crate::ui::app::FileSelection>, schema: Option<&crate::dat::schema::Schema>) -> TreeViewAction {
        let mut action = TreeViewAction::None;
        let mut trigger_search = false;

        let label_color = if ui.visuals().dark_mode {
            egui::Color32::from_rgb(113, 113, 122)
        } else {
            egui::Color32::from_rgb(80, 80, 90)
        };
        ui.label(
            egui::RichText::new("FILTER TREE")
                .monospace()
                .size(10.5)
                .color(label_color),
        );

        ui.horizontal(|ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.search_term)
                    .id(ui.make_persistent_id("search_box"))
                    .hint_text(
                        egui::RichText::new("name  *.ext  folder/  !word")
                            .color(if ui.visuals().dark_mode {
                                egui::Color32::from_rgb(82, 82, 91)
                            } else {
                                egui::Color32::from_rgb(140, 140, 148)
                            }),
                    )
                    .desired_width(ui.available_width()),
            );
            if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                trigger_search = true;
            }
        });

        // A pause in typing searches too, so Enter is not needed.
        if self.search_term != self.typed {
            self.typed = self.search_term.clone();
            self.typed_at = Some(std::time::Instant::now());
        }
        let wanted = self.search_term.trim();
        if wanted != self.active_search_term && !trigger_search && (wanted.is_empty() || wanted.len() >= 2) {
            match self.typed_at.is_some_and(|at| at.elapsed() >= std::time::Duration::from_millis(350)) {
                true => trigger_search = true,
                false => ui.ctx().request_repaint_after(std::time::Duration::from_millis(120)),
            }
        }

        if self.is_searching {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    egui::RichText::new("Searching bundle index...")
                        .size(11.0)
                        .color(label_color),
                );
            });
        } else if !self.active_search_term.is_empty() {
            ui.label(
                egui::RichText::new(format!("{} matches", self.match_count))
                    .size(11.0)
                    .color(label_color),
            );
        }

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        // Handle Search Results (Async)
        if let Some(rx) = &self.search_rx {
            if let Ok((results, descendants, count, gen, matched_hashes)) = rx.try_recv() {
                if gen == self.search_generation {
                    self.matched_results = results;
                    self.matched_descendants = descendants;
                    self.match_count = count;
                    self.is_searching = false;

                    // Route the full, uncapped match list to the main content
                    // area instead of relying on the tree's truncated render
                    // (capped at 2000 nodes for paint performance).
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
            self.render_limit.set(2000);
            let query = crate::search::Query::parse(&self.active_search_term);

            if let (false, Some(tx), Some(index)) = (query.is_empty(), &self.search_tx, &self.search_index) {
                let (tx, index, gen_id, ctx) = (tx.clone(), Arc::clone(index), self.search_generation, ui.ctx().clone());
                let nodes: Vec<(usize, Option<u64>)> = self.nodes.iter().map(|node| (node.parent.unwrap_or(0), node.file_hash)).collect();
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
                self.match_count = 0;
            }
        }

        let viewing = Viewing::of(selected_file);
        if viewing != self.viewing {
            self.open_path = self.path_to(&viewing);
            self.reveal = (!self.open_path.is_empty()).then(Reveal::default);
            self.viewing = viewing;
        }
        if let Some(reveal) = &mut self.reveal {
            reveal.started.get_or_insert_with(std::time::Instant::now);
            match reveal.done() {
                true => self.reveal = None,
                false => ui.ctx().request_repaint(),
            }
        }

        if let Some(root_id) = self.root_id {
            if !self.nodes.is_empty() {
                let mut render_count = 0;
                for &child_idx in &self.nodes[root_id].children {
                    self.render_node(ui, child_idx, 0, selected_file, &mut action, schema, &mut render_count);
                    if render_count > 2000 {
                        break;
                    }
                }
            }
        } else if let Some(reader) = &self.reader {
            let root_offset = reader.root_offset;
            self.render_directory(ui, reader, root_offset, "Root", selected_file, &mut action, schema);
        }

        // A row clicked in the tree is already in view, so it is marked but not scrolled to.
        if matches!(action, TreeViewAction::Select) {
            self.viewing = Viewing::of(selected_file);
            self.open_path = self.path_to(&self.viewing);
            self.reveal = None;
        }

        action
    }

    /// Draws a node and what is open below it; gives back its row when it was drawn.
    fn render_node(&self, ui: &mut egui::Ui, node_idx: usize, _depth: usize, selected_file: &mut Option<crate::ui::app::FileSelection>, action: &mut TreeViewAction, schema: Option<&crate::dat::schema::Schema>, render_count: &mut usize) -> Option<egui::Rect> {
        if *render_count > 2000 {
            ui.label(egui::RichText::new("... Truncated (Too many items) ...").color(egui::Color32::YELLOW));
            return None;
        }
        
        let node = &self.nodes[node_idx];

        // Search Filter
        if !self.active_search_term.is_empty() {
            let matches = if node_idx < self.matched_results.len() { self.matched_results[node_idx] } else { false };
            let has_matching_children = if node_idx < self.matched_descendants.len() { self.matched_descendants[node_idx] } else { false };
            
            if !matches && !has_matching_children {
                return None;
            }
        }
        
        *render_count += 1;
        let use_filter_expand = !self.active_search_term.is_empty() && self.match_count < 500;
        let is_viewing = self.open_path.last() == Some(&node_idx);
        let on_path = !is_viewing && self.open_path.contains(&node_idx);

        if let Some(hash) = node.file_hash {
            // The leading spaces leave room for the dot that says what kind of file this is.
            let mut label = egui::RichText::new(format!("    {}", node.name));
            
            // A table the schema lacks is amber when its columns are guessed, and dim when it has no rows to guess from.
            let mut note = None;
            if crate::ui::file_kind::is_table(&node.name) {
                if let Some(s) = schema {
                    let stem = std::path::Path::new(&node.name).file_stem().and_then(|s| s.to_str());
                    let in_schema = stem.map(|name| s.tables.iter().any(|t| t.name.eq_ignore_ascii_case(name))).unwrap_or(false);
                    if !in_schema {
                        let empty = self.search_index.as_ref().and_then(|index| index.files.get(&hash)).is_some_and(|file| file.file_size <= 12);
                        let dark_mode = ui.visuals().dark_mode;
                        (label, note) = match empty {
                            true => (label.color(if dark_mode { egui::Color32::from_rgb(110, 110, 120) } else { egui::Color32::from_rgb(150, 150, 160) }), Some("An empty table that is not in the schema")),
                            false => (label.color(if dark_mode { egui::Color32::from_rgb(245, 158, 11) } else { egui::Color32::from_rgb(180, 110, 0) }), Some("Not in the schema: its columns are guessed from the data")),
                        };
                    }
                }
            }

            ui.push_id(hash, |ui| {
                let backdrop = ui.painter().add(egui::Shape::Noop);
                if is_viewing {
                    ui.visuals_mut().widgets.hovered.weak_bg_fill = egui::Color32::TRANSPARENT;
                }
                let response = ui.selectable_label(false, label);
                if is_viewing {
                    mark_row(ui, backdrop, response.rect);
                    self.scroll_if_revealing(&response);
                }
                let response = match note {
                    Some(note) => response.on_hover_text(note),
                    None => response,
                };
                let kind = crate::ui::file_kind::FileKind::of(&node.name);
                crate::ui::file_kind::dot(ui.painter(), egui::pos2(response.rect.left() + 12.0, response.rect.center().y), kind, ui.visuals().dark_mode);

                if response.clicked() {
                     *selected_file = Some(crate::ui::app::FileSelection::BundleFile(hash));
                     *action = TreeViewAction::Select;
                }
                response.context_menu(|ui| {
                    if ui.button("Export...").clicked() {
                        *action = TreeViewAction::RequestExport {
                            hashes: vec![hash],
                            immediate_hashes: None,
                            name: node.name.clone(),
                            is_folder: false,
                            settings: None,
                        };
                        ui.close_menu();
                    }
                });
                Some(response.rect)
            })
            .inner

        } else {
            let node_path = self.node_path(node_idx);
            let open_state = match use_filter_expand || (on_path && self.reveal.is_some()) {
                true => Some(true),
                false => None,
            };

            let text_color = match (ui.visuals().dark_mode, is_viewing || on_path) {
                (true, true) => egui::Color32::from_rgb(236, 236, 240),
                (true, false) => egui::Color32::from_rgb(200, 200, 206),
                (false, true) => egui::Color32::from_rgb(20, 20, 24),
                (false, false) => egui::Color32::from_rgb(40, 40, 48),
            };

            let backdrop = ui.painter().add(egui::Shape::Noop);
            let response = egui::CollapsingHeader::new(
                egui::RichText::new(&node.name).color(text_color),
            )
            .id_salt(ui.make_persistent_id(node_idx))
            .open(open_state)
            .show(ui, |ui| {
                let mut path_row = None;
                for &child_idx in &node.children {
                    let row = self.render_node(ui, child_idx, 0, selected_file, action, schema, render_count);
                    if self.open_path.contains(&child_idx) {
                        path_row = row;
                    }
                    if *render_count > 2000 {
                        break;
                    }
                }
                path_row
            });

            let header = response.header_response.rect;
            if is_viewing {
                mark_row(ui, backdrop, header);
                self.scroll_if_revealing(&response.header_response);
            }
            // The folder's guide line is drawn brighter down to the row on the way to what is open.
            if let Some(Some(row)) = response.body_returned {
                let x = row.left() - 0.5 * ui.spacing().indent;
                let top = ui.painter().round_pos_to_pixel_center(egui::pos2(x, header.bottom() + ui.spacing().item_spacing.y));
                let bottom = ui.painter().round_pos_to_pixel_center(egui::pos2(x, row.center().y));
                let colour = match ui.visuals().dark_mode {
                    true => egui::Color32::from_rgb(120, 120, 130),
                    false => egui::Color32::from_rgb(130, 130, 142),
                };
                ui.painter().line_segment([top, bottom], egui::Stroke::new(1.0_f32, colour));
            }

            if response.header_response.clicked() {
                let mut hashes = Vec::new();
                self.collect_immediate_hashes(node_idx, &mut hashes);
                *selected_file = Some(crate::ui::app::FileSelection::Folder {
                    hashes,
                    name: node.name.clone(),
                    path: node_path,
                });
                *action = TreeViewAction::Select;
            }

            response.header_response.context_menu(|ui| {
                if ui.button("Export Folder...").clicked() {
                    let mut immediate_hashes = Vec::new();
                    self.collect_immediate_hashes(node_idx, &mut immediate_hashes);
                    let mut hashes = Vec::new();
                    self.collect_hashes(node_idx, &mut hashes);
                    *action = TreeViewAction::RequestExport {
                        hashes,
                        immediate_hashes: Some(immediate_hashes),
                        name: node.name.clone(),
                        is_folder: true,
                        settings: None,
                    };
                    ui.close_menu();
                }
            });
            Some(header)
        }
    }

    fn scroll_if_revealing(&self, row: &egui::Response) {
        if let Some(reveal) = &self.reveal {
            row.scroll_to_me(Some(egui::Align::Center));
            if reveal.shown.get().is_none() {
                reveal.shown.set(Some(std::time::Instant::now()));
            }
        }
    }

    fn collect_hashes(&self, node_idx: usize, hashes: &mut Vec<u64>) {
        if node_idx >= self.nodes.len() { return; }
        let node = &self.nodes[node_idx];
        if let Some(h) = node.file_hash {
            hashes.push(h);
        }
        for &child in &node.children {
            self.collect_hashes(child, hashes);
        }
    }

    fn collect_immediate_hashes(&self, node_idx: usize, hashes: &mut Vec<u64>) {
        if node_idx >= self.nodes.len() { return; }
        let node = &self.nodes[node_idx];
        for &child_idx in &node.children {
            let child = &self.nodes[child_idx];
            if let Some(h) = child.file_hash {
                hashes.push(h);
            }
        }
    }
    
    // Existing helper for raw view... can leave as is
    fn render_directory(&self, ui: &mut egui::Ui, reader: &GgpkReader, offset: u64, name: &str, selected_file: &mut Option<crate::ui::app::FileSelection>, action: &mut TreeViewAction, schema: Option<&crate::dat::schema::Schema>) {
         // ... (Same as before, abbreviated here, but I must provide full content if replacing file?)
         // The prompt says "ReplacementContent" must be complete.
         // I will copy the previous logic for render_directory.
         
         let id = ui.make_persistent_id(offset);
         let response = egui::CollapsingHeader::new(name)
             .id_salt(id)
             .show(ui, |ui| {
                 match reader.read_directory(offset) {
                     Ok(dir) => {
                         use crate::ggpk::record::RecordTag;
                         let mut valid_entries = Vec::new();
                         for entry in dir.entries {
                              if let Ok(header) = reader.read_record_header(entry.offset) {
                                   valid_entries.push((entry, header));
                              }
                         }
                         valid_entries.sort_by(|a, b| {
                             let tag_a = a.1.tag;
                             let tag_b = b.1.tag;
                             let a_is_dir = matches!(tag_a, RecordTag::PDIR);
                             let b_is_dir = matches!(tag_b, RecordTag::PDIR);
                             if a_is_dir != b_is_dir {
                                 b_is_dir.cmp(&a_is_dir) 
                             } else {
                                 a.0.offset.cmp(&b.0.offset)
                             }
                         });

                         for (entry, header) in valid_entries {
                             match header.tag {
                                 RecordTag::PDIR => {
                                     match reader.read_directory(entry.offset) {
                                         Ok(sub_dir) => {
                                             self.render_directory(ui, reader, entry.offset, &sub_dir.name, selected_file, action, schema);
                                         },
                                         Err(_) => { ui.label("<Read Error>"); }
                                     }
                                 },
                                 RecordTag::FILE => {
                                      match reader.read_file_record(entry.offset) {
                                          Ok(file) => {
                                              let mut label = egui::RichText::new(&file.name);
                                              if file.name.ends_with(".dat") || file.name.ends_with(".datc64") || file.name.ends_with(".datl") || file.name.ends_with(".datl64") {
                                                  if let Some(s) = schema {
                                                      let stem = std::path::Path::new(&file.name).file_stem().and_then(|s| s.to_str());
                                                      let in_schema = stem.map(|n| s.tables.iter().any(|t| t.name.eq_ignore_ascii_case(n))).unwrap_or(false);
                                                      if !in_schema {
                                                          label = label.color(egui::Color32::RED);
                                                      }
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
                                          },
                                          Err(_) => { ui.label("<Read Error>"); }
                                      }
                                 },
                                 _ => {}
                             }
                         }
                     },
                     Err(e) => {
                          ui.label(format!("Error reading directory: {}", e));
                     }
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

    #[test]
    fn a_filter_keeps_matching_files_and_the_folders_above_them() {
        let paths = ["art/items/sword.dds", "art/items/axe.dds", "metadata/items/sword.ot", "readme.txt"];
        let files = paths.iter().enumerate().map(|(i, path)| (i as u64, FileInfo { path_hash: i as u64, bundle_index: 0, file_offset: 0, file_size: 0, path: path.to_string() })).collect();
        let index = Index { files, ..Index::default() };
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
        assert!(named(&above).contains(&"art".to_string()) && named(&above).contains(&"items".to_string()));
        assert!(!named(&above).contains(&"metadata".to_string()));

        let (results, _, count, hashes) = filter_nodes(&nodes, &index, &crate::search::Query::parse("*.dds"));
        assert_eq!(count, 2);
        assert_eq!(named(&results), ["axe.dds", "sword.dds"]);
        assert_eq!(hashes, [1, 0], "the shorter name ranks first");
    }

    #[test]
    fn what_the_viewer_has_open_is_found_with_the_folders_above_it() {
        let paths = ["art/items/sword.dds", "art/items/axe.dds", "metadata/items/sword.ot"];
        let files = paths.iter().enumerate().map(|(i, path)| (i as u64, FileInfo { path_hash: i as u64, bundle_index: 0, file_offset: 0, file_size: 0, path: path.to_string() })).collect();
        let tree = TreeView::new_with_nodes(None, TreeView::build_flat_tree(&Index { files, ..Index::default() }));
        let names = |path: Vec<usize>| -> Vec<String> { path.iter().map(|&at| tree.nodes[at].name.clone()).collect() };

        assert_eq!(names(tree.path_to(&Some(Viewing::File(2)))), ["metadata", "items", "sword.ot"]);
        assert_eq!(names(tree.path_to(&Some(Viewing::Folder("art/items".into())))), ["art", "items"]);
        assert!(tree.path_to(&Some(Viewing::Folder("art/weapons".into()))).is_empty());
        assert!(tree.path_to(&Some(Viewing::File(9))).is_empty());
        assert!(tree.path_to(&None).is_empty());
    }
}
