//! A room graph as the client reads it: `.tgr` tile graphs (and the shared part of `.dgr` dungeon graphs), field for field, with the client's names for each field, and the whole graph turned the way an area entry turns it.

use serde::Serialize;

/// Each node position is in pixels, 23 to a tile.
pub const PIXELS_PER_TILE: i64 = 23;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Node {
    pub x: i32,
    pub y: i32,
    /// Edge numbers in the four slots the file gives, in the client's edge list order.
    pub edges: [Option<usize>; 4],
    /// The node's type: a room name, `source`, `sink`, `entrance`, a shuffle group, or empty.
    pub kind: String,
    /// The client's orientation number: 0 to 7 as `tiles::ORIENTATION_NAMES`, 8 `(any)`, 9 `(best)`.
    pub orientation: u8,
    pub lock_orientation: bool,
    pub descriptions: Vec<String>,
    pub exist_percent: u32,
    pub height: i32,
    pub priority: i8,
    pub deletion_behaviour: u8,
    /// `x0 y0 x1 y1` around the node.
    pub random_offset: [i32; 4],
    /// The two flags a `.tgr` node ends with; a turn by an odd orientation swaps them.
    pub tile_flags: [bool; 2],
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    pub points: Vec<(i32, i32)>,
    pub exist_percent: u32,
    pub chirality: bool,
    pub priority: i8,
    /// The `.et` edge type.
    pub edge_type: String,
    /// The two numbers a `.tgr` edge ends with.
    pub tile_values: [i32; 2],
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Graph {
    pub version: u32,
    pub width: u64,
    pub height: u64,
    pub pixel_width: i32,
    pub pixel_height: i32,
    pub master_file: String,
    pub environment_override: String,
    pub top_ground: String,
    pub default_ground: String,
    pub bottom_ground: String,
    pub use_macro: bool,
    pub expansion: u32,
    /// The orientation the whole graph has been turned by.
    pub orientation: u8,
    /// Nodes in the client's list order: the file's, then by priority, highest first.
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

pub const ORIENTATION_TOKENS: [&str; 10] = ["I", "R90", "R180", "R270", "FI", "FR90", "FR180", "FR270", "(any)", "(best)"];

/// For each orientation: whether x and y trade places, then whether the new x and the new y keep their direction.
const TURN: [[u8; 3]; 9] = [[0, 1, 1], [1, 0, 1], [0, 0, 0], [1, 1, 0], [0, 0, 1], [1, 0, 0], [0, 1, 0], [1, 1, 1], [0, 1, 1]];

/// `COMPOSE[a][b]`: what a thing lying at `a` lies at once the graph is turned by `b`.
const COMPOSE: [[u8; 9]; 9] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 0],
    [1, 2, 3, 0, 7, 4, 5, 6, 1],
    [2, 3, 0, 1, 6, 7, 4, 5, 2],
    [3, 0, 1, 2, 5, 6, 7, 4, 3],
    [4, 5, 6, 7, 0, 1, 2, 3, 4],
    [5, 6, 7, 4, 3, 0, 1, 2, 5],
    [6, 7, 4, 5, 2, 3, 0, 1, 6],
    [7, 4, 5, 6, 1, 2, 3, 0, 7],
    [8, 8, 8, 8, 8, 8, 8, 8, 8],
];

pub fn compose(a: u8, b: u8) -> u8 {
    COMPOSE[a.min(8) as usize][b.min(8) as usize]
}

pub fn parse_orientation(token: &str) -> Option<u8> {
    ORIENTATION_TOKENS.iter().position(|t| *t == token).map(|i| i as u8)
}

/// Picks the turned coordinates from `[flipped x, x, flipped y, y]`.
fn turned(o: u8, v: [i32; 4]) -> (i32, i32) {
    let [swap, keep_x, keep_y] = TURN[o.min(8) as usize];
    let x = v[keep_x as usize + swap as usize * 2];
    let y = v[if swap == 0 { 2 } else { 0 } + keep_y as usize];
    (x, y)
}

struct Reader<'a> {
    text: &'a [char],
    at: usize,
}

impl<'a> Reader<'a> {
    fn skip_space(&mut self) {
        while self.text.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_space();
        self.text.get(self.at).copied()
    }

