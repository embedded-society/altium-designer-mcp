//! `write_schdoc`: writes a schematic sheet (`.SchDoc`) from JSON.
//!
//! The agent gives every coordinate; the server places the symbols from
//! their libraries, writes Altium's records, and reports where each pin's
//! electrical end landed and the nets the geometry makes, so the agent can
//! check its wiring before Altium opens the sheet (issue #648).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::altium::schdoc::colour as schdoc_colour;
use crate::altium::schdoc::netlist::{self, Input, Net, Point};
use crate::altium::schdoc::record::{to_raw, to_units, Raw, RAW_PER_UNIT};
use crate::altium::schdoc::{
    HarnessConnector, Placement, SchDoc, SheetEntry, SheetSettings, SheetSymbol, TextFrame,
    POWER_STYLES, SHEET_STYLES, SIDES,
};
use crate::altium::schlib::SchLib;
use crate::mcp::server::{McpServer, ToolCallResult};

/// The keys each object of `write_schdoc` accepts.
pub const SHEET_KEYS: &[&str] = &[
    "size",
    "width",
    "height",
    "orientation",
    "snap_grid",
    "visible_grid",
    "border",
    "title_block",
    "parameters",
];
/// Keys of a `components` item.
pub const COMPONENT_KEYS: &[&str] = &[
    "library_path",
    "name",
    "designator",
    "comment",
    "x",
    "y",
    "rotation",
    "mirrored",
    "part",
    "display_mode",
    "parameters",
    "text_positions",
];
/// Keys of a `wires` item.
pub const WIRE_KEYS: &[&str] = &["points"];
/// Keys of a `net_labels` item.
pub const NET_LABEL_KEYS: &[&str] = &["text", "x", "y", "rotation"];
/// Keys of a `power_ports` item.
pub const POWER_PORT_KEYS: &[&str] = &["net", "x", "y", "style", "direction", "show_net_name"];
/// Keys of a `ports` item.
pub const PORT_KEYS: &[&str] = &[
    "name",
    "x",
    "y",
    "width",
    "io_type",
    "arrows",
    "orientation",
    "harness_type",
];
/// Keys of a `sheet_symbols` item.
pub const SHEET_SYMBOL_KEYS: &[&str] = &[
    "x",
    "y",
    "width",
    "height",
    "designator",
    "file_name",
    "entries",
];
/// Keys of a sheet symbol's `entries` item.
pub const SHEET_ENTRY_KEYS: &[&str] = &["name", "side", "distance", "io_type", "harness_type"];
/// Keys of an `off_sheet_connectors` item.
pub const OFF_SHEET_KEYS: &[&str] = &["net", "x", "y", "style", "direction"];
/// Off-sheet connector styles, in Altium's order.
pub const OFF_SHEET_STYLES: &[&str] = &["left", "right"];
/// Keys of a `buses` / `signal_harnesses` item.
pub const BUS_KEYS: &[&str] = &["points"];
/// Keys of a `bus_entries` item: `points` holds its two ends.
pub const BUS_ENTRY_KEYS: &[&str] = &["points"];
/// Keys of a `harness_connectors` item.
pub const HARNESS_CONNECTOR_KEYS: &[&str] = &[
    "x",
    "y",
    "width",
    "height",
    "primary_position",
    "harness_type",
    "entries",
];
/// Keys of a harness connector's `entries` item.
pub const HARNESS_ENTRY_KEYS: &[&str] = &["name", "distance"];
/// Keys `read_schdoc` adds to every object to identify it, which the
/// writers accept and ignore.
pub const IDENTITY_KEYS: &[&str] = &["index", "additional_index"];
/// Keys of a `junctions` / `no_erc` item.
pub const POINT_KEYS: &[&str] = &["x", "y"];
/// Keys of a `texts` item.
pub const TEXT_KEYS: &[&str] = &["text", "x", "y", "rotation"];
/// Keys of a `lines` item.
pub const LINE_KEYS: &[&str] = &["points", "line_width", "color"];
/// Keys of a `rectangles` item.
pub const RECTANGLE_KEYS: &[&str] = &["x1", "y1", "x2", "y2", "line_width", "color", "fill_color"];
/// Keys of a `text_frames` item.
pub const TEXT_FRAME_KEYS: &[&str] = &[
    "x1",
    "y1",
    "x2",
    "y2",
    "text",
    "border",
    "fill_color",
    "word_wrap",
    "alignment",
];
/// Text-frame alignments, in Altium's order.
pub const ALIGNMENTS: &[&str] = &["center", "left", "right"];
/// Port orientations.
pub const PORT_ORIENTATIONS: &[&str] = &["horizontal", "vertical"];
/// Arrow styles of a vertical port, in Altium's order.
pub const PORT_ARROWS_VERTICAL: &[&str] = &["none", "top", "bottom", "top_bottom"];
/// The longest description the Altium 365 library importer takes.
pub const MAX_DESCRIPTION: usize = 256;

