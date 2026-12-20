//! What the client does to a tile graph (`.tgr`) before laying it out, in the order it draws: each node's random offset, a choice among comma-listed types, the league filter, then the rolls that drop nodes and edges, merge or cut what a dropped node leaves, swap shuffle groups and thin `unique` groups.

use super::graph::{Edge, Graph, Node};
use super::rng::Rng;
use std::collections::BTreeMap;

/// A graph as the client holds it while it works: nodes and edges keep their numbers when others go, and the client's node and edge lists give their order.
pub struct Work {
    graph: Graph,
    node_list: Vec<usize>,
    edge_list: Vec<usize>,
}

/// The subgroups each lettered `unique` key keeps, chosen by the first subgraph of a generation that names the key and kept for the rest.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct KeptChoices(BTreeMap<u16, Vec<i32>>);

/// The highest group number the port follows; the client would grow a list that long.
const MAX_GROUP: usize = 1 << 16;

impl Work {
    pub fn new(graph: Graph) -> Self {
        let node_list = (0..graph.nodes.len()).collect();
        let edge_list = (0..graph.edges.len()).collect();
        Work { graph, node_list, edge_list }
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Node> + '_ {
        self.node_list.iter().map(|&n| &self.graph.nodes[n])
    }

    pub fn edges(&self) -> impl Iterator<Item = &Edge> + '_ {
        self.edge_list.iter().map(|&e| &self.graph.edges[e])
    }

    /// The graph in list order, numbered afresh.
    pub fn finish(self) -> Result<Graph, String> {
        let Work { mut graph, node_list, edge_list } = self;
        let mut node_at = vec![None; graph.nodes.len()];
        for (i, &n) in node_list.iter().enumerate() {
            node_at[n] = Some(i);
        }
        let mut edge_at = vec![None; graph.edges.len()];
        for (i, &e) in edge_list.iter().enumerate() {
            edge_at[e] = Some(i);
        }
        let mut nodes: Vec<Option<Node>> = std::mem::take(&mut graph.nodes).into_iter().map(Some).collect();
        let mut edges: Vec<Option<Edge>> = std::mem::take(&mut graph.edges).into_iter().map(Some).collect();
        for &n in &node_list {
            let node = nodes[n].as_mut().unwrap();
            for slot in &mut node.edges {
                if let Some(e) = *slot {
                    *slot = Some(edge_at[e].ok_or_else(|| format!("a node at {}, {} still names a removed edge", node.x, node.y))?);
                }
            }
        }
        for &e in &edge_list {
            let edge = edges[e].as_mut().unwrap();
            let ends = node_at[edge.from].zip(node_at[edge.to]);
            let (from, to) = ends.ok_or_else(|| format!("an edge of type {} still ends at a removed node", edge.edge_type))?;
            (edge.from, edge.to) = (from, to);
        }
        graph.nodes = node_list.iter().map(|&n| nodes[n].take().unwrap()).collect();
        graph.edges = edge_list.iter().map(|&e| edges[e].take().unwrap()).collect();
        Ok(graph)
    }

    fn edges_of(&self, n: usize) -> Vec<usize> {
        self.graph.nodes[n].edges.iter().flatten().copied().collect()
    }

    fn clear_slot(&mut self, n: usize, e: usize) {
        if let Some(slot) = self.graph.nodes[n].edges.iter_mut().find(|s| **s == Some(e)) {
            *slot = None;
        }
    }

    fn fill_slot(&mut self, n: usize, e: usize) {
        if let Some(slot) = self.graph.nodes[n].edges.iter_mut().find(|s| s.is_none()) {
            *slot = Some(e);
        }
    }

    fn new_node(&mut self, (x, y): (i32, i32)) -> usize {
        self.graph.nodes.push(Node { x, y, orientation: 8, exist_percent: 100, ..Node::default() });
        let id = self.graph.nodes.len() - 1;
        self.node_list.push(id);
        id
    }

    fn unlist_edge(&mut self, e: usize) {
        if let Some(at) = self.edge_list.iter().position(|&x| x == e) {
            self.edge_list.remove(at);
        }
    }

    fn unlist_node(&mut self, n: usize) {
        if let Some(at) = self.node_list.iter().position(|&x| x == n) {
            self.node_list.remove(at);
        }
    }

    /// The client's edge removal: out of both ends' slots, then out of the list.
    fn remove_edge(&mut self, e: usize) {
        let Edge { from, to, .. } = self.graph.edges[e];
        self.clear_slot(from, e);
        self.clear_slot(to, e);
        self.unlist_edge(e);
    }

    /// The client's node drop: two edges of one type between nodes at its height become one edge through it; otherwise a node with a type loses it and stays as a plain joint, and any other node is removed.
    fn drop_node(&mut self, n: usize) {
        let edges = self.edges_of(n);
        if edges.len() == 2 {
            let (e0, e1) = (&self.graph.edges[edges[0]], &self.graph.edges[edges[1]]);
            if e0.edge_type.eq_ignore_ascii_case(&e1.edge_type) {
                let far = |e: &Edge| if e.from == n { e.to } else { e.from };
                let height = self.graph.nodes[n].height;
                if self.graph.nodes[far(e0)].height == height && self.graph.nodes[far(e1)].height == height {
                    self.merge_through(n);
                    return;
                }
            }
        } else if edges.len() < 2 {
            self.remove_node(n);
            return;
        }
        let node = &mut self.graph.nodes[n];
        if node.kind.is_empty() {
            self.remove_node(n);
        } else {
            node.kind.clear();
            node.descriptions.clear();
            node.orientation = 8;
        }
    }

    /// Joins a node's two edges into its first: the second's far end takes its place, its position and the second's bend points join the first's, and the node goes.
    fn merge_through(&mut self, n: usize) {
        let edges = self.edges_of(n);
        let (a, b) = (edges[0], edges[1]);
        if a == b {
            return;
        }
        let a_starts = self.graph.edges[a].from == n;
        let b_starts = self.graph.edges[b].from == n;
        let far = if b_starts { self.graph.edges[b].to } else { self.graph.edges[b].from };
        if a_starts {
            self.graph.edges[a].from = far;
        } else {
            self.graph.edges[a].to = far;
        }
        self.clear_slot(far, b);
        self.fill_slot(far, a);
        self.clear_slot(n, a);
        self.clear_slot(n, b);
        let here = (self.graph.nodes[n].x, self.graph.nodes[n].y);
        let mut run = self.graph.edges[b].points.clone();
        if a_starts == b_starts {
            run.reverse();
        }
        let points = &mut self.graph.edges[a].points;
        if a_starts {
            points.insert(0, here);
            points.splice(0..0, run);
        } else {
            points.push(here);
            points.extend(run);
        }
        let Edge { from, to, .. } = self.graph.edges[b];
        self.clear_slot(from, b);
        self.clear_slot(to, b);
        self.unlist_edge(b);
        self.remove_node(n);
    }

    /// The client's node removal: an edge with bend points pulls back to its nearest one, which becomes a new node, and an edge without goes.
    fn remove_node(&mut self, n: usize) {
        let edges = self.edges_of(n);
        if edges.len() == 2 && edges[0] == edges[1] {
            self.unlist_edge(edges[0]);
            self.unlist_node(n);
            return;
        }
        let mut doomed = Vec::new();
        for i in 0..self.edge_list.len() {
            let e = self.edge_list[i];
            let edge = &self.graph.edges[e];
            let starts = edge.from == n;
            if !starts && edge.to != n {
                continue;
            }
            let Some(&at) = (if starts { edge.points.first() } else { edge.points.last() }) else {
                doomed.push(e);
                continue;
            };
            let m = self.new_node(at);
            let edge = &mut self.graph.edges[e];
            if starts {
                edge.from = m;
                edge.points.remove(0);
            } else {
                edge.to = m;
                edge.points.pop();
            }
            self.fill_slot(m, e);
        }
        for e in doomed {
            self.remove_edge(e);
        }
        self.unlist_node(n);
    }
}