    fn token(&mut self) -> Option<String> {
        self.skip_space();
        let start = self.at;
        while self.text.get(self.at).is_some_and(|c| !c.is_whitespace()) {
            self.at += 1;
        }
        (self.at > start).then(|| self.text[start..self.at].iter().collect())
    }

    fn integer(&mut self) -> Option<i64> {
        self.skip_space();
        let start = self.at;
        if matches!(self.text.get(self.at), Some('+' | '-')) {
            self.at += 1;
        }
        let digits = self.at;
        while self.text.get(self.at).is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        if self.at == digits {
            self.at = start;
            return None;
        }
        self.text[start..self.at].iter().collect::<String>().parse().ok()
    }

    fn int(&mut self) -> Option<i32> {
        self.integer().and_then(|v| i32::try_from(v).ok())
    }

    /// An unsigned read, which wraps a negative number the way MSVC's stream does.
    fn uint(&mut self) -> Option<u32> {
        self.integer().filter(|v| *v >= -(u32::MAX as i64) && *v <= u32::MAX as i64).map(|v| v as u32)
    }

    fn size(&mut self) -> Option<u64> {
        self.integer().map(|v| v as u64)
    }

    fn boolean(&mut self) -> Option<bool> {
        match self.integer()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn quoted(&mut self) -> Option<String> {
        if self.peek()? != '"' {
            return None;
        }
        self.at += 1;
        let start = self.at;
        while self.text.get(self.at).is_some_and(|c| *c != '"') {
            self.at += 1;
        }
        let s = self.text[start..self.at].iter().collect();
        if self.at < self.text.len() {
            self.at += 1;
        }
        Some(s)
    }

    fn expect(&mut self, word: &str) -> Result<(), String> {
        match self.token() {
            Some(t) if t == word => Ok(()),
            _ => Err(format!("Expected: '{word}'")),
        }
    }
}

fn need<T>(v: Option<T>, what: &str) -> Result<T, String> {
    v.ok_or_else(|| format!("Could not read {what}"))
}

struct Header {
    graph: Graph,
    node_count: u64,
    edge_count: u64,
    x_resolution: u64,
    y_resolution: u64,
}

fn read_header(r: &mut Reader) -> Result<Header, String> {
    r.expect("version")?;
    let version = need(r.uint(), "version")?;
    if !(9..=25).contains(&version) {
        return Err(format!("Invalid version: expected: [9-25], actual: {version}"));
    }
    r.expect("Size:")?;
    let width = need(r.size(), "width")?;
    let height = need(r.size(), "height")?;
    let (x_resolution, y_resolution) = if version < 19 {
        r.expect("Resolution:")?;
        (need(r.size(), "x resolution")?, need(r.size(), "y resolution")?)
    } else {
        (width * PIXELS_PER_TILE as u64, height * PIXELS_PER_TILE as u64)
    };
    r.expect("MasterFile:")?;
    let master_file = need(r.quoted(), "master file path")?;
    r.expect("Nodes:")?;
    let node_count = need(r.size(), "number of nodes")?;
    r.expect("Edges:")?;
    let edge_count = need(r.size(), "number of edges")?;
    let mut environment_override = String::new();
    if version > 22 && r.peek() == Some('E') {
        r.expect("EnvironmentOverride:")?;
        environment_override = need(r.quoted(), "environment override")?;
    }
    let top_ground = need(r.quoted(), "top ground type")?;
    let default_ground = need(r.quoted(), "default ground type")?;
    let bottom_ground = need(r.quoted(), "bottom ground type")?;
    let graph = Graph {
        version,
        width,
        height,
        pixel_width: (width as i64 * PIXELS_PER_TILE) as i32,
        pixel_height: (height as i64 * PIXELS_PER_TILE) as i32,
        master_file,
        environment_override,
        top_ground,
        default_ground,
        bottom_ground,
        ..Graph::default()
    };
    Ok(Header { graph, node_count, edge_count, x_resolution, y_resolution })
}

/// Positions in files before version 19 are on the file's own resolution.
fn rescale(v: i32, tiles: u64, resolution: u64) -> i32 {
    ((v as i64).wrapping_mul(tiles as i64 * PIXELS_PER_TILE) as u64).checked_div(resolution).unwrap_or(0) as i32
}

fn read_node(r: &mut Reader, h: &Header) -> Result<(Node, [u64; 4]), String> {
    let v = h.graph.version;
    let mut n = Node { x: need(r.int(), "node's x position")?, y: need(r.int(), "node's y position")?, ..Node::default() };
    if v < 19 {
        n.x = rescale(n.x, h.graph.width, h.x_resolution);
        n.y = rescale(n.y, h.graph.height, h.y_resolution);
    }
    let count = need(r.uint(), "node's number of edges")?;
    if count > 4 {
        return Err(format!("Node's number of edges is too large, expected [0-4], actual: {count}"));
    }
    let mut slots = [0u64; 4];
    for slot in slots.iter_mut().take(count as usize) {
        *slot = need(r.uint(), "node's edge index")? as u64 + 1;
    }
    n.kind = need(r.quoted(), "node's type")?;
    let token = need(r.token(), "node's orientation")?;
    n.orientation = need(parse_orientation(&token), "node's orientation")?;
    let descriptions = need(r.uint(), "node's number of descriptions")?;
    for _ in 0..descriptions {
        n.descriptions.push(need(r.quoted(), "node's description")?);
    }
    n.exist_percent = need(r.uint(), "node's exist %")?;
    n.height = need(r.int(), "node's height")?;
    if v > 21 {
        n.priority = need(r.int().and_then(|p| i8::try_from(p).ok()), "node's priority")?;
        n.deletion_behaviour = need(r.uint().and_then(|p| u8::try_from(p).ok()), "node's deletion behaviour")?;
    }
    if v > 23 {
        n.lock_orientation = need(r.uint().and_then(|p| u8::try_from(p).ok()), "node's lock orientation flag")? != 0;
    }
    if v > 24 {
        for c in n.random_offset.iter_mut() {
            *c = need(r.int(), "node's random offset")?;
        }
        let [x0, y0, x1, y1] = n.random_offset;
        if x1 < x0 || y1 < y0 {
            return Err("Could not read node's random offset".into());
        }
    }
    Ok((n, slots))
}

fn read_edge(r: &mut Reader, h: &Header) -> Result<Edge, String> {
    let v = h.graph.version;
    let mut e = Edge { from: need(r.size(), "edge's first node index")? as usize, to: need(r.size(), "edge's second node index")? as usize, ..Edge::default() };
    let points = need(r.uint(), "edge's number of internal points")?;
    for _ in 0..points {
        let (mut x, mut y) = (need(r.int(), "edge's internal point x")?, need(r.int(), "edge's internal point y")?);
        if v < 19 {
            x = rescale(x, h.graph.width, h.x_resolution);
            y = rescale(y, h.graph.height, h.y_resolution);
        }
        e.points.push((x, y));
    }
    e.exist_percent = need(r.uint(), "edge's exist percent")?;
    if v >= 15 {
        e.chirality = need(r.boolean(), "edge's chirality")?;
        if v > 21 {
            e.priority = need(r.int().and_then(|p| i8::try_from(p).ok()), "edge's priority")?;
        }
    }
    e.edge_type = need(r.quoted(), "edge type")?;
    Ok(e)
}

/// Reads a `.tgr` as the client's tile graph loader does, nodes sorted by priority as it leaves them.
pub fn read_tile_graph(text: &str) -> Result<Graph, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut r = Reader { text: &chars, at: 0 };
    let mut h = read_header(&mut r)?;
    let v = h.graph.version;
    if (10..=13).contains(&v) {
        r.expect("UseMacro:")?;
        h.graph.use_macro = need(r.boolean(), "macro flag")?;
    }
    if v == 11 {
        r.expect("Expansion:")?;
        h.graph.expansion = need(r.uint(), "expansion")?;
    }
    let mut slots = Vec::new();
    for _ in 0..h.node_count {
        let (mut node, s) = read_node(&mut r, &h)?;
        node.tile_flags = [need(r.boolean(), "node flag")?, need(r.boolean(), "node flag")?];
        h.graph.nodes.push(node);
        slots.push(s);
    }
    for _ in 0..h.edge_count {
        let mut edge = read_edge(&mut r, &h)?;
        edge.tile_values = [need(r.int(), "edge value")?, need(r.int(), "edge value")?];
        if v < 15 {
            edge.chirality = need(r.token(), "edge's chirality")? == "R";
        }
        if edge.from >= h.graph.nodes.len() || edge.to >= h.graph.nodes.len() {
            return Err(format!("edge {} -> {} names a node past the {} the graph has", edge.from, edge.to, h.graph.nodes.len()));
        }
        h.graph.edges.push(edge);
    }
    let edges = h.graph.edges.len();
    for (node, s) in h.graph.nodes.iter_mut().zip(&slots) {
        for (slot, &index) in node.edges.iter_mut().zip(s) {
            *slot = match index {
                0 => None,
                i if (i as usize) <= edges => Some(i as usize - 1),
                i => return Err(format!("a node names edge {} of {edges}", i - 1)),
            };
        }
    }
    let mut graph = h.graph;
    sort_by_priority(&mut graph);
    Ok(graph)
}

