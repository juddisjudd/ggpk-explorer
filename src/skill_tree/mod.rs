//! The passive skill graphs as the game describes them: node data and art
//! from the DAT tables, and where the client lays out each node. The viewer
//! draws from here and the tree exports write it out.

pub mod art;
pub mod atlas_node_db;
pub mod geom;
pub mod layout;
pub mod ui_atlas;

use crate::bundles::extract::{extract_bundle_file_sync, find_file_info_by_path};
use crate::bundles::index::Index;
use crate::bundles::steam::SteamBundleLoader;
use crate::dat::psg::PsgFile;
use crate::dat::schema::Schema;
use crate::ggpk::reader::GgpkReader;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Poe1AtlasKind {
    Radial,
    Legacy,
    Blank,
}

pub fn poe1_atlas_kind(psg: &PsgFile) -> Poe1AtlasKind {
    if psg.groups.len() <= 1 {
        return Poe1AtlasKind::Blank;
    }
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut root_y = None;
    let root_id = psg.roots.first().copied();
    for g in &psg.groups {
        min_y = min_y.min(g.y);
        max_y = max_y.max(g.y);
        if root_y.is_none() && root_id.is_some_and(|r| g.nodes.iter().any(|n| n.skill_id == r)) {
            root_y = Some(g.y);
        }
    }
    let ry = root_y.unwrap_or(max_y);
    if ry - min_y > 1000.0 && max_y - ry <= 1000.0 {
        Poe1AtlasKind::Legacy
    } else {
        Poe1AtlasKind::Radial
    }
}

