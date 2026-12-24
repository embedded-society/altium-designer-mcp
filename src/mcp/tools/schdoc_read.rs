//! `read_schdoc`: reads a schematic sheet (`.SchDoc`) into the JSON shape
//! `write_schdoc` takes, with the nets its geometry makes (issue #648).
//!
//! Objects of kinds `write_schdoc` does not write (images, notes, parameter
//! sets, …) are counted under `other_objects`, not returned. Every object
//! carries its `index` in the `FileHeader` stream (or `additional_index` in
//! the `Additional` stream, for harness objects), which `edit_schdoc`
//! takes to select it. A component's library path is reported only when
//! the sheet records one; to rewrite the sheet, give each component a
//! `library_path`.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Map, Value};

use super::schdoc::{
    net_json, units_number as n, units_point as units, ALIGNMENTS, DIRECTIONS, OFF_SHEET_STYLES,
    PORT_ARROWS, PORT_ARROWS_VERTICAL, PORT_IO_TYPES,
};
use crate::altium::schdoc::netlist::{self, Input};
use crate::altium::schdoc::read::{self, SheetRecords};
use crate::altium::schdoc::record::{self, Raw, Record};
use crate::altium::schdoc::{
    read_distance, HarnessConnector, SheetEntry, SheetSymbol, POWER_STYLES, SHEET_STYLES, SIDES,
    STANDARD_PARAMETERS,
};
use crate::mcp::server::{McpServer, ToolCallResult};

/// A pin for the netlist: `(reference, name, tip)`.
type NetPin = (String, String, (Raw, Raw));

fn rotation(r: &Record) -> i64 {
    record::get_int(r, "Orientation").rem_euclid(4) * 90
}

/// A colour field, or `None` when the record leaves it out.
fn colour(r: &Record, key: &str) -> Option<i64> {
    record::get(r, key).map(|_| record::get_int(r, key))
}

/// What other record types are, for `other_objects`.
fn kind_name(kind: &str) -> String {
    let name = match kind {
        "15" => "sheet symbol",
        "16" => "sheet entry",
        "26" => "bus",
        "37" => "bus entry",
        "30" => "image",
        "32" => "sheet name",
        "33" => "sheet file name",
        "39" => "template",
        "43" => "parameter set",
        "209" => "note",
        "210" => "probe",
        "211" => "compile mask",
        "215" => "harness connector",
        "216" => "harness entry",
        "217" => "harness type",
        "218" => "signal harness",
        "225" => "blanket",
        "226" => "hyperlink",
        "8" => "ellipse",
        "9" => "pie",
        "10" => "rounded rectangle",
        "11" => "elliptical arc",
        "12" => "arc",
        "5" => "bezier",
        "7" => "polygon",
        _ => "record",
    };
    format!("{name} (RECORD={kind})")
}

fn sheet(sheet: &Record, parameters: Map<String, Value>) -> Value {
    let mut out = Map::new();
    if record::get_bool(sheet, "UseCustomSheet") {
        out.insert("size".into(), json!("custom"));
        out.insert("width".into(), n(record::get_coord(sheet, "CustomX")));
        out.insert("height".into(), n(record::get_coord(sheet, "CustomY")));
    } else {
        let style = usize::try_from(record::get_int(sheet, "SheetStyle")).unwrap_or(0);
        let name = SHEET_STYLES.get(style).map_or("A4", |s| s.0);
        out.insert("size".into(), json!(name));
        let portrait = record::get_int(sheet, "WorkspaceOrientation") == 1;
        out.insert(
            "orientation".into(),
            json!(if portrait { "portrait" } else { "landscape" }),
        );
    }
    let grid = |key: &str| match record::get_int(sheet, key) {
        0 => 10,
        g => g,
    };
    out.insert("snap_grid".into(), json!(grid("SnapGridSize")));
    out.insert("visible_grid".into(), json!(grid("VisibleGridSize")));
    out.insert("border".into(), json!(record::get_bool(sheet, "BorderOn")));
    out.insert(
        "title_block".into(),
        json!(record::get_bool(sheet, "TitleBlockOn")),
    );
    if !parameters.is_empty() {
        out.insert("parameters".into(), Value::Object(parameters));
    }
    Value::Object(out)
}