/// The client's stable sort of the node list, highest priority first; edges follow their nodes.
pub fn sort_by_priority(g: &mut Graph) {
    let mut order: Vec<usize> = (0..g.nodes.len()).collect();
    order.sort_by(|&a, &b| g.nodes[b].priority.cmp(&g.nodes[a].priority));
    let mut new_index = vec![0; order.len()];
    for (new, &old) in order.iter().enumerate() {
        new_index[old] = new;
    }
    let mut nodes: Vec<Option<Node>> = std::mem::take(&mut g.nodes).into_iter().map(Some).collect();
    g.nodes = order.iter().map(|&old| nodes[old].take().unwrap()).collect();
    for e in &mut g.edges {
        e.from = new_index[e.from];
        e.to = new_index[e.to];
    }
}

/// What the client keeps of an `.et` that the generator reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EdgeType {
    pub name: String,
    /// The two `.gt` ground types, lowercased, empty for `wildcard`.
    pub grounds: [String; 2],
    /// The first number of the numbers line.
    pub first_number: u32,
    /// The two `.et` parts of a virtual edge type, lowercased, with the flag each is listed with.
    pub virtual_parts: Option<[(String, bool); 2]>,
    /// The two numbers that end a virtual edge type, which an edge takes as its own until its graph names others.
    pub offsets: [u32; 2],
}