/// Port I/O types, in Altium's order.
pub const PORT_IO_TYPES: &[&str] = &["unspecified", "output", "input", "bidirectional"];
/// Port arrow styles (horizontal ports), in Altium's order.
pub const PORT_ARROWS: &[&str] = &["none", "left", "right", "left_right"];
/// Power-port directions, in Altium's order (0 right … 3 down).
pub const DIRECTIONS: &[&str] = &["right", "up", "left", "down"];

type Fail = String;

fn check_keys(item: &Value, allowed: &[&str], what: &str) -> Result<(), Fail> {
    let Some(object) = item.as_object() else {
        return Err(format!("{what} must be an object"));
    };
    if let Some(unknown) = object
        .keys()
        .find(|k| !allowed.contains(&k.as_str()) && !IDENTITY_KEYS.contains(&k.as_str()))
    {
        return Err(format!(
            "Unknown key '{unknown}' in {what}. Accepted keys are: {allowed:?}"
        ));
    }
    Ok(())
}

fn number(item: &Value, key: &str, what: &str) -> Result<f64, Fail> {
    item.get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("{what} needs a number '{key}'"))
}

fn point(item: &Value, what: &str) -> Result<(Raw, Raw), Fail> {
    Ok((
        to_raw(number(item, "x", what)?),
        to_raw(number(item, "y", what)?),
    ))
}

/// `[[x, y], …]` under `key`, in raw units.
fn points(item: &Value, key: &str, what: &str) -> Result<Vec<(Raw, Raw)>, Fail> {
    let list = item
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{what} needs '{key}': [[x, y], …]"))?;
    list.iter()
        .map(|p| {
            let pair = p.as_array().filter(|a| a.len() == 2);
            pair.and_then(|a| Some((to_raw(a[0].as_f64()?), to_raw(a[1].as_f64()?))))
                .ok_or_else(|| format!("{what}: each point must be [x, y]"))
        })
        .collect()
}

/// A BGR colour under `key` (as `write_schlib` takes them), if given.
fn colour(item: &Value, key: &str, what: &str) -> Result<Option<u32>, Fail> {
    item.get(key).map_or(Ok(None), |v| {
        v.as_u64()
            .and_then(|c| u32::try_from(c).ok())
            .filter(|c| *c <= 0x00FF_FFFF)
            .map(Some)
            .ok_or_else(|| format!("{what}: '{key}' must be a BGR colour, 0 to 16777215"))
    })
}

/// A line width 0 (smallest) to 3 (large) under `line_width`, default 1.
fn line_width(item: &Value, what: &str) -> Result<u8, Fail> {
    item.get("line_width").map_or(Ok(1), |v| {
        v.as_u64()
            .filter(|w| *w <= 3)
            .and_then(|w| u8::try_from(w).ok())
            .ok_or_else(|| format!("{what}: 'line_width' must be 0, 1, 2 or 3"))
    })
}

/// The corners `x1, y1` and `x2, y2`, which must span an area.
fn corners(item: &Value, what: &str) -> Result<(Point, Point), Fail> {
    let a = (
        to_raw(number(item, "x1", what)?),
        to_raw(number(item, "y1", what)?),
    );
    let b = (
        to_raw(number(item, "x2", what)?),
        to_raw(number(item, "y2", what)?),
    );
    if a.0 == b.0 || a.1 == b.1 {
        return Err(format!("{what}: the corners must differ in both x and y"));
    }
    Ok((a, b))
}

fn string<'a>(item: &'a Value, key: &str, what: &str) -> Result<&'a str, Fail> {
    item.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{what} needs a non-empty string '{key}'"))
}

fn quarter_turns(item: &Value, what: &str) -> Result<u8, Fail> {
    let Some(rotation) = item.get("rotation") else {
        return Ok(0);
    };
    match rotation.as_f64() {
        Some(r) if r.abs() < f64::EPSILON => Ok(0),
        Some(r) if (r - 90.0).abs() < f64::EPSILON => Ok(1),
        Some(r) if (r - 180.0).abs() < f64::EPSILON => Ok(2),
        Some(r) if (r - 270.0).abs() < f64::EPSILON => Ok(3),
        _ => Err(format!("{what}: rotation must be 0, 90, 180 or 270")),
    }
}

fn choice(
    item: &Value,
    key: &str,
    options: &[&str],
    default: usize,
    what: &str,
) -> Result<usize, Fail> {
    let Some(value) = item.get(key) else {
        return Ok(default);
    };
    value
        .as_str()
        .and_then(|s| options.iter().position(|o| o.eq_ignore_ascii_case(s)))
        .ok_or_else(|| format!("{what}: '{key}' must be one of {options:?}"))
}

