//! `edit_schdoc`: changes an existing schematic sheet (`.SchDoc`) in place
//! (issue #648, phase 2).
//!
//! The sheet is read record for record ([`Document`]) and every record the
//! edit does not touch is written back byte for byte (`SCHDOC-FORMAT`
//! §9.5). Objects are selected by the `index` / `additional_index` that
//! `read_schdoc` reports, or components by designator. All selectors refer
//! to the file as read; the changes are applied in the order set, move,
//! delete, add.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{json, Map, Value};

use super::schdoc::{build, net_json, placement_warnings, sheet_settings, Existing};
use super::schdoc_read::describe;
use crate::altium::schdoc::netlist::{self, Netlist};
use crate::altium::schdoc::read::{self, SheetRecords};
use crate::altium::schdoc::record::{self, to_raw, Record};
use crate::altium::schdoc::{Document, NewGroup, Place, SchDoc};
use crate::mcp::server::{McpServer, ToolCallResult};

/// The keys of an `edit_schdoc` call.
pub const EDIT_KEYS: &[&str] = &[
    "filepath",
    "output_path",
    "dry_run",
    "include_pins",
    "set",
    "move",
    "delete",
    "add",
    "sheet_parameters",
];
/// Keys of a `set` item.
pub const SET_KEYS: &[&str] = &[
    "index",
    "additional_index",
    "designator",
    "part",
    "new_designator",
    "comment",
    "parameters",
    "text",
    "file_name",
];
/// Keys of a `move` item.
pub const MOVE_KEYS: &[&str] = &[
    "index",
    "additional_index",
    "designator",
    "part",
    "dx",
    "dy",
];
/// Keys of a `delete` item.
pub const DELETE_KEYS: &[&str] = &["index", "additional_index", "designator", "part"];
/// The object lists `add` takes, as `write_schdoc` does.
pub const ADD_KEYS: &[&str] = &[
    "components",
    "wires",
    "net_labels",
    "power_ports",
    "ports",
    "junctions",
    "no_erc",
    "texts",
    "lines",
    "rectangles",
    "text_frames",
    "sheet_symbols",
    "off_sheet_connectors",
    "buses",
    "bus_entries",
    "harness_connectors",
    "signal_harnesses",
];

type Fail = String;

fn check_keys(item: &Value, allowed: &[&str], what: &str) -> Result<(), Fail> {
    let Some(object) = item.as_object() else {
        return Err(format!("{what} must be an object"));
    };
    if let Some(unknown) = object.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!(
            "Unknown key '{unknown}' in {what}. Accepted keys are: {allowed:?}"
        ));
    }
    Ok(())
}

fn list<'a>(arguments: &'a Value, key: &str) -> Result<&'a [Value], Fail> {
    match arguments.get(key) {
        None => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(_) => Err(format!("'{key}' must be an array")),
    }
}

/// A component's designator: the text of its `34` child.
fn designator_of(doc: &Document, index: usize) -> Option<String> {
    let span = doc.span(Place::FileHeader(index));
    span.skip(1).find_map(|i| {
        let r = doc.get(Place::FileHeader(i))?;
        (record::record_type(r) == "34" && doc.owner(Place::FileHeader(i)) == Some(index))
            .then(|| read::text(r, "Text"))
    })
}

/// The objects a selector names.
fn resolve(doc: &Document, item: &Value, what: &str) -> Result<Vec<Place>, Fail> {
    let index = item.get("index");
    let additional = item.get("additional_index");
    let designator = item.get("designator");
    let given = [index, additional, designator]
        .iter()
        .filter(|v| v.is_some())
        .count();
    if given != 1 {
        return Err(format!(
            "{what} needs exactly one of 'index', 'additional_index' or 'designator'"
        ));
    }
    if let Some(index) = index {
        let i = index
            .as_u64()
            .and_then(|i| usize::try_from(i).ok())
            .ok_or_else(|| format!("{what}: 'index' must be a whole number"))?;
        let place = Place::FileHeader(i);
        if i == 0 || doc.get(place).is_none() {
            return Err(format!("{what}: no object at index {i}"));
        }
        return Ok(vec![place]);
    }
    if let Some(index) = additional {
        let i = index
            .as_u64()
            .and_then(|i| usize::try_from(i).ok())
            .ok_or_else(|| format!("{what}: 'additional_index' must be a whole number"))?;
        let place = Place::Additional(i);
        if doc.get(place).is_none() {
            return Err(format!("{what}: no object at additional_index {i}"));
        }
        return Ok(vec![place]);
    }
    let name = designator
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{what}: 'designator' must be a non-empty string"))?;
    let part = item.get("part").and_then(Value::as_i64);
    let found: Vec<Place> = doc
        .top_level()
        .into_iter()
        .filter(|&p| {
            let Place::FileHeader(i) = p else {
                return false;
            };
            let Some(r) = doc.get(p) else { return false };
            record::record_type(r) == "1"
                && designator_of(doc, i).as_deref() == Some(name)
                && part.is_none_or(|part| record::get_int(r, "CurrentPartId").max(1) == part)
        })
        .collect();
    if found.is_empty() {
        return Err(format!("{what}: no component {name} on the sheet"));
    }
    Ok(found)
}