/// Moves each node by its random offset: x first, then y, each drawn from its span.
pub fn offset_randomly(w: &mut Work, rng: &mut Rng) {
    for &n in &w.node_list {
        let node = &mut w.graph.nodes[n];
        let [x0, y0, x1, y1] = node.random_offset;
        if node.random_offset == [0; 4] {
            continue;
        }
        let dx = if x0 < x1 { x0.wrapping_add(rng.range(0, x1.wrapping_sub(x0) as u32) as i32) } else { x0 };
        let dy = if y0 < y1 { y0.wrapping_add(rng.range(0, y1.wrapping_sub(y0) as u32) as i32) } else { y0 };
        node.x = node.x.wrapping_add(dx);
        node.y = node.y.wrapping_add(dy);
    }
}

/// Gives each node whose type lists several, separated by commas, one of them.
pub fn choose_types(w: &mut Work, rng: &mut Rng) {
    for &n in &w.node_list {
        let node = &mut w.graph.nodes[n];
        if !node.kind.contains(',') {
            continue;
        }
        let parts = split_trimmed(&node.kind, ',');
        if parts.len() > 1 {
            node.kind = parts[rng.below(parts.len() as u32) as usize].clone();
        }
    }
}

/// The client's split: pieces between separators, each trimmed of spaces; a piece with nothing in it is left out, one of only spaces is kept empty.
fn split_trimmed(text: &str, separator: char) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let trim = |piece: &[char]| piece.iter().collect::<String>().trim_matches(char::is_whitespace).to_string();
    let mut parts = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let Some(end) = chars[at..].iter().position(|&c| c == separator).map(|i| at + i) else { break };
        if end > at {
            parts.push(trim(&chars[at..end]));
        }
        at = end + 1;
    }
    if at < chars.len() {
        parts.push(trim(&chars[at..]));
    }
    parts
}

/// The league filter runs here; which leagues the client allows is not read, so a graph that names one is refused rather than guessed. No tile graph in the game does.
pub fn check_league_nodes(w: &Work) -> Result<(), String> {
    for node in w.nodes() {
        if node.kind == "league" {
            return Err("a node of type league, which the client keeps only under some league settings".into());
        }
        if node.descriptions.iter().any(|d| d.len() >= 7 && d[..7].eq_ignore_ascii_case("league=")) {
            return Err(format!("a node limited to leagues ({})", node.descriptions.join(", ")));
        }
    }
    Ok(())
}

/// The client's existence rolls, then the shuffle and `unique` groups.
pub fn roll_existence(w: &mut Work, rng: &mut Rng, kept: &mut KeptChoices) -> Result<(), String> {
    let mut dropped_nodes = Vec::new();
    for &n in &w.node_list {
        let keep = w.graph.nodes[n].exist_percent;
        if keep != 0 && (keep > 99 || rng.below(100) < keep) {
            continue;
        }
        dropped_nodes.push(n);
    }
    let mut dropped_edges = Vec::new();
    for &e in &w.edge_list {
        let keep = w.graph.edges[e].exist_percent;
        if keep != 0 && rng.below(100) < keep {
            continue;
        }
        dropped_edges.push(e);
    }
    for e in dropped_edges {
        w.remove_edge(e);
    }
    for n in dropped_nodes {
        w.drop_node(n);
    }
    swap_shuffle_groups(w, rng)?;
    thin_unique_groups(w, rng, kept)
}