impl EdgeType {
    pub fn of(et: &crate::parsers::text_formats::et::EtFile) -> Self {
        let ground = |g: &str| if g == "wildcard" { String::new() } else { g.to_ascii_lowercase() };
        let v = et.virtual_section.as_ref();
        EdgeType {
            name: et.name.clone(),
            grounds: [ground(&et.gt_files[0]), ground(&et.gt_files[1])],
            first_number: et.num_line.as_ref().map_or(0, |n| n.uint1),
            virtual_parts: v.map(|v| v.virtual_et_files.clone().map(|f| (f.path.to_ascii_lowercase(), f.bool1))),
            offsets: v.map_or([0, 0], |v| v.virtual_rotations),
        }
    }

    /// The client drops edges of a type named `Wildcard…` once the graph is laid out.
    pub fn named_wildcard(&self) -> bool {
        self.name.chars().count() > 7 && self.name.starts_with("Wildcard")
    }
}

/// The client's test of whether mirroring the graph flips an edge of this type to its other side: a type with the same ground both sides and a zero first number stays unless it is virtual, and a virtual one stays when its two parts are one type that stays, or one type that flips listed with different flags.
pub fn mirror_flips_chirality(edge_type: &str, types: &dyn Fn(&str) -> Option<EdgeType>) -> bool {
    let Some(et) = types(&edge_type.to_ascii_lowercase()) else { return true };
    if et.first_number != 0 || et.grounds[0] != et.grounds[1] {
        return true;
    }
    let Some([(a, a_flag), (b, b_flag)]) = &et.virtual_parts else { return false };
    if a != b {
        return true;
    }
    mirror_flips_chirality(a, types) && a_flag == b_flag
}

pub trait EdgeTypes {
    fn mirror_flips_chirality(&self, edge_type: &str) -> bool;
}

impl<F: Fn(&str) -> Option<EdgeType>> EdgeTypes for F {
    fn mirror_flips_chirality(&self, edge_type: &str) -> bool {
        mirror_flips_chirality(edge_type, self)
    }
}