/// The direct child of `owner` of type `kind` matching `test`.
fn child(
    doc: &Document,
    owner: usize,
    kind: &str,
    test: impl Fn(&Record) -> bool,
) -> Option<usize> {
    doc.span(Place::FileHeader(owner)).skip(1).find(|&i| {
        doc.get(Place::FileHeader(i)).is_some_and(|r| {
            record::record_type(r) == kind
                && doc.owner(Place::FileHeader(i)) == Some(owner)
                && test(r)
        })
    })
}

/// Sets a text key, keeping the key's spelling in the record.
fn set_text_keep(r: &mut Record, key: &str, value: &str) {
    let spelled = r
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map_or_else(|| key.to_string(), |(k, _)| k.clone());
    record::set_text(r, &spelled, value);
}

/// The text field `text` sets on each kind of record.
const fn text_key(kind: &str) -> Option<&'static str> {
    match kind.as_bytes() {
        b"4" | b"17" | b"25" | b"28" | b"32" | b"33" | b"34" | b"41" | b"217" => Some("Text"),
        b"16" | b"18" | b"216" => Some("Name"),
        _ => None,
    }
}

/// Applies one `set` item's changes to existing records. Parameters a
/// component lacks are returned as `(component, name, value)`, to add once
/// nothing else depends on the record positions as read.
#[allow(clippy::too_many_lines)]
fn apply_set(
    doc: &mut Document,
    places: &[Place],
    item: &Value,
    what: &str,
) -> Result<Vec<(Place, String, String)>, Fail> {
    let mut missing = Vec::new();
    for &place in places {
        let kind = doc
            .get(place)
            .map(|r| record::record_type(r).to_string())
            .unwrap_or_default();
        let index = match place {
            Place::FileHeader(i) => Some(i),
            Place::Additional(_) => None,
        };
        let is_component = kind == "1";
        let is_symbol = kind == "15";
        for key in ["new_designator", "comment", "parameters"] {
            if item.get(key).is_some() && !is_component {
                return Err(format!("{what}: '{key}' applies to components only"));
            }
        }
        if item.get("file_name").is_some() && !is_symbol {
            return Err(format!("{what}: 'file_name' applies to sheet symbols only"));
        }

        if let Some(text) = item.get("text") {
            let text = text
                .as_str()
                .ok_or_else(|| format!("{what}: 'text' must be a string"))?;
            if is_symbol {
                // A sheet symbol's text is its designator (32).
                let owner = index.unwrap_or_default();
                let at = child(doc, owner, "32", |_| true)
                    .ok_or_else(|| format!("{what}: the sheet symbol has no designator"))?;
                if let Some(r) = doc.get_mut(Place::FileHeader(at)) {
                    set_text_keep(r, "Text", text);
                }
            } else {
                let key = text_key(&kind).ok_or_else(|| {
                    format!("{what}: 'text' does not apply to a record of type {kind}")
                })?;
                if let Some(r) = doc.get_mut(place) {
                    if kind == "28" {
                        set_text_keep(r, key, &record::encode_multiline(text));
                    } else {
                        set_text_keep(r, key, text);
                    }
                }
            }
        }

        if let Some(file) = item.get("file_name") {
            let file = file
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("{what}: 'file_name' must be a non-empty string"))?;
            let owner = index.unwrap_or_default();
            let at = child(doc, owner, "33", |_| true)
                .ok_or_else(|| format!("{what}: the sheet symbol has no file name"))?;
            if let Some(r) = doc.get_mut(Place::FileHeader(at)) {
                set_text_keep(r, "Text", file);
            }
        }

        let Some(owner) = index.filter(|_| is_component) else {
            continue;
        };
        if let Some(designator) = item.get("new_designator") {
            let designator = designator
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("{what}: 'new_designator' must be a non-empty string"))?;
            let at = child(doc, owner, "34", |_| true)
                .ok_or_else(|| format!("{what}: the component has no designator record"))?;
            if let Some(r) = doc.get_mut(Place::FileHeader(at)) {
                set_text_keep(r, "Text", designator);
            }
        }
        let mut values: Vec<(String, String)> = Vec::new();
        if let Some(comment) = item.get("comment") {
            let comment = comment
                .as_str()
                .ok_or_else(|| format!("{what}: 'comment' must be a string"))?;
            values.push(("Comment".to_string(), comment.to_string()));
        }
        if let Some(parameters) = item.get("parameters") {
            let object = parameters
                .as_object()
                .ok_or_else(|| format!("{what}: 'parameters' must be an object of name: text"))?;
            for (name, value) in object {
                let value = value
                    .as_str()
                    .ok_or_else(|| format!("{what}: parameter '{name}' must be a string"))?;
                values.push((name.clone(), value.to_string()));
            }
        }
        for (name, value) in values {
            let named = |r: &Record| read::text(r, "Name").eq_ignore_ascii_case(&name);
            if let Some(at) = child(doc, owner, "41", named) {
                if let Some(r) = doc.get_mut(Place::FileHeader(at)) {
                    set_text_keep(r, "Text", &value);
                }
                continue;
            }
            if name.eq_ignore_ascii_case("Description") {
                if let Some(r) = doc.get_mut(place) {
                    set_text_keep(r, "ComponentDescription", &value);
                }
                continue;
            }
            missing.push((place, name, value));
        }
    }
    Ok(missing)
}