/// Pairs off each shuffle group's nodes at random, and each pair swaps types and descriptions.
fn swap_shuffle_groups(w: &mut Work, rng: &mut Rng) -> Result<(), String> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for &n in &w.node_list {
        let Some(group) = shuffle_group(&w.graph.nodes[n].descriptions) else { continue };
        if group > MAX_GROUP {
            return Err(format!("shuffle group {group}"));
        }
        if groups.len() <= group {
            groups.resize(group + 1, Vec::new());
        }
        groups[group].push(n);
    }
    for group in &mut groups {
        while group.len() > 1 {
            let a = group[rng.below(group.len() as u32) as usize];
            let b = group[rng.below(group.len() as u32) as usize];
            for x in [a, b] {
                if let Some(at) = group.iter().position(|&m| m == x) {
                    group.remove(at);
                }
            }
            if a != b {
                let (low, high) = (a.min(b), a.max(b));
                let (first, rest) = w.graph.nodes.split_at_mut(high);
                let (p, q) = (&mut first[low], &mut rest[0]);
                std::mem::swap(&mut p.kind, &mut q.kind);
                std::mem::swap(&mut p.descriptions, &mut q.descriptions);
            }
        }
    }
    Ok(())
}

/// The group a node's first `shuffle` description names: bare `shuffle` is group 0.
fn shuffle_group(descriptions: &[String]) -> Option<usize> {
    let d = descriptions.iter().find(|d| d.chars().count() > 6 && d.starts_with("shuffle"))?;
    let rest = &d["shuffle".len()..];
    if rest.is_empty() {
        return Some(0);
    }
    usize::try_from(stream_int(rest)?).ok()
}

/// A `unique` description: `unique[letter]<subgroup>[#<count>]`, where a bare `unique` is subgroup 0 keeping one.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Unique {
    count: u32,
    subgroup: usize,
    key: u16,
}

fn unique_group(descriptions: &[String]) -> Option<Unique> {
    let d = descriptions.iter().find(|d| d.encode_utf16().count() > 5 && d.starts_with("unique"))?;
    let mut rest: Vec<char> = d["unique".len()..].chars().collect();
    if rest.is_empty() {
        return Some(Unique { count: 1, subgroup: 0, key: 0 });
    }
    let first = rest[0].to_ascii_uppercase();
    let key = if first.is_ascii_uppercase() {
        rest.remove(0);
        first as u16
    } else {
        0
    };
    let mut count = 1;
    let mut index_end = rest.len();
    if let Some(hash) = rest.iter().position(|&c| c == '#') {
        if hash + 1 < rest.len() {
            count = stream_uint(&rest[hash + 1..].iter().collect::<String>()).unwrap_or(1);
        }
        index_end = hash;
    }
    let subgroup = stream_int(&rest[..index_end].iter().collect::<String>())?;
    usize::try_from(subgroup).ok().map(|subgroup| Unique { count, subgroup, key })
}

/// Keeps `count` nodes of each `unique` subgroup and drops the rest; a lettered key keeps `count` whole subgroups, the same ones in every subgraph of the generation.
fn thin_unique_groups(w: &mut Work, rng: &mut Rng, kept: &mut KeptChoices) -> Result<(), String> {
    let mut plain: Vec<(u32, Vec<usize>)> = Vec::new();
    let mut keyed: BTreeMap<u16, (u32, Vec<Vec<usize>>)> = BTreeMap::new();
    for &n in &w.node_list {
        let Some(u) = unique_group(&w.graph.nodes[n].descriptions) else { continue };
        if u.subgroup > MAX_GROUP {
            return Err(format!("unique subgroup {}", u.subgroup));
        }
        let (count, members) = if u.key == 0 {
            if plain.len() <= u.subgroup {
                plain.resize(u.subgroup + 1, (0, Vec::new()));
            }
            let (count, members) = &mut plain[u.subgroup];
            (count, members)
        } else {
            let (count, subgroups) = keyed.entry(u.key).or_default();
            if subgroups.len() <= u.subgroup {
                subgroups.resize(u.subgroup + 1, Vec::new());
            }
            (count, &mut subgroups[u.subgroup])
        };
        *count = (*count).max(u.count);
        members.push(n);
    }
    for (count, mut members) in plain {
        if (count as usize) >= members.len() {
            continue;
        }
        for _ in 0..count {
            members.remove(rng.below(members.len() as u32) as usize);
        }
        for n in members {
            w.drop_node(n);
        }
    }
    for (key, (count, subgroups)) in keyed {
        let choice = kept.0.entry(key).or_default();
        if choice.is_empty() && count != 0 {
            *choice = (0..subgroups.len() as i32).collect();
            rng.below(choice.len() as u32);
            let mut remaining = choice.len() as u32;
            for start in 0..count as usize {
                if remaining == 0 {
                    break;
                }
                let j = rng.uniform_below(remaining) as usize;
                remaining -= 1;
                choice.swap(start, start + j);
            }
            choice.truncate(count as usize);
        }
        let choice = choice.clone();
        for (i, members) in subgroups.into_iter().enumerate() {
            if !choice.contains(&(i as i32)) {
                for n in members {
                    w.drop_node(n);
                }
            }
        }
    }
    Ok(())
}

/// What `std::wistringstream >> int` takes from the front of the text: spaces, a sign and digits, or nothing when no digits come or the number is too big.
fn stream_int(text: &str) -> Option<i32> {
    let (negative, magnitude) = stream_digits(text)?;
    let value = if negative { -(magnitude as i64) } else { magnitude as i64 };
    i32::try_from(value).ok()
}

/// The same for `unsigned int`, which MSVC reads with a minus sign as the number taken from 2^32.
fn stream_uint(text: &str) -> Option<u32> {
    let (negative, magnitude) = stream_digits(text)?;
    let value = u32::try_from(magnitude).ok()?;
    Some(if negative { value.wrapping_neg() } else { value })
}

