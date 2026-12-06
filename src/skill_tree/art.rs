use crate::dat::reader::{DatReader, DatValue};
use crate::dat::schema::{Schema, Table};
use std::collections::HashMap;

// Art the client hardcodes rather than referencing from a DAT row.
pub const PLUS_FRAME_NORMAL: &str = "Art/2DArt/UIImages/InGame/PassiveSkillScreenPlusFrameNormal";
pub const PLUS_FRAME_ACTIVE: &str = "Art/2DArt/UIImages/InGame/PassiveSkillScreenPlusFrameActive";
pub const MAIN_CIRCLE: &str = "Art/2DArt/UIImages/InGame/PassiveTree/PassiveTreeMainCircle";
pub const MAIN_CIRCLE_ACTIVE: &str = "Art/2DArt/UIImages/InGame/PassiveTree/PassiveTreeMainCircleActive";
pub const ATLAS_START: &str = "Art/2DArt/UIImages/InGame/AtlasScreen/AtlasPassiveSkillScreenStart";
pub const POE2_ATLAS_BG_TILE: &str = "Art/2DArt/UIImages/InGame/AtlasScreen/PrecursorTheme/AtlasBGTile";
pub const POE2_ATLAS_GENERAL_START: &str = "Art/2DArt/UIImages/InGame/AtlasScreen/StartingPointGeneralActive";
pub const POE2_ATLAS_MAIN_BG_WORLD_SCALE: f32 = 3.0;
pub const POE2_ATLAS_MAIN_BG_ROOT_Y_OFFSET_FRAC: f32 = 0.403;
pub const POE2_ATLAS_SUBTREE_BG_DEFAULT_SCALE: f32 = 4.5;
pub const BREACH_BACKDROP: &str = "Art/2DArt/UIImages/InGame/BreachLeague/BreachTreePassiveBackground";
pub const BREACH_START: &str = "Art/2DArt/UIImages/InGame/BreachLeague/BreachTreePassiveSkillScreenStartingPoint";
pub const BACKGROUND_TILE: &str = "Art/2DArt/UIImages/Common/Background2";
pub const POE1_ATLAS_SCREEN: &str = "Art/2DArt/UIImages/InGame/AtlasScreen/";
pub const POE1_ATLAS_BACKDROP_LAYERS: [&str; 3] = [
    "NewAtlasPassiveBackground",
    "NewAtlasPassiveBackgroundOuterRing1",
    "NewAtlasPassiveBackgroundOuterRing2",
];
pub const POE1_ATLAS_LEGACY_BG: &str = "Art/2DArt/UIImages/InGame/AtlasScreen/AtlasPassiveBackground";
pub const POE1_ATLAS_LEGACY_BG_WORLD_SCALE: f32 = 3.25;
pub const POE1_ATLAS_LEGACY_BG_ROOT_Y_OFFSET_FRAC: f32 = 0.415;
pub const POE1_ATLAS_WORMHOLE_ACTIVE_ICON: &str = "Art/2DArt/SkillIcons/passives/AtlasTrees/AtlasPassiveWormholeActiveIcon";
pub const POE1_ATLAS_WORMHOLE_DEFAULT_ICON: &str = "Art/2DArt/SkillIcons/passives/AtlasTrees/AtlasPassiveWormholeDefaultIcon";
pub const POE1_ATLAS_WORMHOLE_FRAME_NORMAL: &str = "Art/2DArt/UIImages/InGame/AtlasScreen/AtlasWormholeFrameNormal";
pub const POE1_ATLAS_WORMHOLE_FRAME_HIGHLIGHT: &str = "Art/2DArt/UIImages/InGame/AtlasScreen/AtlasWormholeFrameHighlight";
pub const POE1_ATLAS_WORMHOLE_FRAME_CAN_ALLOCATE: &str = "Art/2DArt/UIImages/InGame/AtlasScreen/AtlasWormholeFrameCanAllocate";
pub const POE1_ATLAS_WORMHOLE_FRAME_ACTIVE: &str = "Art/2DArt/UIImages/InGame/AtlasScreen/AtlasWormholeFrameActive";
// GGG nudges these league backdrops off their group centre; no DAT table holds the offsets.
pub const POE1_ATLAS_BACKDROP_OFFSETS: [(&str, i64, i64); 2] = [("CleansingFire", 3, -14), ("Tangle", -7, -71)];
pub const POE1_ATLAS_START_HEIGHT_HALF: f32 = 229.0;
// GGG scales the 5184 px radial atlas backdrop by 2.83 world units per zoom-0.5 pixel (14,671 world units across).
pub const POE1_ATLAS_BG_WORLD_SCALE: f32 = 2.83;
pub const POE1_START_INACTIVE: &str = "Art/2DArt/UIImages/InGame/PassiveSkillScreenStartNodeBackgroundInactive";
pub const POE1_JEWEL_NORMAL: &str = "Art/2DArt/UIImages/InGame/PassiveSkillScreenJewelSocketNormal";
pub const POE1_JEWEL_CAN_ALLOCATE: &str = "Art/2DArt/UIImages/InGame/PassiveSkillScreenJewelSocketCanAllocate";
pub const POE1_JEWEL_ACTIVE: &str = "Art/2DArt/UIImages/InGame/PassiveSkillScreenJewelSocketActive";
pub const POE1_BLIGHTED_NORMAL: &str = "Art/2DArt/UIImages/InGame/PassiveSkillScreenBlightedNotableFrameNormal";
pub const POE1_BLIGHTED_CAN_ALLOCATE: &str = "Art/2DArt/UIImages/InGame/PassiveSkillScreenBlightedNotableFrameCanAllocate";
pub const POE1_BLIGHTED_ACTIVE: &str = "Art/2DArt/UIImages/InGame/PassiveSkillScreenBlightedNotableFrameActive";
// Top-left world coordinates from GGG's skilltree-export `extraImages` (1 original DDS pixel = 1 world unit).
pub const POE1_BASE_CLASS_ILLUSTRATIONS: [(f32, f32, &str); 6] = [
    (-4560.69, 292.425, "Art/2DArt/BaseClassIllustrations/Str.dds"),
    (1994.17, 387.525, "Art/2DArt/BaseClassIllustrations/Dex.dds"),
    (-1535.86, -3848.79, "Art/2DArt/BaseClassIllustrations/Int.dds"),
    (-1956.43, 1756.39, "Art/2DArt/BaseClassIllustrations/StrDex.dds"),
    (-3755.23, -3210.21, "Art/2DArt/BaseClassIllustrations/StrInt.dds"),
    (1704.07, -3799.71, "Art/2DArt/BaseClassIllustrations/DexInt.dds"),
];