/// Every DDS path the given `.psg`'s art (icons + tree-context frames,
/// connectors, group backgrounds) will need, deduplicated. Only 771 unique
/// node icons exist across the *entire* game's passive skill data, so a
/// single tree's subset is small enough to bulk-request in one go.
pub fn collect_needed_texture_paths(
    psg: &PsgFile,
    db: &atlas_node_db::SkillGraphDatabase,
) -> Vec<String> {
    let tree_context = atlas_node_db::tree_context_for_graph_type(psg.graph_type);
    let mut paths = Vec::new();

    let push_art_set = |art: &art::SkillTreeArtSet, paths: &mut Vec<String>| {
        paths.push(art.group_background.small.clone());
        paths.push(art.group_background.medium.clone());
        paths.push(art.group_background.large.clone());
        paths.push(art.group_background.small_blank.clone());
        paths.push(art.group_background.medium_blank.clone());
        paths.push(art.group_background.large_blank.clone());
        paths.push(art.connection.normal.clone());
        paths.push(art.connection.active.clone());
        for frame in art.frames.values() {
            paths.push(frame.normal.clone());
            paths.push(frame.active.clone());
        }
    };

    paths.push(art::BACKGROUND_TILE.to_string());

    match (psg.graph_type, psg.is_poe1()) {
        (1, true) => {
            match poe1_atlas_kind(psg) {
                Poe1AtlasKind::Radial => {
                    for layer in art::POE1_ATLAS_BACKDROP_LAYERS {
                        paths.push(art::poe1_atlas_backdrop_layer_path(layer));
                    }
                }
                Poe1AtlasKind::Legacy => {
                    paths.push(art::POE1_ATLAS_LEGACY_BG.to_string());
                }
                Poe1AtlasKind::Blank => {}
            }
            paths.push(art::ATLAS_START.to_string());
            paths.push(art::POE1_ATLAS_WORMHOLE_ACTIVE_ICON.to_string());
            paths.push(art::POE1_ATLAS_WORMHOLE_DEFAULT_ICON.to_string());
            paths.push(art::POE1_ATLAS_WORMHOLE_FRAME_NORMAL.to_string());
            paths.push(art::POE1_ATLAS_WORMHOLE_FRAME_ACTIVE.to_string());
            for group in &psg.groups {
                if let Some(league) = db.atlas_league_for_group(group) {
                    paths.push(art::poe1_atlas_league_backdrop(league));
                }
            }
        }
        (1, false) => {
            paths.push(art::POE2_ATLAS_BG_TILE.to_string());
            paths.extend(atlas_node_db::ATLAS_MAIN_TREE_BACKDROPS.iter().map(|b| b.path.to_string()));
            paths.push(art::POE2_ATLAS_GENERAL_START.to_string());
            for d in &db.decorators {
                paths.push(d.background.clone());
                paths.push(d.blocked.clone());
            }
        }
        (2, _) => {
            paths.push(art::BREACH_BACKDROP.to_string());
            paths.push(art::BREACH_START.to_string());
        }
        (_, true) => {
            paths.push(art::POE1_START_INACTIVE.to_string());
            paths.push(art::POE1_BLIGHTED_NORMAL.to_string());
            paths.push(art::POE1_BLIGHTED_ACTIVE.to_string());
            for (_, _, img) in art::POE1_BASE_CLASS_ILLUSTRATIONS {
                paths.push(img.to_string());
            }
            for ch in &db.characters {
                if !ch.start_background.is_empty() {
                    paths.push(ch.start_background.clone());
                }
            }
            for a in &db.ascendancies {
                if a.is_enabled() {
                    if let Some(img) = &a.illustration {
                        paths.push(img.clone());
                    }
                }
            }
            for d in &db.descendancies {
                if let Some(img) = &d.illustration {
                    paths.push(img.clone());
                }
            }
            for art in db.poe1_ascendancy_art.values() {
                push_art_set(art, &mut paths);
            }
        }
        _ => {
            paths.push(art::MAIN_CIRCLE.to_string());
            paths.push(art::MAIN_CIRCLE_ACTIVE.to_string());
            paths.push(art::PLUS_FRAME_NORMAL.to_string());
            paths.push(art::PLUS_FRAME_ACTIVE.to_string());
            for &c in &db.playable_characters() {
                let ch = &db.characters[c];
                if let Some(i) = &ch.illustration {
                    paths.push(i.clone());
                }
            }
            for (i, a) in db.ascendancies.iter().enumerate() {
                if !a.is_enabled() {
                    continue;
                }
                if let Some(img) = &a.illustration {
                    paths.push(img.clone());
                }
                if let Some(art) = db.ui_art_for_ascendancy(i) {
                    push_art_set(art, &mut paths);
                }
            }
            for frame in &db.node_frames {
                paths.push(frame.normal.clone());
                paths.push(frame.active.clone());
            }
        }
    }

    if let Some(art) = db.art_sets.get(tree_context) {
        push_art_set(art, &mut paths);
    }

    for group in &psg.groups {
        for node in &group.nodes {
            if let Some(info) = db.nodes.get(&node.skill_id) {
                if let Some(icon) = &info.icon {
                    paths.push(icon.clone());
                }
                if let Some(pattern) = info.mastery_group.and_then(|g| db.mastery_effect_images.get(&g)) {
                    paths.push(pattern.clone());
                }
                if let Some(group) = info.mastery_group.and_then(|g| db.mastery_groups.get(&g)) {
                    paths.push(group.inactive_icon.clone());
                    paths.push(group.active_icon.clone());
                    paths.push(group.active_effect_image.clone());
                }
                if let Some((bg, _, _, _)) = &info.atlas_subtree_background {
                    paths.push(bg.clone());
                }
                if let Some(icon) = &info.atlas_subtree_icon {
                    paths.push(icon.clone());
                }
            }
        }
    }

    paths.retain(|p| !p.is_empty());
    paths.sort();
    paths.dedup();
    paths
}

/// Fetches the DAT/CSD files needed to resolve skill graph nodes (passive
/// tree, atlas, and league/Brequel trees all share the `PassiveSkills` table,
/// just with different stat-description sources) and builds the resolved
/// database. Runs on a background thread — these files total several MB and
/// parsing them synchronously would stall a frame.
pub fn build_skill_graph_db(
    reader: Option<&GgpkReader>,
    index: &Index,
    steam_loader: Option<&SteamBundleLoader>,
    schema: &Schema,
) -> Result<atlas_node_db::SkillGraphDatabase, String> {
    build_skill_graph_db_with_options(reader, index, steam_loader, schema, false)
}

pub fn build_atlas_skill_graph_db(
    reader: Option<&GgpkReader>,
    index: &Index,
    steam_loader: Option<&SteamBundleLoader>,
    schema: &Schema,
) -> Result<atlas_node_db::SkillGraphDatabase, String> {
    build_skill_graph_db_with_options(reader, index, steam_loader, schema, true)
}