/// Reads a sheet into `write_schdoc`'s shape, and its geometry into a
/// netlist input.
#[allow(clippy::too_many_lines)]
pub(super) fn describe(
    sheet_records: &SheetRecords,
    include_pins: bool,
) -> (Map<String, Value>, Input) {
    let records = &sheet_records.records;
    let mut input = Input::default();
    let mut out: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    let mut sheet_parameters = Map::new();
    let mut other: BTreeMap<String, usize> = BTreeMap::new();

    for (index, r) in records.iter().enumerate().skip(1) {
        // Children are read with their owner; continuation records repeat
        // points their main record already has.
        if SheetRecords::owner(r).is_some() || read::ignored(r) {
            continue;
        }
        let at = read::point(r, "Location.X", "Location.Y");
        let before: usize = out.values().map(Vec::len).sum();
        match record::record_type(r) {
            "41" => {
                let name = read::text(r, "Name");
                let value = read::text(r, "Text");
                let standard = STANDARD_PARAMETERS
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&name));
                if !(standard && (value == "*" || value.is_empty())) {
                    sheet_parameters.insert(name, json!(value));
                }
            }
            "1" => {
                let (component, pins) = component(sheet_records, index, r, include_pins);
                input.pins.extend(pins);
                out.entry("components").or_default().push(component);
            }
            "27" => {
                let points = read::vertices(r);
                out.entry("wires").or_default().push(json!({
                    "points": points.iter().map(|&p| units(p)).collect::<Vec<_>>()
                }));
                input.wires.push(points);
            }
            "25" => {
                let text = read::text(r, "Text");
                out.entry("net_labels").or_default().push(json!({
                    "text": text, "x": n(at.0), "y": n(at.1), "rotation": rotation(r)
                }));
                input.net_labels.push((text, at));
            }
            "17" if record::get_bool(r, "IsCrossSheetConnector") => {
                let net = read::text(r, "Text");
                let style = usize::try_from(record::get_int(r, "Style")).unwrap_or(0);
                let direction =
                    usize::try_from(record::get_int(r, "Orientation").rem_euclid(4)).unwrap_or(0);
                out.entry("off_sheet_connectors").or_default().push(json!({
                    "net": net,
                    "x": n(at.0),
                    "y": n(at.1),
                    "style": OFF_SHEET_STYLES.get(style).copied().unwrap_or("left"),
                    "direction": DIRECTIONS[direction],
                }));
                input.off_sheet.push((net, at));
            }
            "15" => {
                let symbol = sheet_symbol(sheet_records, index, r);
                for entry in &symbol.entries {
                    input.sheet_entries.push((
                        symbol.designator.clone(),
                        entry.name.clone(),
                        symbol.entry_point(entry),
                    ));
                }
                out.entry("sheet_symbols")
                    .or_default()
                    .push(sheet_symbol_json(&symbol));
            }
            "26" => {
                let points = read::vertices(r);
                out.entry("buses").or_default().push(json!({
                    "points": points.iter().map(|&p| units(p)).collect::<Vec<_>>()
                }));
                input.buses.push(points);
            }
            "37" => {
                let corner = read::point(r, "Corner.X", "Corner.Y");
                out.entry("bus_entries")
                    .or_default()
                    .push(json!({"points": [units(at), units(corner)]}));
                input.bus_entries.push([at, corner]);
            }
            "17" => {
                let net = read::text(r, "Text");
                let style = usize::try_from(record::get_int(r, "Style")).unwrap_or(0);
                let direction =
                    usize::try_from(record::get_int(r, "Orientation").rem_euclid(4)).unwrap_or(0);
                out.entry("power_ports").or_default().push(json!({
                    "net": net,
                    "x": n(at.0),
                    "y": n(at.1),
                    "style": POWER_STYLES.get(style).copied().unwrap_or("bar"),
                    "direction": DIRECTIONS[direction],
                    "show_net_name": record::get(r, "ShowNetName").is_none_or(|v| v.eq_ignore_ascii_case("T")),
                }));
                input.power_ports.push((net, at));
            }
            "18" => {
                let name = read::text(r, "Name");
                let style = usize::try_from(record::get_int(r, "Style")).unwrap_or(0);
                let vertical = style >= 4;
                let width = match record::get_coord(r, "Width") {
                    0 => 50 * record::RAW_PER_UNIT,
                    w => w,
                };
                let io = usize::try_from(record::get_int(r, "IOType")).unwrap_or(0);
                let arrows = if vertical {
                    PORT_ARROWS_VERTICAL
                } else {
                    PORT_ARROWS
                };
                let mut port = json!({
                    "name": name,
                    "x": n(at.0),
                    "y": n(at.1),
                    "width": n(width),
                    "io_type": PORT_IO_TYPES.get(io).copied().unwrap_or("unspecified"),
                    "arrows": arrows[style % 4],
                    "orientation": if vertical { "vertical" } else { "horizontal" },
                });
                let harness_type = read::text(r, "HarnessType");
                if !harness_type.is_empty() {
                    port["harness_type"] = json!(harness_type);
                }
                out.entry("ports").or_default().push(port);
                let far = if vertical {
                    (at.0, at.1 + width)
                } else {
                    (at.0 + width, at.1)
                };
                input.ports.push((name, [at, far]));
            }
            "29" => {
                out.entry("junctions")
                    .or_default()
                    .push(json!({"x": n(at.0), "y": n(at.1)}));
                input.junctions.push(at);
            }
            "22" => {
                out.entry("no_erc")
                    .or_default()
                    .push(json!({"x": n(at.0), "y": n(at.1)}));
                input.no_erc.push(at);
            }
            "4" => {
                out.entry("texts").or_default().push(json!({
                    "text": read::text(r, "Text"), "x": n(at.0), "y": n(at.1),
                    "rotation": rotation(r)
                }));
            }
            kind @ ("13" | "6") => {
                let points = if kind == "13" {
                    vec![at, read::point(r, "Corner.X", "Corner.Y")]
                } else {
                    read::vertices(r)
                };
                out.entry("lines").or_default().push(json!({
                    "points": points.iter().map(|&p| units(p)).collect::<Vec<_>>(),
                    "line_width": record::get_int(r, "LineWidth"),
                    "color": record::get_int(r, "Color"),
                }));
            }
            kind @ ("14" | "28") => {
                let corner = read::point(r, "Corner.X", "Corner.Y");
                let mut item = Map::new();
                item.insert("x1".into(), n(at.0));
                item.insert("y1".into(), n(at.1));
                item.insert("x2".into(), n(corner.0));
                item.insert("y2".into(), n(corner.1));
                if record::get_bool(r, "IsSolid") {
                    if let Some(fill) = colour(r, "AreaColor") {
                        item.insert("fill_color".into(), json!(fill));
                    }
                }
                if kind == "14" {
                    item.insert("line_width".into(), json!(record::get_int(r, "LineWidth")));
                    item.insert("color".into(), json!(record::get_int(r, "Color")));
                    out.entry("rectangles")
                        .or_default()
                        .push(Value::Object(item));
                } else {
                    let alignment = usize::try_from(record::get_int(r, "Alignment")).unwrap_or(0);
                    item.insert("text".into(), json!(read::multiline_text(r)));
                    item.insert("border".into(), json!(record::get_bool(r, "ShowBorder")));
                    item.insert("word_wrap".into(), json!(record::get_bool(r, "WordWrap")));
                    item.insert(
                        "alignment".into(),
                        json!(ALIGNMENTS.get(alignment).copied().unwrap_or("left")),
                    );
                    out.entry("text_frames")
                        .or_default()
                        .push(Value::Object(item));
                }
            }
            kind => *other.entry(kind_name(kind)).or_default() += 1,
        }
        // The object just read, if any, carries its index.
        if out.values().map(Vec::len).sum::<usize>() > before {
            if let Some(item) = out
                .values_mut()
                .find_map(|list| list.last_mut().filter(|v| v.get("index").is_none()))
            {
                item["index"] = json!(index);
            }
        }
    }

    for (index, r) in sheet_records.additional.iter().enumerate() {
        if SheetRecords::additional_owner(r).is_some() || read::ignored(r) {
            continue;
        }
        match record::record_type(r) {
            "215" => {
                let connector = harness_connector(sheet_records, index, r);
                for (_, distance) in &connector.entries {
                    input.harness_entries.push(connector.entry_point(*distance));
                }
                let mut item = harness_connector_json(&connector);
                item["additional_index"] = json!(index);
                out.entry("harness_connectors").or_default().push(item);
            }
            "218" => {
                let points = read::vertices(r);
                out.entry("signal_harnesses").or_default().push(json!({
                    "points": points.iter().map(|&p| units(p)).collect::<Vec<_>>(),
                    "additional_index": index,
                }));
            }
            kind => *other.entry(kind_name(kind)).or_default() += 1,
        }
    }

    let mut result = Map::new();
    result.insert("sheet".into(), sheet(&records[0], sheet_parameters));
    for (key, list) in out {
        result.insert(key.into(), Value::Array(list));
    }
    if !other.is_empty() {
        result.insert("other_objects".into(), json!(other));
    }
    (result, input)
}