/// Adds a parameter a component lacks: hidden, at the component's origin,
/// before its implementation list. Returns where it went.
fn add_parameter(doc: &mut Document, component: Place, name: &str, value: &str) -> Place {
    let location = doc
        .get(component)
        .map(|r| read::point(r, "Location.X", "Location.Y"))
        .unwrap_or_default();
    let mut r = record::new_record("41");
    record::push(&mut r, "OwnerPartId", "-1");
    record::push_coord(&mut r, "Location.X", location.0);
    record::push_coord(&mut r, "Location.Y", location.1);
    record::push(&mut r, "Color", "8388608");
    record::push(&mut r, "FontID", "1");
    record::push(&mut r, "IsHidden", "T");
    record::push_text(&mut r, "Text", value);
    record::push_text(&mut r, "Name", name);
    record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
    doc.insert_child(component, r, Some("44"))
}

/// `place` once a record has been inserted at `at` in the same stream.
const fn shifted(place: Place, at: Place) -> Place {
    match (place, at) {
        (Place::FileHeader(i), Place::FileHeader(j)) if i >= j => Place::FileHeader(i + 1),
        (Place::Additional(i), Place::Additional(j)) if i >= j => Place::Additional(i + 1),
        _ => place,
    }
}

/// Each pin's net, by pin.
fn pin_nets(nets: &Netlist) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for net in &nets.nets {
        for pin in &net.pins {
            out.insert(pin.clone(), net.name.clone());
        }
    }
    for pin in &nets.unconnected_pins {
        out.insert(pin.clone(), String::new());
    }
    out
}

/// What changed between two netlists.
fn net_changes(before: &Netlist, after: &Netlist) -> Value {
    let (a, b) = (pin_nets(before), pin_nets(after));
    let mut pins = Vec::new();
    let all: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    for pin in all {
        let (was, now) = (a.get(pin), b.get(pin));
        if was != now {
            pins.push(json!({
                "pin": pin,
                "before": was.map_or(Value::Null, |n| if n.is_empty() { Value::Null } else { json!(n) }),
                "after": now.map_or(Value::Null, |n| if n.is_empty() { Value::Null } else { json!(n) }),
            }));
        }
    }
    let names =
        |n: &Netlist| -> BTreeSet<String> { n.nets.iter().map(|n| n.name.clone()).collect() };
    let (na, nb) = (names(before), names(after));
    json!({
        "pins": pins,
        "nets_added": nb.difference(&na).collect::<Vec<_>>(),
        "nets_removed": na.difference(&nb).collect::<Vec<_>>(),
    })
}