fn build_skill_graph_db_with_options(
    reader: Option<&GgpkReader>,
    index: &Index,
    steam_loader: Option<&SteamBundleLoader>,
    schema: &Schema,
    atlas_wording: bool,
) -> Result<atlas_node_db::SkillGraphDatabase, String> {
    let is_poe2 = crate::data_export::game_from_index(index).map(|g| g.is_poe2()).unwrap_or(true);
    let fetch = |path: &str| {
        find_file_info_by_path(index, path).and_then(|info| extract_bundle_file_sync(info, index, reader, steam_loader))
    };
    build_skill_graph_db_from(&fetch, schema, is_poe2, false, atlas_wording)
}

/// `build_skill_graph_db` over any source of game files. `hardmode` reads PoE 1's
/// Ruthless values; `atlas_wording` the atlas screen's own description chain.
pub fn build_skill_graph_db_from(
    fetch_file: &dyn Fn(&str) -> Option<Vec<u8>>,
    schema: &Schema,
    is_poe2: bool,
    hardmode: bool,
    atlas_wording: bool,
) -> Result<atlas_node_db::SkillGraphDatabase, String> {
    let fetch = |path: &str| -> Result<Vec<u8>, String> {
        fetch_file(path).ok_or_else(|| format!("Could not read {}", path))
    };
    let fetch_optional = |path: &str| -> Option<Vec<u8>> { fetch_file(path) };
    // PoE 1 ships its descriptions as `.csd` from 3.30 on and as `.txt` before.
    let fetch_description = |path: &str| -> Option<atlas_node_db::StatCsdSource> {
        [Some(path.to_string()), crate::pob_export::statdesc::other_format(path)]
            .into_iter()
            .flatten()
            .find_map(|path| fetch_file(&path).map(|bytes| atlas_node_db::StatCsdSource { path, bytes }))
    };
    // PoE 2 keeps its tables under `data/balance/` and its descriptions as
    // `.csd`; PoE 1 keeps both one level up.
    let table = |name: &str| match is_poe2 {
        true => format!("data/balance/{}.datc64", name),
        false => format!("data/{}.datc64", name),
    };
    let passiveskills_bytes = fetch(&table("passiveskills"))?;
    let stats_bytes = fetch(&table("stats"))?;

    // Covers all three known graph types: character/ascendancy, atlas, and
    // Brequel (Chayula league tree). Later files redefine earlier entries,
    // so the generic `stat_descriptions.csd` goes before the passive-tree
    // files; the atlas files come first so they never shadow passive text.
    let include_chain = atlas_wording && !is_poe2;
    let csd_names: &[&str] = match (is_poe2, include_chain) {
        (true, _) => &["atlas_stat_descriptions", "atlas_variant_stat_descriptions", "stat_descriptions", "passive_skill_stat_descriptions", "passive_skill_variant_stat_descriptions"],
        // A node states what it grants you; the aura file rewords the same
        // stats as what nearby enemies or allies get, and belongs to buffs.
        (false, false) => &["atlas_stat_descriptions", "stat_descriptions", "passive_skill_stat_descriptions"],
        // Each file includes the one before it.
        (false, true) => &["stat_descriptions", "map_stat_descriptions", "atlas_stat_descriptions", "atlas_variant_stat_descriptions"],
    };
    let folder = if is_poe2 { "data" } else { "metadata" };
    let csd_paths: Vec<String> = csd_names.iter().map(|n| format!("{}/statdescriptions/{}.csd", folder, n)).collect();
    let mut stat_csd_sources = Vec::new();
    for path in csd_paths {
        // A tree file one game does not ship simply adds nothing.
        let Some(source) = fetch_description(&path) else { continue };
        stat_csd_sources.push(source);
    }
    if stat_csd_sources.is_empty() {
        return Err("no passive tree stat descriptions found".to_string());
    }

    let extra = atlas_node_db::ExtraTables {
        ascendancy: fetch_optional(&table("ascendancy")),
        descendancy: fetch_optional(&table("descendancy")),
        mastery_effects: fetch_optional(&table("passiveskillmasteryeffects")),
        reminder_text: fetch_optional(&table("remindertext")),
        aura_descriptions: fetch_description("metadata/statdescriptions/passive_skill_aura_stat_descriptions.csd"),
        buff_templates: fetch_optional(&table("bufftemplates")),
        buff_definitions: fetch_optional(&table("buffdefinitions")),
        atlas_subtrees: fetch_optional(&table("atlaspassiveskillsubtrees")),
        characters: fetch_optional(&table("characters")),
        decorators: fetch_optional(&table("passivetreedecorators")),
        mastery_groups: fetch_optional(&table("passiveskillmasterygroups")),
        mastery_art: atlas_node_db::mastery_art_table(schema, is_poe2)
            .and_then(|name| fetch_optional(&table(&name.to_ascii_lowercase()))),
        atlas_group_types: fetch_optional(&table("atlaspassiveskilltreegrouptype")),
        skill_variants: fetch_optional(&table("passiveskillvariants")),
        skill_variant_types: fetch_optional(&table("passiveskillvarianttypes")),
    };

    let mut db = atlas_node_db::build(
        passiveskills_bytes,
        stats_bytes,
        &stat_csd_sources,
        extra,
        schema,
        is_poe2,
        atlas_node_db::BuildOptions { hardmode, include_chain },
    )?;

    let node_frames = match fetch_optional(&table("passiveskilltreenodeframeart")) {
        Some(bytes) => art::parse_node_frame_art(bytes, schema, is_poe2)?,
        None => Vec::new(),
    };
    let ui_art_bytes = fetch(&table("passiveskilltreeuiart"))?;
    // PoE 1 points its UI art at a background-art row and names no connector art.
    let (art_sets, ui_art_ids) = match is_poe2 {
        true => {
            let connection_bytes = fetch(&table("passiveskilltreeconnectionart"))?;
            let connections = art::parse_connection_art(connection_bytes, schema, is_poe2)?;
            art::parse_ui_art(ui_art_bytes, &node_frames, &connections)?
        }
        false => {
            let backgrounds = match fetch_optional(&table("passiveskilltreegroupbackgroundart")) {
                Some(bytes) => art::parse_group_background_art(bytes, schema, is_poe2)?,
                None => Vec::new(),
            };
            let connections = fetch_optional(&table("passiveskilltreeconnectionart"))
                .and_then(|bytes| art::parse_connection_art_by_id_poe1(bytes, schema).ok())
                .unwrap_or_default();
            if let Some((asc_art, asc_ids)) = fetch_optional(&table("passiveskilltreeuiartascendancy"))
                .and_then(|bytes| art::parse_ascendancy_ui_art_poe1(bytes, schema).ok())
            {
                db.poe1_ascendancy_art = asc_art;
                db.poe1_ascendancy_art_ids = asc_ids;
            }
            art::parse_ui_art_poe1(ui_art_bytes, schema, &node_frames, &backgrounds, &connections)?
        }
    };
    db.art_sets = art_sets;
    db.ui_art_ids = ui_art_ids;
    db.node_frames = node_frames;
    // PoE 1 names its interface art inside sheets rather than shipping files.
    db.ui_atlas = fetch_optional(ui_atlas::ATLAS_PATH)
        .map(|bytes| ui_atlas::UiAtlas::parse(&crate::parsers::utils::decode_text_lossy(&bytes)))
        .filter(|atlas| !atlas.is_empty())
        .map(std::sync::Arc::new);

    Ok(db)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dat::psg::{PsgGroup, PsgNode};

    #[test]
    fn poe1_atlas_collects_poe1_backdrops_wormholes_and_league_art() {
        let psg = PsgFile {
            graph_type: 1,
            roots: vec![29045],
            passives_per_orbit: vec![1, 6, 16, 16, 40, 72, 72],
            groups: vec![
                PsgGroup {
                    x: 0.0,
                    y: -6700.0,
                    is_proxy: false,
                    background_type: 4,
                    background_flag: 0,
                    nodes: vec![
                        PsgNode { skill_id: 29045, radius: 0, position: 0, connections: vec![] },
                        PsgNode { skill_id: 100, radius: 1, position: 0, connections: vec![] },
                    ],
                },
                PsgGroup {
                    x: 0.0,
                    y: -14000.0,
                    is_proxy: false,
                    background_type: 0,
                    background_flag: 0,
                    nodes: vec![],
                },
                PsgGroup {
                    x: 0.0,
                    y: 200.0,
                    is_proxy: false,
                    background_type: 0,
                    background_flag: 0,
                    nodes: vec![],
                },
            ],
        };
        let mut db = atlas_node_db::SkillGraphDatabase {
            atlas_group_types: vec!["CleansingFire".to_string()],
            ..Default::default()
        };
        db.nodes.insert(
            100,
            atlas_node_db::SkillGraphNodeInfo { atlas_group: Some(0), ..Default::default() },
        );
        db.art_sets.insert(
            "Atlas".to_string(),
            art::SkillTreeArtSet {
                group_background: art::GroupBackground {
                    small_blank: "Art/2DArt/UIImages/InGame/AtlasScreen/AtlasSmallAlt".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            },
        );

        assert_eq!(poe1_atlas_kind(&psg), Poe1AtlasKind::Radial);
        let paths = collect_needed_texture_paths(&psg, &db);
        assert!(!paths.iter().any(|p| p == atlas_node_db::ATLAS_MAIN_TREE_BG_PATH));
        assert!(!paths.iter().any(|p| p == art::POE1_ATLAS_LEGACY_BG));
        assert!(paths.iter().any(|p| p == art::BACKGROUND_TILE));
        assert!(paths.iter().any(|p| p == &art::poe1_atlas_backdrop_layer_path("NewAtlasPassiveBackground")));
        assert!(paths.iter().any(|p| p == &art::poe1_atlas_backdrop_layer_path("NewAtlasPassiveBackgroundOuterRing2")));
        assert!(paths.iter().any(|p| p == art::POE1_ATLAS_WORMHOLE_DEFAULT_ICON));
        assert!(paths.iter().any(|p| p == art::POE1_ATLAS_WORMHOLE_FRAME_NORMAL));
        assert!(paths.iter().any(|p| p == &art::poe1_atlas_league_backdrop("CleansingFire")));
        assert!(paths.iter().any(|p| p == "Art/2DArt/UIImages/InGame/AtlasScreen/AtlasSmallAlt"));
    }

    #[test]
    fn poe1_atlas_detects_legacy_and_blank_graphs() {
        let legacy = PsgFile {
            graph_type: 1,
            roots: vec![29045],
            passives_per_orbit: vec![1, 6, 16, 16, 40, 72, 72],
            groups: vec![
                PsgGroup {
                    x: 0.0,
                    y: 0.0,
                    is_proxy: false,
                    background_type: 0,
                    background_flag: 0,
                    nodes: vec![PsgNode { skill_id: 29045, radius: 0, position: 0, connections: vec![] }],
                },
                PsgGroup {
                    x: 0.0,
                    y: -10800.0,
                    is_proxy: false,
                    background_type: 0,
                    background_flag: 0,
                    nodes: vec![],
                },
            ],
        };
        let blank = PsgFile {
            graph_type: 1,
            roots: vec![29045],
            passives_per_orbit: vec![1, 6, 16, 16, 40, 72, 72],
            groups: vec![PsgGroup {
                x: -1.0,
                y: 2.0,
                is_proxy: false,
                background_type: 0,
                background_flag: 0,
                nodes: vec![PsgNode { skill_id: 29045, radius: 0, position: 0, connections: vec![] }],
            }],
        };
        let db = atlas_node_db::SkillGraphDatabase::default();

        assert_eq!(poe1_atlas_kind(&legacy), Poe1AtlasKind::Legacy);
        let legacy_paths = collect_needed_texture_paths(&legacy, &db);
        assert!(legacy_paths.iter().any(|p| p == art::POE1_ATLAS_LEGACY_BG));
        assert!(!legacy_paths.iter().any(|p| p == &art::poe1_atlas_backdrop_layer_path("NewAtlasPassiveBackground")));

        assert_eq!(poe1_atlas_kind(&blank), Poe1AtlasKind::Blank);
        let blank_paths = collect_needed_texture_paths(&blank, &db);
        assert!(!blank_paths.iter().any(|p| p == art::POE1_ATLAS_LEGACY_BG));
        assert!(!blank_paths.iter().any(|p| p == &art::poe1_atlas_backdrop_layer_path("NewAtlasPassiveBackground")));
    }

    #[test]
    fn poe2_atlas_collects_precursor_tile_and_general_start_not_poe1_wheel() {
        let psg = PsgFile {
            graph_type: 1,
            roots: vec![25703],
            passives_per_orbit: vec![1, 12, 24, 24, 72, 72, 72, 40, 72, 72],
            groups: vec![PsgGroup {
                x: 0.0,
                y: -454.655,
                is_proxy: false,
                background_type: 0,
                background_flag: 0,
                nodes: vec![PsgNode { skill_id: 25703, radius: 0, position: 0, connections: vec![] }],
            }],
        };
        let db = atlas_node_db::SkillGraphDatabase::default();
        let paths = collect_needed_texture_paths(&psg, &db);
        assert!(paths.iter().any(|p| p == art::POE2_ATLAS_BG_TILE));
        assert!(paths.iter().any(|p| p == atlas_node_db::ATLAS_MAIN_TREE_BG_PATH));
        assert!(paths.iter().any(|p| p == art::POE2_ATLAS_GENERAL_START));
        assert!(!paths.iter().any(|p| p == art::ATLAS_START));
    }

    #[test]
    fn poe1_character_collects_start_roundels_illustrations_plates_and_mastery_icons() {
        let psg = PsgFile {
            graph_type: 0,
            roots: vec![1],
            passives_per_orbit: vec![1, 6, 16, 16, 40, 72, 72],
            groups: vec![PsgGroup {
                x: 0.0,
                y: 0.0,
                is_proxy: false,
                background_type: 0,
                background_flag: 0,
                nodes: vec![PsgNode { skill_id: 2, radius: 0, position: 0, connections: vec![] }],
            }],
        };
        let mut db = atlas_node_db::SkillGraphDatabase::default();
        db.characters.push(atlas_node_db::CharacterInfo {
            start_background: "Art/2DArt/UIImages/InGame/centerscion".to_string(),
            ..Default::default()
        });
        db.ascendancies.push(atlas_node_db::AscendancyInfo {
            name: "Juggernaut".to_string(),
            illustration: Some("Art/2DArt/UIImages/InGame/ClassesJuggernaut".to_string()),
            ..Default::default()
        });
        db.descendancies.push(atlas_node_db::DescendancyInfo {
            name: "Warlock".to_string(),
            illustration: Some("Art/2DArt/UIImages/InGame/ClassesWarlock".to_string()),
            ..Default::default()
        });
        db.mastery_groups.insert(
            0,
            atlas_node_db::MasteryGroup {
                inactive_icon: "Art/2DArt/SkillIcons/passives/MasteryLifeInactive.dds".to_string(),
                active_icon: "Art/2DArt/SkillIcons/passives/MasteryLifeActive.dds".to_string(),
                active_effect_image: "Art/2DArt/UIImages/InGame/MasteryLifePattern.dds".to_string(),
                effects: vec![],
            },
        );
        db.nodes.insert(2, atlas_node_db::SkillGraphNodeInfo { is_mastery: true, mastery_group: Some(0), ..Default::default() });

        let paths = collect_needed_texture_paths(&psg, &db);
        assert!(paths.iter().any(|p| p == art::BACKGROUND_TILE));
        assert!(paths.iter().any(|p| p == art::POE1_START_INACTIVE));
        assert!(paths.iter().any(|p| p == art::POE1_BLIGHTED_NORMAL));
        assert!(paths.iter().any(|p| p == "Art/2DArt/BaseClassIllustrations/Str.dds"));
        assert!(paths.iter().any(|p| p == "Art/2DArt/UIImages/InGame/centerscion"));
        assert!(paths.iter().any(|p| p == "Art/2DArt/UIImages/InGame/ClassesJuggernaut"));
        assert!(paths.iter().any(|p| p == "Art/2DArt/UIImages/InGame/ClassesWarlock"));
        assert!(paths.iter().any(|p| p == "Art/2DArt/SkillIcons/passives/MasteryLifeInactive.dds"));
        assert!(paths.iter().any(|p| p == "Art/2DArt/SkillIcons/passives/MasteryLifeActive.dds"));
    }
}