/// A sheet symbol with its entries, designator and file name.
pub(super) fn sheet_symbol(sheet: &SheetRecords, index: usize, r: &Record) -> SheetSymbol {
    let mut symbol = SheetSymbol {
        location: read::point(r, "Location.X", "Location.Y"),
        size: (record::get_coord(r, "XSize"), record::get_coord(r, "YSize")),
        ..SheetSymbol::default()
    };
    for (_, child) in sheet.children(index) {
        match record::record_type(child) {
            "16" => symbol.entries.push(SheetEntry {
                name: read::text(child, "Name"),
                side: u8::try_from(record::get_int(child, "Side").rem_euclid(4)).unwrap_or(0),
                distance: read_distance(child),
                io_type: u8::try_from(record::get_int(child, "IOType").rem_euclid(4)).unwrap_or(0),
                harness_type: read::text(child, "HarnessType"),
            }),
            "32" => symbol.designator = read::text(child, "Text"),
            "33" => symbol.file_name = read::text(child, "Text"),
            _ => {}
        }
    }
    symbol
}

fn sheet_symbol_json(symbol: &SheetSymbol) -> Value {
    let entries: Vec<Value> = symbol
        .entries
        .iter()
        .map(|e| {
            let mut entry = json!({
                "name": e.name,
                "side": SIDES[usize::from(e.side % 4)],
                "distance": n(e.distance),
                "io_type": PORT_IO_TYPES[usize::from(e.io_type % 4)],
            });
            if !e.harness_type.is_empty() {
                entry["harness_type"] = json!(e.harness_type);
            }
            entry
        })
        .collect();
    json!({
        "x": n(symbol.location.0),
        "y": n(symbol.location.1),
        "width": n(symbol.size.0),
        "height": n(symbol.size.1),
        "designator": symbol.designator,
        "file_name": symbol.file_name,
        "entries": entries,
    })
}

