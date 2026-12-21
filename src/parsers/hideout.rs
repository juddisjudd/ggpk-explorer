//! `.hideout` JSON decoration files and `HideoutDoodads` catalog resolution.

use crate::dat::relational::{FileSource, RelationalReader};
use crate::dat::schema::Schema;
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HideoutFile {
    pub version: u32,
    pub language: String,
    pub hideout_name: String,
    pub hideout_hash: u32,
    pub doodads: Vec<PlacedDoodad>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PlacedDoodad {
    pub name: String,
    pub hash: u32,
    pub x: i32,
    pub y: i32,
    pub r: i32,
    pub fv: u32,
}

impl PlacedDoodad {
    pub fn variation(&self) -> usize {
        (self.fv & 0x3F) as usize
    }

    pub fn flipped(&self) -> bool {
        (self.fv & 0x80) != 0
    }

    /// Rotation in radians around the vertical axis (`0..65536` maps to a full turn).
    pub fn angle_radians(&self) -> f32 {
        let turns = (self.r as f32).rem_euclid(65536.0) / 65536.0;
        turns * std::f32::consts::TAU
    }

    pub fn angle_degrees(&self) -> f32 {
        (self.r as f32).rem_euclid(65536.0) * (360.0 / 65536.0)
    }

    pub fn set_angle_degrees(&mut self, deg: f32) {
        let norm = deg.rem_euclid(360.0);
        self.r = ((norm / 360.0) * 65536.0).round() as i32 & 0xFFFF;
    }

    pub fn set_variation(&mut self, variation: usize) {
        self.fv = (self.fv & !0x3F) | ((variation as u32) & 0x3F);
    }

    pub fn set_flipped(&mut self, flipped: bool) {
        if flipped {
            self.fv |= 0x80;
        } else {
            self.fv &= !0x80;
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawDoodad {
    #[serde(default)]
    name: Option<String>,
    hash: u32,
    x: i32,
    y: i32,
    #[serde(default)]
    r: i32,
    #[serde(default)]
    fv: u32,
}

#[derive(Debug, Deserialize)]
struct RawHideoutFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    language: String,
    #[serde(default)]
    hideout_name: String,
    #[serde(default)]
    hideout_hash: u32,
    #[serde(default, deserialize_with = "deserialize_doodads")]
    doodads: Vec<PlacedDoodad>,
}

// `.hideout` JSON objects repeat decoration names as duplicate keys, so deserialize directly into a Vec.
fn deserialize_doodads<'de, D>(deserializer: D) -> Result<Vec<PlacedDoodad>, D::Error>
where
    D: Deserializer<'de>,
{
    struct DoodadsVisitor;

    impl<'de> Visitor<'de> for DoodadsVisitor {
        type Value = Vec<PlacedDoodad>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a map or sequence of placed hideout doodads")
        }

        fn visit_map<M>(self, mut access: M) -> Result<Self::Value, M::Error>
        where
            M: MapAccess<'de>,
        {
            let mut out = Vec::with_capacity(access.size_hint().unwrap_or(0));
            while let Some((key, raw)) = access.next_entry::<String, RawDoodad>()? {
                out.push(PlacedDoodad {
                    name: raw.name.unwrap_or(key),
                    hash: raw.hash,
                    x: raw.x,
                    y: raw.y,
                    r: raw.r,
                    fv: raw.fv,
                });
            }
            Ok(out)
        }

        fn visit_seq<S>(self, mut access: S) -> Result<Self::Value, S::Error>
        where
            S: SeqAccess<'de>,
        {
            let mut out = Vec::with_capacity(access.size_hint().unwrap_or(0));
            while let Some(raw) = access.next_element::<RawDoodad>()? {
                out.push(PlacedDoodad {
                    name: raw.name.unwrap_or_default(),
                    hash: raw.hash,
                    x: raw.x,
                    y: raw.y,
                    r: raw.r,
                    fv: raw.fv,
                });
            }
            Ok(out)
        }
    }

    deserializer.deserialize_any(DoodadsVisitor)
}

pub fn parse(text: &str) -> Result<HideoutFile, String> {
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    let raw: RawHideoutFile = serde_json::from_str(trimmed).map_err(|e| format!("Invalid .hideout JSON: {e}"))?;
    Ok(HideoutFile {
        version: raw.version,
        language: raw.language,
        hideout_name: raw.hideout_name,
        hideout_hash: raw.hideout_hash,
        doodads: raw.doodads,
    })
}

/// Writes PoE's `.hideout` JSON format directly so duplicate decoration keys are preserved.
pub fn serialize(hideout: &HideoutFile) -> String {
    let version = if hideout.version == 0 { 1 } else { hideout.version };
    let language = if hideout.language.is_empty() { "English" } else { hideout.language.as_str() };
    let esc = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string());
    let mut out = String::with_capacity(256 + hideout.doodads.len() * 96);
    out.push_str("{\n");
    out.push_str(&format!("  \"version\": {version},\n"));
    out.push_str(&format!("  \"language\": {},\n", esc(language)));
    out.push_str(&format!("  \"hideout_name\": {},\n", esc(&hideout.hideout_name)));
    out.push_str(&format!("  \"hideout_hash\": {},\n", hideout.hideout_hash));
    out.push_str("  \"doodads\": {");
    if !hideout.doodads.is_empty() {
        out.push('\n');
        for (i, d) in hideout.doodads.iter().enumerate() {
            let comma = if i + 1 < hideout.doodads.len() { "," } else { "" };
            let key = if d.name.is_empty() { "Decoration" } else { d.name.as_str() };
            out.push_str(&format!(
                "    {}: {{\n      \"hash\": {},\n      \"x\": {},\n      \"y\": {},\n      \"r\": {},\n      \"fv\": {}\n    }}{comma}\n",
                esc(key),
                d.hash,
                d.x,
                d.y,
                d.r,
                d.fv
            ));
        }
        out.push_str("  }\n");
    } else {
        out.push_str("}\n");
    }
    out.push_str("}\n");
    out
}

#[derive(Debug, Clone)]
pub struct DoodadAsset {
    pub name: String,
    pub hash: u32,
    pub category: String,
    pub tags: Vec<String>,
    /// True when the decoration is marked `IsNonMasterDoodad` or tagged `Shop` (requires MTX / unlock).
    pub is_mtx: bool,
    pub variations: Vec<String>,
    pub inherits_from: String,
}

impl DoodadAsset {
    pub fn object_for_variation(&self, variation: usize) -> Option<&str> {
        let picked = self
            .variations
            .get(variation)
            .or_else(|| self.variations.first())
            .map(String::as_str)
            .filter(|s| !s.is_empty());
        picked.or_else(|| (!self.inherits_from.is_empty()).then_some(self.inherits_from.as_str()))
    }
}

#[derive(Debug, Default, Clone)]
pub struct DoodadCatalog {
    by_hash: HashMap<u32, DoodadAsset>,
    by_name: HashMap<String, DoodadAsset>,
    entries: Vec<DoodadAsset>,
}

impl DoodadCatalog {
    pub fn load(source: &dyn FileSource, schema: &Schema, is_poe2: bool) -> Self {
        let tables = RelationalReader::new(source, schema, is_poe2);
        let Some(doodads) = tables.table("HideoutDoodads").filter(|t| !t.fit.is_broken()) else {
            return Self::default();
        };
        let mut catalog = Self::default();
        for row in doodads.rows() {
            let variations: Vec<String> = row
                .list_str("Variation_AOFiles")
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect();
            let mut inherits_from = row.string("InheritsFrom");
            // HideoutDoodads.InheritsFrom omits the `.ot` file extension that Look::of expects.
            if !inherits_from.is_empty() {
                let lower = inherits_from.to_ascii_lowercase();
                if !lower.ends_with(".ot") && !lower.ends_with(".ao") {
                    inherits_from.push_str(".ot");
                }
            }
            if variations.is_empty() && inherits_from.is_empty() {
                continue;
            }
            let mut hashes = Vec::new();
            let mut name = String::new();
            if let Some(mtx_specific) = tables.deref(row, "MtxTypeGameSpecific") {
                let h = mtx_specific.row().int("HASH32") as u32;
                if h != 0 {
                    hashes.push(h);
                }
                if let Some(mtx_type) = tables.deref(mtx_specific.row(), "Type") {
                    let th = mtx_type.row().int("HASH32") as u32;
                    if th != 0 {
                        hashes.push(th);
                    }
                    name = mtx_type.row().string("Name");
                }
            }
            if let Some(base_item) = tables.deref(row, "BaseItemTypesKey") {
                let bh = base_item.row().int("HASH32") as u32;
                if bh != 0 {
                    hashes.push(bh);
                }
                if name.is_empty() {
                    name = base_item.row().string("Name");
                }
            }
            let category = tables
                .deref(row, "Category")
                .map(|c| {
                    let n = c.row().string("Name");
                    if !n.is_empty() { n } else { c.row().id().to_string() }
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Miscellaneous".to_string());
            let tags: Vec<String> = tables
                .deref_list(row, "Tags")
                .into_iter()
                .map(|t| {
                    let n = t.row().string("Name");
                    if !n.is_empty() { n } else { t.row().id().to_string() }
                })
                .filter(|s| !s.is_empty())
                .collect();
            let is_mtx = row.bool("IsNonMasterDoodad")
                || tags.iter().any(|t| t.eq_ignore_ascii_case("Shop"))
                || tables.deref(row, "AchievementReward").is_some();
            let primary_hash = hashes.first().copied().unwrap_or(0);
            let asset = DoodadAsset { name: name.clone(), hash: primary_hash, category, tags, is_mtx, variations, inherits_from };
            for h in hashes {
                catalog.by_hash.entry(h).or_insert_with(|| asset.clone());
            }
            if !name.is_empty() {
                catalog.by_name.entry(name.to_ascii_lowercase()).or_insert_with(|| asset.clone());
                if primary_hash != 0 {
                    catalog.entries.push(asset);
                }
            }
        }
        catalog.entries.sort_by(|a, b| {
            let order = |cat: &str| if cat == "Utility" { 0u8 } else if cat == "Miscellaneous" { 2 } else { 1 };
            order(&a.category)
                .cmp(&order(&b.category))
                .then_with(|| a.category.cmp(&b.category))
                .then_with(|| a.name.cmp(&b.name))
        });
        catalog.entries.dedup_by_key(|e| e.hash);
        catalog
    }

    pub fn categories(&self, free_only: bool, mtx_only: bool) -> Vec<String> {
        let mut cats: Vec<String> = self
            .entries
            .iter()
            .filter(|e| (!free_only || !e.is_mtx) && (!mtx_only || e.is_mtx))
            .map(|e| e.category.clone())
            .collect();
        cats.sort_by(|a, b| {
            let order = |cat: &str| if cat == "Utility" { 0u8 } else if cat == "Miscellaneous" { 2 } else { 1 };
            order(a).cmp(&order(b)).then_with(|| a.cmp(b))
        });
        cats.dedup();
        cats
    }

    pub fn resolve(&self, doodad: &PlacedDoodad) -> Option<&DoodadAsset> {
        self.by_hash
            .get(&doodad.hash)
            .or_else(|| self.by_name.get(&doodad.name.to_ascii_lowercase()))
    }

    pub fn entries(&self) -> &[DoodadAsset] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.by_hash.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_hash.is_empty()
    }

    #[cfg(test)]
    pub fn from_entries(entries: Vec<DoodadAsset>) -> Self {
        let mut catalog = Self::default();
        for asset in entries {
            if asset.hash != 0 {
                catalog.by_hash.entry(asset.hash).or_insert_with(|| asset.clone());
            }
            if !asset.name.is_empty() {
                catalog.by_name.entry(asset.name.to_ascii_lowercase()).or_insert_with(|| asset.clone());
            }
            catalog.entries.push(asset);
        }
        catalog
    }
}

#[derive(Debug, Clone)]
pub struct HideoutInfo {
    pub file: String,
    pub hash: u32,
    pub is_mtx: bool,
}

/// Maps `WorldAreas.Id` -> default `.hideout` preset path, `HASH16`, and MTX status from `Hideouts.datc64`.
pub fn hideouts_by_area(source: &dyn FileSource, schema: &Schema, is_poe2: bool) -> HashMap<String, HideoutInfo> {
    let tables = RelationalReader::new(source, schema, is_poe2);
    let Some(hideouts) = tables.table("Hideouts").filter(|t| !t.fit.is_broken()) else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for row in hideouts.rows() {
        let file = row.string("HideoutFile");
        let hash = row.int("HASH16") as u32;
        let is_mtx = tables.deref(row, "MtxType").or_else(|| tables.deref(row, "UnlockMtx")).is_some();
        if file.is_empty() && hash == 0 && !is_mtx {
            continue;
        }
        if let Some(area) = tables.deref(row, "HideoutArea") {
            let id = area.row().id();
            if !id.is_empty() {
                map.insert(id.to_string(), HideoutInfo { file, hash, is_mtx });
            }
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hideout_json_with_duplicate_doodad_keys() {
        let json = r#"{
  "version": 1,
  "language": "English",
  "hideout_name": "Canal Hideout",
  "hideout_hash": 35022,
  "doodads": {
    "Stash": { "hash": 3230065491, "x": 200, "y": 210, "r": 16384, "fv": 0 },
    "Stone Pillar": { "hash": 1001, "x": 100, "y": 120, "r": 0, "fv": 2 },
    "Stone Pillar": { "hash": 1001, "x": 140, "y": 160, "r": 32768, "fv": 130 }
  }
}"#;
        let parsed = parse(json).unwrap();
        assert_eq!(parsed.hideout_name, "Canal Hideout");
        assert_eq!(parsed.hideout_hash, 35022);
        assert_eq!(parsed.doodads.len(), 3);
        assert_eq!(parsed.doodads[0].name, "Stash");
        assert!((parsed.doodads[0].angle_radians() - std::f32::consts::FRAC_PI_2).abs() < 1e-5);
        assert_eq!(parsed.doodads[1].variation(), 2);
        assert!(!parsed.doodads[1].flipped());
        assert_eq!(parsed.doodads[2].variation(), 2);
        assert!(parsed.doodads[2].flipped());
        assert!((parsed.doodads[2].angle_radians() - std::f32::consts::PI).abs() < 1e-5);
    }

    #[test]
    fn picks_variation_or_falls_back_to_inherits_from() {
        let with_vars = DoodadAsset {
            name: "Pillar".to_string(),
            hash: 1001,
            category: "Structure".to_string(),
            tags: Vec::new(),
            is_mtx: false,
            variations: vec!["a.ao".to_string(), "b.ao".to_string()],
            inherits_from: "fallback.ot".to_string(),
        };
        assert_eq!(with_vars.object_for_variation(1), Some("b.ao"));
        assert_eq!(with_vars.object_for_variation(99), Some("a.ao"));

        let only_inherit = DoodadAsset {
            name: "Stash".to_string(),
            hash: 1002,
            category: "Utility".to_string(),
            tags: Vec::new(),
            is_mtx: false,
            variations: Vec::new(),
            inherits_from: "Metadata/MiscellaneousObjects/Stash.ot".to_string(),
        };
        assert_eq!(only_inherit.object_for_variation(0), Some("Metadata/MiscellaneousObjects/Stash.ot"));
    }

    #[test]
    fn serialize_round_trips_duplicate_doodad_keys_and_angles() {
        let mut original = HideoutFile {
            version: 1,
            language: "English".to_string(),
            hideout_name: "Canal Hideout".to_string(),
            hideout_hash: 35022,
            doodads: vec![
                PlacedDoodad { name: "Stone Pillar".to_string(), hash: 1001, x: 100, y: 120, r: 0, fv: 2 },
                PlacedDoodad { name: "Stone Pillar".to_string(), hash: 1001, x: 140, y: 160, r: 32768, fv: 130 },
            ],
        };
        original.doodads[0].set_angle_degrees(90.0);
        original.doodads[0].set_variation(3);
        original.doodads[0].set_flipped(true);
        assert_eq!(original.doodads[0].r, 16384);
        assert_eq!(original.doodads[0].variation(), 3);
        assert!(original.doodads[0].flipped());

        let text = serialize(&original);
        let reparsed = parse(&text).unwrap();
        assert_eq!(reparsed, original);
    }

    #[test]
    fn catalog_categories_orders_utility_first_misc_last_and_filters_mtx() {
        let mk = |name: &str, hash: u32, category: &str, is_mtx: bool| DoodadAsset {
            name: name.to_string(),
            hash,
            category: category.to_string(),
            tags: Vec::new(),
            is_mtx,
            variations: vec!["a.ao".to_string()],
            inherits_from: String::new(),
        };
        let catalog = DoodadCatalog {
            by_hash: HashMap::new(),
            by_name: HashMap::new(),
            entries: vec![
                mk("Moss", 1, "Forest", false),
                mk("Glow", 2, "Shop Effects", true),
                mk("Stash", 3, "Utility", false),
                mk("Rock", 4, "Miscellaneous", false),
                mk("Bear", 5, "Animal", false),
            ],
        };
        assert_eq!(
            catalog.categories(false, false),
            vec!["Utility", "Animal", "Forest", "Shop Effects", "Miscellaneous"]
        );
        assert_eq!(
            catalog.categories(true, false),
            vec!["Utility", "Animal", "Forest", "Miscellaneous"]
        );
        assert_eq!(catalog.categories(false, true), vec!["Shop Effects"]);
    }

    #[test]
    #[ignore]
    fn resolves_real_hideout_files_against_catalog() {
        let (reader, index) = crate::parsers::real_source();
        let one = |p: &str| {
            crate::bundles::extract::find_file_info_by_path(&index, p)
                .and_then(|f| crate::bundles::extract::extract_bundle_file_sync(f, &index, Some(&reader), None))
        };
        let schema_path = crate::settings::AppSettings::get_app_data_dir().join("schema.min.json");
        let schema: Schema = serde_json::from_str(&std::fs::read_to_string(schema_path).unwrap()).unwrap();
        let catalog = DoodadCatalog::load(&one, &schema, true);
        println!("catalog entries: {}", catalog.len());
        let mut paths: Vec<String> = index
            .files
            .values()
            .map(|f| f.path.clone())
            .filter(|p| p.to_ascii_lowercase().ends_with(".hideout"))
            .collect();
        paths.sort();
        println!("found {} .hideout files", paths.len());
        let (mut total, mut resolved, mut with_obj) = (0usize, 0usize, 0usize);
        for path in paths.iter().take(5) {
            let bytes = one(path).unwrap();
            let text = crate::parsers::utils::decode_text_lossy(&bytes);
            let parsed = parse(&text).unwrap();
            println!("{path}: {} ({} doodads)", parsed.hideout_name, parsed.doodads.len());
            for d in &parsed.doodads {
                total += 1;
                if let Some(asset) = catalog.resolve(d) {
                    resolved += 1;
                    if asset.object_for_variation(d.variation()).is_some() {
                        with_obj += 1;
                    }
                } else if total <= 15 {
                    println!("  UNRESOLVED: {} hash={} ({}, {}) r={} fv={}", d.name, d.hash, d.x, d.y, d.r, d.fv);
                }
            }
        }
        println!("resolved {resolved}/{total} ({with_obj} with object)");
        assert!(catalog.len() > 0);
    }
}