pub fn poe1_atlas_backdrop_layer_path(layer: &str) -> String {
    format!("{}{}", POE1_ATLAS_SCREEN, layer)
}

pub fn poe1_atlas_league_backdrop(league: &str) -> String {
    format!("{}AtlasPassiveSkillScreenGroupBackgroundLarge{}", POE1_ATLAS_SCREEN, league)
}

pub fn poe1_atlas_league_offset(league: &str) -> Option<(i64, i64)> {
    POE1_ATLAS_BACKDROP_OFFSETS.iter().find(|(id, _, _)| *id == league).map(|(_, x, y)| (*x, *y))
}

/// `Art/2DArt/PassiveTree/*CurvesTogether.dds`: nine quarter-arcs (one per
/// orbit radius, centred on the sheet's bottom-right corner) plus a straight
/// strip along the top. Tiled for straight connectors, so it needs wrapping.
pub fn is_connector_sheet(path: &str) -> bool {
    path.to_ascii_lowercase().contains("2dart/passivetree/")
}

/// Which `PassiveSkillTreeUIArt` frame-reference column a node's frame
/// texture comes from, chosen by its `SkillGraphNodeInfo` type flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeFrameKind {
    Passive,
    Notable,
    Keystone,
    Jewel,
    AscendancyStart,
    MultipleChoice,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameArt {
    pub id: String,
    pub normal: String,
    pub can_allocate: String,
    pub active: String,
    pub mask: String,
    pub header: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConnectionArt {
    pub normal: String,
    pub intermediate: String,
    pub intermediate2: String,
    pub active: String,
    pub mask: String,
    pub ornament1: String,
    pub ornament2: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct GroupBackground {
    pub small: String,
    pub medium: String,
    pub large: String,
    pub small_blank: String,
    pub medium_blank: String,
    pub large_blank: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub struct SkillTreeArtSet {
    pub group_background: GroupBackground,
    pub frames: HashMap<NodeFrameKind, FrameArt>,
    pub connection: ConnectionArt,
    pub glow: String,
}

/// The community schema bundles both games' definitions for the tables they
/// share, told apart by `validFor`.
fn find_table<'a>(schema: &'a Schema, name: &str, is_poe2: bool) -> Result<&'a Table, String> {
    schema.find_table(name, is_poe2).ok_or_else(|| format!("Schema table '{}' not found", name))
}

fn col_index(table: &Table, name: &str) -> Option<usize> {
    table.columns.iter().position(|c| c.name.as_deref() == Some(name))
}

fn as_string(val: &DatValue) -> String {
    match val {
        DatValue::String(s) => s.clone(),
        _ => String::new(),
    }
}

/// Parses `PassiveSkillTreeNodeFrameArt.datc64` (schema-driven — reads
/// cleanly with the app's normal `DatReader`/schema path, unlike
/// `PassiveSkillTreeUIArt` below) into a row-index-ordered `Vec`, since
/// `PassiveSkillTreeUIArt`'s foreignrow fields reference it by row index.
pub fn parse_node_frame_art(bytes: Vec<u8>, schema: &Schema, is_poe2: bool) -> Result<Vec<FrameArt>, String> {
    let table = find_table(schema, "PassiveSkillTreeNodeFrameArt", is_poe2)?;
    let reader = crate::dat::analysis::open_checked(bytes, "passiveskilltreenodeframeart.datc64", table)?;
    let id_col = col_index(table, "Id");
    let normal_col = col_index(table, "Normal");
    let can_allocate_col = col_index(table, "CanAllocate");
    let active_col = col_index(table, "Active");
    let mask_col = col_index(table, "Mask");
    let header_col = col_index(table, "Header");

    let mut out = Vec::with_capacity(reader.row_count as usize);
    for i in 0..reader.row_count {
        let row = reader.read_row(i, table).map_err(|e| e.to_string())?;
        let get = |c: Option<usize>| c.and_then(|c| row.get(c)).map(as_string).unwrap_or_default();
        out.push(FrameArt {
            id: get(id_col),
            normal: get(normal_col),
            can_allocate: get(can_allocate_col),
            active: get(active_col),
            mask: get(mask_col),
            header: get(header_col),
        });
    }
    Ok(out)
}

/// Parses `PassiveSkillTreeConnectionArt.datc64` (also schema-driven, also
/// reads cleanly) into a row-index-ordered `Vec`, for the same reason.
pub fn parse_connection_art(bytes: Vec<u8>, schema: &Schema, is_poe2: bool) -> Result<Vec<ConnectionArt>, String> {
    let table = find_table(schema, "PassiveSkillTreeConnectionArt", is_poe2)?;
    let reader = crate::dat::analysis::open_checked(bytes, "passiveskilltreeconnectionart.datc64", table)?;
    let normal_col = col_index(table, "Normal");
    let intermediate_col = col_index(table, "Intermediate");
    let intermediate2_col = col_index(table, "Intermediate2");
    let active_col = col_index(table, "Active");
    let mask_col = col_index(table, "Mask");
    let ornament1_col = col_index(table, "Ornament1");
    let ornament2_col = col_index(table, "Ornament2");

    let mut out = Vec::with_capacity(reader.row_count as usize);
    for i in 0..reader.row_count {
        let row = reader.read_row(i, table).map_err(|e| e.to_string())?;
        let get = |c: Option<usize>| c.and_then(|c| row.get(c)).map(as_string).unwrap_or_default();
        out.push(ConnectionArt {
            normal: get(normal_col),
            intermediate: get(intermediate_col),
            intermediate2: get(intermediate2_col),
            active: get(active_col),
            mask: get(mask_col),
            ornament1: get(ornament1_col),
            ornament2: get(ornament2_col),
        });
    }
    Ok(out)
}

/// Resolves a 64-bit-dat string pointer (u32 offset, second u32 ignored) the
/// same way `DatReader`'s internal `read_string_at` does. Duplicated here
/// (rather than exposed from `reader.rs`) because `PassiveSkillTreeUIArt`
/// needs a hand-rolled fixed-offset parse — see `parse_ui_art` below.
fn resolve_string(data: &[u8], data_section_offset: u64, raw_lo: u32) -> String {
    if raw_lo == 0 {
        return String::new();
    }
    let abs_offset = if raw_lo >= 8 {
        data_section_offset + (raw_lo as u64 - 8)
    } else {
        data_section_offset
    } as usize;
    if abs_offset >= data.len() {
        return String::new();
    }
    let mut units = Vec::new();
    let mut i = abs_offset;
    while i + 1 < data.len() {
        let u = u16::from_le_bytes([data[i], data[i + 1]]);
        if u == 0 {
            break;
        }
        units.push(u);
        i += 2;
        if units.len() > 500 {
            break;
        }
    }
    String::from_utf16_lossy(&units)
}

fn read_string_field(data: &[u8], data_section_offset: u64, pos: usize) -> String {
    let lo = u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
    resolve_string(data, data_section_offset, lo)
}

/// Row index a foreignrow field points to, or `None` if it's the null
/// sentinel (16 bytes of `0xFE` in a 64-bit dat).
fn read_foreignrow_field(data: &[u8], pos: usize) -> Option<usize> {
    let lo = u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
    let hi = u64::from_le_bytes(data[pos + 8..pos + 16].try_into().unwrap());
    if lo == 0xfefefefe_fefefefe && hi == lo {
        None
    } else {
        Some(lo as usize)
    }
}

/// Parses `PassiveSkillTreeUIArt.datc64` into `Id -> SkillTreeArtSet` (`Id`
/// is the tree context, e.g. `"Character"`/`"Atlas"`/`"BrequelSkillTree"`).
///
/// The community `schema.min.json` release asset is stale for this specific
/// table (verified byte-for-byte against the real GGPK and the live
/// upstream GraphQL schema source at
/// `poe-tool-dev/dat-schema/dat-schema/poe2/_Core.gql`) — it only gets the
/// first 4 columns right. The real 177-byte row layout, confirmed by
/// cross-referencing every foreignrow against the (correctly-read)
/// `PassiveSkillTreeNodeFrameArt`/`PassiveSkillTreeConnectionArt` tables:
///
/// `Id, GroupBackgroundSmall, GroupBackgroundMedium, GroupBackgroundLarge` (4x8 bytes)
/// `_: bool` (1 byte)
/// `GroupBackgroundSmallBlank, GroupBackgroundMediumBlank, GroupBackgroundLargeBlank` (3x8 bytes)
/// `Connection, PassiveFrame, NotableFrame, KeystoneFrame, JewelFrame, AscendancyStart, MultipleChoiceFrame` (7x16-byte foreignrows)
/// `Glow: string` (8 bytes)
/// = 32 + 1 + 24 + 112 + 8 = 177 bytes/row, matching the file's actual row length exactly.
/// Returns the art sets keyed by `Id` plus the row-ordered list of ids, so
/// foreignrows into this table (`Ascendancy.UIArt`) can be resolved.
/// `PassiveSkillTreeGroupBackgroundArt` in row order, which PoE 1's UI art
/// rows point into. PoE 2 keeps the same paths on the UI art row itself.
pub fn parse_group_background_art(bytes: Vec<u8>, schema: &Schema, is_poe2: bool) -> Result<Vec<GroupBackground>, String> {
    let table = find_table(schema, "PassiveSkillTreeGroupBackgroundArt", is_poe2)?;
    let reader = crate::dat::analysis::open_checked(bytes, "passiveskilltreegroupbackgroundart.datc64", table)?;
    let get = |name: &str| col_index(table, name);
    let (small, medium, large) = (get("Small"), get("Medium"), get("Large"));
    let (small_blank, medium_blank, large_blank) = (get("SmallBlank"), get("MediumBlank"), get("LargeBlank"));
    let mut out = Vec::with_capacity(reader.row_count as usize);
    for i in 0..reader.row_count {
        let row = reader.read_row(i, table).map_err(|e| e.to_string())?;
        let text = |col: Option<usize>| col.and_then(|c| row.get(c)).map(as_string).unwrap_or_default();
        out.push(GroupBackground {
            small: text(small),
            medium: text(medium),
            large: text(large),
            small_blank: text(small_blank),
            medium_blank: text(medium_blank),
            large_blank: text(large_blank),
        });
    }
    Ok(out)
}

/// PoE 1 leaves the character and atlas trees out of
/// `PassiveSkillTreeConnectionArt` (which holds only the Abyss tree), so their
/// connector art is taken by the names its own sheet descriptor gives them.
const POE1_CONNECTION_ART: [(&str, &str); 2] = [
    ("Character", "Art/2DArt/UIImages/InGame/PassiveSkillScreenCurves"),
    ("Atlas", "Art/2DArt/UIImages/InGame/AtlasRegions/AtlasTrees/AtlasAscendancyCurves"),
];

/// PoE 1's `PassiveSkillTreeConnectionArt` rows keyed by `Id`; its schema swaps `Active` and `Mask`.
pub fn parse_connection_art_by_id_poe1(bytes: Vec<u8>, schema: &Schema) -> Result<HashMap<String, ConnectionArt>, String> {
    let table = find_table(schema, "PassiveSkillTreeConnectionArt", false)?;
    let reader = crate::dat::analysis::open_checked(bytes, "passiveskilltreeconnectionart.datc64", table)?;
    let id_col = col_index(table, "Id");
    let normal_col = col_index(table, "Normal");
    let intermediate_col = col_index(table, "Intermediate");
    let intermediate2_col = col_index(table, "Intermediate2");
    let active_col = col_index(table, "Active");
    let mask_col = col_index(table, "Mask");
    let ornament1_col = col_index(table, "Ornament1");
    let ornament2_col = col_index(table, "Ornament2");

    let mut out = HashMap::new();
    for i in 0..reader.row_count {
        let row = reader.read_row(i, table).map_err(|e| e.to_string())?;
        let get = |c: Option<usize>| c.and_then(|c| row.get(c)).map(as_string).unwrap_or_default();
        let id = get(id_col);
        if id.is_empty() {
            continue;
        }
        let raw_active = get(active_col);
        let raw_mask = get(mask_col);
        let active = [raw_active.as_str(), raw_mask.as_str()]
            .into_iter()
            .find(|p| p.starts_with("Art/2DArt/PassiveTree/"))
            .unwrap_or(raw_active.as_str())
            .to_string();
        out.insert(
            id,
            ConnectionArt {
                normal: get(normal_col),
                intermediate: get(intermediate_col),
                intermediate2: get(intermediate2_col),
                active,
                mask: raw_mask,
                ornament1: get(ornament1_col),
                ornament2: get(ornament2_col),
            },
        );
    }
    Ok(out)
}

/// PoE 1's UI art row names its frames and points at a background art row.
pub fn parse_ui_art_poe1(
    bytes: Vec<u8>,
    schema: &Schema,
    node_frames: &[FrameArt],
    backgrounds: &[GroupBackground],
    connections: &HashMap<String, ConnectionArt>,
) -> Result<(HashMap<String, SkillTreeArtSet>, Vec<String>), String> {
    let table = find_table(schema, "PassiveSkillTreeUIArt", false)?;
    let reader = crate::dat::analysis::open_checked(bytes, "passiveskilltreeuiart.datc64", table)?;
    let id_col = col_index(table, "Id").ok_or("PassiveSkillTreeUIArt missing Id")?;
    let bg_col = col_index(table, "BackgroundArt");
    let frame_cols = [
        (NodeFrameKind::Passive, col_index(table, "PassiveFrame")),
        (NodeFrameKind::Notable, col_index(table, "NotableFrame")),
        (NodeFrameKind::Keystone, col_index(table, "KeystoneFrame")),
    ];
    let mut out = HashMap::new();
    let mut ids = Vec::with_capacity(reader.row_count as usize);
    for i in 0..reader.row_count {
        let row = reader.read_row(i, table).map_err(|e| e.to_string())?;
        let id = row.get(id_col).map(as_string).unwrap_or_default();
        ids.push(id.clone());
        if id.is_empty() {
            continue;
        }
        let mut frames = HashMap::new();
        for (kind, col) in &frame_cols {
            if let Some(frame) = col.and_then(|c| row.get(c)).and_then(as_row).and_then(|r| node_frames.get(r)).cloned() {
                frames.insert(*kind, frame);
            }
        }
        if id == "Character" && !frames.contains_key(&NodeFrameKind::Jewel) {
            frames.insert(
                NodeFrameKind::Jewel,
                FrameArt {
                    id: "CharacterJewel".to_string(),
                    normal: POE1_JEWEL_NORMAL.to_string(),
                    can_allocate: POE1_JEWEL_CAN_ALLOCATE.to_string(),
                    active: POE1_JEWEL_ACTIVE.to_string(),
                    ..FrameArt::default()
                },
            );
        }
        let group_background = bg_col
            .and_then(|c| row.get(c))
            .and_then(as_row)
            .and_then(|r| backgrounds.get(r))
            .cloned()
            .unwrap_or_default();
        let connection = connections
            .get(&id)
            .cloned()
            .or_else(|| {
                POE1_CONNECTION_ART.iter().find(|(tree, _)| *tree == id).map(|(_, prefix)| ConnectionArt {
                    normal: format!("{}Normal", prefix),
                    intermediate: format!("{}Intermediate", prefix),
                    intermediate2: format!("{}Intermediate", prefix),
                    active: format!("{}Active", prefix),
                    ..ConnectionArt::default()
                })
            })
            .unwrap_or_default();
        out.insert(id, SkillTreeArtSet { group_background, frames, connection, glow: String::new() });
    }
    Ok((out, ids))
}

/// PoE 1's `PassiveSkillTreeUIArtAscendancy` rows: base ascendancies (`Default`) and bloodline panels.
pub fn parse_ascendancy_ui_art_poe1(bytes: Vec<u8>, schema: &Schema) -> Result<(HashMap<String, SkillTreeArtSet>, Vec<String>), String> {
    let table = find_table(schema, "PassiveSkillTreeUIArtAscendancy", false)?;
    let reader = crate::dat::analysis::open_checked(bytes, "passiveskilltreeuiartascendancy.datc64", table)?;
    let id_col = col_index(table, "Id").ok_or("PassiveSkillTreeUIArtAscendancy missing Id")?;
    let start_col = col_index(table, "StartNode");
    let p_norm = col_index(table, "PassiveFrameNormal");
    let p_can = col_index(table, "PassiveFrameCanAllocate");
    let p_act = col_index(table, "PassiveFrameActive");
    let n_norm = col_index(table, "NotableFrameNormal");
    let n_can = col_index(table, "NotableFrameCanAllocate");
    let n_act = col_index(table, "NotableFrameActive");
    let j_norm = col_index(table, "SocketFrameNormal");
    let j_can = col_index(table, "SocketFrameCanAllocate");
    let j_act = col_index(table, "SocketFrameActive");

    let mut out = HashMap::new();
    let mut ids = Vec::with_capacity(reader.row_count as usize);
    for i in 0..reader.row_count {
        let row = reader.read_row(i, table).map_err(|e| e.to_string())?;
        let text = |c: Option<usize>| c.and_then(|c| row.get(c)).map(as_string).unwrap_or_default();
        let id = text(Some(id_col));
        ids.push(id.clone());
        if id.is_empty() {
            continue;
        }
        let mut frames = HashMap::new();
        let start = text(start_col);
        if !start.is_empty() {
            frames.insert(
                NodeFrameKind::AscendancyStart,
                FrameArt { normal: start.clone(), can_allocate: start.clone(), active: start, ..FrameArt::default() },
            );
        }
        for (kind, nc, cc, ac) in [
            (NodeFrameKind::Passive, p_norm, p_can, p_act),
            (NodeFrameKind::Notable, n_norm, n_can, n_act),
            (NodeFrameKind::Jewel, j_norm, j_can, j_act),
        ] {
            let (normal, can_allocate, active) = (text(nc), text(cc), text(ac));
            if !normal.is_empty() || !active.is_empty() {
                frames.insert(kind, FrameArt { normal, can_allocate, active, ..FrameArt::default() });
            }
        }
        out.insert(id, SkillTreeArtSet { frames, ..SkillTreeArtSet::default() });
    }
    Ok((out, ids))
}

fn as_row(val: &DatValue) -> Option<usize> {
    match val {
        DatValue::ForeignRow(i) if *i != usize::MAX => Some(*i),
        DatValue::Int(i) if *i >= 0 => Some(*i as usize),
        _ => None,
    }
}

pub fn parse_ui_art(
    bytes: Vec<u8>,
    node_frames: &[FrameArt],
    connections: &[ConnectionArt],
) -> Result<(HashMap<String, SkillTreeArtSet>, Vec<String>), String> {
    let reader = DatReader::new(bytes, "passiveskilltreeuiart.datc64").map_err(|e| e.to_string())?;
    let data = reader.get_data();
    let data_section_offset = reader.data_section_offset;
    let row_length = reader.row_length.ok_or("PassiveSkillTreeUIArt: no fixed row length")?;
    if row_length != 177 {
        return Err(format!(
            "PassiveSkillTreeUIArt row length changed ({}, expected 177) — the hand-rolled layout in skill_tree_art.rs needs re-verifying against the live dat-schema source",
            row_length
        ));
    }

    let mut out = HashMap::new();
    let mut ids = Vec::with_capacity(reader.row_count as usize);
    for r in 0..reader.row_count {
        let start = 4 + (r as usize) * row_length;
        let id = read_string_field(data, data_section_offset, start);
        ids.push(id.clone());
        if id.is_empty() {
            continue;
        }

        let group_background = GroupBackground {
            small: read_string_field(data, data_section_offset, start + 8),
            medium: read_string_field(data, data_section_offset, start + 16),
            large: read_string_field(data, data_section_offset, start + 24),
            small_blank: read_string_field(data, data_section_offset, start + 33),
            medium_blank: read_string_field(data, data_section_offset, start + 41),
            large_blank: read_string_field(data, data_section_offset, start + 49),
        };

        let connection_idx = read_foreignrow_field(data, start + 57);
        let passive_idx = read_foreignrow_field(data, start + 73);
        let notable_idx = read_foreignrow_field(data, start + 89);
        let keystone_idx = read_foreignrow_field(data, start + 105);
        let jewel_idx = read_foreignrow_field(data, start + 121);
        let glow = read_string_field(data, data_section_offset, start + 137);
        let ascendancy_start_idx = read_foreignrow_field(data, start + 145);
        let multiple_choice_idx = read_foreignrow_field(data, start + 161);

        let mut frames = HashMap::new();
        let mut set_frame = |kind: NodeFrameKind, idx: Option<usize>| {
            if let Some(f) = idx.and_then(|i| node_frames.get(i)).cloned() {
                frames.insert(kind, f);
            }
        };
        set_frame(NodeFrameKind::Passive, passive_idx);
        set_frame(NodeFrameKind::Notable, notable_idx);
        set_frame(NodeFrameKind::Keystone, keystone_idx);
        set_frame(NodeFrameKind::Jewel, jewel_idx);
        set_frame(NodeFrameKind::AscendancyStart, ascendancy_start_idx);
        set_frame(NodeFrameKind::MultipleChoice, multiple_choice_idx);

        let connection = connection_idx
            .and_then(|i| connections.get(i))
            .cloned()
            .unwrap_or_default();

        out.insert(
            id,
            SkillTreeArtSet {
                group_background,
                frames,
                connection,
                glow,
            },
        );
    }

    Ok((out, ids))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundles::index::Index as BundleIndex;
    use crate::export::{run_export, ExportStatus};
    use crate::ggpk::reader::GgpkReader;
    use crate::export::ExportSettings;
    use std::sync::Arc;

    fn fetch_real(paths: &[&str]) -> std::path::PathBuf {
        let settings = crate::settings::AppSettings::load();
        let ggpk_path = settings.ggpk_path.expect("no ggpk_path configured");
        let reader = Arc::new(GgpkReader::open(&ggpk_path).unwrap());
        let cache_path = crate::settings::AppSettings::get_app_data_dir().join(crate::settings::INDEX_CACHE_FILENAME);
        let index = Arc::new(
            BundleIndex::load_from_cache(&cache_path).expect("run the app once to build the index cache"),
        );
        let hashes: Vec<u64> = index
            .files
            .iter()
            .filter(|(_, f)| paths.iter().any(|p| f.path.eq_ignore_ascii_case(p)))
            .map(|(h, _)| *h)
            .collect();
        assert_eq!(hashes.len(), paths.len(), "not all requested files were found in the bundle index");

        let out_dir = std::env::temp_dir().join("ggpk_skill_tree_art_test");
        std::fs::create_dir_all(&out_dir).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        run_export(hashes, Some(reader), Some(index), ExportSettings::default(), out_dir.clone(), None, None, None, tx, None);
        while let Ok(status) = rx.try_recv() {
            if let ExportStatus::Complete { errors, .. } = status {
                assert_eq!(errors, 0, "export had errors");
            }
        }
        out_dir
    }

    fn load_schema() -> Schema {
        let path = crate::settings::AppSettings::get_app_data_dir().join("schema.min.json");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("schema.min.json not found at {}: {} (run the app once first)", path.display(), e));
        serde_json::from_str(&text).expect("failed to parse schema.min.json")
    }

    /// Validates the hand-rolled `PassiveSkillTreeUIArt` layout against the
    /// real GGPK: every foreignrow must resolve to the exact frame/connection
    /// row confirmed during research (Atlas -> AtlasSmall/Notable/Keystone,
    /// BrequelSkillTree -> BrequelSkillTreeMultichoice, etc). If this ever
    /// fails after a game patch, the table's byte layout likely changed and
    /// the hardcoded offsets in `parse_ui_art` need re-deriving.
    #[test]
    #[ignore]
    fn ui_art_matches_real_game_data() {
        let dir = fetch_real(&[
            "data/balance/passiveskilltreeuiart.datc64",
            "data/balance/passiveskilltreenodeframeart.datc64",
            "data/balance/passiveskilltreeconnectionart.datc64",
        ]);
        let schema = load_schema();

        let node_frames = parse_node_frame_art(
            std::fs::read(dir.join("data/balance/passiveskilltreenodeframeart.datc64")).unwrap(),
            &schema,
            true,
        )
        .unwrap();
        let connections = parse_connection_art(
            std::fs::read(dir.join("data/balance/passiveskilltreeconnectionart.datc64")).unwrap(),
            &schema,
            true,
        )
        .unwrap();
        let (ui_art, _ids) = parse_ui_art(
            std::fs::read(dir.join("data/balance/passiveskilltreeuiart.datc64")).unwrap(),
            &node_frames,
            &connections,
        )
        .unwrap();

        // Cross-reference each resolved foreignrow against the exact row
        // index confirmed during research (see the doc comment on
        // `parse_ui_art`) — the resolved struct must be byte-identical to
        // that row in the independently-parsed (and known-clean)
        // NodeFrameArt/ConnectionArt tables.
        let atlas = ui_art.get("Atlas").expect("Atlas UIArt row missing");
        assert!(atlas.group_background.small.contains("AtlasPassiveSkillScreenGroupBackgroundSmall"));
        assert_eq!(atlas.connection, connections[4]); // "Atlas"
        assert_eq!(*atlas.frames.get(&NodeFrameKind::Passive).unwrap(), node_frames[22]); // "AtlasSmall"
        assert_eq!(*atlas.frames.get(&NodeFrameKind::Notable).unwrap(), node_frames[23]); // "AtlasNotable"
        assert_eq!(*atlas.frames.get(&NodeFrameKind::Keystone).unwrap(), node_frames[24]); // "AtlasKeystone"
        assert!(atlas.frames.get(&NodeFrameKind::Jewel).is_none());

        let brequel = ui_art.get("BrequelSkillTree").expect("BrequelSkillTree UIArt row missing");
        assert_eq!(brequel.connection, connections[9]); // "BrequelSkillTree"
        assert_eq!(*brequel.frames.get(&NodeFrameKind::Passive).unwrap(), node_frames[36]); // "BrequelSkillTreeSmall"
        assert_eq!(*brequel.frames.get(&NodeFrameKind::Notable).unwrap(), node_frames[38]); // "BrequelSkillTreeNotable"
        assert_eq!(*brequel.frames.get(&NodeFrameKind::Keystone).unwrap(), node_frames[39]); // "BrequelSkillTreeKeystone"
        assert_eq!(*brequel.frames.get(&NodeFrameKind::MultipleChoice).unwrap(), node_frames[37]); // "BrequelSkillTreeMultichoice"

        let character = ui_art.get("Character").expect("Character UIArt row missing");
        assert_eq!(character.connection, connections[0]); // "Character"
        assert_eq!(*character.frames.get(&NodeFrameKind::Passive).unwrap(), node_frames[0]); // "CharacterSmall"
        assert_eq!(*character.frames.get(&NodeFrameKind::Notable).unwrap(), node_frames[1]); // "CharacterNotable"
        assert_eq!(*character.frames.get(&NodeFrameKind::Keystone).unwrap(), node_frames[2]); // "CharacterKeystone"
        assert_eq!(*character.frames.get(&NodeFrameKind::Jewel).unwrap(), node_frames[3]); // "CharacterJewel"
    }
}