/// A harness connector with its entries and type.
fn harness_connector(sheet: &SheetRecords, index: usize, r: &Record) -> HarnessConnector {
    let mut connector = HarnessConnector {
        location: read::point(r, "Location.X", "Location.Y"),
        size: (record::get_coord(r, "XSize"), record::get_coord(r, "YSize")),
        primary_position: record::get_coord(r, "PrimaryConnectionPosition"),
        ..HarnessConnector::default()
    };
    for (_, child) in sheet.additional_children(index) {
        match record::record_type(child) {
            "216" => connector
                .entries
                .push((read::text(child, "Name"), read_distance(child))),
            // The type is held by the label marked -1 (§6.217).
            "217" if record::get_int(child, "IndexInSheet") == -1 => {
                let text = read::text(child, "Text");
                connector.harness_type = if text == "*" { String::new() } else { text };
            }
            _ => {}
        }
    }
    connector
}

fn harness_connector_json(connector: &HarnessConnector) -> Value {
    let mut item = json!({
        "x": n(connector.location.0),
        "y": n(connector.location.1),
        "width": n(connector.size.0),
        "height": n(connector.size.1),
        "primary_position": n(connector.primary_position),
        "entries": connector.entries.iter().map(|(name, d)| json!({"name": name, "distance": n(*d)})).collect::<Vec<_>>(),
    });
    if !connector.harness_type.is_empty() {
        item["harness_type"] = json!(connector.harness_type);
    }
    item
}