fn string_map(value: Option<&Value>, what: &str) -> Result<Vec<(String, String)>, Fail> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let Some(object) = value.as_object() else {
        return Err(format!(
            "{what}: 'parameters' must be an object of name: text"
        ));
    };
    object
        .iter()
        .map(|(k, v)| {
            v.as_str()
                .map(|v| (k.clone(), v.to_string()))
                .ok_or_else(|| format!("{what}: parameter '{k}' must be a string"))
        })
        .collect()
}

/// `{"Designator": [x, y], "Comment": [x, y], …}`, in raw units.
fn text_positions(value: Option<&Value>, what: &str) -> Result<Vec<(String, Point)>, Fail> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let Some(object) = value.as_object() else {
        return Err(format!(
            "{what}: 'text_positions' must be an object of name: [x, y]"
        ));
    };
    object
        .iter()
        .map(|(name, at)| {
            let pair = at.as_array().filter(|a| a.len() == 2);
            pair.and_then(|a| Some((to_raw(a[0].as_f64()?), to_raw(a[1].as_f64()?))))
                .map(|at| (name.clone(), at))
                .ok_or_else(|| format!("{what}: text_positions '{name}' must be [x, y]"))
        })
        .collect()
}

fn items<'a>(arguments: &'a Value, key: &str) -> Result<&'a [Value], Fail> {
    match arguments.get(key) {
        None => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(_) => Err(format!("'{key}' must be an array")),
    }
}

/// A coordinate in schematic units for a response: a whole number as an
/// integer, else a decimal.
pub(super) fn units_number(raw: Raw) -> Value {
    if raw % RAW_PER_UNIT == 0 {
        json!(raw / RAW_PER_UNIT)
    } else {
        json!(to_units(raw))
    }
}

/// A point `[x, y]` in schematic units for a response.
pub(super) fn units_point((x, y): (Raw, Raw)) -> Value {
    json!([units_number(x), units_number(y)])
}

pub(super) fn sheet_settings(
    arguments: &Value,
) -> Result<(SheetSettings, Vec<(String, String)>), Fail> {
    let mut sheet = SheetSettings::default();
    let Some(spec) = arguments.get("sheet") else {
        return Ok((sheet, Vec::new()));
    };
    check_keys(spec, SHEET_KEYS, "sheet")?;
    if let Some(size) = spec.get("size") {
        let size = size.as_str().unwrap_or_default();
        if size.eq_ignore_ascii_case("custom") {
            sheet.style = None;
            let width = number(spec, "width", "a custom sheet")?;
            let height = number(spec, "height", "a custom sheet")?;
            let size = (to_raw(width), to_raw(height));
            if size.0 <= 0 || size.1 <= 0 {
                return Err("a custom sheet needs a positive width and height".to_string());
            }
            sheet.custom_size = size;
        } else {
            let names: Vec<&str> = SHEET_STYLES.iter().map(|s| s.0).collect();
            sheet.style = Some(
                names
                    .iter()
                    .position(|n| n.eq_ignore_ascii_case(size))
                    .ok_or_else(|| format!("sheet.size must be one of {names:?} or \"custom\""))?,
            );
        }
    }
    sheet.portrait = choice(spec, "orientation", &["landscape", "portrait"], 0, "sheet")? == 1;
    for (key, field) in [
        ("snap_grid", &mut sheet.snap_grid),
        ("visible_grid", &mut sheet.visible_grid),
    ] {
        if let Some(v) = spec.get(key).and_then(Value::as_f64) {
            #[allow(clippy::cast_possible_truncation)]
            let v = v.round() as i64;
            if v <= 0 {
                return Err(format!("sheet.{key} must be positive"));
            }
            *field = v;
        }
    }
    if let Some(v) = spec.get("border").and_then(Value::as_bool) {
        sheet.border = v;
    }
    if let Some(v) = spec.get("title_block").and_then(Value::as_bool) {
        sheet.title_block = v;
    }
    let parameters = string_map(spec.get("parameters"), "sheet")?;
    Ok((sheet, parameters))
}

/// Everything a request describes, built into a sheet.
pub(super) struct Built {
    /// Each placed component's pins, as `write_schdoc` echoes them.
    pub components: Vec<Value>,
    /// The new objects' electrical geometry.
    pub input: Input,
    /// Requests that cannot be written (a designator used twice …).
    pub errors: Vec<String>,
    /// Findings to report.
    pub warnings: Vec<String>,
}

/// Components already on a sheet, by designator: the symbol's name and the
/// parts placed (for `edit_schdoc`).
pub(super) type Existing = BTreeMap<String, (String, Vec<u32>)>;