fn stream_digits(text: &str) -> Option<(bool, u64)> {
    let text = text.trim_start_matches(char::is_whitespace);
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let digits = &digits[..digits.bytes().position(|b| !b.is_ascii_digit()).unwrap_or(digits.len())];
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u64>().ok().filter(|&v| v <= u32::MAX as u64).map(|v| (negative, v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(x: i32, y: i32, kind: &str) -> Node {
        Node { x, y, kind: kind.into(), orientation: 8, exist_percent: 100, ..Node::default() }
    }

    fn edge(from: usize, to: usize, points: &[(i32, i32)], edge_type: &str) -> Edge {
        Edge { from, to, points: points.to_vec(), exist_percent: 100, edge_type: edge_type.into(), ..Edge::default() }
    }

    /// Nodes and edges, with each node's slots filled in edge order.
    fn graph(mut nodes: Vec<Node>, edges: Vec<Edge>) -> Graph {
        for (i, e) in edges.iter().enumerate() {
            for end in [e.from, e.to] {
                if let Some(slot) = nodes[end].edges.iter_mut().find(|s| s.is_none()) {
                    *slot = Some(i);
                }
            }
        }
        Graph { nodes, edges, ..Graph::default() }
    }

    #[test]
    fn a_node_moves_by_a_draw_from_each_span_x_first() {
        let mut n = node(10, 20, "");
        n.random_offset = [-2, 1, 3, 1];
        let mut w = Work::new(graph(vec![n, node(0, 0, "")], vec![]));
        let mut rng = Rng::new(7, false);
        let mut same = Rng::new(7, false);
        offset_randomly(&mut w, &mut rng);
        let dx = -2 + same.range(0, 5) as i32;
        let g = w.finish().unwrap();
        assert_eq!((g.nodes[0].x, g.nodes[0].y), (10 + dx, 21));
        assert_eq!((g.nodes[1].x, g.nodes[1].y), (0, 0));
        assert_eq!(rng.next_u32(), same.next_u32());
    }

    #[test]
    fn comma_listed_types_split_the_clients_way() {
        assert_eq!(split_trimmed("a, b ,,c", ','), ["a", "b", "c"]);
        assert_eq!(split_trimmed(" , x,", ','), ["", "x"]);
        assert_eq!(split_trimmed("solo", ','), ["solo"]);
        let mut w = Work::new(graph(vec![node(0, 0, "a,b,c"), node(0, 0, "only,")], vec![]));
        let mut rng = Rng::new(3, false);
        let pick = ["a", "b", "c"][Rng::new(3, false).below(3) as usize];
        choose_types(&mut w, &mut rng);
        let g = w.finish().unwrap();
        assert_eq!((g.nodes[0].kind.as_str(), g.nodes[1].kind.as_str()), (pick, "only,"));
    }

    #[test]
    fn a_dropped_joint_between_two_edges_of_one_type_joins_them() {
        // A -> B -> C, with B always dropped: the two edges become A -> C bending through B.
        let mut b = node(5, 0, "");
        b.exist_percent = 0;
        let g = graph(vec![node(0, 0, ""), b, node(9, 0, "")], vec![edge(0, 1, &[(2, 1)], "road.et"), edge(2, 1, &[(7, 1), (6, 1)], "ROAD.et")]);
        let mut w = Work::new(g);
        roll_existence(&mut w, &mut Rng::new(1, true), &mut KeptChoices::default()).unwrap();
        let g = w.finish().unwrap();
        assert_eq!(g.nodes.len(), 2);
        assert_eq!(g.edges.len(), 1);
        let e = &g.edges[0];
        assert_eq!((e.from, e.to), (0, 1));
        assert_eq!(e.points, [(2, 1), (5, 0), (6, 1), (7, 1)]);
        assert_eq!(g.nodes[1].edges, [Some(0), None, None, None]);
    }

    #[test]
    fn a_dropped_joint_between_different_edges_is_cut_back_to_their_bends() {
        let mut b = node(5, 0, "");
        b.exist_percent = 0;
        let g = graph(vec![node(0, 0, ""), b, node(9, 0, "")], vec![edge(0, 1, &[(2, 1), (3, 1)], "road.et"), edge(1, 2, &[], "river.et")]);
        let mut w = Work::new(g);
        roll_existence(&mut w, &mut Rng::new(1, true), &mut KeptChoices::default()).unwrap();
        let g = w.finish().unwrap();
        assert_eq!(g.nodes.iter().map(|n| (n.x, n.y)).collect::<Vec<_>>(), [(0, 0), (9, 0), (3, 1)]);
        assert_eq!(g.edges.len(), 1);
        assert_eq!((g.edges[0].from, g.edges[0].to, g.edges[0].points.clone()), (0, 2, vec![(2, 1)]));
        assert_eq!(g.nodes[1].edges, [None; 4]);
    }

    #[test]
    fn a_dropped_room_on_a_crossing_keeps_its_place_as_a_plain_joint() {
        let mut b = node(5, 0, "camp");
        b.exist_percent = 0;
        b.orientation = 2;
        b.descriptions = vec!["unique1".into()];
        let g = graph(vec![node(0, 0, ""), b, node(9, 0, ""), node(5, 9, "")], vec![edge(0, 1, &[], "a.et"), edge(1, 2, &[], "a.et"), edge(1, 3, &[], "a.et")]);
        let mut w = Work::new(g);
        roll_existence(&mut w, &mut Rng::new(1, true), &mut KeptChoices::default()).unwrap();
        let g = w.finish().unwrap();
        assert_eq!(g.nodes.len(), 4);
        assert_eq!((g.nodes[1].kind.as_str(), g.nodes[1].orientation, g.nodes[1].descriptions.len()), ("", 8, 0));
        assert_eq!(g.edges.len(), 3);
    }

    #[test]
    fn existence_rolls_draw_for_nodes_then_edges_and_skip_certain_nodes() {
        let mut a = node(0, 0, "");
        a.exist_percent = 50;
        let mut e = edge(0, 1, &[], "a.et");
        e.exist_percent = 100;
        let g = graph(vec![a, node(1, 0, "")], vec![e]);
        let mut rng = Rng::new(11, false);
        let mut same = Rng::new(11, false);
        roll_existence(&mut Work::new(g), &mut rng, &mut KeptChoices::default()).unwrap();
        same.below(100);
        same.below(100);
        assert_eq!(rng.next_u32(), same.next_u32());
    }

    #[test]
    fn shuffle_groups_swap_types_and_descriptions_in_pairs() {
        let mut nodes: Vec<Node> = ["x", "y", "z"].iter().enumerate().map(|(i, k)| node(i as i32, 0, k)).collect();
        for n in &mut nodes {
            n.descriptions = vec![format!("shuffle1"), format!("tag-{}", n.kind)];
        }
        nodes.push(node(9, 9, "w"));
        nodes[3].descriptions = vec!["shuffle".into()];
        let mut rng = Rng::new(42, false);
        let mut same = Rng::new(42, false);
        let mut w = Work::new(graph(nodes, vec![]));
        swap_shuffle_groups(&mut w, &mut rng).unwrap();
        let mut members = vec![0usize, 1, 2];
        let mut kinds = vec!["x", "y", "z"];
        while members.len() > 1 {
            let a = members[same.below(members.len() as u32) as usize];
            let b = members[same.below(members.len() as u32) as usize];
            members.retain(|&m| m != a && m != b);
            kinds.swap(a, b);
        }
        let g = w.finish().unwrap();
        assert_eq!(g.nodes.iter().map(|n| n.kind.as_str()).collect::<Vec<_>>(), [kinds[0], kinds[1], kinds[2], "w"]);
        assert!(g.nodes[..3].iter().all(|n| n.descriptions[1] == format!("tag-{}", n.kind)));
        assert_eq!(rng.next_u32(), same.next_u32());
    }

    #[test]
    fn group_descriptions_read_the_clients_way() {
        let d = |s: &str| vec![s.to_string()];
        assert_eq!(shuffle_group(&d("shuffle")), Some(0));
        assert_eq!(shuffle_group(&d("shuffle12x")), Some(12));
        assert_eq!(shuffle_group(&d("shuffle-1")), None);
        assert_eq!(shuffle_group(&d("Shuffle1")), None);
        assert_eq!(unique_group(&d("unique")), Some(Unique { count: 1, subgroup: 0, key: 0 }));
        assert_eq!(unique_group(&d("unique1")), Some(Unique { count: 1, subgroup: 1, key: 0 }));
        assert_eq!(unique_group(&d("uniqueb2#3")), Some(Unique { count: 3, subgroup: 2, key: b'B' as u16 }));
        assert_eq!(unique_group(&d("unique4#x")), Some(Unique { count: 1, subgroup: 4, key: 0 }));
        assert_eq!(unique_group(&d("uniqueA")), None);
        assert_eq!(unique_group(&["note".to_string(), "unique2".to_string()]), Some(Unique { count: 1, subgroup: 2, key: 0 }));
    }

    #[test]
    fn a_unique_subgroup_keeps_one_node_at_random() {
        let nodes: Vec<Node> = (0..3)
            .map(|i| {
                let mut n = node(i * 10, 0, "shrine");
                n.descriptions = vec!["unique1".into()];
                n
            })
            .collect();
        let mut rng = Rng::new(5, false);
        let kept = Rng::new(5, false).below(3) as i32;
        let mut w = Work::new(graph(nodes, vec![]));
        thin_unique_groups(&mut w, &mut rng, &mut KeptChoices::default()).unwrap();
        let g = w.finish().unwrap();
        assert_eq!(g.nodes.iter().map(|n| n.x).collect::<Vec<_>>(), [kept * 10]);
    }

    #[test]
    fn a_lettered_unique_key_keeps_the_same_subgroups_in_every_subgraph() {
        let build = || {
            let nodes: Vec<Node> = (0..4)
                .map(|i| {
                    let mut n = node(i, 0, "room");
                    n.descriptions = vec![format!("uniqueA{i}#2")];
                    n
                })
                .collect();
            Work::new(graph(nodes, vec![]))
        };
        let mut kept = KeptChoices::default();
        let mut rng = Rng::new(9, false);
        let mut first = build();
        thin_unique_groups(&mut first, &mut rng, &mut kept).unwrap();
        let first: Vec<i32> = first.finish().unwrap().nodes.iter().map(|n| n.x).collect();
        assert_eq!(first.len(), 2);
        let mut same = Rng::new(9, false);
        same.below(4);
        let mut order = vec![0, 1, 2, 3];
        for (start, remaining) in [(0, 4), (1, 3)] {
            let j = same.uniform_below(remaining) as usize;
            order.swap(start, start + j);
        }
        let mut expected = order[..2].to_vec();
        expected.sort();
        assert_eq!(first, expected);
        let mut second = build();
        thin_unique_groups(&mut second, &mut Rng::new(1234, false), &mut kept).unwrap();
        assert_eq!(second.finish().unwrap().nodes.iter().map(|n| n.x).collect::<Vec<_>>(), expected);
    }

    #[test]
    fn stream_numbers_read_like_cpp() {
        assert_eq!(stream_int(" 12ab"), Some(12));
        assert_eq!(stream_int("+3"), Some(3));
        assert_eq!(stream_int("-3"), Some(-3));
        assert_eq!(stream_int("x"), None);
        assert_eq!(stream_int(""), None);
        assert_eq!(stream_int("99999999999"), None);
        assert_eq!(stream_uint("-1"), Some(u32::MAX));
    }

    #[test]
    #[ignore]
    fn every_tile_graph_survives_the_clients_rolls() {
        let mut graphs = 0;
        for (path, bytes) in crate::parsers::real_files("tgr", usize::MAX) {
            let text = crate::parsers::utils::decode_text_lossy(&bytes);
            let graph = crate::level_gen::graph::read_tile_graph(&text).unwrap_or_else(|e| panic!("{path}: {e}"));
            for seed in [1u32, 2, 3, 0xDEAD_BEEF] {
                let mut w = Work::new(graph.clone());
                let mut rng = Rng::new(seed, false);
                offset_randomly(&mut w, &mut rng);
                choose_types(&mut w, &mut rng);
                check_league_nodes(&w).unwrap_or_else(|e| panic!("{path}: {e}"));
                roll_existence(&mut w, &mut rng, &mut KeptChoices::default()).unwrap_or_else(|e| panic!("{path}: {e}"));
                let g = w.finish().unwrap_or_else(|e| panic!("{path} seed {seed}: {e}"));
                for (i, e) in g.edges.iter().enumerate() {
                    for end in [e.from, e.to] {
                        assert!(g.nodes[end].edges.contains(&Some(i)), "{path} seed {seed}: edge {i} is missing from a slot of node {end}");
                    }
                }
                for (i, n) in g.nodes.iter().enumerate() {
                    for e in n.edges.iter().flatten() {
                        assert!(g.edges[*e].from == i || g.edges[*e].to == i, "{path} seed {seed}: node {i} names edge {e}, which does not end there");
                    }
                }
            }
            graphs += 1;
        }
        println!("{graphs} tile graphs rolled with four seeds each");
        assert!(graphs > 100);
    }

    /// The client's own subgraph code, run on the same graphs: `LEVEL_GEN_CLIENT` names a 1.0.0.4.3 client, whose addresses these are.
    mod client {
        use super::*;
        use crate::dat::client_image::Image;
        use crate::dat::emulate::{Cpu, Host};
        use iced_x86::Register;
        use std::collections::HashMap;

        const NEW: u32 = 0x302_6500;
        const NEW_ALIGNED: u32 = 0x302_6910;
        const FREE: u32 = 0x302_63e0;
        const MEMMOVE: u32 = 0x312_3590;
        const RAND_BELOW: u32 = 0x23f_3180;
        const RAND_RANGE: u32 = 0x23f_3250;
        const STREAM_NEW: u32 = 0x15_2760;
        const STREAM_TEXT: u32 = 0x16_de40;
        const READ_INT: u32 = 0x31_fdf0;
        const READ_UINT: u32 = 0x17_0c90;
        const STREAM_DROP: u32 = 0x13_0ef0;
        const OFFSETS: u32 = 0x243_99f0;
        const TYPES: u32 = 0x243_9b30;
        const ROLLS: u32 = 0x243_8fe0;
        const NODE_VTABLE: u32 = 0x3a8_2048;
        const EDGE_VTABLE: u32 = 0x3a8_2420;
        const HEAP: u64 = 0x2_0000_0000;
        const VBASE: u64 = 0x80;

        struct Client {
            base: u64,
            next: u64,
            rng: Rng,
            texts: HashMap<u64, String>,
            vbtable: u64,
        }

        impl Client {
            fn alloc(&mut self, n: u64) -> u64 {
                let at = self.next;
                self.next = (self.next + n.max(1) + 15) & !15;
                at
            }
        }

        fn wide(cpu: &Cpu, at: u64, len: usize) -> String {
            let mut buf = vec![0u8; len * 2];
            cpu.load(at, &mut buf).unwrap();
            String::from_utf16_lossy(&buf.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())
        }

        fn u64_at(cpu: &Cpu, at: u64) -> u64 {
            let mut b = [0u8; 8];
            cpu.load(at, &mut b).unwrap();
            u64::from_le_bytes(b)
        }

        fn i32_at(cpu: &Cpu, at: u64) -> i32 {
            let mut b = [0u8; 4];
            cpu.load(at, &mut b).unwrap();
            i32::from_le_bytes(b)
        }

        fn byte_at(cpu: &Cpu, at: u64) -> u8 {
            let mut b = [0u8; 1];
            cpu.load(at, &mut b).unwrap();
            b[0]
        }

        impl Host for Client {
            fn answer(&mut self, cpu: &mut Cpu, at: u64) -> Result<bool, String> {
                let (rcx, rdx, r8) = (cpu.reg(Register::RCX), cpu.reg(Register::RDX), cpu.reg(Register::R8));
                let rax = match (at - self.base) as u32 {
                    NEW => self.alloc(rcx),
                    NEW_ALIGNED => {
                        self.next = (self.next + rdx.max(16) - 1) & !(rdx.max(16) - 1);
                        self.alloc(rcx)
                    }
                    FREE | STREAM_DROP => 0,
                    MEMMOVE => {
                        let mut buf = vec![0u8; r8 as usize];
                        cpu.load(rdx, &mut buf)?;
                        cpu.store(rcx, &buf)?;
                        rcx
                    }
                    RAND_BELOW => self.rng.below(rcx as u32) as u64,
                    RAND_RANGE => self.rng.range(rcx as u32, rdx as u32) as u64,
                    STREAM_NEW => {
                        cpu.store(rcx, &self.vbtable.to_le_bytes())?;
                        rcx
                    }
                    STREAM_TEXT => {
                        self.texts.insert(rcx - 0x10, wide(cpu, rdx, r8 as usize));
                        rcx
                    }
                    READ_INT | READ_UINT => {
                        let text = self.texts.get(&rcx).cloned().unwrap_or_default();
                        let value = if (at - self.base) as u32 == READ_INT { stream_int(&text).map(|v| v as u32) } else { stream_uint(&text) };
                        if let Some(v) = value {
                            cpu.store(rdx, &v.to_le_bytes())?;
                        }
                        cpu.store(rcx + 0x10 + VBASE, &[if value.is_some() { 0 } else { 6 }])?;
                        rcx
                    }
                    _ => return Ok(false),
                };
                cpu.set_reg(Register::RAX, rax);
                Ok(true)
            }
        }

        fn put(cpu: &mut Cpu, at: u64, bytes: &[u8]) {
            cpu.store(at, bytes).unwrap();
        }

        fn put_wstring(cpu: &mut Cpu, host: &mut Client, at: u64, s: &str) {
            let units: Vec<u16> = s.encode_utf16().collect();
            let mut bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
            bytes.extend([0, 0]);
            let capacity = if units.len() <= 7 { 7 } else { units.len() as u64 | 7 };
            if units.len() <= 7 {
                put(cpu, at, &bytes);
            } else {
                let buf = host.alloc((capacity + 1) * 2);
                put(cpu, buf, &bytes);
                put(cpu, at, &buf.to_le_bytes());
            }
            put(cpu, at + 0x10, &(units.len() as u64).to_le_bytes());
            put(cpu, at + 0x18, &capacity.to_le_bytes());
        }

        fn read_wstring(cpu: &Cpu, at: u64) -> String {
            let len = u64_at(cpu, at + 0x10) as usize;
            let data = if u64_at(cpu, at + 0x18) > 7 { u64_at(cpu, at) } else { at };
            wide(cpu, data, len)
        }

        fn put_vector(cpu: &mut Cpu, at: u64, begin: u64, bytes: u64) {
            put(cpu, at, &begin.to_le_bytes());
            put(cpu, at + 8, &(begin + bytes).to_le_bytes());
            put(cpu, at + 16, &(begin + bytes).to_le_bytes());
        }

        /// Lays the graph out as the client holds it and returns the graph's address and each edge type's handle.
        fn build(cpu: &mut Cpu, host: &mut Client, g: &Graph) -> (u64, HashMap<u64, String>) {
            let graph = host.alloc(0xc0);
            let nodes: Vec<u64> = g.nodes.iter().map(|_| host.alloc(0x98)).collect();
            let edges: Vec<u64> = g.edges.iter().map(|_| host.alloc(0x88)).collect();
            let mut handles: HashMap<String, u64> = HashMap::new();
            for (e, &at) in g.edges.iter().zip(&edges) {
                let handle = *handles.entry(e.edge_type.to_ascii_lowercase()).or_insert_with(|| host.alloc(0x80));
                put(cpu, at, &(host.base + EDGE_VTABLE as u64).to_le_bytes());
                let points = host.alloc(8 * e.points.len() as u64);
                let bytes: Vec<u8> = e.points.iter().flat_map(|(x, y)| x.to_le_bytes().into_iter().chain(y.to_le_bytes())).collect();
                put(cpu, points, &bytes);
                put_vector(cpu, at + 8, points, bytes.len() as u64);
                put(cpu, at + 0x20, &nodes[e.from].to_le_bytes());
                put(cpu, at + 0x28, &nodes[e.to].to_le_bytes());
                put(cpu, at + 0x30, &e.exist_percent.to_le_bytes());
                put(cpu, at + 0x38, &handle.to_le_bytes());
                put(cpu, at + 0x40, &[e.priority as u8, e.chirality as u8]);
                put(cpu, at + 0x4c, &[0xff; 0x20]);
            }
            for (n, &at) in g.nodes.iter().zip(&nodes) {
                put(cpu, at, &(host.base + NODE_VTABLE as u64).to_le_bytes());
                let list = host.alloc(32 * n.descriptions.len() as u64);
                for (i, d) in n.descriptions.iter().enumerate() {
                    put_wstring(cpu, host, list + 32 * i as u64, d);
                }
                put_vector(cpu, at + 8, list, 32 * n.descriptions.len() as u64);
                put_wstring(cpu, host, at + 0x20, &n.kind);
                put(cpu, at + 0x40, &[n.orientation, n.lock_orientation as u8, n.priority as u8, n.deletion_behaviour]);
                put(cpu, at + 0x44, &n.exist_percent.to_le_bytes());
                put(cpu, at + 0x48, &n.height.to_le_bytes());
                put(cpu, at + 0x4c, &n.x.to_le_bytes());
                put(cpu, at + 0x50, &n.y.to_le_bytes());
                for (i, slot) in n.edges.iter().enumerate() {
                    put(cpu, at + 0x58 + 8 * i as u64, &slot.map_or(0, |e| edges[e]).to_le_bytes());
                }
                let rect: Vec<u8> = n.random_offset.iter().flat_map(|v| v.to_le_bytes()).collect();
                put(cpu, at + 0x78, &rect);
                put(cpu, at + 0x8b, &[n.tile_flags[0] as u8, n.tile_flags[1] as u8]);
                put(cpu, at + 0x90, &u64::MAX.to_le_bytes());
            }
            for (field, list) in [(0x10, &edges), (0x28, &nodes)] {
                let array = host.alloc(8 * list.len() as u64);
                put(cpu, array, &list.iter().flat_map(|p| p.to_le_bytes()).collect::<Vec<_>>());
                put_vector(cpu, graph + field, array, 8 * list.len() as u64);
            }
            (graph, handles.into_iter().map(|(name, h)| (h, name)).collect())
        }

        /// Reads the client's graph back in list order.
        fn read_back(cpu: &Cpu, graph: u64, names: &HashMap<u64, String>) -> Graph {
            let list = |field: u64| {
                let (begin, end) = (u64_at(cpu, graph + field), u64_at(cpu, graph + field + 8));
                (begin..end).step_by(8).map(|p| u64_at(cpu, p)).collect::<Vec<u64>>()
            };
            let (edges, nodes) = (list(0x10), list(0x28));
            let node_index = |p: u64| nodes.iter().position(|&n| n == p).unwrap_or(usize::MAX);
            let edge_index = |p: u64| edges.iter().position(|&e| e == p);
            let out_nodes = nodes
                .iter()
                .map(|&at| {
                    let (begin, end) = (u64_at(cpu, at + 8), u64_at(cpu, at + 0x10));
                    Node {
                        x: i32_at(cpu, at + 0x4c),
                        y: i32_at(cpu, at + 0x50),
                        edges: std::array::from_fn(|i| Some(u64_at(cpu, at + 0x58 + 8 * i as u64)).filter(|&p| p != 0).map(|p| edge_index(p).unwrap_or(usize::MAX))),
                        kind: read_wstring(cpu, at + 0x20),
                        orientation: byte_at(cpu, at + 0x40),
                        descriptions: (begin..end).step_by(32).map(|d| read_wstring(cpu, d)).collect(),
                        exist_percent: i32_at(cpu, at + 0x44) as u32,
                        height: i32_at(cpu, at + 0x48),
                        ..Node::default()
                    }
                })
                .collect();
            let out_edges = edges
                .iter()
                .map(|&at| {
                    let (begin, end) = (u64_at(cpu, at + 8), u64_at(cpu, at + 0x10));
                    Edge {
                        from: node_index(u64_at(cpu, at + 0x20)),
                        to: node_index(u64_at(cpu, at + 0x28)),
                        points: (begin..end).step_by(8).map(|p| (i32_at(cpu, p), i32_at(cpu, p + 4))).collect(),
                        edge_type: names.get(&u64_at(cpu, at + 0x38)).cloned().unwrap_or_default(),
                        ..Edge::default()
                    }
                })
                .collect();
            Graph { nodes: out_nodes, edges: out_edges, ..Graph::default() }
        }

        /// What the port leaves, in the fields the client's graph is read back with.
        fn comparable(g: Graph) -> Graph {
            let nodes = g.nodes.into_iter().map(|n| Node { x: n.x, y: n.y, edges: n.edges, kind: n.kind, orientation: n.orientation, descriptions: n.descriptions, exist_percent: n.exist_percent, height: n.height, ..Node::default() }).collect();
            let edges = g.edges.into_iter().map(|e| Edge { from: e.from, to: e.to, points: e.points, edge_type: e.edge_type.to_ascii_lowercase(), ..Edge::default() }).collect();
            Graph { nodes, edges, ..Graph::default() }
        }

        fn run_client(image: &Image, g: &Graph, seed: u32) -> Result<Graph, String> {
            let mut cpu = Cpu::new(image);
            cpu.max_steps = 200_000_000;
            cpu.map(HEAP, 0x1000_0000);
            let mut host = Client { base: image.base, next: HEAP, rng: Rng::new(seed, false), texts: HashMap::new(), vbtable: 0 };
            host.vbtable = host.alloc(16);
            put(&mut cpu, host.vbtable + 4, &(VBASE as u32).to_le_bytes());
            for f in [NEW, NEW_ALIGNED, FREE, MEMMOVE, RAND_BELOW, RAND_RANGE, STREAM_NEW, STREAM_TEXT, READ_INT, READ_UINT, STREAM_DROP] {
                cpu.hook(image.base + f as u64);
            }
            let (graph, names) = build(&mut cpu, &mut host, g);
            let store = host.alloc(0x20);
            cpu.call(&mut host, image.base + OFFSETS as u64, &[graph])?;
            cpu.call(&mut host, image.base + TYPES as u64, &[graph])?;
            cpu.call(&mut host, image.base + ROLLS as u64, &[graph, store])?;
            Ok(read_back(&cpu, graph, &names))
        }

        fn run_port(g: &Graph, seed: u32) -> Graph {
            let mut w = Work::new(g.clone());
            let mut rng = Rng::new(seed, false);
            offset_randomly(&mut w, &mut rng);
            choose_types(&mut w, &mut rng);
            roll_existence(&mut w, &mut rng, &mut KeptChoices::default()).unwrap();
            comparable(w.finish().unwrap())
        }

        fn made_up() -> Graph {
            let mut nodes: Vec<Node> = (0..6).map(|i| node(i * 20, i * 7, ["", "camp", "a, b ,c", "", "shrine", "shrine"][i as usize])).collect();
            nodes[0].random_offset = [-3, 0, 4, 9];
            nodes[1].exist_percent = 40;
            nodes[3].exist_percent = 0;
            nodes[4].descriptions = vec!["shuffle2".into(), "unique1".into()];
            nodes[5].descriptions = vec!["shuffle2".into(), "unique1#1".into()];
            nodes[2].descriptions = vec!["unique1".into()];
            let mut e1 = edge(0, 3, &[(5, 5), (9, 9)], "Road.et");
            e1.exist_percent = 70;
            graph(nodes, vec![e1, edge(3, 2, &[(30, 30)], "road.et"), edge(1, 4, &[], "river.et"), edge(4, 5, &[(81, 30)], "river.et"), edge(5, 1, &[], "river.et")])
        }

        #[test]
        #[ignore]
        fn the_clients_subgraph_rolls_match_the_port() {
            let exe = std::env::var("LEVEL_GEN_CLIENT").expect("LEVEL_GEN_CLIENT names a client the generator is mapped for");
            let bytes = std::fs::read(exe).unwrap();
            let image = Image::parse(&bytes).unwrap();
            let mut graphs: Vec<(String, Graph)> = vec![("made up".into(), made_up())];
            for (path, bytes) in crate::parsers::real_files("tgr", usize::MAX) {
                let text = crate::parsers::utils::decode_text_lossy(&bytes);
                graphs.push((path, crate::level_gen::graph::read_tile_graph(&text).unwrap()));
            }
            let (mut compared, mut changed) = (0, 0);
            for (path, g) in &graphs {
                for seed in 1..=8u32 {
                    let client = run_client(&image, g, seed).unwrap_or_else(|e| panic!("{path} seed {seed}: the client stopped: {e}"));
                    let port = run_port(g, seed);
                    assert_eq!(port, client, "{path} seed {seed}");
                    compared += 1;
                    changed += (port != comparable(g.clone())) as usize;
                }
            }
            println!("{compared} graph and seed pairs match the client; the rolls changed {changed} of them");
        }
    }
}