/// Turns the whole graph by an orientation, as the graph's first virtual call does with the area entry's orientation.
pub fn turn(g: &mut Graph, o: u8, edge_types: &dyn EdgeTypes) {
    if !(1..8).contains(&o) {
        return;
    }
    let (w, h) = (g.pixel_width, g.pixel_height);
    for n in &mut g.nodes {
        (n.x, n.y) = turned(o, [w - n.x - 1, n.x, h - n.y - 1, n.y]);
        if !n.lock_orientation && n.orientation < 8 {
            n.orientation = compose(n.orientation, o);
        }
        let [x0, y0, x1, y1] = n.random_offset;
        let (a0, b0) = turned(o, [-x0, x0, -y0, y0]);
        let (a1, b1) = turned(o, [-x1, x1, -y1, y1]);
        n.random_offset = [a0.min(a1), b0.min(b1), a0.max(a1), b0.max(b1)];
    }
    for e in &mut g.edges {
        for p in &mut e.points {
            *p = turned(o, [w - p.0 - 1, p.0, h - p.1 - 1, p.1]);
        }
        if (4..8).contains(&o) && edge_types.mirror_flips_chirality(&e.edge_type) {
            e.chirality = !e.chirality;
        }
    }
    if o & 1 == 1 {
        std::mem::swap(&mut g.width, &mut g.height);
        std::mem::swap(&mut g.pixel_width, &mut g.pixel_height);
        for n in &mut g.nodes {
            n.tile_flags.swap(0, 1);
        }
    }
    g.orientation = compose(g.orientation, o);
}

#[cfg(test)]
mod tests {
    use super::*;

    const RIVER: &str = "version 25\nSize: 66 60\nMasterFile: \"Metadata/Terrain/Gallows/Act1/1_1/master.tsi\"\nNodes: 3\nEdges: 2\n\"\"\n\"\"\n\"\"\n\
334 610 1 0 \"tutorial1_river\" I 0 100 0 0 0 0 0 0 0 0 1 1\n\
1277 426 1 1 \"arena_crossing_regular\" I 2 \"entrance1\" \"killzone=0\" 100 0 3 0 0 -2 -3 4 5 1 0\n\
1346 104 2 0 1 \"\" (any) 0 100 0 0 0 0 0 0 0 0 0 0\n\
2 0 1 1162 127 100 0 0 \"Metadata/Terrain/Woods/MudRockpile/mudrockpile.et\" 0 0\n\
2 1 0 100 1 -1 \"Metadata/Terrain/Woods/MudBankGentle/wideriver_mudbankgentle_virtual.et\" 12 12\n";

    struct Flips(bool);

    impl EdgeTypes for Flips {
        fn mirror_flips_chirality(&self, _: &str) -> bool {
            self.0
        }
    }

    #[test]
    fn reads_every_field_a_tile_graph_holds() {
        let g = read_tile_graph(RIVER).unwrap();
        assert_eq!((g.version, g.width, g.height, g.pixel_width, g.pixel_height), (25, 66, 60, 1518, 1380));
        assert_eq!(g.master_file, "Metadata/Terrain/Gallows/Act1/1_1/master.tsi");
        assert_eq!(g.nodes[0].kind, "arena_crossing_regular", "priority 3 sorts first");
        assert_eq!(g.nodes[0].descriptions, ["entrance1", "killzone=0"]);
        assert_eq!(g.nodes[0].random_offset, [-2, -3, 4, 5]);
        assert_eq!(g.nodes[0].tile_flags, [true, false]);
        assert_eq!(g.nodes[1].kind, "tutorial1_river");
        assert_eq!((g.nodes[1].x, g.nodes[1].y, g.nodes[1].edges), (334, 610, [Some(0), None, None, None]));
        assert_eq!(g.nodes[2].orientation, 8);
        assert_eq!((g.edges[0].from, g.edges[0].to), (2, 1), "edges follow their nodes through the sort");
        assert_eq!(g.edges[0].points, [(1162, 127)]);
        assert_eq!((g.edges[1].chirality, g.edges[1].priority, g.edges[1].tile_values), (true, -1, [12, 12]));
    }