/// The components on a sheet, by designator.
fn existing_components(described: &Map<String, Value>) -> Existing {
    let mut out = Existing::new();
    for c in described
        .get("components")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let designator = c["designator"].as_str().unwrap_or_default();
        if designator.is_empty() || designator.ends_with('?') {
            continue;
        }
        let entry = out.entry(designator.to_string()).or_insert_with(|| {
            (
                c["name"].as_str().unwrap_or_default().to_string(),
                Vec::new(),
            )
        });
        entry
            .1
            .push(u32::try_from(c["part"].as_u64().unwrap_or(1)).unwrap_or(1));
    }
    out
}

fn read_records(image: &[u8]) -> Result<SheetRecords, Fail> {
    SheetRecords::read(std::io::Cursor::new(image)).map_err(|e| e.to_string())
}

impl McpServer {
    /// Edits a schematic sheet.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn call_edit_schdoc(&self, arguments: &Value) -> ToolCallResult {
        match self.edit_schdoc(arguments) {
            Ok(result) => result,
            Err(e) => ToolCallResult::error(e),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn edit_schdoc(&self, arguments: &Value) -> Result<ToolCallResult, Fail> {
        check_keys(arguments, EDIT_KEYS, "edit_schdoc")?;
        let filepath = arguments
            .get("filepath")
            .and_then(Value::as_str)
            .ok_or("Missing required parameter: filepath")?;
        self.validate_path(filepath)?;
        let output = arguments
            .get("output_path")
            .and_then(Value::as_str)
            .unwrap_or(filepath);
        if output != filepath {
            self.validate_path(output)?;
        }
        for path in [filepath, output] {
            let is_schdoc = Path::new(path)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("SchDoc"));
            if !is_schdoc {
                return Err("edit_schdoc only edits .SchDoc files".to_string());
            }
        }
        let dry_run = arguments
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let include_pins = arguments
            .get("include_pins")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let original =
            std::fs::read(filepath).map_err(|e| format!("Failed to read {filepath}: {e}"))?;
        let mut doc = Document::read(std::io::Cursor::new(&original))
            .map_err(|e| format!("Failed to read {filepath}: {e}"))?;
        if doc.records().any(Record::is_empty) {
            return Err(format!(
                "{filepath} has binary records in its FileHeader stream; it cannot be edited safely"
            ));
        }
        let before_records = read_records(&original)?;
        let (described, before_input) = describe(&before_records, false);
        let before_nets = netlist::compute(&before_input);

        // Resolve every selector against the file as read.
        let mut sets = Vec::new();
        for (i, item) in list(arguments, "set")?.iter().enumerate() {
            let what = format!("set[{i}]");
            check_keys(item, SET_KEYS, &what)?;
            sets.push((resolve(&doc, item, &what)?, item, what));
        }
        let mut moves = Vec::new();
        for (i, item) in list(arguments, "move")?.iter().enumerate() {
            let what = format!("move[{i}]");
            check_keys(item, MOVE_KEYS, &what)?;
            let places = resolve(&doc, item, &what)?;
            for &p in &places {
                if !doc.is_top_level(p) {
                    return Err(format!(
                        "{what}: only objects of the sheet move, not the child records of one"
                    ));
                }
            }
            let delta = |key: &str| -> Result<i64, Fail> {
                item.get(key).map_or(Ok(0), |v| {
                    v.as_f64()
                        .map(to_raw)
                        .ok_or_else(|| format!("{what}: '{key}' must be a number"))
                })
            };
            moves.push((places, delta("dx")?, delta("dy")?));
        }
        let mut deletes = BTreeSet::new();
        for (i, item) in list(arguments, "delete")?.iter().enumerate() {
            let what = format!("delete[{i}]");
            check_keys(item, DELETE_KEYS, &what)?;
            deletes.extend(resolve(&doc, item, &what)?);
        }

        // Set and move change records in place; parameters a component
        // lacks are then added, keeping the places to delete in step.
        let mut count_set = 0;
        let mut missing = Vec::new();
        for (places, item, what) in &sets {
            missing.extend(apply_set(&mut doc, places, item, what)?);
            count_set += places.len();
        }
        let mut count_moved = 0;
        for (places, dx, dy) in &moves {
            for &p in places {
                doc.translate(p, *dx, *dy);
                count_moved += 1;
            }
        }
        let mut missing_owners: Vec<Place> = missing.iter().map(|m| m.0).collect();
        for n in 0..missing.len() {
            let (name, value) = (&missing[n].1, &missing[n].2);
            let at = add_parameter(&mut doc, missing_owners[n], name, value);
            for p in &mut missing_owners {
                *p = shifted(*p, at);
            }
            deletes = deletes.into_iter().map(|p| shifted(p, at)).collect();
        }
        let count_deleted = deletes.len();
        doc.delete(&deletes);

        // Sheet parameters.
        if let Some(parameters) = arguments.get("sheet_parameters") {
            let object = parameters
                .as_object()
                .ok_or("'sheet_parameters' must be an object of name: text")?;
            for (name, value) in object {
                let value = value
                    .as_str()
                    .ok_or_else(|| format!("sheet parameter '{name}' must be a string"))?;
                let found = doc.top_level().into_iter().find(|&p| {
                    doc.get(p).is_some_and(|r| {
                        record::record_type(r) == "41"
                            && read::text(r, "Name").eq_ignore_ascii_case(name)
                    })
                });
                let value = if value.is_empty() { "*" } else { value };
                if let Some(p) = found {
                    if let Some(r) = doc.get_mut(p) {
                        set_text_keep(r, "Text", value);
                    }
                } else {
                    doc.insert(vec![NewGroup {
                        additional: false,
                        records: vec![(SchDoc::sheet_parameter(name, value, false), None)],
                    }]);
                }
            }
        }

        // Add.
        let add = arguments.get("add").cloned().unwrap_or_else(|| json!({}));
        check_keys(&add, ADD_KEYS, "add")?;
        let mut sheet_only = described.get("sheet").cloned().unwrap_or_else(|| json!({}));
        if let Some(o) = sheet_only.as_object_mut() {
            o.remove("parameters");
        }
        let (settings, _) = sheet_settings(&json!({ "sheet": sheet_only }))?;
        let fonts = doc.fonts();
        let font_count = fonts.len();
        let mut builder = SchDoc::with_fonts(settings.clone(), fonts);
        let existing = existing_components(&described);
        let built = build(self, &add, &mut builder, &existing)?;
        let added = builder.new_groups();
        let count_added = added.len();
        doc.append_fonts(&builder.fonts()[font_count.min(builder.fonts().len())..]);
        doc.insert(added);

        // The sheet after the edit, read back.
        let mut image = std::io::Cursor::new(Vec::new());
        doc.write(&mut image).map_err(|e| e.to_string())?;
        let image = image.into_inner();
        let after_records = read_records(&image)?;
        let (after_described, after_input) = describe(&after_records, include_pins);
        let after_nets = netlist::compute(&after_input);

        let mut warnings = placement_warnings(&settings, &built.input);
        warnings.extend(built.warnings.iter().cloned());
        warnings.extend(after_nets.warnings.iter().cloned());

        let mut result = Map::new();
        result.insert(
            "status".into(),
            json!(if !built.errors.is_empty() {
                "error"
            } else if dry_run {
                "dry_run"
            } else {
                "success"
            }),
        );
        result.insert("filepath".into(), json!(output));
        result.insert(
            "changes".into(),
            json!({
                "set": count_set,
                "moved": count_moved,
                "deleted": count_deleted,
                "added": count_added,
            }),
        );
        if !built.components.is_empty() {
            result.insert("components".into(), Value::Array(built.components));
        }
        if include_pins {
            if let Some(c) = after_described.get("components") {
                result.insert("sheet_components".into(), c.clone());
            }
        }
        result.insert(
            "nets".into(),
            Value::Array(after_nets.nets.iter().map(net_json).collect()),
        );
        result.insert("net_changes".into(), net_changes(&before_nets, &after_nets));
        result.insert(
            "unconnected_pins".into(),
            json!(after_nets.unconnected_pins),
        );
        result.insert("warnings".into(), json!(warnings));
        if !built.errors.is_empty() {
            result.insert("errors".into(), json!(built.errors));
            return Ok(ToolCallResult::error(
                serde_json::to_string_pretty(&Value::Object(result)).unwrap_or_default(),
            ));
        }
        if !dry_run {
            let backup = Self::create_backup(output)?;
            crate::altium::save_atomic(Path::new(output), "schdoc.tmp", |w| {
                use std::io::Write;
                w.write_all(&image)
                    .map_err(|e| crate::altium::AltiumError::invalid_ole(e.to_string()))
            })
            .map_err(|e| format!("Failed to write {output}: {e}"))?;
            if let Some(backup) = backup {
                result.insert("backup".into(), json!(backup));
            }
        }
        Ok(ToolCallResult::text(
            serde_json::to_string_pretty(&Value::Object(result)).unwrap_or_default(),
        ))
    }
}

#[cfg(test)]
mod tests;