/// The response form of a net.
pub(super) fn net_json(n: &Net) -> Value {
    let mut out = json!({"name": n.name, "names": n.names, "ports": n.ports, "pins": n.pins});
    if !n.sheet_entries.is_empty() {
        out["sheet_entries"] = json!(n.sheet_entries);
    }
    out
}

/// A positive length under `key`, in raw units.
fn length(item: &Value, key: &str, what: &str) -> Result<Raw, Fail> {
    let raw = to_raw(number(item, key, what)?);
    if raw <= 0 {
        return Err(format!("{what}: '{key}' must be positive"));
    }
    Ok(raw)
}

/// An optional string under `key`, empty when absent.
fn optional_string(item: &Value, key: &str, what: &str) -> Result<String, Fail> {
    item.get(key).map_or(Ok(String::new()), |v| {
        v.as_str()
            .map(str::to_string)
            .ok_or_else(|| format!("{what}: '{key}' must be a string"))
    })
}

/// Builds the objects `arguments` describes into `doc` (a new sheet, or
/// the additions of an edit, beside the `existing` components).
#[allow(clippy::too_many_lines)]
pub(super) fn build(
    server: &McpServer,
    arguments: &Value,
    doc: &mut SchDoc,
    existing: &Existing,
) -> Result<Built, Fail> {
    let mut input = Input::default();
    let mut components = Vec::new();
    let mut errors = Vec::new();
    let mut libraries: HashMap<String, SchLib> = HashMap::new();
    let mut notes: Vec<String> = Vec::new();
    // designator -> (library, symbol, parts placed, the symbol's part count);
    // components already on the sheet have no library here.
    let mut designators: BTreeMap<String, (String, String, Vec<u32>, u32)> = existing
        .iter()
        .map(|(d, (name, parts))| (d.clone(), (String::new(), name.clone(), parts.clone(), 0)))
        .collect();

    for (i, item) in items(arguments, "components")?.iter().enumerate() {
        let what = format!("components[{i}]");
        check_keys(item, COMPONENT_KEYS, &what)?;
        let library_path = string(item, "library_path", &what)?;
        let name = string(item, "name", &what)?;
        server.validate_path(library_path)?;
        if !libraries.contains_key(library_path) {
            let library = SchLib::open(library_path)
                .map_err(|e| format!("{what}: cannot read {library_path}: {e}"))?;
            libraries.insert(library_path.to_string(), library);
        }
        let library = &libraries[library_path];
        let Some(symbol) = library.get(name) else {
            return Err(format!(
                "{what}: {}",
                super::component_not_found(name, &library.names())
            ));
        };
        let part = item
            .get("part")
            .and_then(Value::as_u64)
            .map_or(Ok(1), u32::try_from)
            .map_err(|_| format!("{what}: part is too large"))?;
        let display_mode = item
            .get("display_mode")
            .and_then(Value::as_u64)
            .map_or(Ok(0), u32::try_from)
            .map_err(|_| format!("{what}: display_mode is too large"))?;
        let designator = item
            .get("designator")
            .and_then(Value::as_str)
            .map(str::to_string);
        let placement = Placement {
            location: point(item, &what)?,
            quarter_turns: quarter_turns(item, &what)?,
            mirrored: item
                .get("mirrored")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            part,
            display_mode,
            designator: designator.clone(),
            comment: item
                .get("comment")
                .and_then(Value::as_str)
                .map(str::to_string),
            parameters: string_map(item.get("parameters"), &what)?,
            text_positions: text_positions(item.get("text_positions"), &what)?,
            source_library: Path::new(library_path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        let pins = doc
            .place(library, symbol, &placement)
            .map_err(|e| format!("{what}: {e}"))?;

        // Descriptions the Altium 365 importer refuses, once per text.
        let given = placement
            .parameters
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("Description"))
            .map(|(_, v)| v.as_str());
        for description in [Some(symbol.description.as_str()), given]
            .into_iter()
            .flatten()
        {
            let length = description.chars().count();
            let note = format!(
                "{what} ({}): its description is {length} characters, over the \
                 {MAX_DESCRIPTION} the Altium 365 importer takes",
                symbol.name
            );
            if length > MAX_DESCRIPTION && !notes.contains(&note) {
                notes.push(note);
            }
        }

        let shown = designator
            .clone()
            .unwrap_or_else(|| symbol.designator.clone());
        if !shown.is_empty() && !shown.ends_with('?') {
            let entry = designators.entry(shown.clone()).or_insert_with(|| {
                (
                    library_path.to_string(),
                    symbol.name.clone(),
                    Vec::new(),
                    symbol.part_count.max(1),
                )
            });
            if entry.0.is_empty() && entry.3 == 0 {
                // On the sheet already: same symbol by name.
                entry.0 = library_path.to_string();
                entry.3 = symbol.part_count.max(1);
            }
            if entry.0 != library_path || entry.1 != symbol.name {
                errors.push(format!(
                    "Designator {shown} is used by two different symbols ({} and {})",
                    entry.1, symbol.name
                ));
            } else if entry.2.contains(&part) {
                errors.push(format!("Designator {shown} part {part} is placed twice"));
            }
            entry.2.push(part);
        }
        let reference = if shown.is_empty() {
            symbol.name.clone()
        } else {
            shown.clone()
        };
        for pin in &pins {
            input.pins.push((
                format!("{reference}.{}", pin.designator),
                pin.name.clone(),
                pin.tip,
            ));
        }
        components.push(json!({
            "designator": shown,
            "name": symbol.name,
            "part": part,
            "pins": pins.iter().map(|p| json!({
                "designator": p.designator,
                "name": p.name,
                "body_end": units_point(p.body_end),
                "tip": units_point(p.tip),
                "direction": DIRECTIONS[usize::from(p.direction % 4)],
                "hidden": p.hidden,
            })).collect::<Vec<_>>(),
        }));
    }

    for (i, item) in items(arguments, "wires")?.iter().enumerate() {
        let what = format!("wires[{i}]");
        check_keys(item, WIRE_KEYS, &what)?;
        let points = item
            .get("points")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{what} needs 'points': [[x, y], …]"))?;
        let mut wire = Vec::with_capacity(points.len());
        for p in points {
            let pair = p.as_array().filter(|a| a.len() == 2);
            let xy = pair.and_then(|a| Some((a[0].as_f64()?, a[1].as_f64()?)));
            let Some((x, y)) = xy else {
                return Err(format!("{what}: each point must be [x, y]"));
            };
            wire.push((to_raw(x), to_raw(y)));
        }
        if wire.windows(2).any(|s| s[0] == s[1]) {
            return Err(format!("{what}: two consecutive points are the same"));
        }
        doc.add_wire(&wire).map_err(|e| format!("{what}: {e}"))?;
        input.wires.push(wire);
    }

    for (i, item) in items(arguments, "net_labels")?.iter().enumerate() {
        let what = format!("net_labels[{i}]");
        check_keys(item, NET_LABEL_KEYS, &what)?;
        let text = string(item, "text", &what)?;
        let at = point(item, &what)?;
        doc.add_net_label(at, text, quarter_turns(item, &what)?);
        input.net_labels.push((text.to_string(), at));
    }

    for (i, item) in items(arguments, "power_ports")?.iter().enumerate() {
        let what = format!("power_ports[{i}]");
        check_keys(item, POWER_PORT_KEYS, &what)?;
        let net = string(item, "net", &what)?;
        let at = point(item, &what)?;
        let style = choice(item, "style", POWER_STYLES, 2, &what)?;
        // Grounds hang down by default, everything else points up.
        let grounded = matches!(style, 4..=6 | 8 | 9);
        let direction = choice(
            item,
            "direction",
            DIRECTIONS,
            if grounded { 3 } else { 1 },
            &what,
        )?;
        let show = item
            .get("show_net_name")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        #[allow(clippy::cast_possible_truncation)]
        doc.add_power_port(at, net, style, direction as u8, show);
        input.power_ports.push((net.to_string(), at));
    }

    for (i, item) in items(arguments, "ports")?.iter().enumerate() {
        let what = format!("ports[{i}]");
        check_keys(item, PORT_KEYS, &what)?;
        let name = string(item, "name", &what)?;
        let at = point(item, &what)?;
        let width = item
            .get("width")
            .and_then(Value::as_f64)
            .map_or(50 * RAW_PER_UNIT, to_raw);
        if width <= 0 {
            return Err(format!("{what}: width must be positive"));
        }
        let io = choice(item, "io_type", PORT_IO_TYPES, 0, &what)?;
        let harness_type = optional_string(item, "harness_type", &what)?;
        let vertical = choice(item, "orientation", PORT_ORIENTATIONS, 0, &what)? == 1;
        let arrow_names = if vertical {
            PORT_ARROWS_VERTICAL
        } else {
            PORT_ARROWS
        };
        let chosen = choice(item, "arrows", arrow_names, 3, &what)?;
        // Altium draws a typed port's arrows from its I/O type, and drops
        // any other style when it saves the sheet.
        let arrows = if io == 0 {
            chosen
        } else {
            if item.get("arrows").is_some() {
                notes.push(format!(
                    "{what}: 'arrows' is ignored on a port with an io_type: Altium draws \
                     its arrows from the I/O type"
                ));
            }
            0
        };
        #[allow(clippy::cast_possible_truncation)]
        doc.add_port(
            at,
            name,
            io as u8,
            arrows as u8,
            width,
            vertical,
            &harness_type,
        );
        let far_end = if vertical {
            (at.0, at.1 + width)
        } else {
            (at.0 + width, at.1)
        };
        input.ports.push((name.to_string(), [at, far_end]));
    }

    for (key, junction) in [("junctions", true), ("no_erc", false)] {
        for (i, item) in items(arguments, key)?.iter().enumerate() {
            let what = format!("{key}[{i}]");
            check_keys(item, POINT_KEYS, &what)?;
            let at = point(item, &what)?;
            if junction {
                doc.add_junction(at);
                input.junctions.push(at);
            } else {
                doc.add_no_erc(at);
                input.no_erc.push(at);
            }
        }
    }

    for (i, item) in items(arguments, "texts")?.iter().enumerate() {
        let what = format!("texts[{i}]");
        check_keys(item, TEXT_KEYS, &what)?;
        doc.add_text(
            point(item, &what)?,
            string(item, "text", &what)?,
            quarter_turns(item, &what)?,
        );
    }

    for (i, item) in items(arguments, "lines")?.iter().enumerate() {
        let what = format!("lines[{i}]");
        check_keys(item, LINE_KEYS, &what)?;
        let line = points(item, "points", &what)?;
        if line.windows(2).any(|s| s[0] == s[1]) {
            return Err(format!("{what}: two consecutive points are the same"));
        }
        let colour = colour(item, "color", &what)?.unwrap_or(schdoc_colour::GRAPHIC);
        doc.add_line(&line, line_width(item, &what)?, colour)
            .map_err(|e| format!("{what}: {e}"))?;
    }

    for (i, item) in items(arguments, "rectangles")?.iter().enumerate() {
        let what = format!("rectangles[{i}]");
        check_keys(item, RECTANGLE_KEYS, &what)?;
        let (a, b) = corners(item, &what)?;
        let colour = colour(item, "color", &what)?.unwrap_or(schdoc_colour::GRAPHIC);
        doc.add_rectangle(
            a,
            b,
            line_width(item, &what)?,
            colour,
            self::colour(item, "fill_color", &what)?,
        );
    }

    for (i, item) in items(arguments, "text_frames")?.iter().enumerate() {
        let what = format!("text_frames[{i}]");
        check_keys(item, TEXT_FRAME_KEYS, &what)?;
        let (a, b) = corners(item, &what)?;
        let frame = TextFrame {
            text: string(item, "text", &what)?.to_string(),
            border: item.get("border").and_then(Value::as_bool).unwrap_or(true),
            fill: colour(item, "fill_color", &what)?,
            word_wrap: item
                .get("word_wrap")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            #[allow(clippy::cast_possible_truncation)]
            alignment: choice(item, "alignment", ALIGNMENTS, 1, &what)? as u8,
        };
        doc.add_text_frame(a, b, &frame);
    }

    build_hierarchy(arguments, doc, &mut input)?;
    build_buses(arguments, doc, &mut input)?;

    // Parts of a multi-part component left off the sheet; Altium's compile
    // warns of the same ("has unused sub-part(s)").
    let mut warnings = notes;
    for (designator, (_, symbol, placed, count)) in &designators {
        let unused: Vec<String> = (1..=*count)
            .filter(|part| !placed.contains(part))
            .map(|part| part.to_string())
            .collect();
        if !unused.is_empty() {
            warnings.push(format!(
                "{designator} ({symbol}) has unused part(s) {}: place them, or Altium's \
                 compile warns",
                unused.join(", ")
            ));
        }
    }

    Ok(Built {
        components,
        input,
        errors,
        warnings,
    })
}

/// Sheet symbols and off-sheet connectors.
fn build_hierarchy(arguments: &Value, doc: &mut SchDoc, input: &mut Input) -> Result<(), Fail> {
    for (i, item) in items(arguments, "sheet_symbols")?.iter().enumerate() {
        let what = format!("sheet_symbols[{i}]");
        check_keys(item, SHEET_SYMBOL_KEYS, &what)?;
        let mut symbol = SheetSymbol {
            location: point(item, &what)?,
            size: (
                length(item, "width", &what)?,
                length(item, "height", &what)?,
            ),
            designator: string(item, "designator", &what)?.to_string(),
            file_name: string(item, "file_name", &what)?.to_string(),
            entries: Vec::new(),
        };
        let entries = match item.get("entries") {
            None => &[][..],
            Some(Value::Array(list)) => list.as_slice(),
            Some(_) => return Err(format!("{what}: 'entries' must be an array")),
        };
        for (j, entry) in entries.iter().enumerate() {
            let what = format!("{what}.entries[{j}]");
            check_keys(entry, SHEET_ENTRY_KEYS, &what)?;
            #[allow(clippy::cast_possible_truncation)]
            let side = choice(entry, "side", SIDES, 0, &what)? as u8;
            let distance = length(entry, "distance", &what)?;
            let span = if side < 2 {
                symbol.size.1
            } else {
                symbol.size.0
            };
            if distance >= span {
                return Err(format!(
                    "{what}: distance {} is not inside the {} side ({} long)",
                    to_units(distance),
                    SIDES[usize::from(side)],
                    to_units(span)
                ));
            }
            #[allow(clippy::cast_possible_truncation)]
            let io_type = choice(entry, "io_type", PORT_IO_TYPES, 0, &what)? as u8;
            let entry = SheetEntry {
                name: string(entry, "name", &what)?.to_string(),
                side,
                distance,
                io_type,
                harness_type: optional_string(entry, "harness_type", &what)?,
            };
            if symbol
                .entries
                .iter()
                .any(|e| e.side == entry.side && e.distance == entry.distance)
            {
                return Err(format!(
                    "{what}: another entry already sits at that side and distance"
                ));
            }
            symbol.entries.push(entry);
        }
        for entry in &symbol.entries {
            input.sheet_entries.push((
                symbol.designator.clone(),
                entry.name.clone(),
                symbol.entry_point(entry),
            ));
        }
        doc.add_sheet_symbol(&symbol);
    }

    for (i, item) in items(arguments, "off_sheet_connectors")?.iter().enumerate() {
        let what = format!("off_sheet_connectors[{i}]");
        check_keys(item, OFF_SHEET_KEYS, &what)?;
        let net = string(item, "net", &what)?;
        let at = point(item, &what)?;
        let right = choice(item, "style", OFF_SHEET_STYLES, 0, &what)? == 1;
        #[allow(clippy::cast_possible_truncation)]
        let direction = choice(item, "direction", DIRECTIONS, 0, &what)? as u8;
        doc.add_off_sheet_connector(at, net, right, direction);
        input.off_sheet.push((net.to_string(), at));
    }
    Ok(())
}

/// Buses, bus entries, harness connectors and signal harnesses.
fn build_buses(arguments: &Value, doc: &mut SchDoc, input: &mut Input) -> Result<(), Fail> {
    for (i, item) in items(arguments, "buses")?.iter().enumerate() {
        let what = format!("buses[{i}]");
        check_keys(item, BUS_KEYS, &what)?;
        let bus = points(item, "points", &what)?;
        if bus.windows(2).any(|s| s[0] == s[1]) {
            return Err(format!("{what}: two consecutive points are the same"));
        }
        doc.add_bus(&bus).map_err(|e| format!("{what}: {e}"))?;
        input.buses.push(bus);
    }
    for (i, item) in items(arguments, "bus_entries")?.iter().enumerate() {
        let what = format!("bus_entries[{i}]");
        check_keys(item, BUS_ENTRY_KEYS, &what)?;
        let ends = points(item, "points", &what)?;
        let [a, b] = ends.as_slice() else {
            return Err(format!("{what}: 'points' must hold its two ends"));
        };
        if a == b {
            return Err(format!("{what}: the two ends are the same"));
        }
        doc.add_bus_entry(*a, *b);
        input.bus_entries.push([*a, *b]);
    }
    for (i, item) in items(arguments, "harness_connectors")?.iter().enumerate() {
        let what = format!("harness_connectors[{i}]");
        check_keys(item, HARNESS_CONNECTOR_KEYS, &what)?;
        let size = (
            length(item, "width", &what)?,
            length(item, "height", &what)?,
        );
        let primary_position = length(item, "primary_position", &what)?;
        if primary_position >= size.1 {
            return Err(format!(
                "{what}: primary_position must lie inside the right edge"
            ));
        }
        let mut connector = HarnessConnector {
            location: point(item, &what)?,
            size,
            primary_position,
            harness_type: optional_string(item, "harness_type", &what)?,
            entries: Vec::new(),
        };
        let entries = match item.get("entries") {
            None => &[][..],
            Some(Value::Array(list)) => list.as_slice(),
            Some(_) => return Err(format!("{what}: 'entries' must be an array")),
        };
        for (j, entry) in entries.iter().enumerate() {
            let what = format!("{what}.entries[{j}]");
            check_keys(entry, HARNESS_ENTRY_KEYS, &what)?;
            let distance = length(entry, "distance", &what)?;
            if distance >= size.1 {
                return Err(format!("{what}: distance must lie inside the left edge"));
            }
            connector
                .entries
                .push((string(entry, "name", &what)?.to_string(), distance));
        }
        for (_, distance) in &connector.entries {
            input.harness_entries.push(connector.entry_point(*distance));
        }
        doc.add_harness_connector(&connector);
    }
    for (i, item) in items(arguments, "signal_harnesses")?.iter().enumerate() {
        let what = format!("signal_harnesses[{i}]");
        check_keys(item, BUS_KEYS, &what)?;
        let harness = points(item, "points", &what)?;
        if harness.windows(2).any(|s| s[0] == s[1]) {
            return Err(format!("{what}: two consecutive points are the same"));
        }
        doc.add_signal_harness(&harness)
            .map_err(|e| format!("{what}: {e}"))?;
    }
    Ok(())
}

/// Points off the snap grid or outside the sheet.
pub(super) fn placement_warnings(sheet: &SheetSettings, input: &Input) -> Vec<String> {
    let grid = sheet.snap_grid * RAW_PER_UNIT;
    let (w, h) = sheet.area();
    let mut points: Vec<(String, (Raw, Raw))> = Vec::new();
    for (reference, _, tip) in &input.pins {
        points.push((format!("Pin {reference} tip"), *tip));
    }
    for (i, wire) in input.wires.iter().enumerate() {
        for p in wire {
            points.push((format!("Wire {} vertex", i + 1), *p));
        }
    }
    for (text, p) in &input.net_labels {
        points.push((format!("Net label {text}"), *p));
    }
    for (net, p) in &input.power_ports {
        points.push((format!("Power port {net}"), *p));
    }
    for (net, p) in &input.off_sheet {
        points.push((format!("Off-sheet connector {net}"), *p));
    }
    for (symbol, name, p) in &input.sheet_entries {
        points.push((format!("Sheet entry {symbol}.{name}"), *p));
    }
    for (i, bus) in input.buses.iter().enumerate() {
        for p in bus {
            points.push((format!("Bus {} vertex", i + 1), *p));
        }
    }
    for (i, ends) in input.bus_entries.iter().enumerate() {
        for p in ends {
            points.push((format!("Bus entry {} end", i + 1), *p));
        }
    }
    let mut warnings = Vec::new();
    for (what, (x, y)) in points {
        if x % grid != 0 || y % grid != 0 {
            warnings.push(format!(
                "{what} at ({}, {}) is off the {} snap grid",
                to_units(x),
                to_units(y),
                sheet.snap_grid
            ));
        }
        if x < 0 || y < 0 || x > w || y > h {
            warnings.push(format!(
                "{what} at ({}, {}) is outside the sheet (0..{}, 0..{})",
                to_units(x),
                to_units(y),
                to_units(w),
                to_units(h)
            ));
        }
    }
    warnings
}

impl McpServer {
    /// Writes a schematic sheet.
    pub(crate) fn call_write_schdoc(&self, arguments: &Value) -> ToolCallResult {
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
            return ToolCallResult::error("write_schdoc only writes .SchDoc files");
        }
        let dry_run = arguments
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let overwrite = arguments
            .get("overwrite")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !dry_run && !overwrite && Path::new(filepath).exists() {
            return ToolCallResult::error(format!(
                "{filepath} already exists. Pass \"overwrite\": true to replace it \
                 (a timestamped .bak of the old file is kept)."
            ));
        }

        let (sheet, parameters) = match sheet_settings(arguments) {
            Ok(settings) => settings,
            Err(e) => return ToolCallResult::error(e),
        };
        let mut doc = SchDoc::new(sheet);
        for (name, value) in &parameters {
            doc.set_parameter(name, value);
        }
        let built = match build(self, arguments, &mut doc, &Existing::new()) {
            Ok(built) => built,
            Err(e) => return ToolCallResult::error(e),
        };
        let nets = netlist::compute(&built.input);
        let mut warnings = placement_warnings(&doc.sheet, &built.input);
        warnings.extend(built.warnings.iter().cloned());
        warnings.extend(nets.warnings.iter().cloned());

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
        result.insert("filepath".into(), json!(filepath));
        result.insert("components".into(), Value::Array(built.components));
        result.insert(
            "nets".into(),
            Value::Array(nets.nets.iter().map(net_json).collect()),
        );
        if !nets.bus_labels.is_empty() {
            result.insert("bus_labels".into(), json!(nets.bus_labels));
        }
        result.insert("unconnected_pins".into(), json!(nets.unconnected_pins));
        result.insert("warnings".into(), json!(warnings));
        if !built.errors.is_empty() {
            result.insert("errors".into(), json!(built.errors));
            return ToolCallResult::error(
                serde_json::to_string_pretty(&Value::Object(result)).unwrap_or_default(),
            );
        }
        if !dry_run {
            let backup = match Self::create_backup(filepath) {
                Ok(backup) => backup,
                Err(e) => return ToolCallResult::error(e),
            };
            if let Err(e) = doc.save(filepath) {
                return ToolCallResult::error(format!("Failed to write {filepath}: {e}"));
            }
            if let Some(backup) = backup {
                result.insert("backup".into(), json!(backup));
            }
        }
        ToolCallResult::text(
            serde_json::to_string_pretty(&Value::Object(result)).unwrap_or_default(),
        )
    }
}

#[cfg(test)]
mod tests;