    #[test]
    fn turning_by_a_quarter_swaps_the_sides_and_composes_orientations() {
        let mut g = read_tile_graph(RIVER).unwrap();
        turn(&mut g, 1, &Flips(false));
        assert_eq!((g.width, g.height, g.pixel_width, g.pixel_height), (60, 66, 1380, 1518));
        assert_eq!((g.nodes[1].x, g.nodes[1].y), (1380 - 610 - 1, 334));
        assert_eq!(g.nodes[1].orientation, 1);
        assert_eq!(g.nodes[2].orientation, 8, "(any) stays");
        assert_eq!(g.nodes[0].tile_flags, [false, true]);
        assert_eq!(g.nodes[0].random_offset, [-5, -2, 3, 4]);
        assert_eq!(g.edges[0].points, [(1380 - 127 - 1, 1162)]);
        assert_eq!(g.orientation, 1);
    }

    #[test]
    fn a_mirror_flips_chirality_unless_the_edge_type_keeps_it() {
        let mut g = read_tile_graph(RIVER).unwrap();
        turn(&mut g, 4, &Flips(true));
        assert!(!g.edges[1].chirality);
        assert_eq!(g.nodes[1].x, 1518 - 334 - 1);
        let mut kept = read_tile_graph(RIVER).unwrap();
        turn(&mut kept, 4, &Flips(false));
        assert!(kept.edges[1].chirality);
    }

    #[test]
    fn a_mirrored_edge_stays_only_when_its_type_reads_the_same_both_ways() {
        let et = |name: &str, grounds: [&str; 2], parts: Option<[(&str, bool); 2]>| EdgeType {
            name: name.into(),
            grounds: grounds.map(String::from),
            virtual_parts: parts.map(|p| p.map(|(s, f)| (s.to_string(), f))),
            ..EdgeType::default()
        };
        let types = |path: &str| -> Option<EdgeType> {
            Some(match path {
                "plain.et" => et("Plain", ["a.gt", "a.gt"], None),
                "shore.et" => et("Shore", ["", "water.gt"], None),
                "plain_pair.et" => et("PlainPair", ["a.gt", "a.gt"], Some([("plain.et", false), ("plain.et", true)])),
                "twin.et" => et("Twin", ["a.gt", "a.gt"], Some([("shore.et", true), ("shore.et", true)])),
                "facing.et" => et("Facing", ["a.gt", "a.gt"], Some([("shore.et", false), ("shore.et", true)])),
                "mixed.et" => et("Mixed", ["a.gt", "a.gt"], Some([("plain.et", false), ("shore.et", false)])),
                _ => return None,
            })
        };
        assert!(!mirror_flips_chirality("Plain.et", &types), "same ground both sides, not virtual");
        assert!(mirror_flips_chirality("shore.et", &types));
        assert!(!mirror_flips_chirality("plain_pair.et", &types), "both parts one type that stays");
        assert!(!mirror_flips_chirality("facing.et", &types), "one type that flips, listed with different flags");
        assert!(mirror_flips_chirality("twin.et", &types), "one type that flips, listed with the same flag");
        assert!(mirror_flips_chirality("mixed.et", &types));
        assert!(mirror_flips_chirality("missing.et", &types));
        assert!(et("WildcardEdge", ["", ""], None).named_wildcard());
        assert!(!et("Wildcar", ["", ""], None).named_wildcard());
    }

    #[test]
    #[ignore]
    fn every_tile_graph_in_the_game_reads() {
        let files = crate::parsers::real_files("tgr", usize::MAX);
        assert!(!files.is_empty());
        for (path, bytes) in &files {
            let text = crate::parsers::utils::decode_text_lossy(bytes);
            let g = read_tile_graph(&text).unwrap_or_else(|e| panic!("{path}: {e}"));
            let named = g.nodes.iter().filter(|n| !n.kind.is_empty()).count();
            println!("{path}: v{} {}x{} nodes {} named {named} edges {}", g.version, g.width, g.height, g.nodes.len(), g.edges.len());
        }
        println!("{} tile graphs read", files.len());
    }

    #[test]
    fn composing_follows_the_dihedral_group() {
        for a in 0..8u8 {
            assert_eq!(compose(a, 0), a);
            assert_eq!(compose(0, a), a);
        }
        assert_eq!(compose(1, 3), 0);
        assert_eq!(compose(4, 4), 0);
        assert_eq!(compose(8, 3), 8);
        assert_eq!(compose(5, 8), 5);
    }
}