/// A placed component: its placement, texts and (if asked) its pins on
/// the sheet; and its pins for the netlist.
fn component(
    sheet: &SheetRecords,
    index: usize,
    r: &Record,
    include_pins: bool,
) -> (Value, Vec<NetPin>) {
    let at = read::point(r, "Location.X", "Location.Y");
    let part = record::get_int(r, "CurrentPartId");
    let mode = record::get_int(r, "DisplayMode");
    let mut designator = String::new();
    let mut comment = None;
    let mut parameters = Map::new();
    let mut footprint = None;
    let mut pins = Vec::new();
    for (child_index, child) in sheet.children(index) {
        match record::record_type(child) {
            "34" => designator = read::text(child, "Text"),
            "41" => {
                let name = read::text(child, "Name");
                if name.eq_ignore_ascii_case("Comment") {
                    comment = Some(read::text(child, "Text"));
                } else if !name.eq_ignore_ascii_case("PinUniqueId") {
                    parameters.insert(name, json!(read::text(child, "Text")));
                }
            }
            "2" => {
                let owner_part = record::get_int(child, "OwnerPartId");
                let shown = (owner_part <= 0 || owner_part == part)
                    && record::get_int(child, "OwnerPartDisplayMode") == mode;
                if shown {
                    pins.push((child_index, child));
                }
            }
            "44" => {
                for (_, model) in sheet.children(child_index) {
                    let footprint_model = record::record_type(model) == "45"
                        && read::text(model, "ModelType").eq_ignore_ascii_case("PCBLIB");
                    if footprint_model
                        && (footprint.is_none() || record::get_bool(model, "IsCurrent"))
                    {
                        footprint = Some(read::text(model, "ModelName"));
                    }
                }
            }
            _ => {}
        }
    }

    let reference = if designator.is_empty() {
        read::text(r, "LibReference")
    } else {
        designator.clone()
    };
    let mut netlist_pins = Vec::new();
    let mut echoed = Vec::new();
    for (_, pin) in &pins {
        let (body_end, tip, direction) = read::pin_geometry(pin);
        let number = read::text(pin, "Designator");
        let name = read::text(pin, "Name");
        netlist_pins.push((format!("{reference}.{number}"), name.clone(), tip));
        if include_pins {
            echoed.push(json!({
                "designator": number,
                "name": name,
                "body_end": units(body_end),
                "tip": units(tip),
                "direction": DIRECTIONS[usize::from(direction % 4)],
                "hidden": read::pin_hidden(pin),
            }));
        }
    }

    let mut out = Map::new();
    out.insert("name".into(), json!(read::text(r, "LibReference")));
    let library = read::text(r, "LibraryPath");
    if !library.is_empty() && library != "*" {
        out.insert("library_path".into(), json!(library));
    }
    let source = read::text(r, "SourceLibraryName");
    if !source.is_empty() && source != "*" {
        out.insert("source_library".into(), json!(source));
    }
    out.insert("designator".into(), json!(designator));
    if let Some(comment) = comment {
        out.insert("comment".into(), json!(comment));
    }
    out.insert("x".into(), n(at.0));
    out.insert("y".into(), n(at.1));
    out.insert("rotation".into(), json!(rotation(r)));
    out.insert("mirrored".into(), json!(record::get_bool(r, "IsMirrored")));
    out.insert("part".into(), json!(part.max(1)));
    out.insert("display_mode".into(), json!(mode));
    let description = read::text(r, "ComponentDescription");
    if !description.is_empty() && !parameters.contains_key("Description") {
        parameters.insert("Description".into(), json!(description));
    }
    if !parameters.is_empty() {
        out.insert("parameters".into(), Value::Object(parameters));
    }
    if let Some(footprint) = footprint {
        out.insert("footprint".into(), json!(footprint));
    }
    if include_pins {
        out.insert("pins".into(), Value::Array(echoed));
    }
    (Value::Object(out), netlist_pins)
}

impl McpServer {
    /// Reads a schematic sheet into `write_schdoc`'s JSON shape, with the
    /// nets its geometry makes.
    pub(crate) fn call_read_schdoc(&self, arguments: &Value) -> ToolCallResult {
        let Some(filepath) = arguments.get("filepath").and_then(Value::as_str) else {
            return ToolCallResult::error("Missing required parameter: filepath");
        };
        if let Err(e) = self.validate_path(filepath) {
            return ToolCallResult::error(e);
        }
        let is_schdoc = Path::new(filepath)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("SchDoc"));
        if !is_schdoc {
            return ToolCallResult::error("read_schdoc only reads .SchDoc files");
        }
        let include_pins = arguments
            .get("include_pins")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let sheet = match SheetRecords::open(filepath) {
            Ok(sheet) => sheet,
            Err(e) => return ToolCallResult::error(format!("Failed to read {filepath}: {e}")),
        };
        if sheet.records.is_empty() || record::record_type(&sheet.records[0]) != "31" {
            return ToolCallResult::error(format!(
                "{filepath}: the first record is not a sheet record"
            ));
        }

        let (objects, input) = describe(&sheet, include_pins);
        let nets = netlist::compute(&input);
        let mut result = Map::new();
        result.insert("status".into(), json!("success"));
        result.insert("filepath".into(), json!(filepath));
        result.extend(objects);
        result.insert(
            "nets".into(),
            Value::Array(nets.nets.iter().map(net_json).collect()),
        );
        if !nets.bus_labels.is_empty() {
            result.insert("bus_labels".into(), json!(nets.bus_labels));
        }
        result.insert("unconnected_pins".into(), json!(nets.unconnected_pins));
        let mut warnings = nets.warnings;
        if sheet.binary_records > 0 {
            warnings.push(format!(
                "{} binary record(s) skipped: this reader takes text records only",
                sheet.binary_records
            ));
        }
        result.insert("warnings".into(), json!(warnings));
        ToolCallResult::text(
            serde_json::to_string_pretty(&Value::Object(result)).unwrap_or_default(),
        )
    }
}

#[cfg(test)]
mod tests;
