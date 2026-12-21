use crate::dat::analysis::check_fit;
use crate::dat::dump::{column_name, csv_escape, Dumper, Keys};
use crate::dat::reader::{get_column_size, DatReader};
use crate::dat::refit::refit_file;
use crate::dat::relational::FileSource;
use crate::dat::schema::{Schema, Table};
use crate::data_export::json::{self, J};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellChange {
    pub column: String,
    pub old_val: String,
    pub new_val: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowChange {
    pub key: String,
    pub label: Option<String>,
    pub old_row: usize,
    pub new_row: usize,
    pub cells: Vec<CellChange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowRecord {
    pub key: String,
    pub label: Option<String>,
    pub row_index: usize,
    pub fields: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct TableDiff {
    pub table_name: String,
    pub old_rows: usize,
    pub new_rows: usize,
    pub old_row_len: Option<usize>,
    pub new_row_len: Option<usize>,
    pub key_column: Option<String>,
    pub layout_note: Option<String>,
    pub added: Vec<RowRecord>,
    pub removed: Vec<RowRecord>,
    pub modified: Vec<RowChange>,
    pub column_counts: Vec<(String, usize)>,
}

impl TableDiff {
    pub fn to_csv(&self) -> String {
        let mut out = String::from("status,key,label,column,old_value,new_value\n");
        for row in &self.modified {
            let label = row.label.as_deref().unwrap_or("");
            for cell in &row.cells {
                out.push_str(&format!(
                    "modified,{},{},{},{},{}\n",
                    csv_escape(&row.key),
                    csv_escape(label),
                    csv_escape(&cell.column),
                    csv_escape(&cell.old_val),
                    csv_escape(&cell.new_val),
                ));
            }
        }
        for row in &self.added {
            let label = row.label.as_deref().unwrap_or("");
            let summary = format_fields_summary(&row.fields);
            out.push_str(&format!(
                "added,{},{},,,{}\n",
                csv_escape(&row.key),
                csv_escape(label),
                csv_escape(&summary),
            ));
        }
        for row in &self.removed {
            let label = row.label.as_deref().unwrap_or("");
            let summary = format_fields_summary(&row.fields);
            out.push_str(&format!(
                "removed,{},{},,{},\n",
                csv_escape(&row.key),
                csv_escape(label),
                csv_escape(&summary),
            ));
        }
        out
    }
}

fn format_fields_summary(fields: &[(String, String)]) -> String {
    fields
        .iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Formats a dumped cell into a concise human-readable string, unpacking reference objects to their target id(s).
pub fn format_cell(cell: &J) -> String {
    match cell {
        J::Null => String::new(),
        J::Bool(b) => b.to_string(),
        J::Int(i) => i.to_string(),
        J::Num(_) => json::compact(cell),
        J::Str(s) => s.clone(),
        J::Arr(items) => {
            if items.is_empty() {
                String::new()
            } else {
                format!(
                    "[{}]",
                    items
                        .iter()
                        .map(format_cell)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
        }
        J::Obj(fields) => {
            if let Some((_, val)) = fields.iter().find(|(k, _)| k == "Id" || k == "Ids") {
                return format_cell(val);
            }
            if let Some((_, val)) = fields.iter().find(|(k, _)| k == "RowIndex") {
                return format!("#{}", format_cell(val));
            }
            if let Some((_, val)) = fields.iter().find(|(k, _)| k == "RowIndices") {
                if let J::Arr(items) = val {
                    return format!(
                        "[{}]",
                        items
                            .iter()
                            .map(|v| if matches!(v, J::Null) { "—".to_string() } else { format!("#{}", format_cell(v)) })
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
            }
            json::compact(cell)
        }
    }
}

fn schema_fits(reader: &DatReader, def: &Table) -> bool {
    if reader.row_count == 0 {
        return true;
    }
    let expected: usize = def.columns.iter().map(|c| get_column_size(c, reader.is_64bit)).sum();
    if reader.row_length != Some(expected) {
        return false;
    }
    reader.row_count < 4 || !check_fit(reader, def, 40).is_broken()
}

fn resolve_layouts(
    old_bytes: &[u8],
    new_bytes: &[u8],
    path: &str,
    old_reader: &DatReader,
    new_reader: &DatReader,
    def: &Table,
) -> Result<(Table, Table, bool, Option<String>), String> {
    let old_fits = schema_fits(old_reader, def);
    let new_fits = schema_fits(new_reader, def);
    if old_fits && new_fits {
        return Ok((def.clone(), def.clone(), true, None));
    }
    let old_len = old_reader.row_length.unwrap_or(0);
    let new_len = new_reader.row_length.unwrap_or(0);
    if new_fits && !old_fits {
        if let Ok(refitted) = refit_file(new_bytes.to_vec(), old_bytes.to_vec(), path, def, None) {
            if !refitted.after.is_broken() {
                return Ok((
                    refitted.report.table,
                    def.clone(),
                    false,
                    Some(format!(
                        "Row size changed ({} -> {} B); compared {} shared named columns",
                        old_len,
                        new_len,
                        refitted.report.carried.len()
                    )),
                ));
            }
        }
    }
    if old_fits && !new_fits {
        if let Ok(refitted) = refit_file(old_bytes.to_vec(), new_bytes.to_vec(), path, def, None) {
            if !refitted.after.is_broken() {
                return Ok((
                    def.clone(),
                    refitted.report.table,
                    false,
                    Some(format!(
                        "Row size changed ({} -> {} B); compared {} shared named columns",
                        old_len,
                        new_len,
                        refitted.report.carried.len()
                    )),
                ));
            }
        }
    }
    let expected: usize = def.columns.iter().map(|c| get_column_size(c, new_reader.is_64bit)).sum();
    Err(format!(
        "Schema does not fit both copies (schema {} B, old {} B, new {} B)",
        expected, old_len, new_len
    ))
}

fn decode_rows(
    reader: &DatReader,
    def: &Table,
    dumper: &Dumper<'_>,
) -> Vec<Vec<String>> {
    let col_count = def.columns.len();
    (0..reader.row_count)
        .map(|row_idx| match reader.read_row(row_idx, def) {
            Ok(values) => {
                let J::Obj(fields) = dumper.row(reader, def, &values) else {
                    return vec![String::new(); col_count];
                };
                fields.into_iter().map(|(_, v)| format_cell(&v)).collect()
            }
            Err(_) => vec![String::new(); col_count],
        })
        .collect()
}

fn pick_key_columns(
    old_def: &Table,
    new_def: &Table,
    old_rows: &[Vec<String>],
    new_rows: &[Vec<String>],
) -> Option<(String, usize, usize)> {
    let new_index: HashMap<String, usize> = new_def
        .columns
        .iter()
        .enumerate()
        .filter_map(|(i, c)| c.name.as_ref().map(|n| (n.to_ascii_lowercase(), i)))
        .collect();

    let mut candidates: Vec<(u8, String, usize, usize)> = Vec::new();
    for (oi, col) in old_def.columns.iter().enumerate() {
        let Some(name) = col.name.as_deref() else { continue };
        let Some(&ni) = new_index.get(&name.to_ascii_lowercase()) else { continue };
        let lower = name.to_ascii_lowercase();
        let priority = if col.unique && lower == "id" {
            0
        } else if col.unique && col.r#type == "string" {
            1
        } else if col.unique {
            2
        } else if lower == "id" || lower == "key" {
            3
        } else {
            continue;
        };
        candidates.push((priority, name.to_string(), oi, ni));
    }
    candidates.sort_by_key(|(p, _, oi, _)| (*p, *oi));

    let is_usable = |rows: &[Vec<String>], col_idx: usize| -> bool {
        if rows.is_empty() {
            return true;
        }
        let mut seen = HashSet::with_capacity(rows.len());
        let mut non_empty = 0usize;
        for row in rows {
            let val = row.get(col_idx).map(String::as_str).unwrap_or("");
            if !val.is_empty() {
                non_empty += 1;
                seen.insert(val);
            }
        }
        non_empty * 5 >= rows.len() * 4 && seen.len() * 10 >= non_empty * 9
    };

    candidates
        .into_iter()
        .find(|(_, _, oi, ni)| is_usable(old_rows, *oi) && is_usable(new_rows, *ni))
        .map(|(_, name, oi, ni)| (name, oi, ni))
}

fn pick_label_col(def: &Table, key_name: Option<&str>) -> Option<usize> {
    const NAMES: [&str; 5] = ["name", "displayname", "text", "title", "description"];
    for wanted in NAMES {
        if let Some((i, _)) = def.columns.iter().enumerate().find(|(_, c)| {
            c.r#type == "string"
                && !c.array
                && c.name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(wanted) && key_name != Some(n))
        }) {
            return Some(i);
        }
    }
    None
}

fn row_fields(row: &[String], def: &Table, skip_idx: Option<usize>) -> Vec<(String, String)> {
    def.columns
        .iter()
        .enumerate()
        .filter_map(|(i, col)| {
            if skip_idx == Some(i) {
                return None;
            }
            let val = row.get(i).map(String::as_str).unwrap_or("");
            if val.is_empty() {
                return None;
            }
            Some((column_name(col, i), val.to_string()))
        })
        .collect()
}

fn row_label(row: &[String], label_idx: Option<usize>, key: &str) -> Option<String> {
    let idx = label_idx?;
    let val = row.get(idx).map(String::as_str).unwrap_or("");
    (!val.is_empty() && val != key).then(|| val.to_string())
}

pub fn diff_table(
    path: &str,
    old_bytes: Vec<u8>,
    new_bytes: Vec<u8>,
    old_source: &dyn FileSource,
    new_source: &dyn FileSource,
    schema: &Schema,
    is_poe2: bool,
) -> Result<TableDiff, String> {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let stem = file_name
        .to_ascii_lowercase()
        .trim_end_matches(".datc64")
        .trim_end_matches(".dat64")
        .trim_end_matches(".dat")
        .to_string();
    let def = schema
        .find_table(&stem, is_poe2)
        .ok_or_else(|| format!("No schema definition for {}", stem))?;

    let old_reader = DatReader::new(old_bytes.clone(), path).map_err(|e| format!("Old table: {}", e))?;
    let new_reader = DatReader::new(new_bytes.clone(), path).map_err(|e| format!("New table: {}", e))?;

    let (old_def, new_def, same_layout, layout_note) =
        resolve_layouts(&old_bytes, &new_bytes, path, &old_reader, &new_reader, def)?;

    let old_keys = Keys::new(old_source, schema, is_poe2);
    let new_keys = Keys::new(new_source, schema, is_poe2);
    let old_lookup = |t: &str| old_keys.get(t);
    let new_lookup = |t: &str| new_keys.get(t);
    let old_dumper = Dumper::new(schema, is_poe2, &old_lookup);
    let new_dumper = Dumper::new(schema, is_poe2, &new_lookup);

    let old_rows = decode_rows(&old_reader, &old_def, &old_dumper);
    let new_rows = decode_rows(&new_reader, &new_def, &new_dumper);

    // Pair columns to compare: all columns when layouts match, or shared named columns when refitted.
    let col_pairs: Vec<(String, usize, usize)> = if same_layout {
        old_def
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| (column_name(c, i), i, i))
            .collect()
    } else {
        let new_by_name: HashMap<String, usize> = new_def
            .columns
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.name.as_ref().map(|n| (n.to_ascii_lowercase(), i)))
            .collect();
        old_def
            .columns
            .iter()
            .enumerate()
            .filter_map(|(oi, c)| {
                let name = c.name.as_ref()?;
                let &ni = new_by_name.get(&name.to_ascii_lowercase())?;
                Some((name.clone(), oi, ni))
            })
            .collect()
    };

    let key_pick = pick_key_columns(&old_def, &new_def, &old_rows, &new_rows);
    let key_column = key_pick.as_ref().map(|(name, _, _)| name.clone());
    let old_label_col = pick_label_col(&old_def, key_column.as_deref());
    let new_label_col = pick_label_col(&new_def, key_column.as_deref());

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut modified = Vec::new();
    let mut col_hit_counts: HashMap<String, usize> = HashMap::new();

    let compare_pair = |old_r: &[String], new_r: &[String], counts: &mut HashMap<String, usize>| -> Vec<CellChange> {
        let mut cells = Vec::new();
        for (col_name, oi, ni) in &col_pairs {
            let ov = old_r.get(*oi).map(String::as_str).unwrap_or("");
            let nv = new_r.get(*ni).map(String::as_str).unwrap_or("");
            if ov != nv {
                *counts.entry(col_name.clone()).or_insert(0) += 1;
                cells.push(CellChange {
                    column: col_name.clone(),
                    old_val: ov.to_string(),
                    new_val: nv.to_string(),
                });
            }
        }
        cells
    };

    if let Some((_, old_key_col, new_key_col)) = key_pick {
        let build_keys = |rows: &[Vec<String>], col: usize| -> Vec<String> {
            let mut counts: HashMap<&str, usize> = HashMap::new();
            rows.iter()
                .enumerate()
                .map(|(idx, row)| {
                    let raw = row.get(col).map(String::as_str).unwrap_or("");
                    if raw.is_empty() {
                        format!("#{}", idx)
                    } else {
                        let seen = counts.entry(raw).or_insert(0);
                        *seen += 1;
                        if *seen == 1 { raw.to_string() } else { format!("{}#{}", raw, seen) }
                    }
                })
                .collect()
        };

        let old_row_keys = build_keys(&old_rows, old_key_col);
        let new_row_keys = build_keys(&new_rows, new_key_col);
        let old_map: HashMap<&str, usize> = old_row_keys.iter().enumerate().map(|(i, k)| (k.as_str(), i)).collect();
        let new_set: HashSet<&str> = new_row_keys.iter().map(String::as_str).collect();

        for (new_idx, key) in new_row_keys.iter().enumerate() {
            let new_r = &new_rows[new_idx];
            match old_map.get(key.as_str()) {
                None => {
                    added.push(RowRecord {
                        key: key.clone(),
                        label: row_label(new_r, new_label_col, key),
                        row_index: new_idx,
                        fields: row_fields(new_r, &new_def, Some(new_key_col)),
                    });
                }
                Some(&old_idx) => {
                    let cells = compare_pair(&old_rows[old_idx], new_r, &mut col_hit_counts);
                    if !cells.is_empty() {
                        modified.push(RowChange {
                            key: key.clone(),
                            label: row_label(new_r, new_label_col, key)
                                .or_else(|| row_label(&old_rows[old_idx], old_label_col, key)),
                            old_row: old_idx,
                            new_row: new_idx,
                            cells,
                        });
                    }
                }
            }
        }

        for (old_idx, key) in old_row_keys.iter().enumerate() {
            if !new_set.contains(key.as_str()) {
                let old_r = &old_rows[old_idx];
                removed.push(RowRecord {
                    key: key.clone(),
                    label: row_label(old_r, old_label_col, key),
                    row_index: old_idx,
                    fields: row_fields(old_r, &old_def, Some(old_key_col)),
                });
            }
        }
    } else {
        let shared = old_rows.len().min(new_rows.len());
        for idx in 0..shared {
            let cells = compare_pair(&old_rows[idx], &new_rows[idx], &mut col_hit_counts);
            if !cells.is_empty() {
                let key = format!("#{}", idx);
                modified.push(RowChange {
                    label: row_label(&new_rows[idx], new_label_col, &key)
                        .or_else(|| row_label(&old_rows[idx], old_label_col, &key)),
                    key,
                    old_row: idx,
                    new_row: idx,
                    cells,
                });
            }
        }
        for idx in shared..new_rows.len() {
            let key = format!("#{}", idx);
            added.push(RowRecord {
                label: row_label(&new_rows[idx], new_label_col, &key),
                key,
                row_index: idx,
                fields: row_fields(&new_rows[idx], &new_def, None),
            });
        }
        for idx in shared..old_rows.len() {
            let key = format!("#{}", idx);
            removed.push(RowRecord {
                label: row_label(&old_rows[idx], old_label_col, &key),
                key,
                row_index: idx,
                fields: row_fields(&old_rows[idx], &old_def, None),
            });
        }
    }

    let mut column_counts: Vec<(String, usize)> = col_hit_counts.into_iter().collect();
    column_counts.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    Ok(TableDiff {
        table_name: def.name.clone(),
        old_rows: old_rows.len(),
        new_rows: new_rows.len(),
        old_row_len: old_reader.row_length,
        new_row_len: new_reader.row_length,
        key_column,
        layout_note,
        added,
        removed,
        modified,
        column_counts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dat::schema::{Column, TableReference};

    struct MapSource(HashMap<String, Vec<u8>>);
    impl FileSource for MapSource {
        fn fetch(&self, path: &str) -> Option<Vec<u8>> {
            let lower = path.to_ascii_lowercase();
            self.0
                .iter()
                .find(|(k, _)| k.to_ascii_lowercase() == lower)
                .map(|(_, v)| v.clone())
        }
    }

    fn col(name: &str, ty: &str, references: Option<&str>, unique: bool) -> Column {
        Column {
            name: Some(name.to_string()),
            description: None,
            array: false,
            r#type: ty.to_string(),
            unique,
            localized: false,
            references: references.map(|t| TableReference { table: t.to_string(), column: None }),
            interval: false,
            file: None,
            files: None,
        }
    }

    fn utf16z(s: &str) -> Vec<u8> {
        s.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect()
    }

    fn build_dat64(rows: &[Vec<u8>], var: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(rows.len() as u32).to_le_bytes());
        for row in rows {
            out.extend_from_slice(row);
        }
        out.extend_from_slice(&[0xBB; 8]);
        out.extend_from_slice(var);
        out
    }

    fn make_stats_dat(ids: &[&str]) -> Vec<u8> {
        let mut var = Vec::new();
        let mut rows = Vec::new();
        for id in ids {
            let off = 8 + var.len() as u64;
            var.extend_from_slice(&utf16z(id));
            rows.push(off.to_le_bytes().to_vec());
        }
        build_dat64(&rows, &var)
    }

    fn make_mods_dat(entries: &[(&str, &str, i32, u64)]) -> Vec<u8> {
        let mut var = Vec::new();
        let mut rows = Vec::new();
        for (id, name, val, stat_row) in entries {
            let id_off = 8 + var.len() as u64;
            var.extend_from_slice(&utf16z(id));
            let name_off = 8 + var.len() as u64;
            var.extend_from_slice(&utf16z(name));
            let mut row = Vec::new();
            row.extend_from_slice(&id_off.to_le_bytes());
            row.extend_from_slice(&name_off.to_le_bytes());
            row.extend_from_slice(&val.to_le_bytes());
            row.extend_from_slice(&stat_row.to_le_bytes());
            row.extend_from_slice(&0u64.to_le_bytes());
            rows.push(row);
        }
        build_dat64(&rows, &var)
    }

    #[test]
    fn diff_table_matches_by_key_and_resolves_reordered_foreign_keys() {
        let schema = Schema {
            version: 1,
            created_at: 0,
            tables: vec![
                Table {
                    name: "Stats".to_string(),
                    columns: vec![col("Id", "string", None, true)],
                    tags: None,
                    valid_for: Some(3),
                    custom: false,
                },
                Table {
                    name: "Mods".to_string(),
                    columns: vec![
                        col("Id", "string", None, true),
                        col("Name", "string", None, false),
                        col("Value", "i32", None, false),
                        col("Stat", "foreignrow", Some("Stats"), false),
                    ],
                    tags: None,
                    valid_for: Some(3),
                    custom: false,
                },
            ],
            enumerations: vec![],
        };

        // Old patch: Stats = [base_life, base_mana]
        let old_stats = make_stats_dat(&["base_life", "base_mana"]);
        let old_mods = make_mods_dat(&[
            ("ModUnchanged", "Steady", 5, 0),
            ("ModChanged", "of Life", 10, 0),
            ("ModRemoved", "of Mana", 20, 1),
        ]);
        // New patch: Stats reordered to [base_es, base_life, base_mana] (indices shifted +1).
        let new_stats = make_stats_dat(&["base_es", "base_life", "base_mana"]);
        let new_mods = make_mods_dat(&[
            ("ModUnchanged", "Steady", 5, 1),
            ("ModChanged", "of Life", 15, 1),
            ("ModAdded", "of Shield", 30, 0),
        ]);

        let old_src = MapSource(HashMap::from([
            ("data/balance/stats.datc64".to_string(), old_stats),
            ("data/balance/mods.datc64".to_string(), old_mods.clone()),
        ]));
        let new_src = MapSource(HashMap::from([
            ("data/balance/stats.datc64".to_string(), new_stats),
            ("data/balance/mods.datc64".to_string(), new_mods.clone()),
        ]));

        let diff = diff_table(
            "data/balance/mods.datc64",
            old_mods,
            new_mods,
            &old_src,
            &new_src,
            &schema,
            true,
        )
        .unwrap();

        assert_eq!(diff.key_column.as_deref(), Some("Id"));
        assert_eq!(diff.added.len(), 1);
        assert_eq!(diff.added[0].key, "ModAdded");
        assert_eq!(diff.added[0].label.as_deref(), Some("of Shield"));
        assert_eq!(diff.removed.len(), 1);
        assert_eq!(diff.removed[0].key, "ModRemoved");
        assert_eq!(diff.modified.len(), 1);
        assert_eq!(diff.modified[0].key, "ModChanged");
        assert_eq!(diff.modified[0].cells.len(), 1);
        assert_eq!(diff.modified[0].cells[0].column, "Value");
        assert_eq!(diff.modified[0].cells[0].old_val, "10");
        assert_eq!(diff.modified[0].cells[0].new_val, "15");
        assert_eq!(diff.column_counts, vec![("Value".to_string(), 1)]);
    }
}
